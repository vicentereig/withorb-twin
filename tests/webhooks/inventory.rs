use super::*;

// Construct minimal synthetic expanded resources from the archived schemas.
// Only the sender renders the standard projections. Validate actual captured
// envelopes independently, including properties not constrained by enums.
fn sample(api: &Value, schema: &Value) -> Value {
    if let Some(reference) = schema["$ref"].as_str() {
        return sample(
            api,
            api.pointer(reference.strip_prefix('#').unwrap()).unwrap(),
        );
    }
    if let Some(value) = schema["enum"].get(0) {
        return value.clone();
    }
    if let Some(options) = schema["oneOf"].as_array() {
        if options.iter().any(|o| o["type"] == "null") {
            return Value::Null;
        }
        return sample(api, &options[0]);
    }
    match schema["type"].as_str().unwrap() {
        "object" => {
            let mut object = json!({});
            for key in schema["required"].as_array().into_iter().flatten() {
                let key = key.as_str().unwrap();
                object[key] = sample(api, &schema["properties"][key]);
            }
            // The deprecated discount branch is unconstrained, so null
            // matches both oneOf branches. Use a real discount shape.
            if schema["title"] == "Invoice" {
                let discount = sample(api, &api["components"]["schemas"]["PercentageDiscount"]);
                object["discount"] = discount.clone();
                object["discounts"] = json!([discount]);
            }
            object
        }
        "array" => json!([]),
        "boolean" => json!(false),
        "number" | "integer" => json!(1),
        "string" => match schema["format"].as_str() {
            Some("date") => json!("2026-03-01"),
            Some("date-time") => json!("2026-03-01T00:00:00Z"),
            _ => json!("synthetic"),
        },
        _ => panic!("missing synthetic sample for {schema}"),
    }
}

#[test]
fn captures_the_complete_pinned_inventory() {
    let api: Value =
        serde_json::from_slice(include_bytes!("../../sources/orb-openapi.json")).unwrap();
    let hooks = api["webhooks"].as_object().unwrap();
    let expected: BTreeSet<_> = include_str!("../../spec/webhooks.tsv")
        .lines()
        .skip(1)
        .map(|line| line.split('\t').nth(1).unwrap())
        .collect();
    let coverage: BTreeSet<_> = include_str!("../../planning/coverage.tsv")
        .lines()
        .filter_map(|line| {
            let columns = line.split('\t').collect::<Vec<_>>();
            (columns[0] == "Webhook" && columns[3] == "ORB-22").then_some(columns[1])
        })
        .collect();
    assert_eq!(coverage, expected);
    assert_eq!(expected.len(), 127);
    assert_eq!(
        hooks.keys().map(String::as_str).collect::<BTreeSet<_>>(),
        expected
    );
    let mut schemas =
        json!({"properties":{}, "additionalProperties":false,"components":api["components"]});
    let mut paired = Vec::new();
    for (key, hook) in hooks {
        schemas["properties"][key] =
            hook["post"]["requestBody"]["content"]["application/json"]["schema"].clone();
        if let Some(wire) = key.strip_suffix(".standard") {
            paired.push(wire);
        }
    }
    assert_eq!(paired.len(), 36);
    let validator = jsonschema::options()
        .should_validate_formats(true)
        .build(&schemas)
        .unwrap();
    for key in &expected {
        let generated = sample(&api, &schemas["properties"][*key]);
        validator.validate(&json!({*key:generated})).unwrap();
    }
    let c = Client::start(None, scope());
    let expanded = create(&c, json!({"url":A,"payload_style":"expanded"}));
    let standard = create(&c, json!({"url":B,"enabled_event_types":paired}));
    let a = Recorder::attach(&c, A, []);
    let b = Recorder::attach(&c, B, []);
    let mut received = BTreeSet::new();
    let mut wires = BTreeSet::new();
    for name in expected
        .iter()
        .copied()
        .filter(|key| !key.ends_with(".standard"))
    {
        let mut fields = sample(&api, &schemas["properties"][name]);
        for key in ["id", "type", "created_at", "payload_style"] {
            fields.as_object_mut().unwrap().remove(key);
        }
        if name == "subscription.created" {
            fields["subscription"]["plan"] = sample(&api, &api["components"]["schemas"]["Plan"]);
        }
        let result = c.call(json!({"op":"webhook","event_type":name,"fields":fields}));
        assert!(
            result["event_id"].is_string(),
            "Rejected synthetic {name}: {result}"
        );
        let double = paired.contains(&name);
        assert_eq!(drain(&c)["count"], if double { 2 } else { 1 });
        for (recorder, endpoint, style) in
            [(&a, &expanded, "expanded"), (&b, &standard, "standard")]
        {
            if style == "standard" && !double {
                continue;
            }
            let key = if style == "expanded" {
                name.to_owned()
            } else {
                format!("{name}.standard")
            };
            let body = recorder.next().checked(secret(endpoint));
            assert_eq!(body["id"], result["event_id"]);
            assert_eq!(body["type"], name);
            assert_eq!(body["payload_style"], style);
            assert_eq!(body["created_at"], "2026-03-01T00:00:00Z");
            assert!(body["properties"].is_object());
            validator.validate(&json!({key.clone():body})).unwrap();
            if style == "expanded" {
                assert!(
                    fields
                        .as_object()
                        .unwrap()
                        .iter()
                        .all(|(k, v)| body[k] == *v)
                );
            } else if name.starts_with("subscription.") {
                let sub = &body["subscription"];
                assert_eq!(sub.as_object().unwrap().len(), 9);
                assert_eq!(sub["customer"].as_object().unwrap().len(), 2);
                if name == "subscription.created" {
                    assert!(sub["plan"]["id"].is_string());
                    assert!(sub["plan"].get("prices").is_none());
                }
            } else {
                for k in ["line_items", "subtotal", "discounts", "minimum", "maximum"] {
                    assert!(body["invoice"].get(k).is_none());
                }
            }
            assert!(received.insert(key));
            wires.insert(body["type"].as_str().unwrap().to_string());
        }
    }
    a.empty();
    b.empty();
    assert_eq!(wires.len(), 91);
    assert_eq!(
        received.iter().map(String::as_str).collect::<BTreeSet<_>>(),
        expected
    );
}
