-- Agent OS domain schema: Phases 1-8.
-- One owner, durable state, deterministic policy records, and scoped data.

CREATE TABLE owner (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    password_hash TEXT NOT NULL,
    created_at TEXT NOT NULL,
    failed_attempts INTEGER NOT NULL DEFAULT 0,
    locked_until TEXT
);

CREATE TABLE auth_session (
    id TEXT PRIMARY KEY NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    csrf_token TEXT NOT NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    last_seen_at TEXT,
    revoked_at TEXT,
    user_agent TEXT
);

CREATE TABLE owner_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    settings_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

INSERT INTO owner_settings (id, settings_json, updated_at)
VALUES (
    1,
    '{"timezone":"UTC","quiet_hours":{"enabled":false,"start":"22:00","end":"07:00"},"notifications":{"job_completed":true,"job_failed":true,"approval_required":true,"task_completed":true,"task_failed":true,"suggestion":true},"risk":{"weights":{"impact":0.2,"reversibility":0.2,"data_sensitivity":0.12,"external_exposure":0.12,"scope":0.1,"uncertainty":0.1,"source_trust":0.08,"privilege":0.08},"bands":{"autonomous_max":34,"controlled_max":44,"approval_max":84},"allow_private_network":false,"auto_approve_low_risk":true},"proactive":{"enabled":true,"threshold":1}}',
    '2026-01-01T00:00:00Z'
);

