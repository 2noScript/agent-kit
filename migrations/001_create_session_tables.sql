CREATE TABLE sessions (
    session_id TEXT PRIMARY KEY NOT NULL,
    next_sequence INTEGER NOT NULL DEFAULT 1 CHECK (next_sequence >= 1),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE provider_sessions (
    session_id TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
    provider_id TEXT NOT NULL,
    provider_session_id TEXT NOT NULL,
    profile_key TEXT NOT NULL,
    last_completed_sequence INTEGER NOT NULL CHECK (last_completed_sequence >= 1),
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (session_id, provider_id)
);

CREATE TABLE turns (
    session_id TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
    sequence INTEGER NOT NULL CHECK (sequence >= 1),
    turn_id TEXT NOT NULL UNIQUE,
    provider_id TEXT NOT NULL,
    model_id TEXT,
    effort TEXT,
    prompt TEXT NOT NULL,
    answer TEXT,
    status TEXT NOT NULL CHECK (status IN ('running', 'completed', 'failed', 'cancelled', 'interrupted')),
    error_code TEXT,
    error_message TEXT,
    started_at_ms INTEGER NOT NULL,
    finished_at_ms INTEGER,
    PRIMARY KEY (session_id, sequence)
);
