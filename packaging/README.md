# Offline OCI checks

Run these commands from the repository root with Docker BuildKit and a local
Docker engine. On macOS, also prepare the pinned native Cargo toolchain and
locked dependencies as described in [DEVELOPMENT.md](../DEVELOPMENT.md).
The native runner client on Linux uses the extracted Debian binary and needs
a matching architecture and compatible glibc. The workflow uses Ubuntu 24.04.

```sh
cargo test --frozen --test packaging
docker build --target service -t orb-twin:0.1.0 .
docker build --target client -t orb-twin-probe:0.1.0 .
packaging/check.sh runner
packaging/check.sh dns
```

Only build preparation needs public downloads for the pinned base images and
locked crates. The client build runs the native Linux Cargo tests with
`--network=none`. The two [workflow jobs](../.github/workflows/packaging.yml)
build their own images. Each starts with a fresh SQLite store and removes its
containers and temporary files on exit. Neither job publishes an image.
The ignored Cargo test is the phase driver invoked explicitly by the script.

## Network and process boundaries

The service image runs the same foreground `orb-twin` executable as the native
launcher, as UID 65532. By default it listens only on 127.0.0.1:8080 inside
the container. To enable container ingress, the harness explicitly starts
`docker exec -d "$service" relay`. This small Rust process listens on port 8081
and forwards only to 127.0.0.1:8080. Publish only to host loopback or use a
private job network. The relay has no configurable destination or TLS.

* The runner publishes a random loopback port and uses the address reported
  by Docker. The API process installs its Linux seccomp policy before serving.
* The DNS job publishes no ports. A separate client container reaches
  `http://twin:8081/v1` on an internal network. Only that alias may be
  resolved, to a private IPv4 address. All other clients require numeric
  loopback. The Rust client uses no proxies, redirects or credential discovery.
* Only the in-container probe can use the Unix control socket and tokenized
  loopback storage endpoint. No cloud configuration or Docker socket is
  mounted. The public client performs authenticated setup and reads back each
  branch through the selected layout. The internal probe handles clock,
  checkpoint, storage, quota and ingest operations.

## Synthetic expectations

[Settings](settings.json) select a same-region queue, two fixture buckets,
numeric CSV units, an explicit field map, zero issuance buffer and test
quotas. The [Cargo suite](../tests/packaging.rs) pins the initialized run
fingerprint including those settings. Startup also verifies the bootstrap
fingerprint, both source manifests, bundled timezone data, clock and ID seed.

One checkpoint precedes three March 2026 reports of the same event. The HTTP
client loses the response after commit. Both file paths queue a parse failure,
an invalid event and then valid usage. The valid notification loses its
acknowledgment, the source disappears and delivery resumes five virtual
seconds later. A retry carrying 99 units instead of 13 tests first-write
retention while filling the shared 2,000-event window. These retry, quota
and dead-letter details are local conventions.

At April 1 12:00:01 UTC the test requires 13 units, USD 3.25 and one issued
line. It compares SHA-256 digests of the serialized usage, costs and lines
against the same synthetic baseline in every job. S3 objects and queue receipts
advance the ID sequence. The test checks the invoice's subscription and the
line's price against the subscription, then verifies both parts of the local
`<invoice ID>_<price interval ID>` convention. Only the invoice prefix is
removed for comparison. The synthetic line digest includes the interval ID
and every other field. The pinned OpenAPI contract requires a unique string
for the line ID and leaves its format unspecified.

The `plan.created` outbox event consumes sequence number 9 before subscription
creation. This moved the subscription and its price interval to numbers 10
and 11. Run with `-- --nocapture` to see the normalized issued lines for each
branch. Compare those fields and the source contracts before changing a pin.

These checks use synthetic data only. They make no claim of hosted Orb or
AWS parity. There is no live recording step.
