CREATE TABLE clients (
    client_id TEXT PRIMARY KEY NOT NULL,
    registered_at_ms INTEGER NOT NULL
);

INSERT INTO clients (client_id, registered_at_ms)
VALUES ('agkit', unixepoch() * 1000);

ALTER TABLE sessions ADD COLUMN client_id TEXT REFERENCES clients(client_id);
UPDATE sessions SET client_id = 'agkit';
CREATE INDEX sessions_by_client ON sessions (client_id, created_at_ms DESC, session_id DESC);
