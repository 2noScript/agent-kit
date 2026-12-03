CREATE TABLE turn_input (
    request_id TEXT PRIMARY KEY NOT NULL,
    turn_id TEXT NOT NULL REFERENCES turns(turn_id) ON DELETE CASCADE,
    questions TEXT NOT NULL,
    expires_at_ms INTEGER NOT NULL,
    answers TEXT
);

CREATE INDEX turn_input_by_turn ON turn_input(turn_id);

CREATE TRIGGER close_turn_input AFTER UPDATE OF status ON turns
WHEN NEW.status <> 'running'
BEGIN
    DELETE FROM turn_input WHERE turn_id = NEW.turn_id;
END;
