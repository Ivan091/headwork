//! The read-only text viewer of a ticket's outputs (`docs/dashboard.md`, section 8): what
//! `GET /api/items/<id>/outputs/<output id>/view` serves.
//!
//! The stored body is served from the store; when the row also records a path, that file is read through the same checks
//! only to tell whether it still holds the body. A text output whose body is empty falls back to its file, and only when
//! every check of [`read_inside`] holds: an absolute `.md` or `.txt` path lexically inside a `[hooks] brief_writable` root
//! before anything touches the disk, no symlink, canonicalized strictly inside a canonicalized root, at most
//! [`MAX_OUTPUT_FILE_BYTES`], and UTF-8. The path always comes from the store row of that item, never from the request.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use headwork_core::backlog::{OutputKind, is_file_kind};
use headwork_core::guard::GuardPath;
use headwork_store::{Store, StoreError};

use super::outputs::{MAX_OUTPUT_FILE_BYTES, carries_text, content_hash};
use super::slashed;
use crate::home::Home;

/// The file extensions the disk fallback serves.
pub const TEXT_EXTENSIONS: [&str; 2] = ["md", "txt"];

/// Where the served text came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The output's stored body.
    Store,
    /// The file its stored path names, read because the body is empty.
    Disk,
}

impl Source {
    /// The word sent in the `X-Headwork-Source` header.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Store => "store",
            Self::Disk => "disk",
        }
    }
}

/// How the file an output names compares with the text served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskState {
    /// The output names no file.
    NoPath,
    /// The file holds the served text (CRLF read as LF).
    Same,
    /// The file changed since the body was stored: its hash differs from the stored body's.
    Changed,
    /// The file is gone.
    Missing,
    /// The file is there but cannot be read now (locked, denied).
    Unreadable,
    /// The file is one the viewer does not read (outside the notes folders, a symlink, another extension, too large or
    /// not UTF-8), so it was not compared.
    NotServed,
}

impl DiskState {
    /// The word sent in the `X-Headwork-Disk` header.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoPath => "none",
            Self::Same => "same",
            Self::Changed => "changed",
            Self::Missing => "missing",
            Self::Unreadable => "unreadable",
            Self::NotServed => "not-served",
        }
    }
}

/// The text an output shows, where it came from and how its file compares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextView {
    /// The text, Markdown or plain.
    pub body: String,
    /// Where it came from.
    pub source: Source,
    /// How the file the output names compares with it.
    pub disk: DiskState,
}

/// Why an output's text is not served.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// No output of that id belongs to that item, or it is a preview or render (served by the `file` route).
    NoSuchOutput,
    /// The output has no body and names no file.
    NoText,
    /// The file the output names is gone.
    Missing,
    /// The file is there but cannot be read now: locked by another program or denied.
    Unreadable,
    /// The config did not load, so the notes folders are unknown and no file is read.
    Config(String),
    /// The file is one the viewer never reads; the reason says which check refused it.
    NotAllowed(&'static str),
    /// The file is larger than [`MAX_OUTPUT_FILE_BYTES`].
    TooLarge,
    /// The file is not UTF-8 text.
    NotText,
    /// The store could not be read.
    Store(String),
}

impl Refusal {
    /// The HTTP status of the refusal.
    #[must_use]
    pub const fn status(&self) -> u16 {
        match self {
            Self::NoSuchOutput | Self::NoText | Self::Missing => 404,
            Self::NotAllowed(_) => 403,
            Self::TooLarge => 413,
            Self::NotText => 415,
            Self::Unreadable | Self::Config(_) | Self::Store(_) => 500,
        }
    }

    /// The message of the refusal.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::NoSuchOutput => "no such text output on this item".to_owned(),
            Self::NoText => "this output has no text and names no file".to_owned(),
            Self::Missing => "missing".to_owned(),
            Self::NotAllowed(why) => format!("not served: {why}"),
            Self::TooLarge => {
                format!("the file is larger than {MAX_OUTPUT_FILE_BYTES} bytes; open it from disk")
            }
            Self::NotText => "the file is not UTF-8 text".to_owned(),
            Self::Unreadable => {
                "the file is there but cannot be read now (locked or denied)".to_owned()
            }
            Self::Config(error) => format!("the config did not load, so no file is read: {error}"),
            Self::Store(error) => error.clone(),
        }
    }
}

