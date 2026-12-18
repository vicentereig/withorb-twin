# Local billing activity

Run the twin from the repository root and open `/monitor/` on the loopback origin printed at startup. The executable embeds an allowlist of [monitor assets](monitor/) and its synthetic replay at compile time. Files in a run's working directory cannot override them. Private-control runs need initialization first. Each process selects exactly one run, account and mode. This read-only interface is local to the twin and is independent of Orb's public routes and webhook delivery.

## Connection and recovery

Upgrade `GET /monitor/live` over HTTP/1.1. Use a literal loopback address or localhost. Browser Origin must match Host. The route rejects query parameters. Within five seconds send a single JSON text frame containing `type` set to `subscribe` and `key` set to a synthetic admin key. An optional `scope` object requires an exact match for `run`, `account` and `mode`. An optional `cursor` contains the last applied `generation` string and integer `sequence`. Sending that cursor acknowledges receipt through the given sequence. The server rejects further application messages. Revoking the key ends access.

Data frames include `type`, `scope`, `generation`, `sequence` and the RFC3339 virtual `time`. The time is the as-of instant for the committed view.

| Frame | Consumer action |
| --- | --- |
| `snapshot` | Replace state with `entities`, indexed by type and ID. Show up to 256 recent `activity` frames as history. Their effects are already present. |
| `event` | Apply each next sequence once. Replace `entity` or remove it when `deleted` is true. Keep requests in the feed only. A sequence gap needs recovery from the last applied cursor. |
| `resumed` | Replay through this sequence has finished. Continue on the same connection. |
| `resnapshot_required` | Discard the cursor and reconnect fresh. Reason `expired` means the cursor is outside retention. Reason `generation` means the run restarted, reset, restored or exceeded the projection backlog. |
| `error` | Only `type` and `reason` are returned. Reasons are `invalid`, `uninitialized`, `unauthorized`, `scope` and `unavailable`. |

Events carry `kind`, `entity`, nullable `previous`, nullable signed decimal `delta`, `correlation_type`, `correlation_id` and `causation_id`. Amounts and quantities are strings. Match both correlation fields within one generation. Types are `event_id`, `invoice_id`, `subscription_id`, `request_key_id`, `request_id`, `job_id` and `job_correlation`. Request keys and opaque scheduler correlations use generation-local digests. A shared correlation identifies related records. Only the causation reference identifies a specific triggering operation. The identifiers and configured names are visible to admins. Keep fixtures synthetic. Headers, provider routes, private control payloads, free-form properties, contact details and raw replay keys stay out of the stream.

## Following queued work

