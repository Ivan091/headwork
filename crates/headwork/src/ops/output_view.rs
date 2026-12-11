//! The read-only text viewer of a ticket's outputs (`docs/dashboard.md`, section 8): what
//! `GET /api/items/<id>/outputs/<output id>/view` serves.
//!
//! The stored body is served from the store; when the row also records a path, that file is read through the same checks
//! only to tell whether it still holds the body. A text output whose body is blank falls back to its file, and only when
//! every check of [`read_inside`] holds: an absolute `.md` or `.txt` path with no `..`, no UNC or device prefix, lexically
//! inside a `[hooks] brief_writable` root before anything touches the disk; then a regular file, no symlink, canonicalized
//! strictly inside a canonicalized root, at most [`MAX_OUTPUT_FILE_BYTES`], and UTF-8. The path always comes from the store
//! row of that item, never from the request.

use std::io::Read as _;
use std::path::{Component, Path, PathBuf, Prefix};

use headwork_core::backlog::{OutputKind, is_file_kind};
use headwork_core::guard::GuardPath;
use headwork_store::{Store, StoreError};
use serde::Serialize;

use super::Env;
use super::explore::brief_root_dirs;
use super::outputs::{self, OutputRequest};
use super::outputs::{MAX_OUTPUT_FILE_BYTES, carries_text, content_hash, within_roots};
use super::refusal::Refusal as Refused;
use super::slashed;
use crate::home::Home;

/// The file extensions the disk fallback serves.
pub const TEXT_EXTENSIONS: [&str; 2] = ["md", "txt"];

/// Where the served text came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The output's stored body.
    Store,
    /// The file its stored path names, read because the body is blank.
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
    /// The file's hash differs from the stored body's: edited since, or rewritten by a newer output.
    Changed,
    /// The file is not found.
    Missing,
    /// The file is there but cannot be read now (locked, denied, another I/O error).
    Unreadable,
    /// The notes folders are unknown because the config did not load, so the file was not compared.
    Unknown,
    /// The file is one the checks refuse (outside the notes folders, a symlink, not a regular file, another extension,
    /// too large or not UTF-8), so it was not compared.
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
            Self::Unknown => "unknown",
            Self::NotServed => "not-served",
        }
    }

    fn of_compare(read: Result<String, Refusal>, body: &str) -> Self {
        match read {
            Ok(text) if content_hash(&text) == content_hash(body) => Self::Same,
            Ok(_) => Self::Changed,
            Err(Refusal::Missing) => Self::Missing,
            Err(Refusal::Unreadable(_)) => Self::Unreadable,
            Err(Refusal::Config(_)) => Self::Unknown,
            Err(_) => Self::NotServed,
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
    /// The output's body is blank and it names no file the viewer may read for it.
    NoText,
    /// The file the output names is not found.
    Missing,
    /// The file is there but cannot be read now; the I/O error says why.
    Unreadable(String),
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
            Self::Unreadable(_) | Self::Config(_) | Self::Store(_) => 500,
        }
    }

    /// The message of the refusal.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::NoSuchOutput => "no such text output on this item".to_owned(),
            Self::NoText => {
                "this output has no text and no file the viewer reads for it".to_owned()
            }
            Self::Missing => "missing".to_owned(),
            Self::Unreadable(error) => format!("the file is there but cannot be read now: {error}"),
            Self::Config(error) => format!("the config did not load, so no file is read: {error}"),
            Self::NotAllowed(why) => format!("not served: {why}"),
            Self::TooLarge => {
                format!("the file is larger than {MAX_OUTPUT_FILE_BYTES} bytes; open it from disk")
            }
            Self::NotText => "the file is not UTF-8 text".to_owned(),
            Self::Store(error) => error.clone(),
        }
    }
}

