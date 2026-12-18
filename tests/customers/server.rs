use crate::{
    common::{Options, Reply, request},
    control,
};
use hyper::{Method, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use orb_twin::{
    customers, fixture,
    http::{self, App, Routes},
    runtime::{Active, Control, State},
};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

// Register just the two downstream fixture reads next to the production
// customer module. The regular response validator also checks the fixtures.
fn routes() -> anyhow::Result<Routes> {
    let mut routes = Routes::load()?;
    customers::register(&mut routes)?;
    for path in ["/invoices/{invoice_id}", "/subscriptions/{subscription_id}"] {
        routes.add(Method::GET, path, |input, state| {
            let (field, id) = input.params.first_key_value().unwrap();
            let kind = field.strip_suffix("_id").unwrap();
            Ok(
                match state.resources.get(&format!("customer.{kind}.{id}")) {
                    Some(row) => http::json(200, row.clone()),
                    None => http::problem(404, "resource-not-found", "Missing linked resource"),
                },
            )
        })?;
    }
    Ok(routes)
}

pub struct Server {
    _runtime: tokio::runtime::Runtime,
    dir: tempfile::TempDir,
    scope: Value,
    pub base: String,
    active: Active,
}

impl Server {
    pub fn start() -> Self {
        Self::new(None, "synthetic", "test", json!({}))
    }

    pub fn new(db: Option<&Path>, account: &str, mode: &str, settings: Value) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let scope = json!({"run":"customers","account":account,"mode":mode});
        let (base, active) = runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}/v1", listener.local_addr().unwrap());
            let startup = fixture::load(Default::default()).unwrap();
            let active =
                Control::start(startup, base.clone(), Some(&dir.path().join("ctl")), db).unwrap();
            let app = Arc::new(App {
                active: active.clone(),
                routes: routes().unwrap(),
            });
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let app = app.clone();
                    tokio::spawn(async move {
                        let _ = http1::Builder::new()
                            .serve_connection(
                                TokioIo::new(stream),
                                service_fn(move |req| app.clone().serve(req)),
                            )
                            .await;
                    });
                }
            });
            (base, active)
        });
        let server = Self {
            dir,
            scope,
            base,
            active,
            _runtime: runtime,
        };
        server.control(json!({"op":"initialize","revision":"synthetic-1","settings":settings}));
        server
    }

    pub fn control(&self, command: Value) -> Value {
        let result = control::exchange(
            &self.dir.path().join("ctl/control.sock"),
            json!({"scope":self.scope,"command":command}),
        );
        assert!(result.get("error").is_none(), "{result}");
        result
    }

    pub fn seed(&self, insert: impl FnOnce(&mut State)) {
        self.active
            .get()
            .unwrap()
            .transaction(|s| {
                insert(s);
                Ok(())
            })
            .unwrap();
    }

    pub fn events(&self) -> Vec<Value> {
        self.active
            .get()
            .unwrap()
            .read(|s| {
                Ok(serde_json::to_value(s)?["outbox"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|event| event["payload"].clone())
                    .collect())
            })
            .unwrap()
    }

    pub fn call(&self, path: &str, options: Options) -> Reply {
        request(&self.base, path, options).unwrap()
    }

    pub fn get(&self, path: &str) -> Reply {
        self.call(path, Options::default())
    }

    pub fn send(&self, method: &str, path: &str, body: Value, headers: &[(&str, &str)]) -> Reply {
        self.call(
            path,
            Options {
                method,
                body: (!body.is_null()).then_some(body),
                headers,
                ..Default::default()
            },
        )
    }

    pub fn create(&self, fields: Value) -> Value {
        let reply = self.send("POST", "/customers", body(fields), &[]);
        assert_eq!(reply.status, 201, "{reply:?}");
        reply.body
    }

    pub fn edit(&self, path: &str, body: Value) -> Reply {
        let reply = self.send("PUT", path, body, &[]);
        if reply.status == 200 {
            let other = match reply.body["external_customer_id"].as_str() {
                Some(alias) if !path.starts_with("/customers/external_customer_id/") => {
                    let segment = percent_encoding::utf8_percent_encode(
                        alias,
                        percent_encoding::NON_ALPHANUMERIC,
                    );
                    format!("/customers/external_customer_id/{segment}")
                }
                _ => self::path(&reply.body),
            };
            let read = self.get(&other);
            assert_eq!(read.status, 200, "{other}");
            assert_eq!(read.body, reply.body, "{other}");
        }
        reply
    }

    pub fn delete(&self, path: &str) -> Reply {
        self.send("DELETE", path, Value::Null, &[])
    }
}

pub fn body(fields: Value) -> Value {
    let mut body = json!({"name":"Synthetic","email":"customer@example.invalid"});
    body.as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    body
}

pub fn path(row: &Value) -> String {
    format!("/customers/{}", row["id"].as_str().unwrap())
}

pub fn problem(reply: Reply, status: u16, kind: &str) {
    assert_eq!(reply.status, status, "{reply:?}");
    assert_eq!(reply.body["status"], status);
    if kind == "request-validation-errors" {
        assert!(
            reply.body["validation_errors"]
                .as_array()
                .is_some_and(|v| !v.is_empty())
        );
    }
    assert_eq!(
        reply.body["type"],
        format!("https://docs.withorb.com/reference/error-responses#{status}-{kind}")
    );
}
