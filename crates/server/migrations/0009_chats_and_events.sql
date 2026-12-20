-- Per-agent chats with editable names, chat events (browser opens), and task chat links.

CREATE TABLE chat (
    id TEXT PRIMARY KEY NOT NULL,
    agent_id TEXT NOT NULL,
    title TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX idx_chat_agent ON chat (agent_id, created_at);

ALTER TABLE task ADD COLUMN chat_id TEXT;

CREATE INDEX idx_task_chat ON task (chat_id);

CREATE TABLE chat_event (
    id TEXT PRIMARY KEY NOT NULL,
    agent_id TEXT NOT NULL,
    chat_id TEXT,
    task_id TEXT,
    kind TEXT NOT NULL,
    content TEXT NOT NULL,
    data_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL
);

CREATE INDEX idx_chat_event_chat ON chat_event (chat_id, created_at);
