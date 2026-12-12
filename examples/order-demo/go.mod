module github.com/yourorg/workflow-engine/examples/order-demo

go 1.22.0

require (
	github.com/yourorg/workflow-engine/sdk/client-sdk v0.0.0
	github.com/yourorg/workflow-engine/sdk/worker-sdk v0.0.0
)

require (
	github.com/yourorg/workflow-engine/sdk/protogen v0.0.0 // indirect
	golang.org/x/net v0.34.0 // indirect
	golang.org/x/sys v0.29.0 // indirect
	golang.org/x/text v0.21.0 // indirect
	google.golang.org/genproto/googleapis/rpc v0.0.0-20250115164207-1a7da9e5054f // indirect
	google.golang.org/grpc v1.71.0 // indirect
	google.golang.org/protobuf v1.36.4 // indirect
)

replace (
	github.com/yourorg/workflow-engine/sdk/client-sdk => ../../sdk/client-sdk
	github.com/yourorg/workflow-engine/sdk/protogen => ../../sdk/protogen
	github.com/yourorg/workflow-engine/sdk/worker-sdk => ../../sdk/worker-sdk
)