The [scheduler contract](../../../ARCHITECTURE.md#queued-scheduler-contract) defines virtual UTC time, stage names and attempts. The projection reads the same committed revision as private inspection. Inline runs omit queue and job entities. All controls stay on the private socket.

| Entity or event | Meaning |
| --- | --- |
| `queue.updated` | One run-wide `queue` with ID `queue`. `pending` counts unclaimed attempts including delayed and paused work. `ready` counts that subset due by `time` and eligible under scheduler ordering, pause and file capacity rules. `active` counts claimed attempts. `paused` lists paused stages, `delay_seconds` maps stages to configured delays, `exhausted` counts terminal failures and `revisions` records published stage versions. |
| `job.enqueued`, `job.started` | Materialize a `job` by logical ID. `parent` links to the originating job. Fields include `stage`, `cause`, `input_revision`, nullable `usage_revision` and `observation`, `priority`, insertion `sequence`, one-based `attempt`, `enqueued_at`, `delay_seconds`, `due`, `transition`, `at` and nullable `outcome`. Delivery jobs also include `event_id` and nullable `endpoint_id`. |
| `job.retry`, `job.completed`, `job.exhausted`, `job.canceled` | Remove the attempt with `deleted=true`. The activity frame preserves its result. A retry enqueues the same logical ID with a new insertion sequence. Outcomes are `success`, `rejection`, `timeout` or null. A transition alone never changes usage or money. |
| `job.attribution` | A customer reference resolved or changed for an existing attempt. Replace that attempt, keeping its transition and scheduler cursor. |
| `threshold.updated` | One `threshold` per customer, currency, `credit_balance_dropped` alert ID and level. The decimal string `threshold` is the configured level. `enabled` is the rule state. Nullable `in_alert` comes from the last committed evaluation. Equality stays quiet. |
| `overage.updated` | One `overage` per converted usage invoice line. `adjusted_subtotal` and `credits_applied` use `pricing_unit`. `amount` uses invoice `currency`. A positive queued preview after invoice publication has `status=upcoming`, `target_date` and null `invoice_id`. Draft and issued lines carry an invoice ID. Match `subscription_id`, `line_id` and status. Use the invoice for outstanding payment status. |
| `delivery.pending`, `delivery.retrying`, `delivery.delivered`, `delivery.failed` | One `delivery` per signed event and endpoint, in either execution mode. `attempt` counts recorded attempts (zero before acknowledgement). `outcome`, `http_status` and `at` describe the latest result. `next_attempt` and `due` describe pending work. Only a successful acknowledgement confirms delivery. |

Use the **frame** `sequence` for resume. Every scheduler transition also has a distinct top-level `event_sequence`. The queue summary carries the high water mark for that commit. Replaying a cursor between a transition and the summary is safe. Worker samples and attribution changes only advance the socket cursor. The ordered scheduler log supplies short-lived transitions even when a job starts and completes in one commit. A truncated log or a changed durable generation forces a new snapshot. Changes from another process become visible at the next local publication of committed state. Restored pending jobs come from the authoritative row. Historical transitions from the checkpoint stay out of the new activity feed.

### Reading the instrument

[stream.js](monitor/stream.js) exports `progress(data, customerId)`. Its `queue` is null inline. With a customer filter, `jobs` includes unassigned work for the run. Only count jobs with a matching `customer_id` toward that customer's queue. The remaining arrays are scoped to that customer.

| Mark | Evidence |
| --- | --- |
| Waiting outline and incoming units | `inputs[]` holds usage reports. Match `input_revision` to a metering job and follow explicit job parents. Downstream attribution requires a matching published `usage_revision`. Mixed-owner batches, unknown aliases and calendar wakes stay run-wide. Use request activity for duplicates and replays. |
| Usage and solid balance | `meters[]` contains confirmed configured readings by subscription, metric and period. Preserve `meter.rollover.previous` for the closed period. Use `credits[].balance` for available credit by currency. Hatch a debit only from a committed negative credit delta. |
| Threshold rule and cash | Select enabled `thresholds[]` by alert and currency. Show the last evaluated `in_alert` separately. Use `overages[]` only when a matching converted line exists. A waiting calculation supplies no cash estimate. |
| Attempt marks | Match `deliveries[]` to signed jobs by both `event_id` and `endpoint_id`, then attempt number. An ingest key can spell a signed event ID. Restrict usage lookups by event ID to ingest and search requests. |
| Paused, held or disconnected | `queue.paused` stops dispatch by stage. `queue.workers.held` identifies a private pre-commit hold. Observer `paused` freezes only the visible map while the observer keeps applying frames. During disconnect date the last reading with `data.time`. |

Use `workerPhase(queue, job)` for current activity. It joins `queue.workers.claims` by insertion sequence and stage in this generation. Values are `dispatched`, `computing`, `calculated`, `sending` or null. `workers.capacity` is local pool width, `workers.active` counts by stage and `workers.stopping` reports shutdown. Fast phases can coalesce. A calculation can be held while the durable job is still enqueued. A signed send can have a recorded start after restart with no current claim. The pending intent then awaits redispatch.

Job `at` is the observed transition instant. `wait_ms` is start minus enqueue and `lag_ms` is start minus due, both in virtual milliseconds and null before an observed start. `delay_seconds` is configured delay. Retry backoff appears in `due`. No wall time is inferred.

### Correlation and redaction

Use `causation_id` for the producing request or job, and `parent` for the preceding job. Optional `trace_id` is nonzero lowercase hex of length 32. It comes from scheduler evidence for the accepted revision or producing job. Trace fields can be null or absent. The observer never calls an exporter. A file request refers to the producing S3 job. Child metering may refer to that same parent. A retry retains its event and endpoint identity.

Signed `event_type` and `customer_id` use catalog metadata matched by outbox ID. Inline mode privately verifies the stored expanded rendering's ID, type and resource reference without changing control inspection. A test event has no owner. Custom fixture types, arbitrary properties, correlation text and user-supplied trace fields cannot establish identity. The wire excludes raw scheduler correlations, replay keys, object paths, bucket names, callback bodies, receiver URLs, secrets, span IDs and trace carriers. Explicit event identifiers, customer aliases and configured labels are visible. Use synthetic values.

### Captured offline readings

These are complete entities from two independent test recordings. In `worker-claims.json`, four calculated inputs were held before publication. Two remained ready. After process death the new pool showed all six ready and zero active.

```json
{
  "active": 4,
  "delay_seconds": {},
  "event_sequence": 9,
  "exhausted": 0,
  "id": "queue",
  "paused": [],
  "pending": 2,
  "ready": 2,
  "revisions": {},
  "type": "queue",
  "workers": {
    "active": {
      "metering": 4
    },
    "capacity": 4,
    "claims": [
      {
        "phase": "calculated",
        "sequence": 5,
        "stage": "metering"
      },
      {
        "phase": "calculated",
        "sequence": 7,
        "stage": "metering"
      },
      {
        "phase": "calculated",
        "sequence": 9,
        "stage": "metering"
      },
      {
        "phase": "calculated",
        "sequence": 11,
        "stage": "metering"
      }
    ],
    "held": "metering",
    "stopping": false
  }
}
```

In `queued-stages.json`, HTTP 40 units, S3 5, a duplicate HTTP submission and HTTP 15 produced 100 → 20 → 10 → 10 → 0 available credits. The configured meter reached 60. The invoice stage published 5.00 USD upcoming before issuance. The first signed attempt received HTTP 503. The next attempt succeeded at the scheduled virtual instant with HTTP 204.

```json
{
  "at": "2026-03-01T00:00:19Z",
  "attempt": 1,
  "customer_id": "cust_21f2bf1ebb930aeac0a5ba0e",
  "due": "2026-03-01T00:00:24Z",
  "endpoint_id": "we_7314ccbd3d9e126cceca522e",
  "event_id": "evt_2dc81527a35a773d89644cb1",
  "event_type": "customer.credit_balance_dropped",
  "http_status": 503,
  "id": "evt_2dc81527a35a773d89644cb1/we_7314ccbd3d9e126cceca522e",
  "job_id": "job_85a0f3e3451412859f724d36",
  "next_attempt": 2,
  "outcome": "rejection",
  "status": "retrying",
  "trace_id": "3379667bfbba5811a5f6a5bbf499e938",
  "type": "delivery"
}
```

## What changes a reading

* Request outcomes distinguish acceptance, replay, rejection, dry run and duplicate ingestion. Authenticated non-GET operations can produce request frames. File outcomes describe chunks and rejected rows. A request is never an instruction to increment a balance. As specified in [HTTP policy](../../../spec/http.md), ingest and event edits ignore the unsupported dry-run header.
* Executed ingest batches report `accepted` and `duplicates`. HTTP replay bypasses row processing and omits those counts. A successful single-ID `POST /events/search` reports `event_id`, explicit `timeframe_start` and `timeframe_end` when supplied, and the number of `matches`. For one returned original it includes `deprecated` and numeric units as an exact decimal string when present. Multiple input IDs have no individual readback. The [search contract](../../../spec/events.md) excludes amended events. Use the subscription usage read to corroborate corrections.
* Usage entities follow accepted reports, including corrections and deprecation. Queued usage can arrive before metering commits. Meter `reported.units` sums numeric `properties.units` for the customer across all time. Configured meters instead follow the current subscription window and the cumulative REST aggregation. `confirmed=false` and a null quantity indicate a failed calculation. Rollover keeps the prior window and quantity in `previous`.
* Credits show available balances by customer and currency with eligible block IDs and the latest ledger reference. A transaction can span several blocks. The delta is the net change in spendable balance. Inspect the ledger for the full split and any pending posting. Invoices show total, amount due and status. Payment attempts have their own IDs and pending, declined or succeeded status.
* Scheduled subscription changes expose the proposed plan and effective date alongside the current plan. The effective terms determine when the plan actually changes. Scheduler jobs retain their due instants even when a single clock advance crosses several transitions.

## Bounds and verification

The writer publishes economic changes only after SQLite commit. Worker refreshes sample the latest published state. A dedicated thread projects the already encoded row. Each process retains up to 1,024 frames or 2 MiB, whichever is reached first. A bounded queue holds up to 32 pending commits with a 16 MiB backlog budget plus the latest authoritative row. Scheduler staging has a separate 32-step and 16 MiB limit. Exceeding either backlog starts a fresh generation from committed state. Clients share an immutable view and ring. There are at most 16 simultaneous connections, with 4 KiB input messages, 8 MiB snapshot frames and five-second send deadlines. Larger snapshots return `unavailable`. History is process-local and absent from checkpoints.

[The loopback integration suite](../../../tests/live_billing.rs) drives the normal executable, the local S3 fixture and the synthetic [usage cassette](../../../tests/vcr/usage.json). Run it offline with `CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --frozen -j 2 --test live_billing -- --nocapture --test-threads=2`.

The [work tests](../../../tests/live_billing/work.rs) exercise a paused signed webhook, cursor replay through retry, generation replacement, revocation and an inline credit journey compared with REST. [Queued tests](../../../tests/live_billing/queued.rs) compare delayed HTTP and S3 billing with REST and local spans. [Worker tests](../../../tests/live_billing/workers.rs) interrupt calculations and signed sends. Set `ORB_LIVE_CAPTURE_DIR` to an existing empty directory to save the synthetic wire evidence. Run `node --test tests/monitor/stream.test.mjs` after rebuilding with `HALLMARK_PUPPETEER` pointing to the directory containing `node_modules/puppeteer-core`. This [Chrome test](../../../tests/monitor/stream.test.mjs) uses the embedded adapter and a real offline twin.
