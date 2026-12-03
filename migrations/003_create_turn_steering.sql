ALTER TABLE turns ADD COLUMN steerable INTEGER NOT NULL DEFAULT 0;

CREATE TABLE turn_steering (
    request_id TEXT PRIMARY KEY NOT NULL,
    turn_id TEXT NOT NULL REFERENCES turns(turn_id) ON DELETE CASCADE,
    prompt TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending', 'sending', 'accepted', 'rejected', 'ended')),
    error TEXT
);

CREATE UNIQUE INDEX turn_steering_in_flight ON turn_steering(turn_id)
WHERE status IN ('pending', 'sending');

CREATE INDEX turn_steering_by_turn ON turn_steering(turn_id);
