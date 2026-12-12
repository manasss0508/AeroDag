// Generates Rust gRPC bindings from the shared ../proto directory.
// Uses `protox` (pure Rust protobuf compiler), so `protoc` does NOT need to be installed.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let proto_root = "../proto";
    let files = [
        "workflow/v1/common.proto",
        "workflow/v1/registration.proto",
        "workflow/v1/execution.proto",
        "workflow/v1/worker.proto",
    ];

    let fds = protox::compile(files, [proto_root])?;

    tonic_prost_build::configure()
        .build_server(true)
        .build_client(true)
        .compile_fds(fds)?;

    println!("cargo:rerun-if-changed={proto_root}");
    Ok(())
}
