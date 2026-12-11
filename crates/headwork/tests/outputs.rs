//! Storing outputs and exporting their bodies to files: hand-edit backups, current files and paths outside the writable folders.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::Path;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::output_view;
use headwork::ops::outputs::{self, Exported, MAX_OUTPUT_FILE_BYTES, OutputRequest};
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogStatus, OutputKind, OutputRefusal, parse,
};
use headwork_core::{Actor, Config};
use headwork_store::{ItemShape, Store, StoreError};

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    dir: tempfile::TempDir,
}

fn forward(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn world() -> World {
    let dir = common::tempdir();
    let notes = forward(&dir.path().join("notes"));
    let text = format!(
        "[machine]\nhost = \"wmux\"\n\n[hooks]\nbrief_writable = [\"{notes}\"]\n\n[project.demo]\nmain = \"{}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n",
        forward(&dir.path().join("demo"))
    );
    let config = Config::parse_tuned(&text, "test").unwrap();
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    World {
        dir,
        home,
        config,
        store,
        host: FakeHost::new(),
    }
}

fn item(w: &mut World) -> i64 {
    let mut draft: BacklogDraft = parse("## demo\n\n- [ ] Item\n").items.remove(0);
    draft.status = BacklogStatus::Backlog;
    w.store
        .add_backlog_item_shaped(
            &draft,
            Actor::User,
            BacklogActor::User,
            None,
            &ItemShape::default(),
        )
        .unwrap()
        .id
}

fn add(
    w: &mut World,
    item_id: i64,
    kind: OutputKind,
    body: Option<&str>,
    path: &str,
) -> anyhow::Result<outputs::Added> {
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::User,
    };
    outputs::add(
        &mut w.store,
        &env,
        &OutputRequest {
            item_id,
            task_id: None,
            kind,
            title: "Report",
            body,
            path: Some(path),
            url: None,
            meta: None,
            created_by: "user",
            replaces: headwork_store::Replaces::ByKind,
        },
    )
}

#[test]
fn a_hand_edited_export_is_backed_up_before_the_next_version_overwrites_it() {
    let mut w = world();
    let id = item(&mut w);
    let path = forward(&w.dir.path().join("notes/report.md"));
    let first = add(&mut w, id, OutputKind::Report, Some("first\n"), &path).unwrap();
    assert_eq!(
        first.exported,
        Some(Exported::Written {
            path: path.clone(),
            backup: None
        }),
        "the first export writes without a backup"
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "first\n",
        "the file holds the body"
    );
    std::fs::write(&path, "hand edit\n").unwrap();
    let second = add(&mut w, id, OutputKind::Report, Some("second\n"), &path).unwrap();
    let Some(Exported::Written {
        backup: Some(backup),
        ..
    }) = second.exported
    else {
        panic!("expected a backup: {:?}", second.exported);
    };
    assert_eq!(
        std::fs::read_to_string(&backup).unwrap(),
        "hand edit\n",
        "the backup keeps the hand edit"
    );
    assert!(backup.contains("output-backups"), "{backup}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "second\n",
        "the file holds the new body"
    );
    let third = add(&mut w, id, OutputKind::Report, Some("second\n"), &path).unwrap();
    assert_eq!(
        third.exported,
        Some(Exported::Current { path }),
        "the same body again writes nothing"
    );
}

#[test]
fn a_path_outside_brief_writable_is_stored_but_not_exported() {
    let mut w = world();
    let id = item(&mut w);
    let path = forward(&w.dir.path().join("elsewhere/report.md"));
    let added = add(&mut w, id, OutputKind::Report, Some("text\n"), &path).unwrap();
    assert_eq!(added.exported, None, "nothing is exported");
    assert!(!Path::new(&path).exists(), "no file is written");
    assert_eq!(
        added.output.path.as_deref(),
        Some(path.as_str()),
        "the path is kept on the row"
    );
    assert_eq!(
        w.store.item_outputs(id).unwrap().current.len(),
        1,
        "the row is stored"
    );
}

