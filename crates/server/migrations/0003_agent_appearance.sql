-- Agent chat roster additions: pinned agents and generated cartoon icon sliders.

ALTER TABLE agent ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
ALTER TABLE agent ADD COLUMN icon_json TEXT;

UPDATE agent SET pinned = 1 WHERE is_main = 1;