/// The `[hooks] brief_writable` roots a file must lie inside, or why they are unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotesRoots {
    /// The roots, in both forms the checks need: as configured (compared lexically, the way `outputs::exportable` does,
    /// before anything touches the disk) and canonicalized (a root that does not exist has none, so nothing under it is
    /// read).
    Known {
        /// The roots as configured, expanded.
        lexical: Vec<GuardPath>,
        /// The roots that exist, canonicalized.
        canonical: Vec<PathBuf>,
    },
    /// The config did not load: the error.
    Unknown(String),
}

impl NotesRoots {
    /// The roots `dirs`.
    #[must_use]
    pub fn new(dirs: &[PathBuf]) -> Self {
        Self::Known {
            lexical: dirs
                .iter()
                .map(|dir| GuardPath::new(&slashed(dir)))
                .collect(),
            canonical: dirs
                .iter()
                .filter_map(|dir| std::fs::canonicalize(dir).ok())
                .collect(),
        }
    }

    /// The roots of the home's config, expanded as every other reader of `[hooks] brief_writable` expands them.
    #[must_use]
    pub fn of(home: &Home) -> Self {
        match home.load_config() {
            Ok(config) => Self::new(&brief_root_dirs(home, &config)),
            Err(error) => Self::Unknown(format!("{error:#}")),
        }
    }
}

