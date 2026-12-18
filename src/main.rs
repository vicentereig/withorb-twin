mod offline;
use orb_twin::{fixture, http, mcp, runtime};

use anyhow::{Result, bail};
use hyper::{server::conn::http1, service::service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::json;
use std::{io::ErrorKind, net::Ipv4Addr, process::ExitCode, sync::Arc, time::Duration};
use tokio::net::TcpListener;

include!(concat!(env!("OUT_DIR"), "/routes.rs"));

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    if let Err(error) = run().await {
        eprintln!("{}", json!({"ready": false, "error": error.to_string()}));
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

async fn run() -> Result<()> {
    let opts = fixture::Options::parse()?;
    let port = opts.port;
    let directory = opts.control.clone();
    let database = opts.database.clone();
    let telemetry = opts.telemetry.clone();
    let startup = fixture::load(opts)?;
    let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
        Err(err) if err.kind() == ErrorKind::AddrInUse => bail!("EADDRINUSE: port {port}"),
        result => result?,
    };
    let base_url = format!("http://{}/v1", listener.local_addr()?);
    let mut record = serde_json::to_value(&startup)?;
    let active = runtime::Control::start_with_capture(
        startup,
        base_url.clone(),
        directory.as_deref(),
        database.as_deref(),
        telemetry,
    )?;
    offline::restrict()?;
    let mut routes = http::Routes::load()?;
    register(&mut routes)?;
    record["baseUrl"] = json!(base_url);
    if let Some(directory) = directory {
        record["control"] = json!(directory.join("control.sock"));
    }
    record["ready"] = json!(true);
    let app = Arc::new(mcp::Mcp::new(http::App {
        routes,
        active: active.clone(),
    })?);
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    println!("{record}");

    loop {
        let (stream, _) = tokio::select! {
            result = listener.accept() => result?,
            _ = interrupt.recv() => break,
            _ = terminate.recv() => break,
        };
        let app = Arc::clone(&app);
        tokio::spawn(async move {
            let service = service_fn(move |request| Arc::clone(&app).serve(request));
            // A client disconnect or invalid HTTP only affects this connection.
            let _ = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(5))
                .serve_connection(TokioIo::new(stream), service)
                .with_upgrades()
                .await;
        });
    }
    if let Some(rt) = active.get() {
        rt.shutdown().await;
    }
    Ok(())
}
