//! The private fixture grants a process-local path. Never record the path,
//! queue URL or ephemeral port. Only the literal loopback socket is reachable.
use super::*;
use http_body_util::{BodyExt, Full};
use hyper::{HeaderMap, Request, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use std::{net::Ipv4Addr, time::Duration};

pub(super) struct Store {
    port: u16,
    token: String,
    queue: String,
}

impl Store {
    pub(super) fn new(ready: &Value) -> Self {
        let endpoint = ready["endpoint"].as_str().unwrap();
        let (port, token) = endpoint
            .strip_prefix("http://127.0.0.1:")
            .unwrap()
            .split_once('/')
            .unwrap();
        let queue = format!("{endpoint}/000000000000/events");
        assert!(ready["queueUrl"] == queue);
        Self {
            port: port.parse().unwrap(),
            token: token.into(),
            queue,
        }
    }

    fn send(
        &self,
        method: &str,
        path: &str,
        action: Option<&str>,
        body: &str,
        status: u16,
    ) -> (HeaderMap, String) {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/{}{path}", self.token))
            .header("Host", format!("127.0.0.1:{}", self.port));
        if let Some(action) = action {
            req = req
                .header("Content-Type", "application/x-amz-json-1.0")
                .header("X-Amz-Target", format!("AmazonSQS.{action}"));
        }
        let req = req
            .body(Full::new(Bytes::copy_from_slice(body.as_bytes())))
            .unwrap();
        let send = async {
            let socket = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, self.port))
                .await
                .unwrap();
            let (mut client, connection) = http1::handshake(TokioIo::new(socket)).await.unwrap();
            tokio::spawn(connection);
            let (parts, body) = client.send_request(req).await.unwrap().into_parts();
            assert_eq!(parts.status, status, "{method} {path}");
            let bytes = body.collect().await.unwrap().to_bytes();
            (parts.headers, String::from_utf8(bytes.to_vec()).unwrap())
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(5), send)
                    .await
                    .unwrap()
            })
    }

    fn sqs(&self, action: &str, mut payload: Value) -> Value {
        payload["QueueUrl"] = json!(self.queue);
        let (_, body) = self.send("POST", "/", Some(action), &payload.to_string(), 200);
        serde_json::from_str(&body).unwrap()
    }

    pub(super) fn routing(&self, filtered: bool) -> Value {
        for bucket in ["/source-bucket", "/failure-bucket"] {
            let (headers, _) = self.send("HEAD", bucket, None, "", 200);
            assert_eq!(headers["x-amz-bucket-region"], "eu-west-1");
        }
        let xml = self.get("/source-bucket?notification", 200);
        assert!(xml.contains(&format!("<Queue>{ARN}</Queue>")));
        assert!(xml.contains("<Event>s3:ObjectCreated:*</Event>"));
        assert_eq!(
            xml.contains("<Name>prefix</Name><Value>events/</Value>"),
            filtered
        );
        let failures = self.get("/failure-bucket?notification", 200);
        assert!(!failures.contains("QueueConfiguration"));
        json!([xml, failures, self.pending(0, 0)])
    }

    pub(super) fn pending(&self, ready: usize, hidden: usize) -> Value {
        let reply = self.sqs("GetQueueAttributes", json!({}));
        let attrs = &reply["Attributes"];
        assert_eq!(attrs["QueueArn"], ARN);
        assert_eq!(attrs["ApproximateNumberOfMessages"], ready.to_string());
        assert_eq!(
            attrs["ApproximateNumberOfMessagesNotVisible"],
            hidden.to_string()
        );
        reply
    }

    pub(super) fn get(&self, path: &str, status: u16) -> String {
        self.send("GET", path, None, "", status).1
    }

    pub(super) fn delete(&self, key: &str) {
        let path = format!("/source-bucket/{key}");
        self.send("DELETE", &path, None, "", 204);
        self.get(&path, 404);
    }

    pub(super) fn upload(&self, key: &str, body: &str) -> String {
        let path = format!("/source-bucket/{key}");
        let (headers, _) = self.send("PUT", &path, None, body, 200);
        assert_eq!(
            headers["etag"],
            format!("\"{:x}\"", Sha256::digest(body.as_bytes()))
        );
        assert_eq!(self.get(&path, 200), body);
        headers["x-amz-version-id"].to_str().unwrap().to_owned()
    }

    // Peek without consuming the notification that the twin must process.
    pub(super) fn notifications(&self, files: &[(&str, &str, usize)]) -> Value {
        self.pending(files.len(), 0);
        let reply = self.sqs(
            "ReceiveMessage",
            json!({"MaxNumberOfMessages":10,"VisibilityTimeout":0}),
        );
        let messages = reply["Messages"].as_array().unwrap();
        assert_eq!(messages.len(), files.len());
        for (msg, &(version, encoded, size)) in messages.iter().zip(files) {
            assert_eq!(msg["MessageId"], version);
            let body: Value = serde_json::from_str(msg["Body"].as_str().unwrap()).unwrap();
            let record = only(&body["Records"]);
            assert_eq!(record["eventSource"], "aws:s3");
            assert_eq!(record["eventName"], "ObjectCreated:Put");
            assert_eq!(record["awsRegion"], "eu-west-1");
            assert_eq!(record["s3"]["bucket"]["name"], "source-bucket");
            assert_eq!(
                record["s3"]["object"],
                json!({"versionId":version,"key":encoded,"size":size})
            );
        }
        reply
    }
}