/// The `[hooks] brief_writable` roots a file must lie inside, in both forms the checks need.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotesRoots {
    lexical: Vec<GuardPath>,
    canonical: Vec<PathBuf>,
    error: Option<String>,
}

impl NotesRoots {
    /// The roots `dirs`, compared lexically before anything touches the disk, then canonicalized (a root that does not
    /// exist has no canonical form, so nothing under it is read).
    #[must_use]
    pub fn new(dirs: &[PathBuf]) -> Self {
        Self {
            lexical: dirs
                .iter()
                .map(|dir| GuardPath::new(&slashed(dir)))
                .collect(),
            canonical: dirs
                .iter()
                .filter_map(|dir| std::fs::canonicalize(dir).ok())
                .collect(),
            error: None,
        }
    }

    /// The roots of the home's config; a config that does not load gives none and keeps its error, which a disk read then
    /// reports as [`Refusal::Config`].
    #[must_use]
    pub fn of(home: &Home) -> Self {
        match home.load_config() {
            Ok(config) => {
                let dirs: Vec<PathBuf> = config
                    .hooks
                    .brief_writable
                    .iter()
                    .map(|dir| home.expand(dir))
                    .collect();
                Self::new(&dirs)
            }
            Err(error) => Self::failed(format!("{error:#}")),
        }
    }

    /// No roots, because finding them failed with `error`.
    #[must_use]
    pub fn failed(error: String) -> Self {
        Self {
            error: Some(error),
            ..Self::default()
        }
    }

    fn holds_lexically(&self, path: &str) -> bool {
        GuardPath::absolute(path).is_some_and(|file| {
            self.lexical
                .iter()
                .any(|root| file != *root && file.is_within(root))
        })
    }

    fn holds_canonical(&self, path: &Path) -> bool {
        self.canonical
            .iter()
            .any(|root| path != root && path.starts_with(root))
    }
}

/// The text of output `output` of item `item`: its stored body, or, when that is empty and its kind carries text read from
/// a file, the file its stored path names, read through [`read_inside`] the `roots`.
///
/// # Errors
///
/// Refuses an output of another item, an unknown one, a preview or render, one with neither text nor a file it may read,
/// and a file [`read_inside`] refuses.
pub fn view(
    store: &Store,
    roots: &NotesRoots,
    item: i64,
    output: i64,
) -> Result<TextView, Refusal> {
    let found = match store.output(output) {
        Ok(found) if found.item_id == item => found,
        Ok(_) | Err(StoreError::UnknownOutput(_)) => return Err(Refusal::NoSuchOutput),
        Err(error) => return Err(Refusal::Store(error.to_string())),
    };
    let Some(kind) = found
        .kind
        .parse::<OutputKind>()
        .ok()
        .filter(|kind| !is_file_kind(*kind))
    else {
        return Err(Refusal::NoSuchOutput);
    };
    let path = found.path.as_deref().filter(|path| !path.trim().is_empty());
    if !found.body.trim().is_empty() {
        let disk = path.map_or(DiskState::NoPath, |path| match read_inside(path, roots) {
            Ok(text) if content_hash(&text) == content_hash(&found.body) => DiskState::Same,
            Ok(_) => DiskState::Changed,
            Err(Refusal::Missing) => DiskState::Missing,
            Err(Refusal::Unreadable) => DiskState::Unreadable,
            Err(_) => DiskState::NotServed,
        });
        return Ok(TextView {
            body: found.body,
            source: Source::Store,
            disk,
        });
    }
    let path = path.filter(|_| carries_text(kind)).ok_or(Refusal::NoText)?;
    read_inside(path, roots).map(|body| TextView {
        body,
        source: Source::Disk,
        disk: DiskState::Same,
    })
}

