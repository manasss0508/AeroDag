-- Indexes for the console's throughput charts and 24h counters.
CREATE INDEX IF NOT EXISTS idx_wf_completed_at ON workflow_instances (completed_at) WHERE completed_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_attempts_finished_at ON task_attempts (finished_at);