/// The text of output `output` of item `item`: its stored body, or, when that is blank and its kind carries text read from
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
        let disk = path.map_or(DiskState::NoPath, |path| {
            DiskState::of_compare(read_inside(path, roots), &found.body)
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

/// What a re-read did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reread {
    /// The output the file's text was stored as, or the one asked for when the file still holds its body.
    pub output: i64,
    /// Whether a new output replaced the old one.
    pub changed: bool,
}

/// Stores the text of the file output `output` of item `item` names as a new output that replaces it, when the file differs.
///
/// Only a current output of a text kind that records a path is read again, and the path comes from that row, through
/// [`read_inside`] against the notes folders. The new output keeps the kind, title, task, URL and facts; the user stores it.
///
/// # Errors
///
/// A [`super::refusal::Refusal`] for an output that is not the item's, replaced, not text, or without a file; for a file
/// [`read_inside`] refuses against `roots`; and the store's own errors.
pub fn reread(
    store: &mut Store,
    env: &Env<'_>,
    roots: &NotesRoots,
    item: i64,
    output: i64,
) -> anyhow::Result<Reread> {
    let found = match store.output(output) {
        Ok(found) if found.item_id == item => found,
        Ok(_) | Err(StoreError::UnknownOutput(_)) => {
            return Err(Refused::not_found(Refusal::NoSuchOutput.message()).into());
        }
        Err(error) => return Err(error.into()),
    };
    let kind = found
        .kind
        .parse::<OutputKind>()
        .ok()
        .filter(|kind| !is_file_kind(*kind) && carries_text(*kind))
        .ok_or_else(|| Refused::bad_input("only a text output is read again"))?;
    if found.superseded_by.is_some() {
        return Err(
            Refused::wrong_state("this output was replaced: read the newer one again").into(),
        );
    }
    let path = found
        .path
        .as_deref()
        .filter(|path| !path.trim().is_empty())
        .ok_or_else(|| Refused::bad_input("this output names no file"))?;
    let text = read_inside(path, roots).map_err(|refusal| reread_error(&refusal))?;
    if content_hash(&text) == content_hash(&found.body) {
        return Ok(Reread {
            output,
            changed: false,
        });
    }
    let added = outputs::add(
        store,
        env,
        &OutputRequest {
            item_id: item,
            task_id: found.task_id,
            kind,
            title: &found.title,
            body: Some(&text),
            path: Some(path),
            url: found.url.as_deref(),
            meta: Some(&found.meta),
            created_by: "user",
            replaces: headwork_store::Replaces::ByKind,
        },
    )?;
    Ok(Reread {
        output: added.output.id,
        changed: true,
    })
}

fn reread_error(refusal: &Refusal) -> anyhow::Error {
    let message = refusal.message();
    match refusal {
        Refusal::NoSuchOutput | Refusal::NoText | Refusal::Missing => {
            Refused::not_found(message).into()
        }
        Refusal::NotAllowed(_) => Refused::guard(message).into(),
        Refusal::TooLarge | Refusal::NotText => Refused::bad_input(message).into(),
        Refusal::Unreadable(_) | Refusal::Config(_) | Refusal::Store(_) => anyhow::anyhow!(message),
    }
}

/// Reads the text file at `path`, only when every check holds.
///
/// Before anything touches the disk: the path is absolute, has no `..` and no UNC or device prefix, ends in `.md` or
/// `.txt`, and lies lexically inside one of the roots. Then it is a regular file and no symlink, and canonicalizes
/// (resolving every link and junction on the way) strictly inside one of the canonicalized roots, still with a text
/// extension; the file is at most [`MAX_OUTPUT_FILE_BYTES`] and UTF-8.
///
/// # Errors
///
/// [`Refusal::Missing`] when the file is not found, [`Refusal::Unreadable`] for any other I/O error,
/// [`Refusal::Config`] when the roots are unknown, [`Refusal::NotAllowed`] when a check fails, [`Refusal::TooLarge`] and
/// [`Refusal::NotText`] for its content.
pub fn read_inside(path: &str, roots: &NotesRoots) -> Result<String, Refusal> {
    const OUTSIDE: &str = "the file is outside the notes folders (`[hooks] brief_writable`)";
    let given = Path::new(path);
    if path.starts_with("//") || path.starts_with("\\\\") || has_remote_prefix(given) {
        return Err(Refusal::NotAllowed("a UNC or device path is not served"));
    }
    if !given.is_absolute() {
        return Err(Refusal::NotAllowed("the stored path is not absolute"));
    }
    if given
        .components()
        .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(Refusal::NotAllowed("a path with `..` is not served"));
    }
    if !has_text_extension(given) {
        return Err(Refusal::NotAllowed("only .md and .txt files are served"));
    }
    let (lexical, canonical_roots) = match roots {
        NotesRoots::Known { lexical, canonical } => (lexical, canonical),
        NotesRoots::Unknown(error) => return Err(Refusal::Config(error.clone())),
    };
    if !within_roots(lexical, path) {
        return Err(Refusal::NotAllowed(OUTSIDE));
    }
    let link = std::fs::symlink_metadata(given).map_err(|error| io_refusal(&error))?;
    if link.file_type().is_symlink() {
        return Err(Refusal::NotAllowed("a symlink is not served"));
    }
    if !link.is_file() {
        return Err(Refusal::NotAllowed("not a regular file"));
    }
    let canonical = std::fs::canonicalize(given).map_err(|error| io_refusal(&error))?;
    if !canonical_roots
        .iter()
        .any(|root| canonical != *root && canonical.starts_with(root))
    {
        return Err(Refusal::NotAllowed(OUTSIDE));
    }
    if !has_text_extension(&canonical) {
        return Err(Refusal::NotAllowed("only .md and .txt files are served"));
    }
    let file = std::fs::File::open(&canonical).map_err(|error| io_refusal(&error))?;
    let limit = usize::try_from(MAX_OUTPUT_FILE_BYTES).unwrap_or(usize::MAX);
    let mut bytes = Vec::new();
    file.take(MAX_OUTPUT_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| io_refusal(&error))?;
    if bytes.len() > limit {
        return Err(Refusal::TooLarge);
    }
    String::from_utf8(bytes).map_err(|_| Refusal::NotText)
}

#[must_use]
fn io_refusal(error: &std::io::Error) -> Refusal {
    if error.kind() == std::io::ErrorKind::NotFound {
        Refusal::Missing
    } else {
        Refusal::Unreadable(error.to_string())
    }
}

#[must_use]
fn has_remote_prefix(path: &Path) -> bool {
    matches!(
        path.components().next(),
        Some(Component::Prefix(prefix)) if !matches!(prefix.kind(), Prefix::Disk(_))
    )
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
#[expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "tests fail loudly on a bad fixture"
)]
mod tests {
    use super::*;
    use headwork_core::backlog::{BacklogDraft, BacklogOwner, BacklogStatus};

