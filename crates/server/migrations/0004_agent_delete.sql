-- Soft delete for agents so chat/task history stays intact after removal.

ALTER TABLE agent ADD COLUMN deleted_at TEXT;