/// Reads the text file at `path`, only when every check holds.
///
/// Before anything touches the disk: the path is absolute, no UNC or device path, ends in `.md` or `.txt`, and lies
/// lexically inside one of the roots. Then it is no symlink, canonicalizes (resolving every link and junction on the way)
/// strictly inside one of the canonicalized roots, still with a text extension, and still canonicalizes to the same file
/// once read; the file is at most [`MAX_OUTPUT_FILE_BYTES`] and UTF-8.
///
/// # Errors
///
/// [`Refusal::Missing`] when the file is not found, [`Refusal::Unreadable`] for any other I/O error,
/// [`Refusal::Config`] when the roots are unknown, [`Refusal::NotAllowed`] when a check fails, [`Refusal::TooLarge`] and
/// [`Refusal::NotText`] for its content.
pub fn read_inside(path: &str, roots: &NotesRoots) -> Result<String, Refusal> {
    const OUTSIDE: &str = "the file is outside the notes folders (`[hooks] brief_writable`)";
    let given = Path::new(path);
    if path.starts_with("//") || path.starts_with("\\\\") {
        return Err(Refusal::NotAllowed("a UNC or device path is not served"));
    }
    if !given.is_absolute() {
        return Err(Refusal::NotAllowed("the stored path is not absolute"));
    }
    if !has_text_extension(given) {
        return Err(Refusal::NotAllowed("only .md and .txt files are served"));
    }
    if let Some(error) = &roots.error {
        return Err(Refusal::Config(error.clone()));
    }
    if !roots.holds_lexically(path) {
        return Err(Refusal::NotAllowed(OUTSIDE));
    }
    let link = std::fs::symlink_metadata(given).map_err(|error| io_refusal(&error))?;
    if link.file_type().is_symlink() {
        return Err(Refusal::NotAllowed("a symlink is not served"));
    }
    let canonical = std::fs::canonicalize(given).map_err(|error| io_refusal(&error))?;
    if !roots.holds_canonical(&canonical) {
        return Err(Refusal::NotAllowed(OUTSIDE));
    }
    if !has_text_extension(&canonical) {
        return Err(Refusal::NotAllowed("only .md and .txt files are served"));
    }
    let file = std::fs::File::open(&canonical).map_err(|error| io_refusal(&error))?;
    if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Err(Refusal::NotAllowed("not a file"));
    }
    let limit = usize::try_from(MAX_OUTPUT_FILE_BYTES).unwrap_or(usize::MAX);
    let mut bytes = Vec::new();
    file.take(MAX_OUTPUT_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| io_refusal(&error))?;
    if std::fs::canonicalize(given).map_err(|error| io_refusal(&error))? != canonical {
        return Err(Refusal::NotAllowed("the file moved while it was read"));
    }
    if bytes.len() > limit {
        return Err(Refusal::TooLarge);
    }
    String::from_utf8(bytes).map_err(|_| Refusal::NotText)
}

fn io_refusal(error: &std::io::Error) -> Refusal {
    if error.kind() == std::io::ErrorKind::NotFound {
        Refusal::Missing
    } else {
        Refusal::Unreadable
    }
}

#[must_use]
fn has_text_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            TEXT_EXTENSIONS
                .iter()
                .any(|text| extension.eq_ignore_ascii_case(text))
        })
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests fail loudly on a bad fixture")]
mod tests {
    use super::*;
    use headwork_core::backlog::{BacklogDraft, BacklogOwner, BacklogStatus};

    struct World {
        _dir: tempfile::TempDir,
        store: Store,
        notes: PathBuf,
        outside: PathBuf,
        roots: NotesRoots,
        item: i64,
        other: i64,
    }

    fn item(store: &mut Store, text: &str) -> i64 {
        store
            .add_backlog_item(
                &BacklogDraft {
                    project: "demo".to_owned(),
                    section: None,
                    text: text.to_owned(),
                    notes: Vec::new(),
                    status: BacklogStatus::Backlog,
                    owner: BacklogOwner::Agent,
                    added: None,
                    not_before: None,
                    due: None,
                    done_on: None,
                    done_note: None,
                },
                headwork_core::Actor::User,
            )
            .unwrap()
            .id
    }

