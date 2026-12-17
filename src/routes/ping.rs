use crate::http::{Routes, json};
use hyper::Method;

pub fn register(routes: &mut Routes) -> anyhow::Result<()> {
    routes.add(Method::GET, "/ping", |_, _| {
        Ok(json(200, serde_json::json!({"response": "pong"})))
    })
}
