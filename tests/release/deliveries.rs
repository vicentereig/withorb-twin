//! Signed loopback deliveries. Only deliveries_private injects webhook fields.
//! All other cases observe events from the committed domain operations.
use super::*;
use std::collections::BTreeMap;

#[path = "deliveries/accounting.rs"]
mod accounting;
#[path = "deliveries/alerts.rs"]
mod alerts;
#[path = "deliveries/terms.rs"]
mod terms;

const APRIL: &str = "2026-04-01T00:00:00Z";
const MAY: &str = "2026-05-01T00:00:00Z";

fn id(v: &Value) -> &str {
    v["id"].as_str().expect("resource ID")
}

fn rows(v: &Value) -> &[Value] {
    v["data"].as_array().expect("collection")
}

fn project(resource: &Value, schema: &str) -> Value {
    let mut result = resource.clone();
    result.as_object_mut().unwrap().retain(|k, _| {
        API["components"]["schemas"][schema]["properties"]
            .get(k)
            .is_some()
    });
    result
}

fn summary(body: &Value) -> Value {
    let mut result = body.clone();
    result["payload_style"] = json!("standard");
    if let Some(sub) = body.get("subscription") {
        assert!(sub["price_intervals"].is_array());
        result["subscription"] = project(sub, "SubscriptionSummary");
        result["subscription"]["plan"] = project(&sub["plan"], "PlanMinified");
        result["subscription"]["customer"] = project(&sub["customer"], "CustomerMinified");
    } else {
        assert!(body["invoice"]["line_items"].is_array());
        result["invoice"] = project(&body["invoice"], "InvoiceSummary");
    }
    result
}

static SCHEMAS: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
    let mut root =
        json!({"properties":{}, "additionalProperties":false,"components":API["components"]});
    for (name, hook) in API["webhooks"].as_object().unwrap() {
        root["properties"][name] =
            hook["post"]["requestBody"]["content"]["application/json"]["schema"].clone();
    }
    // Same nullable legacy discount exception as the runtime and HTTP checks.
    root["components"]["schemas"]["DEPRECATED_InvoiceLevelDiscount"]["type"] = json!("object");
    jsonschema::options()
        .should_validate_formats(true)
        .build(&root)
        .unwrap()
});

struct Endpoint {
    style: &'static str,
    secret: String,
    recorder: receiver::Recorder,
}

struct Run<'a> {
    client: &'a control::Client,
    at: &'static str,
    endpoints: BTreeMap<String, Endpoint>,
    seen: usize,
    trace: Vec<Value>,
}

fn paired(wire: &str) -> bool {
    API["webhooks"].get(format!("{wire}.standard")).is_some()
}

fn run(name: &'static str, settings: Value, wires: &[&str], scenario: impl Fn(&mut Run)) {
    let client = control::Client::launch(
        None,
        json!({"run":name,"account":"synthetic","mode":"test"}),
    );
    let ready = client.ok(json!({"op":"initialize","revision":"synthetic-1","settings":settings}));
    let mut identity = client.twin.startup["fixture"].clone();
    if settings != json!({}) {
        let flags = settings.get("flags").cloned().unwrap_or_else(|| json!({}));
        let providers = settings
            .get("providers")
            .cloned()
            .unwrap_or_else(|| json!({}));
        identity["settings"] = json!([{}, flags, providers]);
    }
    let digest = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&identity).unwrap())
    );
    assert_eq!(ready["fingerprint"], digest);
    client.ok(json!({"op":"checkpoint","label":"clean"}));
    let execute = || {
        let mut s = Run {
            client: &client,
            at: START,
            endpoints: BTreeMap::new(),
            seen: 0,
            trace: vec![super::step(
                "fixture",
                START,
                &json!([settings, ready["fingerprint"]]),
                None,
            )],
        };
        assert_eq!(s.get("/ping")["response"], "pong");
        s.attach("expanded", wires);
        let standard: Vec<_> = wires.iter().copied().filter(|w| paired(w)).collect();
        if !standard.is_empty() {
            s.attach("standard", &standard);
        }
        scenario(&mut s);
        s.batch(&[]);
        s.trace
    };
    let first = execute();
    client.ok(json!({"op":"restore","label":"clean"}));
    audit::compare(name, &first, &execute()).unwrap();
    audit::finish(name, &first).unwrap();
}

