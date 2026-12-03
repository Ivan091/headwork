//! The read-only text viewer of a ticket's outputs (`docs/dashboard.md`, section 8): what
//! `GET /api/items/<id>/outputs/<output id>/view` serves.
//!
//! The stored body is served from the store, so the common case reads no file. Only a text output whose body is empty and
//! whose stored path names a file falls back to the disk, and only when every check of [`read_inside`] holds: an absolute
//! `.md` or `.txt` path that is no symlink, canonicalized strictly inside a canonicalized `[hooks] brief_writable` root, at
//! most [`MAX_OUTPUT_FILE_BYTES`], and UTF-8. The path always comes from the store row of that item, never from the request.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use headwork_core::backlog::{OutputKind, is_file_kind};
use headwork_store::{Store, StoreError};

use super::outputs::{MAX_OUTPUT_FILE_BYTES, content_hash};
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
            Self::Store(_) => 500,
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
            Self::Store(error) => error.clone(),
        }
    }
}

/// The `[hooks] brief_writable` roots of the home's config, each canonicalized; a root that does not exist, or a config that
/// does not load, gives none, so the disk fallback then refuses every file.
#[must_use]
pub fn notes_roots(home: &Home) -> Vec<PathBuf> {
    home.load_config().map_or_else(
        |_| Vec::new(),
        |config| {
            config
                .hooks
                .brief_writable
                .iter()
                .filter_map(|dir| std::fs::canonicalize(home.expand(dir)).ok())
                .collect()
        },
    )
}

/// The text of output `output` of item `item`: its stored body, or, when that is empty, the file its stored path names,
/// read through [`read_inside`] the `roots`.
///
/// # Errors
///
/// Refuses an output of another item, an unknown one, a preview or render, one with neither text nor a file, and a file
/// [`read_inside`] refuses.
pub fn view(store: &Store, roots: &[PathBuf], item: i64, output: i64) -> Result<TextView, Refusal> {
    let found = match store.output(output) {
        Ok(found) if found.item_id == item => found,
        Ok(_) | Err(StoreError::UnknownOutput(_)) => return Err(Refusal::NoSuchOutput),
        Err(error) => return Err(Refusal::Store(error.to_string())),
    };
    if found.kind.parse::<OutputKind>().map_or(true, is_file_kind) {
        return Err(Refusal::NoSuchOutput);
    }
    let path = found.path.as_deref().filter(|path| !path.trim().is_empty());
    if !found.body.trim().is_empty() {
        let disk = path.map_or(DiskState::NoPath, |path| match read_inside(path, roots) {
            Ok(text) if content_hash(&text) == content_hash(&found.body) => DiskState::Same,
            Ok(_) => DiskState::Changed,
            Err(Refusal::Missing) => DiskState::Missing,
            Err(_) => DiskState::NotServed,
        });
        return Ok(TextView {
            body: found.body,
            source: Source::Store,
            disk,
        });
    }
    let path = path.ok_or(Refusal::NoText)?;
    read_inside(path, roots).map(|body| TextView {
        body,
        source: Source::Disk,
        disk: DiskState::Same,
    })
}

/// Reads the text file at `path`, only when every check holds.
///
/// The path is absolute, ends in `.md` or `.txt`, is no symlink, and canonicalizes (resolving every link and junction on
/// the way) strictly inside one of the canonicalized `roots`, still with a text extension; the file is at most
/// [`MAX_OUTPUT_FILE_BYTES`] and UTF-8.
///
/// # Errors
///
/// [`Refusal::Missing`] when the file is gone, [`Refusal::NotAllowed`] when a check fails, [`Refusal::TooLarge`] and
/// [`Refusal::NotText`] for its content.
pub fn read_inside(path: &str, roots: &[PathBuf]) -> Result<String, Refusal> {
    let given = Path::new(path);
    if !given.is_absolute() {
        return Err(Refusal::NotAllowed("the stored path is not absolute"));
    }
    if !has_text_extension(given) {
        return Err(Refusal::NotAllowed("only .md and .txt files are served"));
    }
    let link = std::fs::symlink_metadata(given).map_err(|_| Refusal::Missing)?;
    if link.file_type().is_symlink() {
        return Err(Refusal::NotAllowed("a symlink is not served"));
    }
    let canonical = std::fs::canonicalize(given).map_err(|_| Refusal::Missing)?;
    if !roots
        .iter()
        .any(|root| canonical != *root && canonical.starts_with(root))
    {
        return Err(Refusal::NotAllowed(
            "the file is outside the notes folders (`[hooks] brief_writable`)",
        ));
    }
    if !has_text_extension(&canonical) {
        return Err(Refusal::NotAllowed("only .md and .txt files are served"));
    }
    let file = std::fs::File::open(&canonical).map_err(|_| Refusal::Missing)?;
    if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Err(Refusal::NotAllowed("not a file"));
    }
    let limit = usize::try_from(MAX_OUTPUT_FILE_BYTES).unwrap_or(usize::MAX);
    let mut bytes = Vec::new();
    file.take(MAX_OUTPUT_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| Refusal::Missing)?;
    if bytes.len() > limit {
        return Err(Refusal::TooLarge);
    }
    String::from_utf8(bytes).map_err(|_| Refusal::NotText)
}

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
        roots: Vec<PathBuf>,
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
        let roots = vec![std::fs::canonicalize(&notes).unwrap()];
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
        let roots = vec![std::fs::canonicalize(&root_named).unwrap()];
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
        assert!(
            matches!(
                read_inside(&w.notes.join("x.md").to_string_lossy(), &[]),
                Err(Refusal::Missing)
            ),
            "a missing file with no roots"
        );
        let inside = file(&w.notes, "inside.md", "inside");
        assert!(
            matches!(
                read_inside(&inside.to_string_lossy(), &[]),
                Err(Refusal::NotAllowed(_))
            ),
            "no roots configured"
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
    fn link(target: &Path, at: &Path) -> bool {
        std::os::unix::fs::symlink(target, at).is_ok()
    }

    #[cfg(windows)]
    fn link(target: &Path, at: &Path) -> bool {
        if target.is_dir() {
            std::os::windows::fs::symlink_dir(target, at).is_ok()
        } else {
            std::os::windows::fs::symlink_file(target, at).is_ok()
        }
    }

    #[test]
    fn a_symlink_and_a_linked_folder_leading_out_are_refused() {
        let mut w = world();
        let secret = file(&w.outside, "secret.md", "secret");
        let inner = file(&w.notes, "inner.md", "inner");
        let to_secret = w.notes.join("to-secret.md");
        let to_inner = w.notes.join("to-inner.md");
        let folder = w.notes.join("linked");
        if !(link(&secret, &to_secret) && link(&inner, &to_inner) && link(&w.outside, &folder)) {
            return;
        }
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