#[test]
fn a_path_only_text_output_reads_the_file_only_under_brief_writable() {
    let mut w = world();
    let id = item(&mut w);
    let outside = forward(&w.dir.path().join("elsewhere.md"));
    std::fs::write(&outside, "text\n").unwrap();
    let refused = add(&mut w, id, OutputKind::Report, None, &outside).unwrap_err();
    assert!(refused.to_string().contains("brief_writable"), "{refused}");
    assert!(
        w.store.item_outputs(id).unwrap().current.is_empty(),
        "nothing was stored"
    );
    let inside = forward(&w.dir.path().join("notes/in.md"));
    std::fs::create_dir_all(w.dir.path().join("notes")).unwrap();
    std::fs::write(&inside, "inside\n").unwrap();
    let added = add(&mut w, id, OutputKind::Report, None, &inside).unwrap();
    assert_eq!(added.output.body, "inside\n", "the body is the file text");
    assert_eq!(added.exported, None, "the file already is the body");
    assert!(
        w.store.output_export_hash(&inside).unwrap().is_some(),
        "the file counts as written by headwork"
    );
    let link = add(&mut w, id, OutputKind::Link, None, &outside).unwrap();
    assert!(link.output.body.is_empty(), "a pointing kind keeps no body");
}

#[test]
fn an_unedited_export_is_overwritten_by_the_next_version_without_a_backup() {
    let mut w = world();
    let id = item(&mut w);
    let path = forward(&w.dir.path().join("notes/report.md"));
    add(
        &mut w,
        id,
        OutputKind::Report,
        Some(
            "v1
",
        ),
        &path,
    )
    .unwrap();
    let second = add(
        &mut w,
        id,
        OutputKind::Report,
        Some(
            "v2
",
        ),
        &path,
    )
    .unwrap();
    assert_eq!(
        second.exported,
        Some(Exported::Written {
            path: path.clone(),
            backup: None
        }),
        "an unedited file is overwritten with no backup"
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "v2
",
        "the file holds v2"
    );
    assert!(second.export_error.is_none(), "no export error");
}

#[test]
fn an_oversize_file_is_refused_as_a_path_only_body() {
    let mut w = world();
    let id = item(&mut w);
    std::fs::create_dir_all(w.dir.path().join("notes")).unwrap();
    let path = forward(&w.dir.path().join("notes/big.md"));
    let size = usize::try_from(MAX_OUTPUT_FILE_BYTES).unwrap() + 1;
    std::fs::write(&path, "x".repeat(size)).unwrap();
    let refused = add(&mut w, id, OutputKind::Report, None, &path).unwrap_err();
    assert!(refused.to_string().contains("at most"), "{refused}");
    assert!(
        w.store.item_outputs(id).unwrap().current.is_empty(),
        "nothing was stored"
    );
}

#[test]
fn the_brief_writable_root_itself_is_not_exportable() {
    let mut w = world();
    let id = item(&mut w);
    let root = forward(&w.dir.path().join("notes"));
    std::fs::create_dir_all(&root).unwrap();
    let added = add(
        &mut w,
        id,
        OutputKind::Report,
        Some(
            "text
",
        ),
        &root,
    )
    .unwrap();
    assert_eq!(added.exported, None, "the root is not exported to");
    assert!(added.export_error.is_none(), "and that is no error");
    assert_eq!(
        added.output.body,
        "text
",
        "the body is stored"
    );
    assert!(Path::new(&root).is_dir(), "the root is still a folder");
}

#[test]
fn a_blank_body_is_refused_without_a_usable_path_and_stored_unexported_with_one() {
    let mut w = world();
    let id = item(&mut w);
    let refused = add(
        &mut w,
        id,
        OutputKind::Report,
        Some(
            "  
",
        ),
        "  ",
    )
    .unwrap_err();
    let store_error = refused.downcast_ref::<StoreError>();
    assert!(
        matches!(
            store_error,
            Some(StoreError::OutputRefused(OutputRefusal::Empty))
        ),
        "{refused:?}"
    );
    let path = forward(&w.dir.path().join("notes/blank.md"));
    let kept = add(
        &mut w,
        id,
        OutputKind::Report,
        Some(
            "  
",
        ),
        &path,
    )
    .unwrap();
    assert_eq!(kept.exported, None, "a blank body is never exported");
    assert!(!Path::new(&path).exists(), "no file is written");
}

