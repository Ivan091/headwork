CREATE TABLE sessions_new (
    id TEXT PRIMARY KEY,
    task_id INTEGER REFERENCES tasks(id),
    role TEXT NOT NULL CHECK (role IN ('orchestrator', 'worker', 'console')),
    rc_name TEXT NOT NULL,
    runtime TEXT NOT NULL CHECK (runtime IN ('pane', 'bg')),
    host TEXT NOT NULL,
    host_workspace TEXT,
    host_surface TEXT,
    launcher_pid INTEGER,
    claude_pid INTEGER,
    state TEXT NOT NULL CHECK (state IN ('starting', 'live', 'ended', 'gone')),
    rules_seen INTEGER NOT NULL DEFAULT 0,
    tool_in_flight TEXT,
    last_event_at TEXT,
    started_at TEXT NOT NULL,
    ended_at TEXT,
    exit_code INTEGER,
    host_pane TEXT,
    host_place TEXT CHECK (host_place IN ('pane', 'tab')),
    dir TEXT,
    permission_mode TEXT,
    launcher_image TEXT,
    launcher_started INTEGER,
    claude_image TEXT,
    claude_started INTEGER,
    pids_at INTEGER,
    waiting_since TEXT,
    idle_since TEXT
);

INSERT INTO sessions_new (
    id, task_id, role, rc_name, runtime, host, host_workspace, host_surface, launcher_pid, claude_pid, state,
    rules_seen, tool_in_flight, last_event_at, started_at, ended_at, exit_code, host_pane, host_place, dir,
    permission_mode, launcher_image, launcher_started, claude_image, claude_started, pids_at, waiting_since, idle_since
)
SELECT
    id, task_id, role, rc_name, runtime, host, host_workspace, host_surface, launcher_pid, claude_pid, state,
    rules_seen, tool_in_flight, last_event_at, started_at, ended_at, exit_code, host_pane, host_place, dir,
    permission_mode, launcher_image, launcher_started, claude_image, claude_started, pids_at, waiting_since, idle_since
FROM sessions;

DROP TABLE sessions;

ALTER TABLE sessions_new RENAME TO sessions;

CREATE TABLE usage_new (
    message_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    agent_id TEXT,
    agent_type TEXT,
    task_id INTEGER REFERENCES tasks(id),
    role TEXT NOT NULL CHECK (role IN ('orchestrator', 'lead', 'part', 'worker', 'helper', 'unmanaged', 'console')),
    dir TEXT NOT NULL,
    at TEXT NOT NULL,
    model TEXT NOT NULL,
    effort TEXT,
    speed TEXT,
    service_tier TEXT,
    input INTEGER NOT NULL,
    cache_write_5m INTEGER NOT NULL,
    cache_write_1h INTEGER NOT NULL,
    cache_read INTEGER NOT NULL,
    output INTEGER NOT NULL,
    thinking INTEGER NOT NULL,
    web_searches INTEGER NOT NULL,
    web_fetches INTEGER NOT NULL
);

INSERT INTO usage_new SELECT
    message_id, session_id, agent_id, agent_type, task_id, role, dir, at, model, effort, speed, service_tier, input,
    cache_write_5m, cache_write_1h, cache_read, output, thinking, web_searches, web_fetches
FROM usage;

DROP TABLE usage;

ALTER TABLE usage_new RENAME TO usage;

CREATE INDEX usage_task ON usage(task_id, at);
CREATE INDEX usage_at ON usage(at);
CREATE INDEX usage_session ON usage(session_id);

CREATE TABLE usage_daily_new (
    day TEXT NOT NULL,
    session_id TEXT NOT NULL,
    agent_type TEXT NOT NULL DEFAULT '',
    task_id INTEGER REFERENCES tasks(id),
    role TEXT NOT NULL CHECK (role IN ('orchestrator', 'lead', 'part', 'worker', 'helper', 'unmanaged', 'console')),
    dir TEXT NOT NULL,
    model TEXT NOT NULL,
    effort TEXT NOT NULL DEFAULT '',
    responses INTEGER NOT NULL,
    input INTEGER NOT NULL,
    cache_write_5m INTEGER NOT NULL,
    cache_write_1h INTEGER NOT NULL,
    cache_read INTEGER NOT NULL,
    output INTEGER NOT NULL,
    thinking INTEGER NOT NULL,
    web_searches INTEGER NOT NULL,
    web_fetches INTEGER NOT NULL,
    PRIMARY KEY (day, session_id, agent_type, model, effort)
);

INSERT INTO usage_daily_new SELECT
    day, session_id, agent_type, task_id, role, dir, model, effort, responses, input, cache_write_5m, cache_write_1h,
    cache_read, output, thinking, web_searches, web_fetches
FROM usage_daily;

DROP TABLE usage_daily;

ALTER TABLE usage_daily_new RENAME TO usage_daily;
