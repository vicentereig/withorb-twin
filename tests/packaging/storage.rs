use super::*;

struct Storage<'a> {
    endpoint: Endpoint,
    queue: &'a str,
}

impl Storage<'_> {
    fn object(&self, method: &str, key: &str, body: &str, status: u16) -> Vec<u8> {
        self.endpoint.send(method, key, &[], body, status).to_vec()
    }

    fn queue(&self, action: &str, mut payload: Value) -> Value {
        payload["QueueUrl"] = json!(self.queue);
        let bytes = self.endpoint.send(
            "POST",
            "/",
            &[
                ("Content-Type", "application/x-amz-json-1.0"),
                ("X-Amz-Target", &format!("AmazonSQS.{action}")),
            ],
            &payload.to_string(),
            200,
        );
        serde_json::from_slice(&bytes).unwrap()
    }

    fn pending(&self, count: &str) {
        let reply = self.queue("GetQueueAttributes", json!({}));
        let attrs = &reply["Attributes"];
        assert_eq!(attrs["ApproximateNumberOfMessagesNotVisible"], count);
        assert_eq!(attrs["ApproximateNumberOfMessages"], "0");
    }
}

pub(super) fn deliver(private: &Private, s3: &Value, source: &str, api: &Endpoint) {
    let store = Storage {
        endpoint: Endpoint::storage(s3["endpoint"].as_str().unwrap()),
        queue: s3["queueUrl"].as_str().unwrap(),
    };
    let arn = "arn:aws:sqs:eu-west-1:000000000000:events";
    let attrs = store.queue("GetQueueAttributes", json!({"AttributeNames":["All"]}));
    assert_eq!(attrs["Attributes"]["QueueArn"], arn);
    let config =
        String::from_utf8(store.object("GET", "/source-bucket?notification", "", 200)).unwrap();
    assert!(config.contains(arn) && config.contains("s3:ObjectCreated:*"));
    let row = json!({"id":EVENT,"action":"calls","external_customer_id":"a",
        "timestamp":START,"units":13,"label":"003"});
    let mut invalid = row.clone();
    invalid["id"] = json!("invalid");
    invalid["units"] = json!({"nested":true});
    let key = format!("/source-bucket/incoming/march/usage.{source}");
    let payload = match source {
        "jsonl" => format!("{row}\n"),
        "csv" => format!(
            "id,action,external_customer_id,timestamp,units,label\r\n{EVENT},calls,a,{START},13,003\r\n"
        ),
        _ => unreachable!(),
    };
    private.command(
        json!({"op":"arrange","operation":"s3_ack","outcomes":["success","success","timeout"]}),
    );
    store.object("PUT", "/source-bucket/bad.jsonl", "{", 200);
    store.object("PUT", "/source-bucket/row.jsonl", &invalid.to_string(), 200);
    store.object("PUT", &key, &payload, 200);
    let reply = store.queue(
        "ReceiveMessage",
        json!({"MaxNumberOfMessages":10,"VisibilityTimeout":0}),
    );
    let messages = reply["Messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3);
    let notification: Value = serde_json::from_str(messages[2]["Body"].as_str().unwrap()).unwrap();
    let record = only(&notification["Records"]);
    assert_eq!(record["eventName"], "ObjectCreated:Put");
    assert_eq!(record["awsRegion"], "eu-west-1");
    assert_eq!(record["s3"]["bucket"]["name"], "source-bucket");
    assert_eq!(
        record["s3"]["object"]["key"],
        format!("incoming%2Fmarch%2Fusage%2E{source}")
    );

    private.command(json!({"op":"drain","limit":100}));
    store.pending("1");
    for (i, key, reason, row) in [
        (0, "bad.jsonl", "parse", Value::Null),
        (1, "row.jsonl", "validation", json!(1)),
    ] {
        let id = messages[i]["MessageId"].as_str().unwrap();
        let data = store.object("GET", &format!("/failure-bucket/{id}.json"), "", 200);
        let letter: Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(
            letter,
            json!({"message_id":id,"bucket":"source-bucket","key":key,"offset":0,"row":row,"reason":reason})
        );
    }
    let valid = messages[2]["MessageId"].as_str().unwrap();
    store.object("GET", &format!("/failure-bucket/{valid}.json"), "", 404);
    store.object("DELETE", &key, "", 204);
    store.object("GET", &key, "", 404);
    private.advance("2026-03-01T00:00:04Z");
    store.pending("1");
    private.advance("2026-03-01T00:00:05Z");
    store.pending("0");

    let search = api.call(
        "/events/search",
        json!({"event_ids":[EVENT,"invalid"]}),
        200,
    );
    let hit = only(&search["data"]);
    assert_eq!(hit["id"], EVENT);
    assert_eq!(hit["properties"], event()["properties"]);

    // One invalid row and one accepted row charged two slots. Neither the
    // malformed file nor the retry should consume another. Use duplicate
    // events to fill the rest of the window without adding billable units.
    let mut retry = event();
    retry["properties"]["units"] = json!(99);
    for count in [500, 500, 500, 498] {
        api.call("/ingest", json!({"events":vec![retry.clone();count]}), 200);
    }
    api.call("/ingest", json!({"events":[event()]}), 429);
}