#[test]
fn a_path_only_output_with_a_missing_file_is_an_error() {
    let mut w = world();
    let id = item(&mut w);
    let path = forward(&w.dir.path().join("notes/missing.md"));
    let error = add(&mut w, id, OutputKind::Report, None, &path).unwrap_err();
    assert!(error.to_string().contains("reading"), "{error}");
    assert!(
        w.store.item_outputs(id).unwrap().current.is_empty(),
        "nothing was stored"
    );
}

#[test]
fn slash_and_backslash_spellings_of_one_path_supersede_each_other() {
    let mut w = world();
    let id = item(&mut w);
    let slashed = forward(&w.dir.path().join("notes/r.md"));
    let native = slashed.replace('/', "\\");
    let first = add(
        &mut w,
        id,
        OutputKind::Report,
        Some(
            "one
",
        ),
        &slashed,
    )
    .unwrap();
    let second = add(
        &mut w,
        id,
        OutputKind::Report,
        Some(
            "two
",
        ),
        &format!("  {native}  "),
    )
    .unwrap();
    assert_eq!(
        second.output.path.as_deref(),
        Some(slashed.as_str()),
        "the stored path is normalised"
    );
    let outputs = w.store.item_outputs(id).unwrap();
    assert_eq!(outputs.current.len(), 1, "one current row");
    assert_eq!(outputs.current[0].id, second.output.id, "the newer one");
    assert_eq!(
        outputs.history[0].id, first.output.id,
        "the older one is history"
    );
    assert_eq!(
        std::fs::read_to_string(&slashed).unwrap(),
        "two
",
        "the file holds the newer body"
    );
}

#[test]
fn a_failing_export_keeps_the_row_and_reports_the_error() {
    let mut w = world();
    let id = item(&mut w);
    let dir = w.dir.path().join("notes/a-folder.md");
    std::fs::create_dir_all(&dir).unwrap();
    let path = forward(&dir);
    let added = add(
        &mut w,
        id,
        OutputKind::Report,
        Some(
            "text
",
        ),
        &path,
    )
    .unwrap();
    assert!(added.exported.is_none(), "nothing was exported");
    assert!(
        added.export_error.is_some(),
        "the failure is reported: {added:?}"
    );
    let outputs = w.store.item_outputs(id).unwrap();
    assert_eq!(outputs.current.len(), 1, "the row is stored");
    assert_eq!(
        outputs.current[0].body,
        "text
",
        "with its body"
    );
}

#[test]
fn a_preview_records_its_size_hash_and_media_type_and_is_marked_missing_when_the_file_goes() {
    let mut w = world();
    let id = item(&mut w);
    let shot = w.dir.path().join("shots/shot.png");
    std::fs::create_dir_all(shot.parent().unwrap()).unwrap();
    std::fs::write(&shot, b"not really a png").unwrap();
    let path = forward(&shot);
    let added = add(&mut w, id, OutputKind::Preview, None, &path).unwrap();
    let meta = &added.output.meta;
    assert_eq!(meta["size"], 16, "{meta}");
    assert_eq!(meta["media_type"], "image/png", "{meta}");
    let expected = outputs::file_facts(&path).unwrap().sha256;
    assert_eq!(meta["sha256"], expected.as_str(), "{meta}");
    assert_eq!(expected.len(), 64);
    assert!(added.exported.is_none(), "a preview is only pointed at");
    let mut found = w.store.item_outputs(id).unwrap();
    outputs::mark_missing(&mut found);
    assert_eq!(found.current[0].missing, Some(false));
    std::fs::remove_file(&shot).unwrap();
    outputs::mark_missing(&mut found);
    assert_eq!(found.current[0].missing, Some(true), "the file is gone");
    let shown =
        headwork::ops::ticket::render_outputs(&found, headwork::ops::ticket::Viewer { port: 8740 });
    assert!(shown.contains("[missing]"), "{shown}");
}

