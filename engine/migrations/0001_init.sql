-- Workers that registered with the engine.
CREATE TABLE IF NOT EXISTS workers (
    id                TEXT PRIMARY KEY,
    address           TEXT        NOT NULL,
    handlers          TEXT[]      NOT NULL DEFAULT '{}',
    status            TEXT        NOT NULL,             -- ACTIVE | UNAVAILABLE | DEREGISTERED
    last_heartbeat_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    registered_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at        TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Immutable, validated workflow definitions. A changed YAML needs a new version.
CREATE TABLE IF NOT EXISTS workflow_definitions (
    name          TEXT        NOT NULL,
    version       INTEGER     NOT NULL,
    description   TEXT,
    definition    JSONB       NOT NULL,   -- validated WorkflowDefinition
    yaml          TEXT        NOT NULL,   -- original source
    content_hash  TEXT        NOT NULL,
    registered_by TEXT        NOT NULL,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (name, version)
);

CREATE TABLE IF NOT EXISTS workflow_instances (
    id              UUID PRIMARY KEY,
    name            TEXT        NOT NULL,
    version         INTEGER     NOT NULL,
    status          TEXT        NOT NULL,  -- RUNNING | COMPLETED | FAILED | CANCELLED
    input           JSONB       NOT NULL,
    output          JSONB,
    error           TEXT,
    idempotency_key TEXT UNIQUE,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at    TIMESTAMPTZ,
    FOREIGN KEY (name, version) REFERENCES workflow_definitions (name, version)
);
CREATE INDEX IF NOT EXISTS idx_wf_status_created ON workflow_instances (status, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_wf_name_created ON workflow_instances (name, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_wf_created ON workflow_instances (created_at DESC);

CREATE TABLE IF NOT EXISTS task_instances (
    workflow_id  UUID        NOT NULL REFERENCES workflow_instances (id) ON DELETE CASCADE,
    task_id      TEXT        NOT NULL,
    position     INTEGER     NOT NULL,  -- declaration order in the YAML
    handler      TEXT        NOT NULL,
    status       TEXT        NOT NULL,  -- BLOCKED | READY | RUNNING | COMPLETED | FAILED | CANCELLED
    pending_deps INTEGER     NOT NULL,  -- dependencies not yet completed
    attempt      INTEGER     NOT NULL DEFAULT 0,
    max_attempts INTEGER     NOT NULL,
    input        JSONB,                 -- resolved input of the latest attempt
    output       JSONB,
    error        TEXT,
    worker_id    TEXT,
    available_at TIMESTAMPTZ NOT NULL DEFAULT now(),  -- READY tasks are dispatched once now() >= available_at
    started_at   TIMESTAMPTZ,
    completed_at TIMESTAMPTZ,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (workflow_id, task_id)
);
-- The scheduler's hot path: "READY tasks that are due".
CREATE INDEX IF NOT EXISTS idx_task_ready ON task_instances (available_at) WHERE status = 'READY';
CREATE INDEX IF NOT EXISTS idx_task_running ON task_instances (status) WHERE status = 'RUNNING';

-- One row per execution attempt (history for the UI and debugging).
CREATE TABLE IF NOT EXISTS task_attempts (
    id           BIGSERIAL PRIMARY KEY,
    workflow_id  UUID        NOT NULL REFERENCES workflow_instances (id) ON DELETE CASCADE,
    task_id      TEXT        NOT NULL,
    attempt      INTEGER     NOT NULL,
    worker_id    TEXT,
    status       TEXT        NOT NULL,  -- COMPLETED | FAILED | TIMED_OUT | WORKER_UNAVAILABLE | INTERRUPTED
    error        TEXT,
    started_at   TIMESTAMPTZ NOT NULL,
    finished_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    duration_ms  BIGINT      NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_attempts_wf ON task_attempts (workflow_id, task_id, attempt);