impl Run<'_> {
    fn attach(&mut self, style: &'static str, wires: &[&str]) {
        let url = format!("https://deliveries.example.invalid/{style}");
        let ep = self.create(
            "/webhook_endpoints",
            json!({"url":url,"payload_style":style,"enabled_event_types":wires}),
        );
        assert_eq!(ep["enabled"], true);
        assert_eq!(ep["payload_style"], style);
        let endpoint = Endpoint {
            style,
            secret: ep["secret"].as_str().unwrap().to_owned(),
            recorder: receiver::Recorder::attach(self.client, &url, []),
        };
        assert!(self.endpoints.insert(id(&ep).into(), endpoint).is_none());
    }

    fn call(&mut self, method: &str, path: &str, body: Value, status: u16) -> Value {
        let verb = method.to_ascii_lowercase();
        let mut routes =
            API["paths"]
                .as_object()
                .unwrap()
                .iter()
                .filter_map(|(template, methods)| {
                    let op = methods.get(&verb)?["operationId"].as_str()?;
                    let mut parts = path.split('?').next()?.split('/');
                    for part in template.split('/') {
                        let actual = parts.next()?;
                        if !part.starts_with('{') && part != actual {
                            return None;
                        }
                    }
                    parts.next().is_none().then_some(op)
                });
        let op = routes.next().expect("unknown route");
        assert!(routes.next().is_none(), "ambiguous route");
        let reply = self.client.twin.call(
            path,
            common::Options {
                method,
                body: (!body.is_null()).then(|| body.clone()),
                ..Default::default()
            },
        );
        assert_eq!(reply.status, status, "{op} at {}", self.at);
        if status == 204 {
            assert!(reply.body.is_null());
        }
        assert!((200..300).contains(&reply.status));
        let mut normalized = reply.body.clone();
        if op == "create-webhook-endpoint" {
            assert!(
                normalized
                    .as_object_mut()
                    .unwrap()
                    .remove("secret")
                    .is_some()
            );
        }
        self.trace.push(super::step(
            op,
            self.at,
            &json!([method, path, body, reply.status, normalized]),
            Some("HTTP"),
        ));
        reply.body
    }
    fn create(&mut self, path: &str, body: Value) -> Value {
        self.call("POST", path, body, 201)
    }
    fn post(&mut self, path: &str, body: Value) -> Value {
        self.call("POST", path, body, 200)
    }
    fn put(&mut self, path: &str, body: Value) -> Value {
        self.call("PUT", path, body, 200)
    }
    fn get(&mut self, path: &str) -> Value {
        self.call("GET", path, Value::Null, 200)
    }
    fn control(&mut self, cmd: Value) -> Value {
        let reply = self.client.ok(cmd.clone());
        self.trace.push(super::step(
            cmd["op"].as_str().unwrap(),
            self.at,
            &json!([cmd, reply]),
            None,
        ));
        reply
    }
    fn advance(&mut self, to: &'static str) {
        self.at = to;
        self.control(json!({"op":"advance","to":to}));
    }

    // Consume every new HTTP attempt in scheduler order. Neither registering
    // the endpoint nor queuing the event can earn a delivery claim.
    #[track_caller]
    fn batch(&mut self, expected: &[&str]) -> BTreeMap<String, Value> {
        self.control(json!({"op":"drain","limit":1000}));
        let report = self.client.inspect();
        assert_eq!(report["now"], self.at);
        let attempts = report["attempts"].as_array().unwrap();
        let mut events = BTreeMap::new();
        for attempt in &attempts[self.seen..] {
            let Some(target) = attempt["endpoint_id"].as_str() else {
                continue;
            };
            let endpoint = &self.endpoints[target];
            assert_eq!(attempt["outcome"], "success");
            assert_eq!(attempt["status"], 204);
            assert_eq!(attempt["number"], 1);
            let capture = endpoint.recorder.next();
            let body = capture.checked(&endpoint.secret);
            assert_eq!(id(&body), id(attempt));
            assert_eq!(body["created_at"], attempt["at"]);
            assert_eq!(body["created_at"], self.at);
            assert_eq!(
                capture.timestamp,
                attempt["at"].as_str().unwrap().replace('Z', ".000Z")
            );
            assert_eq!(body["payload_style"], endpoint.style);
            let wire = body["type"].as_str().unwrap();
            assert!(expected.contains(&wire), "unexpected {wire}");
            let key = if endpoint.style == "standard" {
                format!("{wire}.standard")
            } else {
                wire.to_owned()
            };
            assert!(
                SCHEMAS.is_valid(&json!({key.clone():body})),
                "invalid {key}"
            );
            self.trace.push(super::step(
                &key,
                &capture.timestamp,
                &json!([attempt, body]),
                Some("Webhook"),
            ));
            assert!(
                events.insert(key.clone(), body).is_none(),
                "duplicate {key}"
            );
        }
        self.seen = attempts.len();
        for endpoint in self.endpoints.values() {
            endpoint.recorder.empty();
        }
        for &wire in expected {
            assert!(events.contains_key(wire), "missing {wire}");
            if paired(wire) {
                let standard = &events[&format!("{wire}.standard")];
                assert!(
                    standard == &summary(&events[wire]),
                    "incorrect summary for {wire}"
                );
            }
        }
        events
    }

    #[track_caller]
    fn event(&mut self, wire: &str) -> Value {
        self.batch(&[wire]).remove(wire).unwrap()
    }

    fn customer(&mut self) -> Value {
        self.create("/customers",
            json!({"external_customer_id":"buyer","name":"Buyer","email":"a@example.invalid","currency":"USD"}))
    }
    fn item(&mut self) -> Value {
        self.create("/items", json!({"name":"API"}))
    }
    fn plan(&mut self, name: &str, prices: Value) -> Value {
        self.create(
            "/plans",
            json!({"name":name,"currency":"USD","prices":prices}),
        )
    }
    fn subscribe(&mut self, plan: &Value) -> Value {
        self.create(
            "/subscriptions",
            json!({"external_customer_id":"buyer","plan_id":id(plan)}),
        )
    }
}

fn fee(item: &Value, name: &str) -> Value {
    json!({"price":{"name":name,"item_id":id(item),"model_type":"unit","cadence":"monthly",
           "billed_in_advance":true,"fixed_price_quantity":1,"unit_config":{"unit_amount":"60"}}})
}
