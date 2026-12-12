# Workflow YAML reference (`workflow/v1`)

```yaml
apiVersion: workflow/v1          # optional; only workflow/v1 is supported
name: create_order               # required, snake_case [a-z][a-z0-9_]*, max 64 chars
version: 1                       # required, integer >= 1
description: Free text           # optional

defaults:                        # optional, applied to every task
  timeout: 30s                   # default 30s
  retry:
    max_attempts: 3              # 1..20, default 3 (1 = no retry)
    backoff: exponential         # fixed | exponential (default)
    initial_interval: 1s         # default 1s
    max_interval: 60s            # default 60s

tasks:                           # required, 1..500 tasks
  - id: validate_order           # required, snake_case, unique
    handler: validate_order      # required, must be registered by the submitting worker
    depends_on: []               # task ids that must COMPLETE first
    timeout: 10s                 # overrides defaults.timeout
    retry: { max_attempts: 5 }   # overrides individual defaults.retry fields
    input: "{{ workflow.input }}"  # optional template, see below

output: "{{ tasks.send_confirmation.output }}"   # optional workflow result template
```

Unknown fields are rejected, so typos like `depends-on` fail registration instead of being ignored.

## Durations
`500ms`, `30s`, `5m`, `1h`, and combinations such as `1m30s`. Timeouts must be between 1ms and 24h.

## Retries
A task attempt fails when the handler returns an error, times out, or the worker returns a gRPC
error. It is retried while `attempt < max_attempts`, unless the handler returned
`worker.NonRetryable(err)` (then it fails at once).

Delay before attempt *n+1*:
- `fixed`: `initial_interval`
- `exponential`: `initial_interval × 2^(n-1)`, capped at `max_interval`

If **no worker is available** (none registered for the handler, or the worker is unreachable) the
task is re-queued after `WORKER_UNAVAILABLE_RETRY_MS` **without** consuming an attempt.

## Failure policy
When a task fails permanently, the workflow becomes `FAILED`, tasks that have not started are
`CANCELLED`, and the workflow `error` names the failed task. Tasks already running in parallel
finish, but nothing else is dispatched.

## Templates
Strings in `input` and `output` can contain `{{ expression }}`:

| Expression | Value |
|---|---|
| `workflow.input` | the JSON passed to `ExecuteWorkflow` |
| `workflow.input.a.b.0.c` | a path inside it (object keys or array indexes) |
| `workflow.id`, `workflow.name` | instance id / workflow name |
| `tasks.<id>.output[.path]` | output of a completed task |

- A string that is **exactly** one template is replaced by the raw JSON value (object, number, ...):
  `amount: "{{ tasks.validate_order.output.total }}"` → `amount: 109.88`.
- Templates inside longer strings are interpolated as text:
  `"Order {{ workflow.input.order_id }} confirmed"`.
- A missing path renders as `null` (or empty text when interpolated).
- A task may only reference tasks it depends on, directly or transitively; this is checked at
  registration so the data is guaranteed to exist when the task runs.

**Default input** (no `input:` given):
```json
{ "input": <workflow input>, "deps": { "<dependency id>": <its output>, ... } }
```

**Default output** (no `output:` given): the output of the single leaf task, or
`{ "<leaf id>": <output>, ... }` when there are several leaves.

## Validation performed at registration
All errors are reported together:
- YAML syntax, unknown fields, required fields
- `apiVersion`, name/id format, `version >= 1`, duplicate ids, task count
- `depends_on`: unknown tasks, self-dependency, duplicates, **cycles**
- handler names exist on the registering worker
- durations, retry bounds, `initial_interval <= max_interval`
- template syntax and that referenced tasks are (transitive) dependencies

Re-registering an identical definition is a no-op; registering different content under an
existing `name` + `version` is rejected (`ALREADY_EXISTS`). Bump `version` instead.
Running instances keep the version they started with.

Validate offline: `workflow-engine validate path/to/workflow.yaml` (this skips the handler check).
