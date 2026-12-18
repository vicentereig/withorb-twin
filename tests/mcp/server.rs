use crate::{
    common::{KEY, Options, Reply},
    control::Client,
};
use http_body_util::{BodyExt, Full};
use hyper::{Request, body::Bytes, client};
use hyper_util::rt::TokioIo;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{env, process::Command, time::Duration};

pub const NONE: &str = "twin-no-access";
pub const READ: &str = "twin-reader";
pub struct Server {
    client: Client,
    dir: tempfile::TempDir,
}

impl Server {
    pub fn start(trial: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let client = Client::launch(
            Some(&dir.path().join("twin.db")),
            json!({"run":"mcp","account":"synthetic","mode":"test"}),
        );
        let s = Self { dir, client };
        s.control(json!({"op":"initialize","revision":"synthetic-1","settings":{
            "keys":[KEY,READ,NONE],"permissions":{NONE:{},READ:{"resources":{"customers":"read","events":"read","prices":"read"}}},
            "flags":{"throttle":trial,"trial":trial}
        }}));
        s
    }
    pub fn control(&self, command: Value) {
        self.client.ok(command);
    }
    pub fn events(&self) -> Value {
        let db = Connection::open_with_flags(
            self.dir.path().join("twin.db"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let bytes: Vec<u8> = db
            .query_row("SELECT state FROM twin_v1 WHERE label=''", [], |r| r.get(0))
            .unwrap();
        serde_json::from_slice::<Value>(&bytes).unwrap()["outbox"].take()
    }
    pub fn rest(&self, path: &str, options: Options) -> Reply {
        self.client.twin.call(path, options)
    }
    pub fn base_url(&self) -> &str {
        self.client.twin.startup["baseUrl"].as_str().unwrap()
    }
    pub fn orb(&self, args: &[&str]) -> Value {
        let output = Command::new("orb")
            .env_clear()
            .env("PATH", env::var_os("PATH").unwrap())
            .env("ORB_BASE_URL", self.base_url())
            .env("ORB_API_KEY", KEY)
            .args(args)
            .output()
            .expect("install the orb CLI on PATH");
        assert!(output.status.success(), "{output:?}");
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(reply["success"], true);
        reply["data"].clone()
    }

    pub fn create(&self, name: &str) -> Value {
        let reply = self.rest(
            "/customers",
            Options {
                method: "POST",
                body: Some(
                    json!({"email":"mcp@example.invalid","name":name,"external_customer_id":name}),
                ),
                ..Default::default()
            },
        );
        assert_eq!(reply.status, 201);
        reply.body
    }
    pub fn post(&self, key: &str, body: Value, headers: &[(&str, &str)]) -> Reply {
        self.send("POST", key, &body.to_string(), headers)
    }
    pub fn send(&self, method: &str, key: &str, body: &str, headers: &[(&str, &str)]) -> Reply {
        let host = self
            .base_url()
            .strip_prefix("http://")
            .unwrap()
            .strip_suffix("/v1")
            .unwrap();
        let address: std::net::SocketAddr = host.parse().unwrap();
        assert!(address.ip().is_loopback());
        let mut req = Request::builder()
            .method(method)
            .uri("/mcp")
            .header("Host", host)
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json");
        if !key.is_empty() {
            req = req.header("Authorization", format!("Bearer {key}"));
        }
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let req = req
            .body(Full::new(Bytes::copy_from_slice(body.as_bytes())))
            .unwrap();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(5), async {
                    let socket = tokio::net::TcpStream::connect(address).await.unwrap();
                    let (mut client, conn) = client::conn::http1::handshake(TokioIo::new(socket))
                        .await
                        .unwrap();
                    tokio::spawn(conn);
                    let (parts, body) = client.send_request(req).await.unwrap().into_parts();
                    let bytes = body.collect().await.unwrap().to_bytes();
                    Reply {
                        status: parts.status.as_u16(),
                        headers: parts.headers,
                        body: if bytes.is_empty() {
                            Value::Null
                        } else {
                            serde_json::from_slice(&bytes).unwrap()
                        },
                    }
                })
                .await
                .unwrap()
            })
    }
    pub fn rpc(&self, key: &str, method: &str, params: Value) -> Reply {
        self.post(
            key,
            json!({"jsonrpc":"2.0","id":9,"method":method,"params":params}),
            &[],
        )
    }
    pub fn call(&self, key: &str, name: &str, args: Value, status: u16) -> Value {
        let reply = self.rpc(key, "tools/call", json!({"name":name,"arguments":args}));
        assert_eq!(reply.status, 200);
        assert_eq!(reply.body["jsonrpc"], "2.0");
        assert_eq!(reply.body["id"], 9);
        let result = &reply.body["result"];
        assert_eq!(result["isError"], status >= 400, "{name}");
        assert_eq!(result["content"][0]["type"], "text");
        let mut value: Value =
            serde_json::from_slice(result["content"][0]["text"].as_str().unwrap().as_bytes())
                .unwrap();
        assert_eq!(value["status"], status, "{name}");
        value["body"].take()
    }
}
