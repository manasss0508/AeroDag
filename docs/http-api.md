# HTTP API

Base URL: `http://localhost:8080` (`HTTP_ADDR`), the same server that serves the AeroDag console.
JSON in, JSON out. Times are RFC 3339 UTC.

## Authentication
With `CONSOLE_AUTH=on` (default) every `/api/*` route except `/api/auth/*` needs a session cookie;
without one it returns `401`. `/healthz` and `/metrics` are always public.

| Method | Path | |
|---|---|---|
| GET | `/api/auth/config` | public: `{"auth":true,"sso":false,"version":"0.1.0","node":"vm","database":true}` |
| POST | `/api/auth/login` | `{"email":"...","password":"...","remember":false}` sets the `aerodag_session` cookie (HttpOnly, SameSite=Strict; 12h, or 30 days with `remember`). `401` on bad credentials. |
| POST | `/api/auth/logout` | clears the session |
| GET | `/api/auth/me` | `{"email":"...","auth":true}` or `401` |

From scripts: `curl -c jar -X POST .../api/auth/login -d '{...}' -H 'content-type: application/json'`,
then `curl -b jar ...`. Or run the engine with `CONSOLE_AUTH=off` on a trusted network.

Errors: `{"error": "message", "details": null | [...]}` with 400 / 404 / 409 / 500.

## Health and metrics
| Method | Path | |
|---|---|---|
| GET | `/healthz` | `{"status":"ok","database":true,"active_workers":1}` (503 if the DB is down) |
| GET | `/metrics` | Prometheus text format |
| GET | `/api/stats` | `{"workflows":{"COMPLETED":9,"FAILED":2,"RUNNING":1},"active_workers":1,"inflight_tasks":0}` |

## Overview (dashboard)
`GET /api/overview?range=15m|1h|24h|7d` (default `1h`):
```json
{"node":"vm","version":"0.1.0","uptime_s":3600,"updated_at":"...",
 "health":{"score":92,"status":"operational","warnings":1,"failures":0,
   "checks":[{"name":"Scheduler","status":"ok","detail":"lag p95 12 ms"},
             {"name":"Task queue","status":"ok","detail":"0 pending"},
             {"name":"Worker pool","status":"warn","detail":"1 / 2"},
             {"name":"State store","status":"ok","detail":"p99 2 ms"},
             {"name":"Task failures","status":"ok","detail":"0.1% of attempts"}]},
 "workers":{"active":1,"total":2},
 "resources":{"cpu":{"percent":62,"cores":8,"used_cores":4.9,"history":[...]},
              "memory":{"percent":84,"used_bytes":...,"total_bytes":...,"history":[...]},
              "disk":{"percent":3,"bytes_per_sec":...,"capacity_bytes_per_sec":...,"history":[...]},
              "network":{"percent":0,"bytes_per_sec":...,"capacity_bytes_per_sec":...,"history":[...]}},
 "throughput":{"range":"1h","bucket_seconds":120,
   "buckets":[{"start":"...","completed":18,"failed":1}],
   "workflows_per_min":21.4,"workflows_per_min_prev":19.8,"tasks_per_sec":3.2,"tasks_per_sec_prev":3.1,
   "p95_latency_s":1.8,"p95_latency_prev_s":2.0,"queue_depth":0,"queue_backoff":0,"queue_status":"within normal range"},
 "counts":{"running":42,"completed_24h":1284,"failed_24h":17,"cancelled_24h":2,"queue_due":0,"queue_backoff":0,"tasks_running":3}}
```
Check `status` is `ok` | `warn` | `fail`; score = 100 − 8 per warning − 30 per failure.
Resource `history` holds the last 2 minutes (one sample every 2s). The `prev` values cover the
same-length window before the current one.

## Workers
`GET /api/workers`
```json
{"workers":[{"id":"vm-50051","address":"localhost:50051","handlers":["charge_payment","..."],
  "status":"ACTIVE","last_heartbeat_at":"...","registered_at":"..."}]}
```
`status`: `ACTIVE` | `UNAVAILABLE` (missed heartbeats or unreachable) | `DEREGISTERED`.

## Workflow definitions
`GET /api/definitions`
```json
{"definitions":[{"name":"create_order","version":1,"description":"...","task_count":4,
  "registered_by":"vm-50051","created_at":"..."}]}
```
`GET /api/definitions/{name}/{version}` returns `name, version, yaml` (original source),
`definition` (validated form, useful for drawing the DAG), `content_hash`, `registered_by`, `created_at`.

`definition` shape:
```json
{"name":"create_order","version":1,"description":"...",
 "tasks":[{"id":"charge_payment","handler":"charge_payment","depends_on":["validate_order"],
           "dependents":["send_confirmation"],"input":{...},"timeout_ms":3000,
           "retry":{"max_attempts":4,"backoff":"exponential","initial_interval_ms":200,"max_interval_ms":5000}}],
 "topo_order":["validate_order","charge_payment","reserve_inventory","send_confirmation"],
 "roots":["validate_order"],"leaves":["send_confirmation"],"output":{...}}
```

## Workflow instances
`GET /api/workflows?status=&name=&q=&limit=50&offset=0`: newest first. `status` is
`RUNNING|COMPLETED|FAILED|CANCELLED` (case-insensitive); `q` matches part of the name or the
start of the id; `limit` is at most 500.
```json
{"workflows":[{"id":"uuid","name":"create_order","version":1,"status":"RUNNING","error":null,
  "created_at":"...","completed_at":null,
  "tasks_total":4,"tasks_done":1,"current_step":"charge_payment, reserve_inventory"}],
 "total":42,"limit":50,"offset":0}
```
`current_step` is the running task(s), otherwise the next ready one, otherwise the failed one.

`GET /api/workflows/{id}` returns `id, name, version, status, input, output, error, idempotency_key,
created_at, updated_at, completed_at` plus:
```json
"tasks":[{"workflow_id":"uuid","task_id":"charge_payment","handler":"charge_payment",
  "status":"COMPLETED","pending_deps":0,"attempt":3,"max_attempts":4,
  "input":{...},"output":{...},"error":null,"worker_id":"vm-50051",
  "available_at":"...","started_at":"...","completed_at":"..."}],
"attempts":[{"task_id":"charge_payment","attempt":1,"worker_id":"vm-50051","status":"FAILED",
  "error":"payment gateway timeout (attempt 1)","started_at":"...","finished_at":"...","duration_ms":52}]
```
Task `status`: `BLOCKED` (waiting for dependencies), `READY` (due, or waiting for retry backoff
until `available_at`), `RUNNING`, `COMPLETED`, `FAILED`, `CANCELLED`.
Attempt `status`: `COMPLETED`, `FAILED`, `TIMED_OUT`, `WORKER_UNAVAILABLE`, `INTERRUPTED` (engine restart).

`POST /api/workflows` starts a workflow (202):
```json
{"name":"create_order","version":0,"input":{...},"idempotency_key":"optional"}
```
→ `{"workflow_id":"uuid","status":"RUNNING","version":1,"already_existed":false}` (`version: 0` = latest).

`POST /api/workflows/{id}/cancel` with an optional body `{"reason":"..."}` returns
`{"status":"CANCELLED"}`, or 409 if the workflow has already finished.

The AeroDag console (`engine/ui/app.js`) is built only on these endpoints, so it is also a working
example of how to use them.
