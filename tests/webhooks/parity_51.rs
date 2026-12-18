//! Synthetic loopback probes. Endpoint secrets are never persisted in tapes.
use super::*;

#[test]
fn rejected_registrations_leave_an_empty_registry() {
    let tape = serde_json::from_str(include_str!("../parity/51/rejections.json")).unwrap();
    let mut plan = vec![];
    for body in [
        json!({"url":"http://a.example.invalid/hook"}),
        json!({"url":B,"enabled_event_types":["invoice.issued","invoice.issued"]}),
        json!({"url":B,"enabled_event_types":["invoice.issued.standard"]}),
    ] {
        plan.push((
            0,
            json!({"account":"synthetic","method":"POST","target":BASE,
                            "headers":{},"body":body}),
        ));
        plan.push((
            0,
            json!({"account":"synthetic","method":"GET",
                            "target":"/webhook_endpoints?limit=1","headers":{}}),
        ));
    }
    strict::replay("WEBHOOKS-01", &tape, &plan).unwrap();
}

#[test]
fn committed_customer_snapshots_survive_out_of_order_retry() {
    let c = Client::start(None, scope());
    let endpoint = create(
        &c,
        json!({"url":A,"enabled_event_types":["customer.created","customer.edited"]}),
    );
    let original = Recorder::attach(&c, A, [500]);
    let replacement = Recorder::attach(&c, B, [204, 204]);
    let customer = |headers| {
        c.twin.call(
            "/customers",
            Options {
                method: "POST",
                headers,
                body: Some(json!({"name":"Before","email":"a@example.invalid"})),
                ..Options::default()
            },
        )
    };
    let preview = customer(&[("Dry-Run", "True")]);
    assert_eq!(preview.status, 201);
    assert_eq!(preview.headers["orb-dry-run"], "true");
    assert_eq!(call(&c, "GET", "/customers", None, 200)["data"], json!([]));
    drain(&c);
    original.empty();

    let key = [("Idempotency-Key", "buyer")];
    let created = customer(&key);
    assert_eq!(created.status, 201);
    let customer_path = format!("/customers/{}", created.body["id"].as_str().unwrap());
    let current = || call(&c, "GET", &customer_path, None, 200);
    assert_eq!(current(), created.body);
    assert_eq!(drain(&c)["next_due"], "2026-03-01T00:00:05Z");
    let initial = original.next();
    let first = initial.checked(secret(&endpoint));
    assert_eq!(first["type"], "customer.created");
    assert_eq!(first["customer"], created.body);

    // Probe a URL change during backoff. The twin resolves the URL at dispatch.
    let edited = call(&c, "PUT", &path(&endpoint), Some(json!({"url":B})), 200);
    assert_eq!(edited["url"], B);
    assert_eq!(
        edited["enabled_event_types"],
        endpoint["enabled_event_types"]
    );
    assert_eq!(call(&c, "GET", &path(&endpoint), None, 200), edited);

    // The disabled hierarchy check runs after the tentative customer write.
    let error = call(
        &c,
        "PUT",
        &customer_path,
        Some(json!({"name":"Discard",
        "hierarchy":{"parent_customer_id":"unavailable"}})),
        404,
    );
    assert_eq!(
        error["type"],
        "https://docs.withorb.com/reference/error-responses#404-feature-not-available"
    );
    assert_eq!(current(), created.body);
    drain(&c);
    replacement.empty();
    let now = call(&c, "PUT", &customer_path, Some(json!({"name":"Now"})), 200);
    assert_eq!(now["name"], "Now");
    assert_eq!(current(), now);
    let replay = customer(&key);
    assert_eq!(replay.status, 201);
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    assert_eq!(replay.body, created.body);
    assert_eq!(
        call(&c, "GET", "/customers", None, 200)["data"],
        json!([now])
    );
    drain(&c);
    let update = replacement.next().checked(secret(&endpoint));
    assert_eq!(update["type"], "customer.edited");
    assert_eq!(
        update["properties"]["previous_attributes"],
        json!({"name":created.body["name"]})
    );
    assert_eq!(update["customer"], current());
    replacement.empty();

    advance(&c, "2026-03-01T00:00:05Z");
    let retry = replacement.next();
    assert_eq!(retry.raw, initial.raw);
    assert_ne!(retry.signature, initial.signature);
    let last = retry.checked(secret(&endpoint));
    // A consumer receiving the edit first must not revert to the old snapshot.
    let mut seen = BTreeSet::new();
    let mut applied = Vec::new();
    for message in [&update, &last, &first] {
        if seen.insert(message["id"].as_str().unwrap()) {
            applied.push(current()["name"].clone());
        }
    }
    assert_eq!(applied, ["Now", "Now"]);
    assert_eq!(c.inspect()["pending"], json!([]));
    original.empty();
    replacement.empty();
}

