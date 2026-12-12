module github.com/yourorg/workflow-engine/sdk/client-sdk

go 1.22.0

require (
	github.com/yourorg/workflow-engine/sdk/protogen v0.0.0
	google.golang.org/grpc v1.71.0
)

require (
	golang.org/x/net v0.34.0 // indirect
	golang.org/x/sys v0.29.0 // indirect
	golang.org/x/text v0.21.0 // indirect
	google.golang.org/genproto/googleapis/rpc v0.0.0-20250115164207-1a7da9e5054f // indirect
	google.golang.org/protobuf v1.36.4 // indirect
)

// Monorepo development: use the generated code next to this SDK.
// Remove when protogen is published as a versioned module.
replace github.com/yourorg/workflow-engine/sdk/protogen => ../protogen
