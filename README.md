# Workflow Engine

A workflow orchestration engine. You define a workflow as a DAG of tasks in YAML; the
**Rust engine** schedules it, dispatches each task to a **Go worker** over gRPC, handles
retries, timeouts, failures and crash recovery, and persists every state change in Postgres.
The engine also serves **AeroDag**, a web console for engine health, throughput and runs, at
`http://localhost:8080`.

```
 Backend API                        Rust engine                              Your worker (Go)
 ┌────────────┐  ExecuteWorkflow   ┌──────────────────────────────┐  ExecuteTask  ┌──────────────────┐
 │ client-sdk │ ─────────────────► │ gRPC :7233   scheduler       │ ────────────► │ worker-sdk       │
 └────────────┘ ◄── workflow_id ── │ HTTP :8080   (REST/metrics)  │ ◄── result ── │  your handlers   │
                                   │        │                     │               └──────────────────┘
                 RegisterWorker /  │        ▼                     │  ◄── RegisterWorker, RegisterWorkflow,
                 RegisterWorkflow  │    PostgreSQL                │      Heartbeat (from the worker)
                                   └──────────────────────────────┘
 Browser  ─── HTTP :8080 ─────────►  AeroDag console (/), REST API (/api/*), /metrics, /healthz
```

## Quick start

Prerequisites: **Rust** 1.89+ (`rustup update`), **Go** 1.22+, **Docker** (for Postgres).
`protoc` is *not* needed (the engine compiles protos in pure Rust; Go bindings are committed).

```bash
# 0. once, after cloning: resolve Go dependencies
make tidy

# 1. Postgres
make db-up

# 2. Engine (terminal 1) - gRPC on :7233, console on http://localhost:8080
make engine

# 3. Example worker (terminal 2) - runs the order steps
make worker

# 4. Example API (terminal 3) - your backend
make api

# 5. Place an order, then check it with the order_id you get back
curl -X POST localhost:3000/orders \
  -d '{"email":"ada@example.com","items":[{"name":"book","price":12.5}]}'
curl localhost:3000/orders/<order_id>

# 6. Console: http://localhost:8080  (login printed by make engine: admin@aerodag.local / aerodag)
```
The example is explained in `examples/order-demo/README.md`.

Without `make`:

```bash
docker compose up -d --wait postgres
cd engine && CONSOLE_PASSWORD=aerodag cargo run --release
cd examples/order-demo && go run ./worker
cd examples/order-demo && go run ./api
```

Other commands:

| Command | What it does |
|---|---|
| `make bench` | throughput benchmark (`tools/bench`; needs the engine and worker running) |
| `make validate` | validate a workflow YAML offline (`workflow-engine validate file.yaml`) |
| `make test` | unit tests (engine + SDKs) |
| `make proto` | regenerate Go bindings after editing `proto/` |
| `curl localhost:8080/metrics` | Prometheus metrics |

Try failure handling yourself:
- **A failing order:** order something over 1000. `charge_payment` declines it, the order is `FAILED`,
  and `send_email` never runs.
- **Worker down:** stop the worker and place an order. It waits as `RUNNING` (no retries are used up).
  Start the worker again and the order completes.
- **Engine crash:** stop the engine with `kill -9` while orders are running, then start it again.
  Unfinished steps are run again and the orders complete.

## AeroDag console

Served by the engine itself on `HTTP_ADDR` (default `:8080`), with no separate frontend build or
server. The UI is plain HTML/CSS/JS in `engine/ui/`, compiled into the binary (fonts included, so
it works offline).

| Page | What it shows |
|---|---|
| **Sign in** | email + password session (cookie, 12h, or 30 days with "keep me signed in") |
| **Overview** | health score from 5 live checks (scheduler lag, task queue, worker pool, DB latency, failure rate); host CPU / memory / disk I/O / network with sparklines; throughput chart and KPIs (workflows/min, tasks/s, p95 latency, queue depth) for 15m / 1h / 24h / 7d with change vs the previous period; running / completed / failed counters and a searchable workflows table. Refreshes every 5s. |
| **Workflows** | all runs, filter by status, search by name or `wf-` id, paging |
| **Run detail** | live execution graph (DAG coloured by task status), tasks with resolved input/output/errors, every attempt (retries, timeouts, interruptions), workflow input/output, **Cancel** and **Run again** |
| **Workers** | status, address, handlers, last heartbeat |
| **Definitions** | DAG, task settings, the original YAML, recent runs, and a form to **start a run** with JSON input |

Console settings (environment variables):

