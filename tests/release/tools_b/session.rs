//! Exercise /mcp with separate synthetic read and write policies. The shared
//! discovery server has a fixed fixture, so start a client with scoped keys
//! and scripted local settlement. Use the same listener for REST observations.
use super::*;
use http_body_util::{BodyExt, Full};
use hyper::{Request, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use std::{net::SocketAddr, time::Duration};

const WRITE: &str = "twin-writer";
const READ: &str = tools::READ;

pub(super) struct Session {
    pub client: control::Client,
    pub at: &'static str,
    pub trace: Vec<Value>,
}

pub(super) fn run(name: &'static str, resources: &[&str], scenario: fn(&mut Session)) {
    let dir = tempfile::tempdir().unwrap();
    let client = control::Client::launch(
        Some(&dir.path().join("tools.db")),
        json!({"run":name,"account":"synthetic","mode":"test"}),
    );
    let mut permissions = json!({});
    for resource in resources {
        permissions[READ]["resources"][*resource] = json!("read");
        permissions[WRITE]["resources"][*resource] = json!("write");
    }
    let ready = client.ok(
        json!({"op":"initialize","revision":"synthetic-1","settings":{
            "keys":[common::KEY,READ,WRITE],"permissions":permissions,
            "providers":{"payments":{"outcomes":{"once":["succeeded"]}}}
        }}),
    );
    assert!(ready["fingerprint"].is_string());
    client.ok(json!({"op":"checkpoint","label":"clean"}));
    let mut s = Session {
        client,
        at: START,
        trace: vec![],
    };
    let execute = |s: &mut Session| {
        s.at = START;
        s.trace
            .push(super::step("fixture", START, &ready["fingerprint"], None));
        scenario(s);
        std::mem::take(&mut s.trace)
    };
    let first = execute(&mut s);
    s.client.ok(json!({"op":"restore","label":"clean"}));
    audit::compare(name, &first, &execute(&mut s)).unwrap();
    audit::finish(name, &first).unwrap();
}

impl Session {
    pub fn advance(&mut self, to: &'static str) {
        let result = self.client.ok(json!({"op":"advance","to":to}));
        self.at = to;
        self.trace.push(super::step("advance", to, &result, None));
    }

    pub fn drain(&mut self) {
        let result = self.client.ok(json!({"op":"drain","limit":200}));
        self.trace
            .push(super::step("drain", self.at, &result, None));
    }

    fn rpc(&self, key: &str, payload: &Value) -> Value {
        let host = self.client.twin.startup["baseUrl"]
            .as_str()
            .unwrap()
            .strip_prefix("http://")
            .unwrap()
            .strip_suffix("/v1")
            .unwrap();
        let addr: SocketAddr = host.parse().unwrap();
        assert!(addr.ip().is_loopback());
        let request = Request::post("/mcp")
            .header("Host", host)
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json")
            .header("Authorization", format!("Bearer {key}"))
            .body(Full::new(Bytes::from(serde_json::to_vec(payload).unwrap())))
            .unwrap();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(5), async {
                    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
                    let (mut client, conn) = http1::handshake(TokioIo::new(stream)).await.unwrap();
                    tokio::spawn(conn);
                    let response = client.send_request(request).await.unwrap();
                    assert_eq!(response.status(), 200);
                    let bytes = response.into_body().collect().await.unwrap().to_bytes();
                    serde_json::from_slice(&bytes).unwrap()
                })
                .await
                .unwrap()
            })
    }

    #[track_caller]
    pub fn scoped(&mut self, key: &str, name: &str, args: Value, expected: u16) -> Value {
        let id = self.trace.len() + 1;
        let reply = self.rpc(
            key,
            &json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":name,"arguments":args}}),
        );
        assert_eq!(reply["jsonrpc"], "2.0");
        assert_eq!(reply["id"], id);
        assert!(reply.get("error").is_none(), "{name}");
        let result = &reply["result"];
        let content = result["content"].as_array().unwrap();
        assert_eq!(content.len(), 1);
        assert_eq!(content[0]["type"], "text");
        let mut payload: Value =
            serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(payload["status"], expected, "{name}");
        let success = (200..300).contains(&expected);
        assert_eq!(result["isError"], !success, "{name}");
        assert!(payload.get("body").is_some());
        self.trace.push(super::step(
            name,
            self.at,
            &json!([key == READ, args, payload]),
            success.then_some("MCP"),
        ));
        payload["body"].take()
    }

    pub fn read(&mut self, name: &str, args: Value) -> Value {
        self.scoped(READ, name, args, 200)
    }
    pub fn create(&mut self, name: &str, args: Value) -> Value {
        self.scoped(WRITE, name, args, 201)
    }
    pub fn edit(&mut self, name: &str, args: Value) -> Value {
        self.scoped(WRITE, name, args, 200)
    }
    pub fn delete(&mut self, name: &str, args: Value) {
        assert_eq!(self.scoped(WRITE, name, args, 204), Value::Null);
    }

    #[track_caller]
    pub fn rest(&mut self, method: &str, path: &str, body: Value, expected: u16) -> Value {
        let op = operation(method, path);
        let reply = self.client.twin.call(
            path,
            common::Options {
                method,
                body: (!body.is_null()).then(|| body.clone()),
                ..Default::default()
            },
        );
        assert_eq!(reply.status, expected, "{op}");
        let mut normalized = reply.body.clone();
        if op == "create-webhook-endpoint" {
            assert!(
                normalized
                    .as_object_mut()
                    .unwrap()
                    .remove("secret")
                    .unwrap()
                    .is_string()
            );
        }
        self.trace.push(super::step(
            op,
            self.at,
            &json!([method, path, body, reply.status, normalized]),
            (200..300).contains(&reply.status).then_some("HTTP"),
        ));
        reply.body
    }
    pub fn get(&mut self, path: &str) -> Value {
        self.rest("GET", path, Value::Null, 200)
    }
    pub fn setup(&mut self, path: &str, body: Value) -> Value {
        self.rest("POST", path, body, 201)
    }
    pub fn post(&mut self, path: &str, body: Value) -> Value {
        self.rest("POST", path, body, 200)
    }
}

// Attribute the actual request. Literal segments (e.g. /licenses/usage)
// take precedence over parameters at the same position.
fn operation(method: &str, path: &str) -> &'static str {
    let path = path.split('?').next().unwrap();
    let verb = method.to_ascii_lowercase();
    let mut matched = API["paths"]
        .as_object()
        .unwrap()
        .iter()
        .filter_map(|(template, methods)| {
            let op = methods.get(&verb)?["operationId"].as_str()?;
            let mut parts = path.split('/');
            let mut rank = Vec::new();
            for part in template.split('/') {
                let actual = parts.next()?;
                let parameter = part.starts_with('{');
                if (parameter && actual.is_empty()) || (!parameter && part != actual) {
                    return None;
                }
                rank.push(parameter);
            }
            parts.next().is_none().then_some((rank, op))
        })
        .collect::<Vec<_>>();
    matched.sort_unstable();
    let (rank, op) = matched.first().expect("unmapped request");
    assert!(matched.get(1).is_none_or(|(other, _)| other != rank));
    op
}
