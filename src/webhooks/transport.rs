//! HTTP/1 over a private stream opened by the harness. No URL can cause
//! this process to open a connection, resolve a hostname or follow a redirect.
use super::valid_url;
use crate::runtime::Instant;
use anyhow::{Result, ensure};
use chrono::{SecondsFormat, TimeDelta};
use hmac::{Hmac, Mac};
use http_body_util::{BodyExt, Full};
use hyper::{Request, Uri, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use sha2::Sha256;
use std::{collections::BTreeMap, time::Duration};
use subtle::ConstantTimeEq;
use tokio::{net::UnixStream, time::timeout};

fn sign(secret: &str, timestamp: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key");
    mac.update(b"v1:");
    mac.update(timestamp.as_bytes());
    mac.update(b":");
    mac.update(body);
    format!("v1={:x}", mac.finalize().into_bytes())
}

/// Verify the original header text and body, before JSON decoding or deduplication.
pub fn verify(
    secret: &str,
    timestamp: &str,
    signatures: &str,
    raw: &[u8],
    now: Instant,
    tolerance: TimeDelta,
) -> bool {
    let Ok(sent) = chrono::DateTime::parse_from_rfc3339(timestamp) else {
        return false;
    };
    let Some((_, fraction)) = timestamp.split_once('.') else {
        return false;
    };
    if fraction.bytes().take_while(u8::is_ascii_digit).count() != 3
        || (now - sent.to_utc()).abs() > tolerance
    {
        return false;
    }
    let expected = sign(secret, timestamp, raw);
    let mut matched = 0;
    for entry in signatures.split(' ') {
        matched |= entry.as_bytes().ct_eq(expected.as_bytes()).unwrap_u8();
    }
    matched != 0
}

#[derive(Default)]
pub(crate) struct Receivers(BTreeMap<String, http1::SendRequest<Full<Bytes>>>);

impl Receivers {
    pub(crate) async fn attach(&mut self, url: String, socket: UnixStream) -> Result<()> {
        ensure!(valid_url(&url));
        let (sender, connection) = http1::handshake(TokioIo::new(socket)).await?;
        tokio::spawn(connection);
        self.0.insert(url, sender);
        Ok(())
    }

    pub(crate) async fn post(
        &mut self,
        url: &str,
        secret: &str,
        at: Instant,
        body: String,
    ) -> Option<u16> {
        let sender = self.0.get_mut(url)?;
        let uri = url.parse::<Uri>().ok()?.into_parts();
        let timestamp = at.to_rfc3339_opts(SecondsFormat::Millis, true);
        // Keep the parsed target so HTTP/1 supplies "/" for an omitted path.
        // A raw "?query" cannot be parsed again as a standalone URI.
        let request = Request::post(uri.path_and_query?)
            .header("Host", uri.authority?.as_str())
            .header("Content-Type", "application/json")
            .header("X-Orb-Timestamp", &timestamp)
            .header("X-Orb-Signature", sign(secret, &timestamp, body.as_bytes()))
            .body(Full::new(Bytes::from(body)))
            .ok()?;
        // Only the status matters. Do not retain response bodies or headers.
        let result = timeout(Duration::from_secs(5), async {
            sender.ready().await?;
            sender.send_request(request).await
        })
        .await;
        match result {
            Ok(Ok(response)) => {
                let status = response.status().as_u16();
                // Drain a response body so HTTP/1 can reuse the attached stream.
                // A slow body cannot hold up an acknowledged delivery.
                let mut body = response.into_body();
                tokio::spawn(timeout(Duration::from_secs(5), async move {
                    while let Some(Ok(_)) = body.frame().await {}
                }));
                Some(status)
            }
            _ => {
                self.0.remove(url);
                None
            }
        }
    }
}