| Variable | Default | |
|---|---|---|
| `CONSOLE_EMAIL` | `admin@aerodag.local` | login email |
| `CONSOLE_PASSWORD` | random, printed in the log at startup | login password (`make engine` sets `aerodag`) |
| `CONSOLE_AUTH` | `on` | `off` = no login (`/api/*` open too) |
| `NODE_NAME` | hostname | shown in the Cluster selector |
| `DISK_CAPACITY_MBPS` / `NET_CAPACITY_MBPS` | `500` / `1000` | the 100% mark of the Disk I/O and Network gauges |
| `UI_DIR` | (unset) | serve the UI from this folder instead of the built-in copy, to edit it without recompiling (`make engine-dev` uses `engine/ui`) |

`/healthz` and `/metrics` stay public for load balancers and Prometheus. SSO isn't implemented:
the button explains that, and adding OIDC is the natural next step for shared deployments.

## Repository layout

```
workflow-engine/
├── proto/workflow/v1/        # gRPC contracts (single source of truth)
│   ├── common.proto          #   statuses, WorkflowInfo, TaskInfo
│   ├── registration.proto    #   Worker SDK -> Engine: RegisterWorker, Heartbeat, RegisterWorkflow
│   ├── execution.proto       #   Client SDK -> Engine: Execute/Get/List/CancelWorkflow
│   └── worker.proto          #   Engine -> Worker SDK: ExecuteTask
├── engine/                   # Rust engine
│   ├── build.rs              #   compiles ../proto with protox + tonic
│   ├── ui/                   #   AeroDag console (HTML/CSS/JS + fonts, built into the binary)
│   ├── migrations/           #   Postgres schema (applied automatically at startup)
│   └── src/
│       ├── definition/       #   YAML model, validation (DAG, handlers, templates), {{ }} templates
│       ├── engine.rs         #   operations: register worker/workflow, execute, get, cancel
│       ├── scheduler.rs      #   claim READY tasks -> dispatch -> record result -> unlock dependents
│       ├── store.rs          #   Postgres queries (all state transitions)
│       ├── registry.rs       #   workers: routing by handler, round-robin, gRPC client pool
│       ├── grpc.rs           #   RegistrationService + ExecutionService
│       ├── http.rs           #   REST API, /healthz, /metrics
│       ├── console.rs        #   AeroDag console: sessions, static UI, /api/overview
│       ├── sysmon.rs         #   host CPU/memory/disk/network sampling
│       ├── metrics.rs        #   Prometheus metrics
│       └── config.rs         #   env configuration
├── sdk/
│   ├── protogen/             # generated Go gRPC code, shared by both SDKs
│   ├── worker-sdk/           # Go: host handlers, register, heartbeat, execute tasks
│   └── client-sdk/           # Go: execute, get, wait, list, cancel workflows
├── examples/order-demo/      # example (see its README)
│   ├── api/main.go           #   backend API using the client SDK (:3000)
│   ├── worker/main.go        #   the order steps, using the worker SDK
│   └── workflows/            #   create_order.yaml
├── tools/bench/              # throughput benchmark
├── docs/
│   ├── workflow-spec.md      # YAML reference
│   └── http-api.md           # REST API reference (used by the console)
├── scripts/gen-proto.sh
├── docker-compose.yml        # Postgres
└── Makefile
```

## How it works

**Setup (when a worker starts)**
1. The worker starts its gRPC server, then calls `RegisterWorker(worker_id, address, handlers)`.
2. It calls `RegisterWorkflow(worker_id, yaml)` for each workflow file. The engine parses the YAML,
   validates it (schema, DAG cycles, dependencies, templates, durations, **every handler exists
   on that worker**) and stores it. Definitions are immutable: changing one needs a new `version`.
3. The worker heartbeats every 5s. After 15s without one it becomes `UNAVAILABLE` and gets no tasks.

**Execution (each run)**
1. `ExecuteWorkflow(name, version, input)` stores the instance plus one row per task
   (roots `READY`, the rest `BLOCKED` with a pending-dependency counter) and returns the id at once.
2. The scheduler claims due `READY` tasks (`FOR UPDATE SKIP LOCKED`), marks them `RUNNING`,
   renders their input templates, picks an `ACTIVE` worker that has the handler (round-robin)
   and calls `ExecuteTask` with the task timeout.
3. The result is recorded in one transaction:
   - **success** → `COMPLETED`, output saved, dependents' counters decremented (reaching 0 → `READY`).
     When every task is complete the workflow output is rendered and the workflow is `COMPLETED`.
   - **retryable failure / timeout** → back to `READY` with `available_at = now + backoff`.
   - **non-retryable failure or attempts exhausted** → task `FAILED`, workflow `FAILED`,
     remaining tasks `CANCELLED`.
   - **worker unreachable** → worker marked `UNAVAILABLE`, task re-queued without using an attempt.
