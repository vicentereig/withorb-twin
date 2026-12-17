use crate::control::Client;
use chrono::TimeDelta;
use hmac::{Hmac, Mac};
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response, body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use orb_twin::{runtime::Instant, webhooks::verify};
use serde_json::{Value, json};
use sha2::Sha256;
use std::{
    collections::VecDeque,
    convert::Infallible,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};
use tokio::net::{TcpListener, TcpStream};

pub struct Capture {
    pub timestamp: String,
    pub signature: String,
    pub raw: Vec<u8>,
}

impl Capture {
    pub fn checked(&self, secret: &str) -> Value {
        let now: Instant = self.timestamp.parse().unwrap();
        assert!(verify(
            secret,
            &self.timestamp,
            &self.signature,
            &self.raw,
            now,
            TimeDelta::zero()
        ));
        // Independent reconstruction from the captured wire bytes.
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(format!("v1:{}:", self.timestamp).as_bytes());
        mac.update(&self.raw);
        assert_eq!(
            self.signature,
            format!("v1={:x}", mac.finalize().into_bytes())
        );
        serde_json::from_slice(&self.raw).unwrap()
    }
}

pub struct Recorder {
    _runtime: tokio::runtime::Runtime,
    messages: mpsc::Receiver<Capture>,
}

impl Recorder {
    pub fn attach(client: &Client, url: &str, responses: impl IntoIterator<Item = u16>) -> Self {
        Self::with_replies(client, url, responses.into_iter().map(std::future::ready))
    }

    pub fn with_replies<F>(
        client: &Client,
        url: &str,
        responses: impl IntoIterator<Item = F>,
    ) -> Self
    where
        F: Future<Output = u16> + Send + 'static,
    {
        let mut stream = UnixStream::connect(&client.socket).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let request = json!({"scope":client.scope,"command":{"op":"webhook_receiver","url":url}});
        writeln!(stream, "{request}").unwrap();
        let mut line = String::new();
        BufReader::new(&stream).read_line(&mut line).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap(),
            json!({"attached":true})
        );
        stream.set_nonblocking(true).unwrap();

        let replies = Arc::new(Mutex::new(responses.into_iter().collect::<VecDeque<_>>()));
        let (sender, messages) = mpsc::channel();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        // Only the wire representation supplies "/" for an omitted path.
        let expected = url.parse::<hyper::Uri>().unwrap().to_string();
        runtime.block_on(async move {
            // Only the harness connects to the literal loopback recorder.
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut local = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let (socket, _) = listener.accept().await.unwrap();
            let mut private = tokio::net::UnixStream::from_std(stream).unwrap();
            tokio::spawn(async move {
                let _ = tokio::io::copy_bidirectional(&mut local, &mut private).await;
            });
            let service = service_fn(move |request: Request<Incoming>| {
                assert_eq!(request.method(), "POST");
                let headers = request.headers();
                assert_eq!(headers["content-type"], "application/json");
                assert_eq!(
                    format!(
                        "https://{}{}",
                        headers["host"].to_str().unwrap(),
                        request.uri()
                    ),
                    expected
                );
                let timestamp = headers["x-orb-timestamp"].to_str().unwrap().to_owned();
                let signature = headers["x-orb-signature"].to_str().unwrap().to_owned();
                let reply = replies.lock().unwrap().pop_front();
                let sender = sender.clone();
                async move {
                    let raw = request
                        .into_body()
                        .collect()
                        .await
                        .unwrap()
                        .to_bytes()
                        .to_vec();
                    sender
                        .send(Capture {
                            timestamp,
                            signature,
                            raw,
                        })
                        .unwrap();
                    let status = match reply {
                        Some(reply) => reply.await,
                        None => 204,
                    };
                    if status == 0 {
                        // Test fixture for receipt without any response.
                        std::future::pending::<()>().await;
                    }
                    let message = if status == 204 { "" } else { "synthetic reply" };
                    Ok::<_, Infallible>(
                        Response::builder()
                            .status(status)
                            .body(Full::new(hyper::body::Bytes::from_static(
                                message.as_bytes(),
                            )))
                            .unwrap(),
                    )
                }
            });
            tokio::spawn(http1::Builder::new().serve_connection(TokioIo::new(socket), service));
        });
        Self {
            _runtime: runtime,
            messages,
        }
    }

    pub fn next(&self) -> Capture {
        self.messages.recv_timeout(Duration::from_secs(1)).unwrap()
    }

    pub fn empty(&self) {
        assert!(self.messages.try_recv().is_err());
    }
}
