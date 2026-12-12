#!/usr/bin/env bash
# Regenerates the Go gRPC bindings (sdk/protogen, shared by client-sdk and worker-sdk)
# from the shared proto/ directory. Both SDKs import the same generated package so an
# application can use both SDKs in one binary without protobuf registration conflicts.
# (The Rust engine generates its own bindings at build time via engine/build.rs.)
#
# Requires: protoc, protoc-gen-go, protoc-gen-go-grpc
#   go install google.golang.org/protobuf/cmd/protoc-gen-go@v1.36.4
#   go install google.golang.org/grpc/cmd/protoc-gen-go-grpc@v1.5.1
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
MODULE_BASE="${MODULE_BASE:-github.com/yourorg/workflow-engine}"
PROTOS=(workflow/v1/common.proto workflow/v1/registration.proto workflow/v1/execution.proto workflow/v1/worker.proto)

pkg="$MODULE_BASE/sdk/protogen/workflowv1"
out="$ROOT/sdk/protogen/workflowv1"
mflags=()
for p in "${PROTOS[@]}"; do mflags+=("--go_opt=M$p=$pkg" "--go-grpc_opt=M$p=$pkg"); done
rm -rf "$out" && mkdir -p "$out"
protoc -I "$ROOT/proto" \
  --go_out="$out" --go_opt=paths=source_relative \
  --go-grpc_out="$out" --go-grpc_opt=paths=source_relative \
  "${mflags[@]}" "${PROTOS[@]}"
# paths=source_relative keeps workflow/v1/; flatten into the package dir.
mv "$out"/workflow/v1/*.go "$out"/ && rm -rf "$out/workflow"
echo "generated $out"