CREATE TABLE system_secrets (
    name TEXT PRIMARY KEY NOT NULL,
    ciphertext TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE provider (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    locality TEXT NOT NULL,
    base_url TEXT NOT NULL,
    builtin_key TEXT UNIQUE,
    credential_ciphertext TEXT,
    enabled INTEGER NOT NULL DEFAULT 1,
    status TEXT NOT NULL DEFAULT 'unconfigured',
    last_test_at TEXT,
    last_latency_ms INTEGER,
    last_error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

INSERT INTO provider (id, name, kind, locality, base_url, builtin_key, enabled, status, created_at, updated_at) VALUES
    ('10000000-0000-4000-8000-000000000001', 'Ollama', 'ollama', 'local', 'http://127.0.0.1:11434/v1', 'ollama', 1, 'unconfigured', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
    ('10000000-0000-4000-8000-000000000002', 'llama.cpp', 'llama_cpp', 'local', 'http://127.0.0.1:8080/v1', 'llama_cpp', 1, 'unconfigured', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
    ('10000000-0000-4000-8000-000000000003', 'OpenAI', 'openai', 'cloud', 'https://api.openai.com/v1', 'openai', 1, 'unconfigured', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
    ('10000000-0000-4000-8000-000000000004', 'Anthropic', 'anthropic', 'cloud', 'https://api.anthropic.com/v1', 'anthropic', 1, 'unconfigured', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
    ('10000000-0000-4000-8000-000000000005', 'OpenRouter', 'openrouter', 'cloud', 'https://openrouter.ai/api/v1', 'openrouter', 1, 'unconfigured', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');

CREATE TABLE model (
    id TEXT PRIMARY KEY NOT NULL,
    provider_id TEXT NOT NULL REFERENCES provider(id) ON DELETE CASCADE,
    model_name TEXT NOT NULL,
    display_name TEXT,
    context_window INTEGER,
    capabilities_json TEXT NOT NULL DEFAULT '{}',
    source TEXT NOT NULL DEFAULT 'discovered',
    created_at TEXT NOT NULL,
    UNIQUE (provider_id, model_name)
);

CREATE TABLE model_usage (
    id TEXT PRIMARY KEY NOT NULL,
    run_id TEXT,
    provider_id TEXT,
    model_name TEXT,
    input_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    latency_ms INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);

CREATE TABLE agent (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'draft',
    is_main INTEGER NOT NULL DEFAULT 0,
    supervisor_id TEXT,
    current_version_id TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE agent_version (
    id TEXT PRIMARY KEY NOT NULL,
    agent_id TEXT NOT NULL REFERENCES agent(id) ON DELETE CASCADE,
    version INTEGER NOT NULL,
    instructions TEXT NOT NULL,
    model_policy_json TEXT NOT NULL,
    capability_profile_json TEXT NOT NULL,
    tools_json TEXT NOT NULL,
    skills_json TEXT NOT NULL DEFAULT '[]',
    permissions_json TEXT NOT NULL,
    memory_policy_json TEXT NOT NULL,
    workspace_ref TEXT NOT NULL,
    budget_json TEXT NOT NULL,
    concurrency INTEGER NOT NULL DEFAULT 2,
    hierarchy_json TEXT NOT NULL DEFAULT '{}',
    evaluation_suite_json TEXT NOT NULL DEFAULT '[]',
    change_note TEXT,
    created_at TEXT NOT NULL,
    UNIQUE (agent_id, version)
);

CREATE TABLE project (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    instructions TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'active',
    objectives_json TEXT NOT NULL DEFAULT '[]',
    milestones_json TEXT NOT NULL DEFAULT '[]',
    repository_refs_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE project_agent (
    project_id TEXT NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    agent_id TEXT NOT NULL REFERENCES agent(id) ON DELETE CASCADE,
    PRIMARY KEY (project_id, agent_id)
);

CREATE TABLE task (
    id TEXT PRIMARY KEY NOT NULL,
    title TEXT NOT NULL,
    description TEXT NOT NULL,
    category TEXT NOT NULL DEFAULT 'general',
    project_id TEXT REFERENCES project(id) ON DELETE SET NULL,
    parent_task_id TEXT,
    parent_run_id TEXT,
    root_task_id TEXT,
    created_by TEXT NOT NULL,
    assigned_agent_id TEXT,
    status TEXT NOT NULL DEFAULT 'queued',
    priority INTEGER NOT NULL DEFAULT 1,
    acceptance_criteria_json TEXT NOT NULL DEFAULT '[]',
    context_json TEXT NOT NULL DEFAULT '{}',
    delegated_tools_json TEXT,
    max_depth INTEGER,
    result TEXT,
    error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    completed_at TEXT
);

CREATE TABLE agent_run (
    id TEXT PRIMARY KEY NOT NULL,
    task_id TEXT NOT NULL REFERENCES task(id) ON DELETE CASCADE,
    agent_id TEXT NOT NULL,
    agent_version_id TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'queued',
    parent_run_id TEXT,
    root_run_id TEXT,
    trigger_kind TEXT NOT NULL DEFAULT 'owner',
    model_provider_id TEXT,
    model_name TEXT,
    context_pack_json TEXT NOT NULL DEFAULT '{}',
    state_json TEXT NOT NULL DEFAULT '{}',
    result TEXT,
    error TEXT,
    error_category TEXT,
    attempt INTEGER NOT NULL DEFAULT 1,
    max_attempts INTEGER NOT NULL DEFAULT 2,
    available_at TEXT,
    started_at TEXT,
    ended_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    idempotency_key TEXT UNIQUE
);

CREATE TABLE tool (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL UNIQUE,
    description TEXT NOT NULL,
    adapter TEXT NOT NULL,
    schema_json TEXT NOT NULL,
    risk_class TEXT NOT NULL DEFAULT 'low',
    risk_metadata_json TEXT NOT NULL DEFAULT '{}',
    required_permissions_json TEXT NOT NULL DEFAULT '[]',
    enabled INTEGER NOT NULL DEFAULT 1,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE tool_call (
    id TEXT PRIMARY KEY NOT NULL,
    run_id TEXT,
    task_id TEXT,
    agent_id TEXT,
    tool_id TEXT NOT NULL,
    tool_version INTEGER NOT NULL DEFAULT 1,
    arguments_json TEXT NOT NULL,
    action_hash TEXT NOT NULL,
    decision TEXT NOT NULL,
    risk_score INTEGER NOT NULL DEFAULT 0,
    risk_json TEXT NOT NULL DEFAULT '{}',
    policy_json TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL DEFAULT 'authorized',
    result TEXT,
    error TEXT,
    approval_id TEXT,
    correlation_id TEXT,
    started_at TEXT,
    ended_at TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE approval (
    id TEXT PRIMARY KEY NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    action_kind TEXT NOT NULL DEFAULT 'tool_call',
    action_hash TEXT NOT NULL,
    action_json TEXT NOT NULL,
    summary TEXT NOT NULL,
    agent_id TEXT,
    run_id TEXT,
    task_id TEXT,
    job_run_id TEXT,
    step_id TEXT,
    risk_score INTEGER NOT NULL DEFAULT 0,
    risk_json TEXT NOT NULL DEFAULT '{}',
    reason_codes_json TEXT NOT NULL DEFAULT '[]',
    expires_at TEXT NOT NULL,
    decided_at TEXT,
    decision_note TEXT,
    consumed_at TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE job (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    kind TEXT NOT NULL DEFAULT 'agent',
    definition_json TEXT NOT NULL,
    trigger_type TEXT NOT NULL DEFAULT 'manual',
    trigger_config_json TEXT NOT NULL DEFAULT '{}',
    schedule TEXT,
    timezone TEXT NOT NULL DEFAULT 'UTC',
    enabled INTEGER NOT NULL DEFAULT 1,
    catch_up TEXT NOT NULL DEFAULT 'skip',
    next_run_at TEXT,
    last_run_at TEXT,
    webhook_secret_ciphertext TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    origin TEXT NOT NULL DEFAULT 'owner',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE job_run (
    id TEXT PRIMARY KEY NOT NULL,
    job_id TEXT NOT NULL REFERENCES job(id) ON DELETE CASCADE,
    job_version INTEGER NOT NULL DEFAULT 1,
    trigger_kind TEXT NOT NULL DEFAULT 'manual',
    trigger_payload_json TEXT NOT NULL DEFAULT '{}',
    scheduled_for TEXT,
    status TEXT NOT NULL DEFAULT 'queued',
    definition_snapshot_json TEXT NOT NULL,
    state_json TEXT NOT NULL DEFAULT '{}',
    result TEXT,
    error TEXT,
    waiting_task_id TEXT,
    attempt INTEGER NOT NULL DEFAULT 1,
    available_at TEXT,
    started_at TEXT,
    ended_at TEXT,
    dedupe_key TEXT UNIQUE,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE event (
    id TEXT PRIMARY KEY NOT NULL,
    source TEXT NOT NULL,
    event_type TEXT NOT NULL,
    dedupe_key TEXT UNIQUE,
    payload_json TEXT NOT NULL DEFAULT '{}',
    correlation_id TEXT,
    received_at TEXT NOT NULL
);

CREATE TABLE memory (
    id TEXT PRIMARY KEY NOT NULL,
    scope_type TEXT NOT NULL,
    scope_id TEXT,
    title TEXT NOT NULL,
    content TEXT NOT NULL,
    content_type TEXT NOT NULL DEFAULT 'fact',
    source_type TEXT NOT NULL DEFAULT 'owner',
    source_ref TEXT,
    confidence REAL NOT NULL DEFAULT 0.7,
    sensitivity TEXT NOT NULL DEFAULT 'normal',
    status TEXT NOT NULL DEFAULT 'active',
    author TEXT NOT NULL DEFAULT 'owner',
    embedding_json TEXT,
    created_at TEXT NOT NULL,
    observed_at TEXT NOT NULL,
    last_verified_at TEXT,
    updated_at TEXT NOT NULL
);

CREATE VIRTUAL TABLE memory_fts USING fts5(memory_id UNINDEXED, title, content, tokenize='unicode61');

CREATE TABLE skill (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    tags_json TEXT NOT NULL DEFAULT '[]',
    trust_status TEXT NOT NULL DEFAULT 'quarantine',
    current_version_id TEXT,
    created_by TEXT NOT NULL DEFAULT 'owner',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE skill_version (
    id TEXT PRIMARY KEY NOT NULL,
    skill_id TEXT NOT NULL REFERENCES skill(id) ON DELETE CASCADE,
    version INTEGER NOT NULL,
    instructions TEXT NOT NULL,
    input_schema_json TEXT NOT NULL DEFAULT '{}',
    output_schema_json TEXT NOT NULL DEFAULT '{}',
    required_tools_json TEXT NOT NULL DEFAULT '[]',
    tests_json TEXT NOT NULL DEFAULT '[]',
    validation_json TEXT,
    validated_at TEXT,
    changelog TEXT,
    created_at TEXT NOT NULL,
    UNIQUE (skill_id, version)
);

CREATE TABLE artifact (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    project_id TEXT,
    origin_run_id TEXT,
    storage_key TEXT NOT NULL,
    mime_type TEXT NOT NULL DEFAULT 'text/plain',
    size_bytes INTEGER NOT NULL DEFAULT 0,
    sha256 TEXT NOT NULL,
    created_by TEXT NOT NULL DEFAULT 'owner',
    created_at TEXT NOT NULL
);

CREATE TABLE room (
    id TEXT PRIMARY KEY NOT NULL,
    task_id TEXT NOT NULL REFERENCES task(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE room_message (
    id TEXT PRIMARY KEY NOT NULL,
    room_id TEXT NOT NULL REFERENCES room(id) ON DELETE CASCADE,
    sender_kind TEXT NOT NULL,
    sender_id TEXT,
    sender_name TEXT NOT NULL,
    kind TEXT NOT NULL DEFAULT 'message',
    content TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE notification (
    id TEXT PRIMARY KEY NOT NULL,
    category TEXT NOT NULL,
    priority TEXT NOT NULL DEFAULT 'normal',
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    deep_link TEXT,
    read_at TEXT,
    dedupe_key TEXT UNIQUE,
    created_at TEXT NOT NULL
);

CREATE TABLE push_subscription (
    id TEXT PRIMARY KEY NOT NULL,
    endpoint TEXT NOT NULL UNIQUE,
    keys_ciphertext TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    last_success_at TEXT,
    last_failure_at TEXT
);

CREATE TABLE runner (
    id TEXT PRIMARY KEY NOT NULL,
    device_name TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    capabilities_json TEXT NOT NULL DEFAULT '[]',
    version TEXT,
    status TEXT NOT NULL DEFAULT 'online',
    enrolled_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    revoked_at TEXT
);

CREATE TABLE runner_pairing (
    id TEXT PRIMARY KEY NOT NULL,
    code_hash TEXT NOT NULL UNIQUE,
    expires_at TEXT NOT NULL,
    used_at TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE runner_command (
    id TEXT PRIMARY KEY NOT NULL,
    runner_id TEXT,
    run_id TEXT,
    tool_call_id TEXT,
    tool_id TEXT NOT NULL,
    workspace_id TEXT,
    arguments_json TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'queued',
    result_json TEXT,
    error TEXT,
    expires_at TEXT NOT NULL,
    created_at TEXT NOT NULL,
    completed_at TEXT
);

CREATE TABLE audit_event (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    actor TEXT NOT NULL,
    action TEXT NOT NULL,
    target TEXT,
    policy_decision TEXT,
    details_json TEXT NOT NULL DEFAULT '{}',
    correlation_id TEXT,
    prev_hash TEXT NOT NULL,
    hash TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE activity_event (
    id TEXT PRIMARY KEY NOT NULL,
    actor_kind TEXT NOT NULL DEFAULT 'system',
    actor_id TEXT,
    actor_name TEXT NOT NULL DEFAULT 'Agent OS',
    event_type TEXT NOT NULL,
    entity_type TEXT NOT NULL,
    entity_id TEXT,
    summary TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE suggestion (
    id TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    deep_link TEXT,
    status TEXT NOT NULL DEFAULT 'open',
    dedupe_key TEXT UNIQUE,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX idx_task_status ON task (status, updated_at);
CREATE INDEX idx_task_project ON task (project_id);
CREATE INDEX idx_run_status ON agent_run (status, available_at);
CREATE INDEX idx_run_task ON agent_run (task_id);
CREATE INDEX idx_tool_call_run ON tool_call (run_id);
CREATE UNIQUE INDEX idx_tool_call_run_correlation ON tool_call (run_id, correlation_id);
CREATE INDEX idx_approval_status ON approval (status, created_at);
CREATE INDEX idx_job_run_status ON job_run (status, available_at);
CREATE INDEX idx_job_run_waiting_task ON job_run (waiting_task_id);
CREATE INDEX idx_notification_created ON notification (created_at);
CREATE INDEX idx_activity_created ON activity_event (created_at);
CREATE INDEX idx_memory_scope ON memory (scope_type, scope_id, status);
CREATE INDEX idx_audit_created ON audit_event (created_at);
