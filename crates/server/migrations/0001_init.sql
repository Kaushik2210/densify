-- Uploads in progress (tus). Their bytes live in DATA_DIR/uploads/<id>.
CREATE TABLE uploads (
    id         TEXT PRIMARY KEY NOT NULL,
    length     INTEGER NOT NULL,
    received   INTEGER NOT NULL DEFAULT 0,
    -- The file's name without its extension, cleaned, to name the download.
    name       TEXT,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);

-- Compression jobs. Their files live in DATA_DIR/jobs/<id>/.
CREATE TABLE jobs (
    id           TEXT PRIMARY KEY NOT NULL,
    -- queued, running, done, no_gain, skipped, failed or cancelled
    status       TEXT NOT NULL,
    mode         TEXT NOT NULL,
    vmaf_target  REAL NOT NULL,
    min_gain     REAL NOT NULL,
    name         TEXT,
    input_size   INTEGER NOT NULL,
    duration     REAL NOT NULL,
    output_size  INTEGER,
    output_ext   TEXT,
    -- JSON: densify_core::Verification
    verification TEXT,
    -- JSON array of strings
    notes        TEXT NOT NULL DEFAULT '[]',
    message      TEXT,
    created_at   INTEGER NOT NULL,
    started_at   INTEGER,
    finished_at  INTEGER,
    -- Set when the job finishes; the sweeper deletes it after this.
    expires_at   INTEGER
);

CREATE INDEX jobs_by_status ON jobs (status, created_at);