#[test]
fn a_preview_or_render_of_a_file_that_does_not_exist_is_refused() {
    let mut w = world();
    let id = item(&mut w);
    let path = forward(&w.dir.path().join("nope.mp4"));
    for kind in [OutputKind::Preview, OutputKind::Render] {
        let error = add(&mut w, id, kind, None, &path).unwrap_err();
        assert!(format!("{error:#}").contains("nope.mp4"), "{error:#}");
    }
    assert_eq!(
        w.store.item_outputs(id).unwrap().current.len(),
        0,
        "nothing is stored"
    );
}

#[test]
fn a_note_output_is_never_marked_missing() {
    let mut w = world();
    let id = item(&mut w);
    let path = forward(&w.dir.path().join("notes/note.md"));
    add(
        &mut w,
        id,
        OutputKind::Note,
        Some(
            "text
",
        ),
        &path,
    )
    .unwrap();
    let mut found = w.store.item_outputs(id).unwrap();
    outputs::mark_missing(&mut found);
    assert_eq!(found.current[0].missing, None);
}

#[test]
fn the_backfill_links_notes_paths_named_in_an_item_text_and_stores_only_with_apply() {
    let mut w = world();
    let id = item(&mut w);
    let path = forward(&w.dir.path().join("notes/old-plan.md"));
    std::fs::create_dir_all(w.dir.path().join("notes")).unwrap();
    std::fs::write(
        &path,
        "# Old plan
",
    )
    .unwrap();
    w.store
        .edit_backlog_item(
            id,
            &headwork_store::BacklogEdit {
                text: Some(format!("Item, see {path}.")),
                ..Default::default()
            },
            Actor::User,
        )
        .unwrap();
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::User,
    };
    let dry = outputs::backfill(&mut w.store, &env, false).unwrap();
    assert_eq!(dry.candidates.len(), 1, "{dry:?}");
    assert_eq!(dry.candidates[0].outcome, "would-store");
    assert_eq!(dry.candidates[0].kind, "plan", "a plan by its name");
    assert!(
        w.store.item_outputs(id).unwrap().current.is_empty(),
        "dry run stores nothing"
    );
    let applied = outputs::backfill(&mut w.store, &env, true).unwrap();
    assert_eq!(applied.candidates[0].outcome, "stored");
    assert_eq!(w.store.item_outputs(id).unwrap().current.len(), 1);
    let again = outputs::backfill(&mut w.store, &env, true).unwrap();
    assert_eq!(again.candidates[0].outcome, "already-stored", "idempotent");
}

fn reread(w: &mut World, item_id: i64, output: i64) -> anyhow::Result<output_view::Reread> {
    let notes = w.dir.path().join("notes");
    let roots = output_view::NotesRoots::new(&[notes]);
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::User,
    };
    output_view::reread(&mut w.store, &env, &roots, item_id, output)
}

#[test]
fn a_reread_stores_a_changed_file_as_the_newer_output_and_leaves_an_unchanged_one() {
    let mut w = world();
    let item_id = item(&mut w);
    let notes = w.dir.path().join("notes");
    std::fs::create_dir_all(&notes).unwrap();
    let file = notes.join("report.md");
    let path = forward(&file);
    let first = add(&mut w, item_id, OutputKind::Report, Some("# One\n"), &path)
        .unwrap()
        .output
        .id;
    let same = reread(&mut w, item_id, first).unwrap();
    assert_eq!(
        (same.output, same.changed),
        (first, false),
        "the file holds the body"
    );
    std::fs::write(&file, "# Two\n").unwrap();
    let again = reread(&mut w, item_id, first).unwrap();
    assert!(again.changed, "the file changed");
    assert_ne!(again.output, first, "a new row");
    let stored = w.store.output(again.output).unwrap();
    assert_eq!(stored.body, "# Two\n");
    assert_eq!(stored.title, "Report");
    assert_eq!(
        w.store.output(first).unwrap().superseded_by,
        Some(again.output)
    );
    let stale = reread(&mut w, item_id, first).unwrap_err();
    assert!(format!("{stale:#}").contains("replaced"), "{stale:#}");
}

