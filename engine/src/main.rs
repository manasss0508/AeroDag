mod config;
mod console;
mod definition;
mod engine;
mod error;
mod grpc;
mod http;
mod metrics;
mod registry;
mod scheduler;
mod store;
mod sysmon;

pub mod proto {
    tonic::include_proto!("workflow.v1");
}

use anyhow::Context;
use tracing_subscriber::EnvFilter;

use crate::config::Config;
use crate::engine::Engine;
use crate::proto::execution_service_server::ExecutionServiceServer;
use crate::proto::registration_service_server::RegistrationServiceServer;
use crate::store::Store;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn,h2=warn,tower=warn")),
        )
        .with_target(false)
        .init();

    // `workflow-engine validate <file.yaml>`: check a workflow file without starting the engine.
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("validate") {
        return validate_cli(args.get(2));
    }

    let cfg = Config::from_env()?;
    tracing::info!(grpc = %cfg.grpc_addr, http = %cfg.http_addr, "starting workflow engine");

    let store = Store::connect(&cfg.database_url, cfg.db_max_connections)
        .await
        .with_context(|| "cannot connect to Postgres (is it running? check DATABASE_URL)")?;
    store.migrate().await.context("database migration failed")?;

    let engine = Engine::new(cfg.clone(), store);
    engine.load_workers().await?;
    scheduler::recover(&engine).await?;
    scheduler::spawn(engine.clone());

    let http_listener = tokio::net::TcpListener::bind(cfg.http_addr)
        .await
        .with_context(|| format!("cannot bind HTTP_ADDR {}", cfg.http_addr))?;
    let http_app = http::router(engine.clone());
    let http_task = tokio::spawn(async move {
        axum::serve(http_listener, http_app)
            .with_graceful_shutdown(shutdown_signal())
            .await
    });

    tracing::info!("engine ready: gRPC on {}, HTTP on {}", cfg.grpc_addr, cfg.http_addr);
    tracing::info!("AeroDag console: http://{}", console_url(&cfg.http_addr));
    tonic::transport::Server::builder()
        .add_service(RegistrationServiceServer::new(grpc::Registration(engine.clone())))
        .add_service(ExecutionServiceServer::new(grpc::Execution(engine.clone())))
        .serve_with_shutdown(cfg.grpc_addr, shutdown_signal())
        .await
        .context("gRPC server failed")?;

    let _ = http_task.await;
    tracing::info!("engine stopped");
    Ok(())
}

fn console_url(addr: &std::net::SocketAddr) -> String {
    if addr.ip().is_unspecified() {
        format!("localhost:{}", addr.port())
    } else {
        addr.to_string()
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
}

fn validate_cli(path: Option<&String>) -> anyhow::Result<()> {
    let path = path.context("usage: workflow-engine validate <workflow.yaml>")?;
    let yaml = std::fs::read_to_string(path).with_context(|| format!("reading {path}"))?;
    match definition::parse_and_validate(&yaml, None) {
        Ok(d) => {
            println!(
                "OK: {} v{} ({} tasks)\nexecution order: {}",
                d.name,
                d.version,
                d.tasks.len(),
                d.topo_order.join(" -> ")
            );
            Ok(())
        }
        Err(errs) => {
            eprintln!("{path} is invalid:");
            for e in errs {
                eprintln!("  - {e}");
            }
            std::process::exit(1);
        }
    }
}
