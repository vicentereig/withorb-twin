use super::*;
use hyper::{server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use orb_twin::{
    fixture,
    http::{App, Routes},
    runtime::{Active, Control, Runtime},
};
use std::{path::Path, sync::Arc};

pub struct Server {
    _runtime: tokio::runtime::Runtime,
    dir: tempfile::TempDir,
    pub(super) base: String,
    active: Active,
}

impl Server {
    pub fn open(db: Option<&Path>) -> Self {
        Self::with_keys(db, &[common::KEY])
    }

    pub fn with_keys(db: Option<&Path>, keys: &[&str]) -> Self {
        Self::configured(db, json!({"keys":keys}))
    }

    pub fn configured(db: Option<&Path>, settings: Value) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (base, active) = runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}/v1", listener.local_addr().unwrap());
            let mut routes = Routes::load().unwrap();
            register(&mut routes).unwrap();
            let active = Control::start(
                fixture::load(Default::default()).unwrap(),
                base.clone(),
                Some(&dir.path().join("ctl")),
                db,
            )
            .unwrap();
            let app = Arc::new(App {
                routes,
                active: active.clone(),
            });
            tokio::spawn(async move {
                while let Ok((socket, _)) = listener.accept().await {
                    let app = app.clone();
                    tokio::spawn(async move {
                        let _ = http1::Builder::new()
                            .serve_connection(
                                TokioIo::new(socket),
                                service_fn(move |req| app.clone().serve(req)),
                            )
                            .await;
                    });
                }
            });
            (base, active)
        });
        let s = Self {
            dir,
            base,
            active,
            _runtime: runtime,
        };
        s.control(json!({"op":"initialize","revision":"synthetic-1","settings":settings}));
        s
    }
    pub fn runtime(&self) -> &Runtime {
        self.active.get().unwrap()
    }
    pub fn control(&self, command: Value) -> Value {
        let v = control::exchange(
            &self.dir.path().join("ctl/control.sock"),
            json!({"scope":{"run":"ledger","account":"synthetic","mode":"test"},"command":command}),
        );
        assert!(v.get("error").is_none(), "{v}");
        v
    }
    pub fn call(
        &self,
        method: &str,
        path: &str,
        body: Value,
        headers: &[(&str, &str)],
        status: u16,
    ) -> common::Reply {
        let r = common::request(
            &self.base,
            path,
            common::Options {
                method,
                body: (!body.is_null()).then_some(body),
                headers,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r.status, status, "{method} {path}: {r:?}");
        r
    }
    pub fn get(&self, path: &str) -> Value {
        self.call("GET", path, Value::Null, &[], 200).body
    }
    pub fn post(&self, path: &str, body: Value) -> Value {
        self.call("POST", path, body, &[], 201).body
    }
    pub fn customer(&self, name: &str) -> String {
        let c=self.post("/customers",json!({"name":"Synthetic","email":"a@example.invalid","currency":"USD","external_customer_id":name}));
        format!("/customers/{}", c["id"].as_str().unwrap())
    }
    pub fn entry(&self, c: &str, body: Value) -> Value {
        self.post(&format!("{c}/credits/ledger_entry"), body)
    }
    pub fn balance(&self, c: &str) -> Value {
        self.get(&format!("{c}/credits/balance"))
    }
    pub fn cash(&self, c: &str, kind: &str, amount: &str) -> Value {
        self.call(
            "POST",
            &format!("{c}/balance_transactions"),
            json!({"amount":amount,"type":kind}),
            &[],
            200,
        )
        .body
    }
    pub fn invoices(&self) -> Vec<Value> {
        self.runtime()
            .read(|s| {
                Ok(s.resources
                    .iter()
                    .filter_map(|(k, v)| k.starts_with("customer.invoice.").then_some(v.clone()))
                    .collect())
            })
            .unwrap()
    }
    pub fn delete(&self, path: &str) {
        self.call("DELETE", path, Value::Null, &[], 204);
    }
}
