CREATE TABLE session_mcp_approvals (
    session_id TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
    profile_key TEXT NOT NULL,
    server_name TEXT NOT NULL,
    PRIMARY KEY (session_id, profile_key, server_name)
);
