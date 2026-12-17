// Compiled as a route only inside a temporary workspace.
use crate::http::{Routes, json};
use rusqlite::Connection;
use std::net::{TcpStream, ToSocketAddrs, UdpSocket};
use std::time::Duration;

pub fn register(routes: &mut Routes) -> anyhow::Result<()> {
    // Registration and requests must both run under the offline policy.
    let blocked = TcpStream::connect_timeout(&"127.0.0.1:1".parse()?, Duration::from_secs(1));
    anyhow::ensure!(
        blocked.is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied),
        "Registration ran without offline restrictions"
    );
    routes.local_get("/probe", |input, _| {
        // A failed .invalid lookup alone could also mean ordinary NXDOMAIN.
        // Check the system resolver socket as well as direct DNS transport.
        #[cfg(target_os = "macos")]
        anyhow::ensure!(
            std::os::unix::net::UnixStream::connect("/var/run/mDNSResponder")
                .is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied),
            "System DNS service accessible"
        );
        let db = Connection::open_in_memory()?;
        let version: String = db.query_row("SELECT sqlite_version()", [], |row| row.get(0))?;
        let dns = ("offline.invalid.", 443).to_socket_addrs().is_err();
        let tcp = TcpStream::connect_timeout(&"192.0.2.1:443".parse()?, Duration::from_secs(1));
        let udp = UdpSocket::bind("127.0.0.1:0").and_then(|s| s.connect("192.0.2.1:53"));
        Ok(json(
            200,
            serde_json::json!({
                "seed": input.fixture["idSeed"], "version": version, "dns_failed": dns,
                "tcp": format!("{:?}", tcp.unwrap_err().kind()),
                "udp": format!("{:?}", udp.unwrap_err().kind())
            }),
        ))
    })
}
