CREATE TABLE IF NOT EXISTS tick_passes (
    id INTEGER PRIMARY KEY,
    at TEXT NOT NULL,
    spawns INTEGER NOT NULL,
    ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS tick_passes_at ON tick_passes (at);