4. Every attempt is recorded in `task_attempts` (history for the UI).

**Recovery:** on startup the engine turns tasks left `RUNNING` into `READY` and re-dispatches them.
Delivery is therefore **at-least-once**: make handlers idempotent, e.g. with
`worker.TaskInfoFrom(ctx).IdempotencyKey()` (stable `workflow_id/task_id`).

## Using the SDKs

**Worker**
```go
w := worker.New(worker.Config{EngineAddr: "localhost:7233", ListenAddr: ":50051"})
w.Register("charge_payment", worker.Typed(func(ctx context.Context, in ChargeInput) (ChargeResult, error) {
    info := worker.TaskInfoFrom(ctx)        // workflow id, attempt, deadline, IdempotencyKey()
    if declined { return ChargeResult{}, worker.NonRetryable(errors.New("card declined")) }
    return ChargeResult{PaymentID: "..."}, nil   // plain errors are retried
}))
w.RegisterWorkflowFile("./workflows/create_order.yaml")
err := w.Run(ctx) // blocks; graceful shutdown when ctx is cancelled
```
Set `AdvertiseAddr` when the engine reaches the worker through a different address
(Docker service name, another host). Handlers get a context with the task deadline.

**Client**
```go
c, _ := client.New("localhost:7233")
run, _ := c.ExecuteWorkflow(ctx, "create_order", 1, order, client.WithIdempotencyKey(order.ID))
wf, _ := c.WaitForCompletion(ctx, run.WorkflowID, client.WithTasks())
if wf.Status == client.StatusCompleted { _ = wf.DecodeOutput(&result) }
_ = c.CancelWorkflow(ctx, run.WorkflowID, "reason")
list, _ := c.ListWorkflows(ctx, client.ListOptions{Status: client.StatusFailed})
```

**Go module paths** use the placeholder `github.com/yourorg/workflow-engine`. Replace it
everywhere (and in `scripts/gen-proto.sh`, or run `MODULE_BASE=... make proto`) with your repo path:
```bash
grep -rl 'github.com/yourorg/workflow-engine' --include='*.go' --include='go.mod' . \
  | xargs sed -i 's#github.com/yourorg/workflow-engine#github.com/<you>/<repo>#g'
```

## Engine configuration (environment variables)

| Variable | Default | |
|---|---|---|
| `DATABASE_URL` | `postgres://workflow:workflow@localhost:5432/workflow` | |
| `GRPC_ADDR` | `0.0.0.0:7233` | SDKs connect here |
| `HTTP_ADDR` | `0.0.0.0:8080` | AeroDag console, REST API, `/metrics`, `/healthz` |
| `MAX_INFLIGHT_TASKS` | `256` | max tasks executing on workers at once |
| `POLL_INTERVAL_MS` | `250` | scheduler poll fallback (it is also woken by events) |
| `HEARTBEAT_INTERVAL_SECS` | `5` | sent to workers at registration |
| `HEARTBEAT_TIMEOUT_SECS` | `15` | worker → `UNAVAILABLE` after this |
| `WORKER_UNAVAILABLE_RETRY_MS` | `2000` | re-dispatch delay when no worker can take a task |
| `DB_MAX_CONNECTIONS` | `20` | |
| `RUST_LOG` | `info` | e.g. `debug`, `warn` |

## Metrics (GET /metrics)

All prefixed `workflow_`: `workflows_started_total`, `workflows_finished_total{status}`,
`workflow_duration_seconds{status}`, `tasks_dispatched_total`, `task_attempts_finished_total{outcome}`,
`task_retries_total`, `task_duration_seconds{handler}`, `scheduler_lag_seconds`, `inflight_tasks`,
`active_workers`, `grpc_requests_total{method,code}`.

Benchmark on a 2-core VM with Postgres, engine, worker and client all on the same machine
(2000 workflows × 4 tasks, 100 concurrent clients, `make bench`): **~227 workflows/s
(~900 tasks/s)**, 0 failures, start latency p99 77ms.

## Current limits / next steps

- Single engine process (the claim query already uses `SKIP LOCKED`, so running several engines
  against one database is the natural next step; heartbeat monitoring would need a leader).
- Static DAGs only: no conditions/branches, loops, or child workflows yet.
- No workflow-level timeout, pause/resume, or compensation (saga) steps yet.
- Long-running tasks hold the `ExecuteTask` RPC open; an async accept + callback + lease model
  would suit tasks that run for many minutes.
- The console has a single admin login and no SSO; gRPC has no authentication or TLS yet (the SDKs accept `grpc.DialOption`s for TLS).
- No retention policy for old workflow rows.
