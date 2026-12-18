//! Optional pinned client checks. Core Cargo tests never require Python or Node.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "mcp/sdk.rs"]
mod sdk;
#[allow(dead_code)]
#[path = "mcp/server.rs"]
mod server;
#[path = "vcr/strict.rs"]
mod strict;

#[test]
#[ignore = "install the pinned Python SDK per sdk/README.md"]
fn python_customers() {
    sdk::check(&server::Server::start(false), &mut [sdk::python()]);
}

#[test]
#[ignore = "install the pinned TypeScript SDK per sdk/README.md"]
fn typescript_customers() {
    sdk::check(&server::Server::start(false), &mut [sdk::typescript()]);
}
