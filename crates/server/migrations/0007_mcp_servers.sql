-- Owner-configured MCP servers and their discovered tools.

CREATE TABLE mcp_server (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    url TEXT NOT NULL,
    credential_ciphertext TEXT,
    status TEXT NOT NULL DEFAULT 'unknown',
    last_error TEXT,
    tools_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
