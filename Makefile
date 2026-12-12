.PHONY: help db-up db-down db-reset engine engine-dev tidy proto test worker api bench validate

DATABASE_URL ?= postgres://workflow:workflow@localhost:5432/workflow
# Console login for local development (http://localhost:8080). Change it for anything shared.
CONSOLE_EMAIL ?= admin@aerodag.local
CONSOLE_PASSWORD ?= aerodag
WORKER_PORT ?= 50051
DEMO := examples/order-demo

help: ## Show targets
	@grep -E '^[a-zA-Z0-9_-]+:.*?## ' $(MAKEFILE_LIST) | awk 'BEGIN {FS = ":.*?## "}; {printf "  make %-10s %s\n", $$1, $$2}'

db-up: ## Start Postgres (docker compose)
	docker compose up -d --wait postgres

db-down: ## Stop Postgres (keeps data)
	docker compose down

db-reset: ## Delete all engine data and start a fresh Postgres
	docker compose down -v && docker compose up -d --wait postgres

engine: ## Run the engine (release build) - gRPC :7233, console + HTTP API :8080
	@echo "console: http://localhost:8080  login: $(CONSOLE_EMAIL) / $(CONSOLE_PASSWORD)"
	cd engine && DATABASE_URL=$(DATABASE_URL) CONSOLE_EMAIL=$(CONSOLE_EMAIL) CONSOLE_PASSWORD=$(CONSOLE_PASSWORD) cargo run --release

engine-dev: ## Run the engine (debug build, debug logs, console served from engine/ui for live editing)
	cd engine && DATABASE_URL=$(DATABASE_URL) CONSOLE_EMAIL=$(CONSOLE_EMAIL) CONSOLE_PASSWORD=$(CONSOLE_PASSWORD) UI_DIR=ui RUST_LOG=debug,sqlx=warn,h2=warn,tower=warn cargo run

tidy: ## Resolve Go dependencies (run once after cloning)
	cd sdk/protogen && go mod tidy
	cd sdk/worker-sdk && go mod tidy
	cd sdk/client-sdk && go mod tidy
	cd $(DEMO) && go mod tidy
	cd tools/bench && go mod tidy

proto: ## Regenerate Go bindings from proto/ (Rust regenerates on build)
	./scripts/gen-proto.sh

test: ## Run engine + SDK unit tests
	cd engine && cargo test
	cd sdk/worker-sdk && go test ./...
	cd sdk/client-sdk && go vet ./...
	cd $(DEMO) && go vet ./...



worker: ## Run a worker (another one: make worker WORKER_PORT=50052)
	cd $(DEMO) && WORKER_PORT=$(WORKER_PORT) go run ./worker

workers: ## Run 3 workers in one terminal (Ctrl+C stops all)
	cd $(DEMO) && go build -o /tmp/order-worker ./worker
	cd $(DEMO) && trap 'kill 0' INT TERM; \
	  WORKER_PORT=50051 /tmp/order-worker & \
	  WORKER_PORT=50052 /tmp/order-worker & \
	  WORKER_PORT=50053 /tmp/order-worker & \
	  wait

api: ## Run the example API on :3000
	cd $(DEMO) && go run ./api

bench: ## Throughput benchmark (needs the engine and worker running)
	cd tools/bench && go run . -n 2000 -c 100

validate: ## Validate the demo workflow YAML offline
	cd engine && cargo run --release -- validate ../$(DEMO)/workflows/create_order.yaml