    fn world() -> World {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("notes");
        let outside = dir.path().join("elsewhere");
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let mut store = Store::open_in_memory().unwrap();
        let item_id = item(&mut store, "the item");
        let other = item(&mut store, "another item");
        let roots = NotesRoots::new(std::slice::from_ref(&notes));
        World {
            _dir: dir,
            store,
            notes,
            outside,
            roots,
            item: item_id,
            other,
        }
    }

    fn add(store: &mut Store, item: i64, kind: OutputKind, body: &str, path: Option<&Path>) -> i64 {
        let path = path.map(|path| path.to_string_lossy().into_owned());
        store
            .add_output(
                &headwork_store::NewOutput {
                    item_id: item,
                    task_id: None,
                    kind,
                    title: "Report",
                    body,
                    url: None,
                    path: path.as_deref(),
                    meta: None,
                    created_by: "user",
                },
                headwork_core::Actor::User,
            )
            .unwrap()
            .id
    }

    fn file(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn the_stored_body_is_served_and_compared_with_its_file_by_hash() {
        let mut w = world();
        let same = file(&w.notes, "same.md", "# Report\r\nbody\r\n");
        let changed = file(&w.notes, "changed.md", "# Edited by hand\n");
        let gone = w.notes.join("gone.md");
        let away = file(&w.outside, "away.md", "# Report\nbody\n");
        for (path, disk) in [
            (None, DiskState::NoPath),
            (Some(same.as_path()), DiskState::Same),
            (Some(changed.as_path()), DiskState::Changed),
            (Some(gone.as_path()), DiskState::Missing),
            (Some(away.as_path()), DiskState::NotServed),
        ] {
            let output = add(
                &mut w.store,
                w.item,
                OutputKind::Report,
                "# Report\nbody\n",
                path,
            );
            let shown = view(&w.store, &w.roots, w.item, output).unwrap();
            assert_eq!(shown.body, "# Report\nbody\n", "{path:?}");
            assert_eq!(shown.source, Source::Store, "{path:?}");
            assert_eq!(shown.disk, disk, "{path:?}");
        }
    }

    #[test]
    fn an_empty_body_falls_back_to_a_text_file_inside_the_notes_folders() {
        let mut w = world();
        for name in ["old.md", "old.TXT"] {
            let path = file(&w.notes, name, "from disk");
            let output = add(&mut w.store, w.item, OutputKind::Note, "", Some(&path));
            assert_eq!(
                view(&w.store, &w.roots, w.item, output),
                Ok(TextView {
                    body: "from disk".to_owned(),
                    source: Source::Disk,
                    disk: DiskState::Same,
                }),
                "{name}"
            );
        }
    }

    #[test]
    fn another_items_output_an_unknown_one_and_a_file_kind_are_refused() {
        let mut w = world();
        let report = add(&mut w.store, w.item, OutputKind::Report, "text", None);
        let shot = file(&w.notes, "shot.md", "not an image");
        let preview = add(&mut w.store, w.item, OutputKind::Preview, "", Some(&shot));
        let render = add(
            &mut w.store,
            w.item,
            OutputKind::Render,
            "a body",
            Some(&shot),
        );
        for (item, output, why) in [
            (w.other, report, "another item's output"),
            (w.item, 9999, "an unknown output"),
            (w.item, preview, "a preview"),
            (w.item, render, "a render, even with a body"),
        ] {
            assert_eq!(
                view(&w.store, &w.roots, item, output),
                Err(Refusal::NoSuchOutput),
                "{why}"
            );
        }
    }

    #[test]
    fn traversal_out_of_the_notes_folders_is_refused() {
        let mut w = world();
        file(&w.outside, "secret.md", "secret");
        let dotted = w.notes.join("..").join("elsewhere").join("secret.md");
        let output = add(&mut w.store, w.item, OutputKind::Report, "", Some(&dotted));
        assert!(
            matches!(
                view(&w.store, &w.roots, w.item, output),
                Err(Refusal::NotAllowed(_))
            ),
            "a path climbing out of the root"
        );
        let root_named = w.notes.with_extension("md");
        std::fs::create_dir_all(&root_named).unwrap();
        let roots = NotesRoots::new(std::slice::from_ref(&root_named));
        assert!(
            matches!(
                read_inside(&root_named.to_string_lossy(), &roots),
                Err(Refusal::NotAllowed(_))
            ),
            "the root itself"
        );
        let sibling = file(w.notes.parent().unwrap(), "notes-other.md", "near");
        assert!(
            matches!(
                read_inside(&sibling.to_string_lossy(), &w.roots),
                Err(Refusal::NotAllowed(_))
            ),
            "a sibling sharing the root's name as a prefix"
        );
        assert!(
            matches!(
                read_inside("notes/relative.md", &w.roots),
                Err(Refusal::NotAllowed(_))
            ),
            "a relative path"
        );
        let inside = file(&w.notes, "inside.md", "inside");
        assert_eq!(
            read_inside(&inside.to_string_lossy(), &NotesRoots::default()),
            Err(Refusal::NotAllowed(
                "the file is outside the notes folders (`[hooks] brief_writable`)"
            )),
            "no roots configured"
        );
        let missing_outside = w.outside.join("not-there.md");
        let present_outside = file(&w.outside, "there.md", "there");
        assert_eq!(
            read_inside(&missing_outside.to_string_lossy(), &w.roots),
            read_inside(&present_outside.to_string_lossy(), &w.roots),
            "a path outside answers the same whether it exists: nothing touched the disk"
        );
        for unc in [
            "//server/share/x.md",
            r"\\server\share\x.md",
            r"\\?\C:\x.md",
        ] {
            assert_eq!(
                read_inside(unc, &w.roots),
                Err(Refusal::NotAllowed("a UNC or device path is not served")),
                "{unc}"
            );
        }
        let broken = NotesRoots::failed("config.toml: bad".to_owned());
        assert_eq!(
            read_inside(&inside.to_string_lossy(), &broken),
            Err(Refusal::Config("config.toml: bad".to_owned())),
            "a config that did not load says so"
        );
    }

    #[test]
    fn only_a_file_not_found_reads_as_missing_and_other_io_errors_as_unreadable() {
        use std::io::{Error, ErrorKind};
        assert_eq!(
            io_refusal(&Error::from(ErrorKind::NotFound)),
            Refusal::Missing
        );
        for kind in [
            ErrorKind::PermissionDenied,
            ErrorKind::WouldBlock,
            ErrorKind::Other,
        ] {
            assert_eq!(
                io_refusal(&Error::from(kind)),
                Refusal::Unreadable,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_blank_body_falls_back_and_a_link_never_reads_its_file() {
        let mut w = world();
        let path = file(&w.notes, "blank.md", "from disk");
        let blank = add(
            &mut w.store,
            w.item,
            OutputKind::Report,
            "  \t ",
            Some(&path),
        );
        assert_eq!(
            view(&w.store, &w.roots, w.item, blank).map(|shown| (shown.body, shown.source)),
            Ok(("from disk".to_owned(), Source::Disk)),
            "a whitespace body counts as empty"
        );
        let link = w
            .store
            .add_output(
                &headwork_store::NewOutput {
                    item_id: w.item,
                    task_id: None,
                    kind: OutputKind::Link,
                    title: "Link",
                    body: "",
                    url: Some("https://example.com"),
                    path: Some(&path.to_string_lossy()),
                    meta: None,
                    created_by: "user",
                },
                headwork_core::Actor::User,
            )
            .unwrap()
            .id;
        let url_only = w
            .store
            .add_output(
                &headwork_store::NewOutput {
                    item_id: w.item,
                    task_id: None,
                    kind: OutputKind::Link,
                    title: "Plain link",
                    body: "",
                    url: Some("https://example.com"),
                    path: None,
                    meta: None,
                    created_by: "user",
                },
                headwork_core::Actor::User,
            )
            .unwrap()
            .id;
        assert_eq!(
            view(&w.store, &w.roots, w.item, url_only),
            Err(Refusal::NoText),
            "an empty body and no path: nothing to show"
        );
        assert_eq!(
            view(&w.store, &w.roots, w.item, link),
            Err(Refusal::NoText),
            "a link points, it is not read"
        );
    }

    #[test]
    fn other_extensions_large_files_and_binary_files_are_refused() {
        let mut w = world();
        let page = file(&w.notes, "page.html", "<script>alert(1)</script>");
        let svg = file(&w.notes, "logo.svg", "<svg/>");
        let bare = file(&w.notes, "README", "plain");
        let large = file(
            &w.notes,
            "large.md",
            &"x".repeat(usize::try_from(MAX_OUTPUT_FILE_BYTES).unwrap() + 1),
        );
        let edge = file(
            &w.notes,
            "edge.md",
            &"x".repeat(usize::try_from(MAX_OUTPUT_FILE_BYTES).unwrap()),
        );
        let binary = w.notes.join("binary.txt");
        std::fs::write(&binary, [0xff_u8, 0xfe, 0x00]).unwrap();
        for (path, refusal) in [
            (
                &page,
                Refusal::NotAllowed("only .md and .txt files are served"),
            ),
            (
                &svg,
                Refusal::NotAllowed("only .md and .txt files are served"),
            ),
            (
                &bare,
                Refusal::NotAllowed("only .md and .txt files are served"),
            ),
            (&large, Refusal::TooLarge),
            (&binary, Refusal::NotText),
        ] {
            let output = add(&mut w.store, w.item, OutputKind::Report, "", Some(path));
            assert_eq!(
                view(&w.store, &w.roots, w.item, output),
                Err(refusal),
                "{path:?}"
            );
        }
        let output = add(&mut w.store, w.item, OutputKind::Report, "", Some(&edge));
        assert!(
            view(&w.store, &w.roots, w.item, output).is_ok(),
            "exactly the limit"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_leading_out_of_the_notes_folders_is_refused() {
        let mut w = world();
        file(&w.outside, "secret.md", "secret");
        let junction = w.notes.join("junction");
        let made = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(&junction)
            .arg(&w.outside)
            .output()
            .unwrap();
        assert!(
            made.status.success(),
            "{}",
            String::from_utf8_lossy(&made.stderr)
        );
        let through = junction.join("secret.md");
        let output = add(&mut w.store, w.item, OutputKind::Report, "", Some(&through));
        assert_eq!(
            view(&w.store, &w.roots, w.item, output),
            Err(Refusal::NotAllowed(
                "the file is outside the notes folders (`[hooks] brief_writable`)"
            ))
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_and_a_linked_folder_leading_out_are_refused() {
        let mut w = world();
        let secret = file(&w.outside, "secret.md", "secret");
        let inner = file(&w.notes, "inner.md", "inner");
        let to_secret = w.notes.join("to-secret.md");
        let to_inner = w.notes.join("to-inner.md");
        let folder = w.notes.join("linked");
        std::os::unix::fs::symlink(&secret, &to_secret).unwrap();
        std::os::unix::fs::symlink(&inner, &to_inner).unwrap();
        std::os::unix::fs::symlink(&w.outside, &folder).unwrap();
        for path in [to_secret, to_inner] {
            let output = add(&mut w.store, w.item, OutputKind::Report, "", Some(&path));
            assert_eq!(
                view(&w.store, &w.roots, w.item, output),
                Err(Refusal::NotAllowed("a symlink is not served")),
                "{path:?}"
            );
        }
        let through = folder.join("secret.md");
        let output = add(&mut w.store, w.item, OutputKind::Report, "", Some(&through));
        assert!(
            matches!(
                view(&w.store, &w.roots, w.item, output),
                Err(Refusal::NotAllowed(_))
            ),
            "a linked folder resolving outside the root"
        );
    }
}
