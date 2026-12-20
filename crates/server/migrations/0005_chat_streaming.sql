-- Conversation reset marker and live model output for chat streaming.

CREATE TABLE conversation_reset (
    agent_id TEXT PRIMARY KEY NOT NULL,
    cleared_at TEXT NOT NULL,
    cleared_task_rowid INTEGER NOT NULL DEFAULT 0
);

ALTER TABLE task ADD COLUMN live_content TEXT NOT NULL DEFAULT '';
ALTER TABLE task ADD COLUMN live_thinking TEXT NOT NULL DEFAULT '';
ALTER TABLE task ADD COLUMN thinking TEXT;
