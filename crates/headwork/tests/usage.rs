//! Usage reading end to end: subagent transcripts and their meta files read into the `agents` table.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::{Path, PathBuf};

use headwork::ops::usage::ingest_file;
use headwork_core::{
    Actor, Config, PermissionMode, ProjectName, Role, Slug, TaskRequest, TaskShape,
};
use headwork_store::{NewSession, NewTask, Store};

fn config() -> Config {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    Config::parse_tuned(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap()
}

/// An on-disk store with a lead task and its session `0a`, so a test can read the `agents` table over a connection of
/// its own.
fn store_with_session(dir: &Path) -> (Store, PathBuf) {
    let config = config();
    let path = dir.join("state.db");
    let mut store = Store::open(&path).unwrap();
    store.sync_projects(&config).unwrap();
    let new = NewTask {
        loop_spec: None,
        request: TaskRequest {
            project: ProjectName::new("me-sim").unwrap(),
            slug: Slug::new("sand").unwrap(),
            kind: "scene".to_owned(),
            model: None,
            effort: None,
            in_main: false,
            keep: false,
            close: headwork_core::CloseMode::Confirm,
            review: None,
            decision: None,
            merge: headwork_core::MergeMode::Ask,
        },
        brief_path: "briefs/sand.md".to_owned(),
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        shape: TaskShape::Lead,
        holds: headwork_core::backlog::TaskHolds::default(),
    };
    let task = store.create_task(&config, &new, Actor::User).unwrap();
    store
        .record_session(
            &NewSession {
                id: "0a".to_owned(),
                task_id: Some(task.id),
                role: Role::Worker,
                rc_name: "me-sim-sand".to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
    (store, path)
}

fn response(id: &str, at: &str) -> String {
    serde_json::json!({
        "type": "assistant",
        "uuid": format!("u{id}"),
        "timestamp": at,
        "message": {
            "id": id,
            "model": "claude-haiku-5-5",
            "usage": { "input_tokens": 1, "output_tokens": 1 }
        }
    })
    .to_string()
}

#[derive(Debug, PartialEq, Eq)]
struct AgentRow {
    session: String,
    description: Option<String>,
    first_at: Option<String>,
    last_at: Option<String>,
    finished: Option<bool>,
}

fn agent_row(path: &Path, agent: &str) -> AgentRow {
    rusqlite::Connection::open(path)
        .unwrap()
        .query_row(
            "SELECT session_id, description, first_at, last_at, finished FROM agents WHERE agent_id = ?1",
            [agent],
            |row| {
                Ok(AgentRow {
                    session: row.get(0)?,
                    description: row.get(1)?,
                    first_at: row.get(2)?,
                    last_at: row.get(3)?,
                    finished: row.get(4)?,
                })
            },
        )
        .unwrap()
}

#[test]
fn a_subagent_transcript_and_its_meta_fill_its_agents_row() {
    let dir = common::tempdir();
    let (mut store, path) = store_with_session(dir.path());
    let subagents = dir.path().join("projects/S--w/0a/subagents");
    std::fs::create_dir_all(&subagents).unwrap();
    let transcript = subagents.join("agent-x1.jsonl");
    std::fs::write(
        &transcript,
        response("m1", "2026-11-22T10:00:00.000Z") + "\n",
    )
    .unwrap();
    std::fs::write(
        subagents.join("agent-x1.meta.json"),
        r#"{"agentType":"Explore","description":"find the hook","model":"haiku","spawnDepth":1}"#,
    )
    .unwrap();
    assert_eq!(
        ingest_file(&mut store, &transcript, false).unwrap(),
        Some((1, 1)),
        "one response read"
    );
    std::fs::write(
        &transcript,
        response("m1", "2026-11-22T10:00:00.000Z")
            + "\n"
            + &response("m2", "2026-11-22T11:00:00.000Z")
            + "\n",
    )
    .unwrap();
    ingest_file(&mut store, &transcript, false).unwrap();

    assert_eq!(
        agent_row(&path, "x1"),
        AgentRow {
            session: "0a".to_owned(),
            description: Some("find the hook".to_owned()),
            first_at: Some("2026-11-22T10:00:00.000Z".to_owned()),
            last_at: Some("2026-11-22T11:00:00.000Z".to_owned()),
            finished: None,
        },
        "its meta, and its first and last response"
    );
}

#[test]
fn a_meta_file_missing_at_the_first_read_is_read_once_it_is_there() {
    let dir = common::tempdir();
    let (mut store, path) = store_with_session(dir.path());
    let subagents = dir.path().join("projects/S--w/0a/subagents");
    std::fs::create_dir_all(&subagents).unwrap();
    let transcript = subagents.join("agent-x2.jsonl");
    std::fs::write(
        &transcript,
        response("m1", "2026-11-22T10:00:00.000Z") + "\n",
    )
    .unwrap();
    ingest_file(&mut store, &transcript, false).unwrap();
    let described = || {
        let row = agent_row(&path, "x2");
        (row.description, row.finished)
    };
    assert_eq!(described(), (None, None), "no meta yet");
    std::fs::write(
        subagents.join("agent-x2.meta.json"),
        r#"{"description":"late","finished":true}"#,
    )
    .unwrap();
    assert_eq!(
        ingest_file(&mut store, &transcript, false).unwrap(),
        None,
        "the transcript did not change"
    );
    assert_eq!(
        described(),
        (Some("late".to_owned()), Some(true)),
        "the meta is read anyway"
    );
    std::fs::write(
        subagents.join("agent-x2.meta.json"),
        r#"{"description":"changed","finished":false}"#,
    )
    .unwrap();
    ingest_file(&mut store, &transcript, false).unwrap();
    assert_eq!(
        described(),
        (Some("late".to_owned()), Some(true)),
        "a finished agent's meta is not read again"
    );
}