    struct World {
        store: Store,
        notes: PathBuf,
        outside: PathBuf,
        roots: NotesRoots,
        item: i64,
        other: i64,
        /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
        _dir: tempfile::TempDir,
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
        let dir = crate::test_tmp::tempdir();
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
            read_inside(&inside.to_string_lossy(), &NotesRoots::new(&[])),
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
        let broken = NotesRoots::Unknown("config.toml: bad".to_owned());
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
            assert!(
                matches!(io_refusal(&Error::from(kind)), Refusal::Unreadable(_)),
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

    /// Makes a symlink at `at` to `target`; `false` only on Windows when the account lacks the symlink privilege
    /// (error 1314), which the caller treats as a skip. Any other failure fails the test.
    fn link(target: &Path, at: &Path) -> bool {
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(target, at);
        #[cfg(windows)]
        let made = if target.is_dir() {
            std::os::windows::fs::symlink_dir(target, at)
        } else {
            std::os::windows::fs::symlink_file(target, at)
        };
        match made {
            Ok(()) => true,
            Err(error) if cfg!(windows) && error.raw_os_error() == Some(1314) => false,
            Err(error) => panic!("making a symlink at {}: {error}", at.display()),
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
        if !link(&secret, &to_secret) {
            return;
        }
        assert!(
            link(&inner, &to_inner),
            "a second link where the first was made"
        );
        assert!(
            link(&w.outside, &folder),
            "a folder link where a file link was made"
        );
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

    #[test]
    fn a_folder_named_like_a_note_is_refused_as_not_a_regular_file() {
        let mut w = world();
        let folder = w.notes.join("folder.md");
        std::fs::create_dir_all(&folder).unwrap();
        let output = add(&mut w.store, w.item, OutputKind::Report, "", Some(&folder));
        assert_eq!(
            view(&w.store, &w.roots, w.item, output),
            Err(Refusal::NotAllowed("not a regular file"))
        );
    }

    #[test]
    fn a_config_that_did_not_load_leaves_the_disk_state_unknown() {
        let mut w = world();
        let path = file(&w.notes, "stored.md", "as stored");
        let output = add(
            &mut w.store,
            w.item,
            OutputKind::Report,
            "as stored",
            Some(&path),
        );
        let broken = NotesRoots::Unknown("config.toml: bad".to_owned());
        assert_eq!(
            view(&w.store, &broken, w.item, output).map(|shown| shown.disk),
            Ok(DiskState::Unknown)
        );
    }

    /// Holds `path` open with no sharing, so no other open can read it while the returned handle lives.
    #[cfg(windows)]
    fn lock(path: &Path) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt as _;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(path)
            .unwrap()
    }

    /// Takes every permission off `path`, so an account other than root cannot read it.
    #[cfg(unix)]
    fn lock(path: &Path) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
    }

    #[test]
    fn a_locked_file_is_unreadable_both_as_fallback_and_when_compared() {
        let mut w = world();
        let fallback = file(&w.notes, "fallback.md", "text");
        let compared = file(&w.notes, "compared.md", "text");
        let from_disk = add(
            &mut w.store,
            w.item,
            OutputKind::Report,
            "",
            Some(&fallback),
        );
        let with_body = add(
            &mut w.store,
            w.item,
            OutputKind::Report,
            "text",
            Some(&compared),
        );
        let _held = (lock(&fallback), lock(&compared));
        if std::fs::read(&fallback).is_ok() {
            return;
        }
        assert!(
            matches!(
                view(&w.store, &w.roots, w.item, from_disk),
                Err(Refusal::Unreadable(_))
            ),
            "the fallback"
        );
        assert_eq!(
            view(&w.store, &w.roots, w.item, with_body).map(|shown| shown.disk),
            Ok(DiskState::Unreadable),
            "the comparison"
        );
    }
}
