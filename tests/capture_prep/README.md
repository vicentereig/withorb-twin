# Local Orb Twin integration tests

Run all seven scenarios against the digital twin. No Orb account, API key or external service is required. The twin and callback receiver listen on loopback. All requests, identifiers and expected responses are synthetic. Keep the tests offline and use only the local fixtures.

Run from the repository root with the shared Cargo cache.

```sh
CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --frozen -j2 --test capture_prep --test probe_usage --test probe_effects --test strict_vcr -- --test-threads=1
```

[The manifest](manifest.json) maps the ORB-31 catalog to seven priority probes. The cases are independent. Each inherits the top-level test settings, anchor and poll budget. Expand `steps` in order using `requests`. Each occurrence denotes one request, including explicit retries. Missing headers mean no additional options. Missing body means no body. Names in braces refer to the current case's prearranged fixtures or the indicated creation reply. Repeated keys denote the same key within one case. Successful ordinary GETs expect 200 per [the operation inventory](../../spec/paths.tsv). Each case identifies its documented assertions, local expectations where applicable and unresolved fields. These plans cover selected branches of their catalog entries.

## Evidence available offline

All seven cases have hand-authored synthetic tapes covering 34 request templates and 89 ordered steps. The [schema test](../capture_prep.rs) checks methods, paths, query names, required parameters and JSON payloads against the [pinned OpenAPI snapshot](../../sources/orb-openapi.json). It requires exactly two deliberate violations. `EditCustomerPaymentGatewayConnection` disallows `is_default=false` and `EditCustomer` excludes `timezone` even for a valid zone.

Each driver expands the manifest independently for [strict playback](../vcr/strict.rs). It then compares allowlisted replies from a fresh loopback twin, repeats after restoring an empty checkpoint and checks an isolated process in parallel with the same keys. Each run provisions its own fixtures before step 1. The count excludes setup, private clock commands, extra safety and cleanup reads, polling retries, deliveries and negative controls. Dropping each process discards its temporary state. No live settings or responses have been verified.

| Synthetic tape | Steps | What the local checks establish | Behavior outside the local checks |
| --- | ---: | --- | --- |
| [Balance retry](balance.json) · ORB-47 | 11 | A USD 3.00 increment, a same-key 4.00 conflict and an exact retry leave one adjustment and 3.00. | Conflict fields and key echo, timestamp and decimal representation. |
| [Repricing](usage/repricing.json) · ORB-55 | 10 | Two distinct events survive a batch retry. Usage moves from 10 to 11 and the subtotal from USD 5.00 to 5.10. | Report ordering and convergence after retry. |
| [Staged conflict](usage/staged-conflict.json) · ORB-45 | 15 | Staging 2 blocks 3. Replay retains the change and expiry. Cancellation clears the link. Live quantity stays 1 and upcoming charges stay USD 31.00. | Lock errors, replay precedence and expiry. |
| [Issued backfill](effects/issued-backfill.json) · ORB-38 | 20 | Replacement and reversal change usage from 7 to 9 and back to 7. The issued USD 3.00 deduction and 4.00 due stay fixed. | Eligibility, report visibility and ledger adjustments after each terminal state. |
| [Threshold equality](usage/threshold-equality.json) · ORB-42 | 7 | Both ten-unit previews return the twin's unsupported-rule 400. Stored usage and upcoming charges stay fixed. | Support and the price groups, currency, quantity and amount at equality. |
| [Business callback](effects/business-callback.json) · ORB-51 | 10 | A timezone rejection produces no delivery for 30 virtual seconds. A name edit produces [two signed attempts](effects/deliveries.json) and one consumer update. | Validation details, previous attributes, delivery and retry timing on an approved receiver. |
| [Payer/provider](effects/payer-provider.json) · ORB-36 | 16 | First mapping becomes default. Demotion fails. Removal restores the legacy ID. Collection stays off with USD 12.00 unpaid and no attempts. | Sandbox permissions, fallback and collection behavior. |

The [usage tests](../probe_usage.rs) and [effect tests](../probe_effects.rs) use reviewed synthetic tape fields and bindings. Their [usage notes](usage/README.md) and [effect notes](effects/README.md) distinguish documented assertions from twin-only setup, failure controls and exact representations. Polls start immediately and allow five retries at five-second intervals. Only reviewed intermediate states may continue. A timeout stops dependent writes. The [artifact test](../capture_prep.rs) scans all seven tapes and the separate delivery log for sensitive fields and invented canaries. This limited check assumes trusted synthetic inputs.

### Balance guard and evidence

[HTTP idempotency](../../spec/http.md#mutations-and-headers) and [customer balance transactions](../../spec/balances.md) support the status, replay and financial assertions. [The driver](balance_replay.rs) verifies the prearranged local payer ID and namespace, USD zero, complete empty history, UTC, disabled collection, issuance, tax and email, and default runtime settings before the first balance write. The default twin has synthetic seller gateways. An extra mapping GET checks the payer has no links. The guard also rejects legacy provider data and provider overrides. Each write has customer and history readbacks.

[The projector](sanitize.rs) binds payer and key before checking echoes. It maps transaction, invoice, credit note and cursor references in memory. It preserves nullable field presence, ordering, date offsets and decimal strings. Unfamiliar problem text becomes `[withheld]` while reviewed status, code and field presence remain available for comparison. Unexpected statuses, changed identities and missing or duplicate markers fail the check. Raw samples are never stored.

[The separate observation validator](balance_observation.rs) accepts only a digest-pinned synthetic balance profile. It verifies source and fixture provenance, settings, seed, versions, request offsets, canonical projections and creation bounds without modifying the original tape. The step 11 ending balance change from 3.00 to 7.00 is an injected negative control. Its report includes reviewed values, owner, classification, digest and retest reference. No hosted mismatch or fix is claimed.