#[test]
fn a_filter_edit_selects_new_events_without_losing_the_pending_retry() {
    let c = Client::start(None, scope());
    let register = |url| {
        create(
            &c,
            json!({"url":url,"enabled_event_types":["customer.created"]}),
        )
    };
    let failing = register(A);
    let healthy = register(B);
    let a = Recorder::attach(&c, A, [500; 8]);
    let b = Recorder::attach(&c, B, [204, 204]);
    let buyer = |name| {
        call(
            &c,
            "POST",
            "/customers",
            Some(json!({
                "name":name, "email":format!("{name}@example.invalid")
            })),
            201,
        )
    };
    let first = buyer("first");
    assert_eq!(drain(&c)["count"], 2);
    let initial = a.next();
    assert_eq!(initial.checked(secret(&failing))["customer"], first);
    assert_eq!(b.next().checked(secret(&healthy))["customer"], first);

    // Twin-only routing policy. The pending event retains its destination
    // selection, while a later customer creation skips the edited endpoint.
    let url = path(&failing);
    let edited = call(
        &c,
        "PUT",
        &url,
        Some(json!({
            "enabled_event_types":["customer.edited"]
        })),
        200,
    );
    assert_eq!(edited["enabled_event_types"], json!(["customer.edited"]));
    assert_eq!(call(&c, "GET", &url, None, 200), edited);
    let second = buyer("second");
    assert_eq!(drain(&c)["count"], 1);
    assert_eq!(b.next().checked(secret(&healthy))["customer"], second);
    a.empty();

    // Pinned delivery guide, sources/llms-full.txt 16308–16320.
    let mut due: Instant = "2026-03-01T00:00:00Z".parse().unwrap();
    let mut signatures = BTreeSet::from([initial.signature]);
    for delay in [5, 300, 1800, 7200, 18000, 36000, 36000] {
        due += TimeDelta::seconds(delay);
        let at = due.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        assert_eq!(advance(&c, &at)["count"], 1);
        let retry = a.next();
        retry.checked(secret(&failing));
        assert_eq!(retry.timestamp.parse::<Instant>().unwrap(), due);
        assert_eq!(retry.raw, initial.raw);
        assert!(signatures.insert(retry.signature));
    }
    let trace = c.inspect();
    assert_eq!(trace["pending"], json!([]));
    assert_eq!(
        trace["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["endpoint_id"] == failing["id"] && t["status"] == 500)
            .count(),
        8
    );
    assert_eq!(advance(&c, "2026-03-05T00:00:00Z")["count"], 0);
    a.empty();
    b.empty();
    assert_eq!(call(&c, "GET", &url, None, 200), edited);
    assert_eq!(
        call(&c, "GET", "/customers", None, 200)["data"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn separate_issuance_filters_and_threshold_reference_one_persisted_partial() {
    let c = Client::start(None, scope());
    let summary_url = "https://summary.example.invalid/hook";
    let expanded = create(
        &c,
        json!({"url":A,"payload_style":"expanded",
        "enabled_event_types":["invoice.issued"]}),
    );
    let standard = create(
        &c,
        json!({"url":B,"payload_style":"standard",
        "enabled_event_types":["subscription.invoicing_threshold_exceeded","invoice.issued"]}),
    );
    let summary = create(
        &c,
        json!({"url":summary_url,"payload_style":"expanded",
        "enabled_event_types":["invoice.issued_summary"]}),
    );
    let a = Recorder::attach(&c, A, [500, 204]);
    let b = Recorder::attach(&c, B, [204, 204]);
    let light = Recorder::attach(&c, summary_url, [204]);
    let post = |target, body| call(&c, "POST", target, Some(body), 201);
    post(
        "/customers",
        json!({"external_customer_id":"buyer","name":"Buyer","email":"a@example.invalid","currency":"USD"}),
    );
    let item = post("/items", json!({"name":"API"}));
    let metric = post(
        "/metrics",
        json!({"name":"Calls","item_id":item["id"],"description":null,
        "sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}),
    );
    let plan = post(
        "/plans",
        json!({"name":"Team","currency":"USD","prices":[{"price":{
        "name":"API","cadence":"monthly","item_id":item["id"],"model_type":"unit",
        "billable_metric_id":metric["id"],"unit_config":{"unit_amount":"0.29"}}}]}),
    );
    let sub = post(
        "/subscriptions",
        json!({"plan_id":plan["id"],"external_customer_id":"buyer",
        "invoicing_threshold":"10.73"}),
    );
    let ingest = |key, units| {
        let reply = call(
            &c,
            "POST",
            "/ingest",
            Some(json!({"events":[{
            "event_name":"calls","timestamp":"2026-03-01T00:00:00Z","external_customer_id":"buyer",
            "idempotency_key":key,"properties":{"units":units}}]})),
            200,
        );
        assert_eq!(reply["validation_failed"], json!([]));
        drain(&c);
    };
    ingest("below", 36);
    a.empty();
    b.empty();
    light.empty();
    assert_eq!(call(&c, "GET", "/invoices", None, 200)["data"], json!([]));
    ingest("exact", 1);
    let initial = a.next();
    let issue = initial.checked(secret(&expanded));
    assert_eq!(issue["type"], "invoice.issued");
    assert_eq!(issue["payload_style"], "expanded");
    let pair = [
        b.next().checked(secret(&standard)),
        b.next().checked(secret(&standard)),
    ];
    let find = |wire: &str| pair.iter().find(|e| e["type"] == wire).unwrap();
    let crossing = find("subscription.invoicing_threshold_exceeded");
    let short = find("invoice.issued");
    let separate = light.next().checked(secret(&summary));
    assert_eq!(short["payload_style"], "standard");
    assert_eq!(separate["type"], "invoice.issued_summary");
    assert_eq!(separate["payload_style"], "expanded");
    assert_eq!(short["id"], issue["id"]);
    assert_ne!(separate["id"], issue["id"]);
    assert_eq!(crossing["subscription"]["id"], sub["id"]);
    let p = &crossing["properties"];
    assert_eq!(p["threshold_invoice_created"], true);
    assert_eq!(p["invoicing_threshold"], "10.73");
    assert_eq!(p["evaluated_amount"], "10.73");
    let bill_path = format!("/invoices/{}", p["invoice_id"].as_str().unwrap());
    let bill = call(&c, "GET", &bill_path, None, 200);
    assert_eq!(bill["id"], p["invoice_id"]);
    assert_eq!(bill["status"], "issued");
    assert_eq!(bill["invoice_source"], "partial");
    assert_eq!(bill["currency"], "USD");
    assert_eq!(bill["total"], "10.73");
    assert_eq!(bill["line_items"].as_array().unwrap().len(), 1);
    assert_eq!(issue["invoice"]["line_items"], bill["line_items"]);
    for e in [&issue, short, &separate] {
        assert_eq!(e["invoice"]["id"], bill["id"]);
        assert_eq!(e["invoice"]["total"], bill["total"]);
        assert_eq!(e["properties"]["automatically_marked_as_paid"], false);
    }
    assert_eq!(short["invoice"], separate["invoice"]);
    for k in ["line_items", "subtotal", "discounts", "minimum", "maximum"] {
        assert!(short["invoice"].get(k).is_none());
    }
    // Change the projection while the full invoice is waiting for its retry.
    let edited = call(
        &c,
        "PUT",
        &path(&expanded),
        Some(json!({"payload_style":"standard"})),
        200,
    );
    assert_eq!(edited["payload_style"], "standard");
    assert_eq!(call(&c, "GET", &path(&expanded), None, 200), edited);
    ingest("exact", 1);
    a.empty();
    advance(&c, "2026-03-01T00:00:05Z");
    let retry = a.next();
    retry.checked(secret(&expanded));
    assert_eq!(retry.raw, initial.raw);
    assert_ne!(retry.signature, initial.signature);
    a.empty();
    b.empty();
    light.empty();
    let readback = call(&c, "GET", &bill_path, None, 200);
    let list = call(&c, "GET", "/invoices", None, 200);
    strict::compare(
        "WEBHOOKS-06",
        2,
        &retry.timestamp,
        &json!({"invoice":bill,"invoices":[bill]}),
        &json!({"invoice":readback,"invoices":list["data"]}),
    )
    .unwrap();
}
