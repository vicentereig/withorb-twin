//! No proxy environment, redirects or arbitrary endpoints. Only Docker's
//! private service alias may use a resolver. Storage is always loopback.
use http_body_util::{BodyExt, Full};
use hyper::{Request, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddrV4, TcpStream, ToSocketAddrs},
    time::Duration,
};

pub struct Endpoint {
    addr: SocketAddrV4,
    host: String,
    prefix: String,
}

impl Endpoint {
    pub fn api(url: &str) -> Self {
        let host = url
            .strip_prefix("http://")
            .unwrap()
            .strip_suffix("/v1")
            .unwrap();
        let addr = if host == "twin:8081" {
            let mut addresses = host.to_socket_addrs().unwrap();
            let Some(std::net::SocketAddr::V4(addr)) = addresses.next() else {
                panic!("missing private service address")
            };
            assert!(addr.ip().is_private() && addresses.next().is_none());
            addr
        } else {
            loopback(host)
        };
        Self {
            addr,
            host: host.into(),
            prefix: "/v1".into(),
        }
    }

    pub fn storage(url: &str) -> Self {
        let (host, token) = url
            .strip_prefix("http://")
            .unwrap()
            .split_once('/')
            .unwrap();
        assert_eq!(token.len(), 32);
        Self {
            addr: loopback(host),
            host: host.into(),
            prefix: format!("/{token}"),
        }
    }

    pub fn send(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
        status: u16,
    ) -> Bytes {
        assert!(path.starts_with('/') && !path.starts_with("//"));
        let mut req = Request::builder()
            .method(method)
            .uri(format!("{}{path}", self.prefix))
            .header("Host", &self.host);
        for &(name, value) in headers {
            req = req.header(name, value);
        }
        let req = req
            .body(Full::new(Bytes::copy_from_slice(body.as_bytes())))
            .unwrap();
        let response = async {
            let stream = tokio::net::TcpStream::connect(self.addr).await.unwrap();
            let (mut client, connection) = http1::handshake(TokioIo::new(stream)).await.unwrap();
            tokio::spawn(connection);
            let result = client.send_request(req).await.unwrap();
            assert_eq!(result.status(), status, "{method} {path}");
            result.into_body().collect().await.unwrap().to_bytes()
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(8), response)
                    .await
                    .unwrap()
            })
    }

    pub fn call(&self, path: &str, data: Value, status: u16) -> Value {
        let (method, body) = if data.is_null() {
            ("GET", String::new())
        } else {
            ("POST", data.to_string())
        };
        let raw = self.send(
            method,
            path,
            &[
                ("Authorization", "Bearer twin-synthetic-test"),
                ("Content-Type", "application/json"),
            ],
            &body,
            status,
        );
        serde_json::from_slice(&raw).unwrap()
    }

    pub fn get(&self, path: &str) -> Value {
        self.call(path, Value::Null, 200)
    }

    pub fn lose_ingest_response(&self, payload: &Value) {
        let timeout = Duration::from_secs(8);
        let mut stream = TcpStream::connect_timeout(&self.addr.into(), timeout).unwrap();
        stream.set_read_timeout(Some(timeout)).unwrap();
        stream.set_write_timeout(Some(timeout)).unwrap();
        let body = payload.to_string();
        write!(
            stream,
            "POST /v1/ingest HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer twin-synthetic-test\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            self.host,
            body.len()
        )
        .unwrap();
        // The dispatcher commits before writing. Disconnect before receiving
        // even the status code, then check the committed event independently.
        stream.read_exact(&mut [0]).unwrap();
    }

    pub fn ping(&self) {
        assert!(self.get("/ping")["response"].is_string());
        self.send("GET", "/ping", &[], "", 401);
        self.send(
            "GET",
            "/ping",
            &[("Authorization", "Bearer wrong")],
            "",
            401,
        );
        self.call("/v1/ping", Value::Null, 404);
    }
}

fn loopback(host: &str) -> SocketAddrV4 {
    let addr: SocketAddrV4 = host.parse().expect("only literal loopback allowed");
    assert_eq!(addr.ip(), &Ipv4Addr::LOCALHOST);
    assert_ne!(addr.port(), 0);
    addr
}