#[test]
fn a_reread_refuses_another_item_a_file_kind_no_path_and_a_file_outside_the_notes_folders() {
    let mut w = world();
    let item_id = item(&mut w);
    let other = item(&mut w);
    let notes = w.dir.path().join("notes");
    std::fs::create_dir_all(&notes).unwrap();
    let path = forward(&notes.join("a.md"));
    std::fs::write(notes.join("a.md"), "a").unwrap();
    let report = add(&mut w, item_id, OutputKind::Report, Some("a"), &path)
        .unwrap()
        .output
        .id;
    assert!(
        reread(&mut w, other, report).is_err(),
        "another item's output"
    );
    assert!(reread(&mut w, item_id, 9999).is_err(), "no such output");
    let plain = w
        .store
        .add_output(
            &headwork_store::NewOutput {
                item_id,
                task_id: None,
                kind: OutputKind::Note,
                title: "Pathless",
                body: "text",
                url: None,
                path: None,
                meta: None,
                created_by: "user",
            },
            Actor::User,
        )
        .unwrap()
        .id;
    assert!(reread(&mut w, item_id, plain).is_err(), "no path");
    let outside = w.dir.path().join("elsewhere.md");
    std::fs::write(&outside, "x").unwrap();
    let away = w
        .store
        .add_output(
            &headwork_store::NewOutput {
                item_id,
                task_id: None,
                kind: OutputKind::Report,
                title: "Away",
                body: "x",
                url: None,
                path: Some(&forward(&outside)),
                meta: None,
                created_by: "user",
            },
            Actor::User,
        )
        .unwrap()
        .id;
    let refused = reread(&mut w, item_id, away).unwrap_err();
    assert!(
        format!("{refused:#}").contains("outside the notes folders"),
        "{refused:#}"
    );
}

fn link_dir(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_dir(target, link).is_ok()
    }
}

fn link_file(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target, link).is_ok()
    }
}

#[test]
fn a_symlinked_output_file_is_not_exportable_and_not_read() {
    let mut w = world();
    let id = item(&mut w);
    let notes = w.dir.path().join("notes");
    std::fs::create_dir_all(&notes).unwrap();
    let target = w.dir.path().join("secret.md");
    std::fs::write(
        &target, "secret
",
    )
    .unwrap();
    let link = notes.join("link.md");
    if !link_file(&target, &link) {
        return;
    }
    let path = forward(&link);
    let refused = add(&mut w, id, OutputKind::Report, None, &path).unwrap_err();
    assert!(refused.to_string().contains("brief_writable"), "{refused}");
    assert!(
        w.store.item_outputs(id).unwrap().current.is_empty(),
        "nothing was stored"
    );
    let stored = add(
        &mut w,
        id,
        OutputKind::Report,
        Some(
            "text
",
        ),
        &path,
    )
    .unwrap();
    assert_eq!(stored.exported, None, "a symlink is not written through");
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "secret
",
        "the target is untouched"
    );
}

#[test]
fn a_file_under_a_symlinked_folder_is_not_exportable_and_not_read() {
    let mut w = world();
    let id = item(&mut w);
    let notes = w.dir.path().join("notes");
    std::fs::create_dir_all(&notes).unwrap();
    let outside = w.dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(
        outside.join("secret.md"),
        "secret
",
    )
    .unwrap();
    if !link_dir(&outside, &notes.join("linked")) {
        return;
    }
    let path = forward(&notes.join("linked/secret.md"));
    let refused = add(&mut w, id, OutputKind::Report, None, &path).unwrap_err();
    assert!(refused.to_string().contains("brief_writable"), "{refused}");
    let stored = add(
        &mut w,
        id,
        OutputKind::Report,
        Some(
            "text
",
        ),
        &path,
    )
    .unwrap();
    assert_eq!(
        stored.exported, None,
        "nothing is written through the folder link"
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("secret.md")).unwrap(),
        "secret
",
        "the target is untouched"
    );
}
