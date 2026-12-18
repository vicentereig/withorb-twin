# Orb Twin architecture

A `200` from `POST /v1/ingest` can mean a new report, a duplicate event or a replayed request. By default, Orb Twin records new events and reconciles credits and invoices in one SQLite transaction. In [queued mode](#queued-scheduler-contract), acceptance commits the reports and their metering job together. The virtual clock drives scheduled work, including webhook retries.

The Rust service binds each process to one **scope** (run, account and mode). SQLite holds a snapshot per scope. The default database lives in memory. Use a [database file and private controls](DEVELOPMENT.md#private-runtime-controls) to test restarts and advance time.

## From upload to invoice

```mermaid
flowchart TD
    HTTP["POST /v1/ingest"] --> Gate["Check access, quota and request replay"]
    Gate -->|Fresh request| Batch["Validate batch and deduplicate events"]
    Gate -->|Matching retry| Reply["Return saved response"]
    File["Local S3 delivery"] -->|Parsed batches| Batch
    Batch -->|Ordinary events| Reports["Original reports"]
    Batch -->|Backfill ID| Stage["Staged reports"]
    Stage -->|Reflection| View["Effective events"]
    Reports -->|Inline| View
    Reports -->|Queued| Meter["Meter accepted batch"]
    Meter --> View
    Edits["Amendments and deprecations"] --> View
    View --> Reads["Subscription usage"]
    View --> Charges["Match subscription, evaluate metric and rate usage"]
    Charges --> Costs["Price evaluation and costs"]
    Terms["Customers, terms and prices"] --> Charges
    Charges --> Ledger["Apply prepaid credits"]
    Ledger --> Alert["Evaluate committed balance changes in order"]
    Ledger --> Draft["Convert uncovered charges and update drafts"]
    Draft --> Issue["Issue invoice and apply available balance"]
    Issue --> Delivery["Deliver signed webhook to subscribed endpoint"]
    Alert -->|Strict downward crossing| Delivery
```

The arrows show data dependencies within the service. A subscription usage query and an invoice calculation both read effective events. Billing can run even if nobody calls the usage endpoint.

## 1. Admit the upload

The [HTTP dispatcher](src/http.rs) checks credentials and permissions. An upload contains 1–500 events. The [admission policy](src/http/policy.rs) rejects larger batches with `413` before charging quota. When throttling is enabled, attempted rows count against the account and mode’s UTC minute allowance, even on retries. **`Dry-Run: true` still writes events on this route.**

Two keys protect different parts of a retry.

| Key | What happens on a retry |
| --- | --- |
| HTTP header `Idempotency-Key` | For 48 virtual hours after success, a matching request returns the saved response with `idempotent-replayed: true`. A changed payload under that key returns `409`. |
| Event field `idempotency_key` | Across valid ordinary uploads in the same scope, the first report wins even after HTTP replay expires. Within one batch, identical copies collapse and conflicting copies invalidate the batch. |

A replay skips the handler. A fresh request that repeats an event still goes through validation. Both can return `200` with zero new events.

## 2. Validate and store the batch

After the schema check, [`events::batch`](src/events.rs) validates every row before inserting any. One bad row rejects the batch with `400`. The client can use `validation_failed` to identify rejected keys.

- Supply either an active internal customer ID or a nonempty external ID. The twin can accept an external ID before it resolves to a customer.
- Use strings, booleans or numbers within signed 64-bit bounds for property values.
- For ordinary events, the default UTC timestamp window runs from 12 hours before the virtual clock to five minutes after it, inclusive.
- Use a new key for new usage. A deprecated key fails validation. To correct an existing report, use the [correction routes](src/events/corrections.rs).

Each new report keeps its original body, receipt time and arrival sequence. The event timestamp determines when service occurred. The sequence preserves arrival order even when timestamps match.

[Local S3 delivery](src/s3/delivery.rs) parses JSONL or CSV and sends mapped batches through the same schema check and `events::batch`. A throttled file can resume at the next minute boundary.

### Queued acceptance and overload

The [HTTP dispatcher](src/http.rs) returns success only after SQLite commits the accepted reports, any keyed replay response and one `metering` job per ordinary batch that adds rows. Replays and duplicate-only batches create no metering work. Each report in that batch and the job share an `input_revision` equal to the last newly assigned report sequence. The job carries `cause=http` and an opaque correlation. Event keys and request keys stay out of the scheduler trace.

A matching S3 PUT commits an object version, notification and `s3` job before success. The delivery transaction commits its cursor, quota, dead letters, accepted rows, metering jobs and any continuation together. Each metering job inherits the delivery job as parent and uses `cause=s3` and the opaque object version as correlation. A lost acknowledgement retries the terminal cursor without ingesting rows again.

Queued scopes limit pending metering to 2,000 new rows and pending source notifications to 64. A validated HTTP batch that exceeds the remaining row capacity returns `429` without storing reports or a replay response. Transport quota still counts attempted rows. A matching PUT at the notification limit returns `503` before replacing the current object. A previously admitted file waits at the first unread row until the next chunk (up to 500 rows) fits, before charging quota. Its continuation stays pending and ineligible while blocked, so a drain can make progress on other work without polling.

## 3. Decide which reports count

[`events::effective`](src/events/projection.rs) rebuilds the current set of events from stored reports. It selects the latest amendment and excludes deprecated reports. Readers resolve customer identities against current state, so an accepted event can start matching a customer later.

Search and volume include ordinary reports as soon as acceptance commits. An ordinary batch that adds rows advances `events.version` once, at acceptance in inline mode or on successful metering in queued mode. The queued transaction records that version in `events.metered.<input_revision>`. Effective reads require the exact publication for each queued batch. A later completion, correction, unrelated write or clock advance cannot expose an earlier waiting or exhausted batch. The [offline acceptance tests](tests/s3/queued.rs) exercise this distinction through HTTP, JSONL and CSV.

A [backfill](src/events/backfills.rs) stages historical events in a separate key space. Each event must fall within `[timeframe_start, timeframe_end)` and match the backfill’s customer if one is specified. Staging leaves effective usage unchanged. At reflection, the scheduler makes those rows visible together. A replacement backfill also hides matching older reports. Reverting it removes that layer and exposes any reports still eligible underneath.

This distinction matters when debugging. Event volume counts accepted reports even after a reversal. Event search can show deprecated originals. Neither count tells you how many units a metric will bill.

## 4. Turn events into charges

[Usage reporting](src/metrics/usage.rs) evaluates the requested period and grouping. [Billing](src/licenses/usage.rs) independently matches each event to the customer and price intervals active at the event timestamp. One event can match several prices.

For each eligible price, the billable metric filters and aggregates the rows. The [rating code](src/rating/evaluation.rs) applies the price model to cumulative quantities. [Recurring invoice lines](src/invoices/recurring.rs) collect the quantity and cost left after applicable license coverage.

Inline ingestion runs [ledger reconciliation](src/ledger/drawdown.rs) and then [invoice reconciliation](src/invoices/mod.rs) before committing. In queued mode the [billing scheduler](src/runtime/scheduler/billing.rs) commits each stage and its successors together. A failed attempt leaves all prior publications intact.

### Queued billing stages

Follow a new batch through the [interactive four-worker test](DEVELOPMENT.md#watch-a-bill). Each box from acceptance onward shows what a reader can observe after a commit. Workers may calculate several inputs together. SQLite publishes each result with its successors in order.

```mermaid
flowchart TD
    PUT["Local S3 PUT · version and notification"] -->|Read JSONL or CSV| Accept
    HTTP["POST /v1/ingest"] -->|New rows| Accept
    Accept["Accept · searchable reports and pending meter"] --> Meter
    Meter["Metering · publish usage"] --> Rate["Rating · price that usage revision"]
    Rate --> Ledger["Ledger · post credits and record the balance change"]
    Ledger --> Invoice["Invoice · refresh lines and check close"]
    Ledger --> Alert["Alert · evaluate the recorded crossing"]
    Invoice -->|Issued and subscribed| Send
    Alert -->|Below threshold and subscribed| Send
    Send["Webhook · sign an attempt for one event and endpoint"] --> Receipt{"Receiver reply"}
    Receipt -->|Retry due| Send
    Receipt -->|Success| Ack["Commit delivery acknowledgement"]
```

In the test, the S3 upload adds five calls to the 40 already billed. At `00:00:13Z` on March 1 the object arrives and a separate `step` accepts its row. At `:14` usage reaches 45. Rating finishes at `:15` with 20 credits still available. Posting leaves 10 at `:16`. Invoice refresh at `:17` and alert evaluation at `:18` are independent children of that posting. The receiver replies `503` at `:19`. A duplicate report changes nothing. At `:24` a new signature covers the same body and the receiver replies `204`.

These are virtual UTC instants. The [timeline test](tests/live_billing/timeline.rs) compares each scheduler transition with the [WebSocket](src/runtime/live/README.md) by `event_sequence` within a generation. The socket's own `sequence` also counts economic changes and worker samples. Match stage, trace, attempt and virtual wait to [local spans](TELEMETRY.md) and check parentage. A calendar wake can share the original posting's trace. The browser only observes the stream. The test drives time and reads REST separately.

| Stage | What becomes visible on commit | Successors |
| --- | --- | --- |
| `metering` | Subscription usage and the current metric quantities for that publication | `rating` |
| `rating` | Price evaluation, costs and licensed usage. The [rating job](src/rating/queued.rs) stores exact per-interval quantities, gross charges, coverage and waivers. | `ledger` |
| `ledger` | Prepaid debits, available balances and the ordered observations for enabled or disabled balance rules | `invoice` and `alert` independently |
| `invoice` | Upcoming lines, refreshed drafts and eligible closes. Each view uses the credit offsets from the corresponding posting. | Signed delivery when subscribed |
| `alert` | Threshold status and any frozen notification intent | Signed delivery when subscribed |

Use `inspect.queue.revisions` for the latest usage version committed by each stage. A missing stage has no publication yet. The billing children carry `usage_revision` alongside the original HTTP or S3 `input_revision`. Metering may finish out of arrival order. Within a scope, each downstream stage consumes publications in metering completion order, including across retries and changes to delay settings. Independent stages can advance while another waits. A durable set of missing revisions keeps exhausted work out of subsequent calculations. Inspect `queue.exhausted` for gaps.

The ordered scheduler serializes postings for all subscriptions spending a payer's pool. Posting checks the rated inputs against the current payer, resolved report owners, terms, catalog, metrics, seats and eligible report bodies. A change triggers recalculation on the latest snapshot. The writer validates that snapshot before committing. Other writes, previews and clock wakes read only the reports already published to their stage. Corrections to a waiting batch enter at first metering. A correction to metered usage or a backfill reflection or reversal publishes a new usage version and starts rating. An amendment arriving before posting supersedes the stale row without dropping the rest of its batch.

Each alert job has an `observation` number. Changes in funding and usage preserve both sides of each balance transition, even while the alert stage is paused. At 20 credits, a threshold of 20 stays quiet. A drop to 10 fires once even if the balance has already recovered by evaluation time. The evaluator commits the threshold history and webhook intent together. Delivery retries reuse that intent and never run ledger posting.

Run `cargo test --frozen -j 2 --test release queued` for the [stage and recovery tests](tests/release/queued.rs) and the [tiered invoice replay](tests/release/scenarios.rs).

The [recorded monitor](showcase/github.mp4) shows **event deduplication**. The client resends ten chat events in a fresh request. The dispatcher runs the handler and reports zero accepted rows and ten duplicates. The [tiered billing test](tests/release/scenarios.rs#L326) also covers **request replay**, where a matching HTTP key returns the saved response and the dispatcher sets `replayed`.

## 5. Advance time, issue and deliver

The [scheduler](src/runtime/scheduler.rs) runs jobs in order of virtual time, priority and insertion sequence. Use `advance` to move the clock and `drain` to process due work. Scheduled transitions also run reconciliation. This lets a future-dated event become billable without another upload.

At [issuance](src/invoices/routes.rs), the twin calculates tax and applies available customer balance. A subscribed endpoint can receive a signed `invoice.issued` [webhook](src/webhooks/mod.rs). Delivery retries run separately from invoice issuance.

**Queued close policy.** Keep a usage invoice in draft after grace while accepted reports before the service cut can still affect that payer's subscriptions or shared credits. Manual issue returns the usual `400`. Automatic issue rechecks on invoice publication. A paused or retrying calendar wake keeps its original boundary across unrelated writes. Exhausted usage that could affect the bill keeps it open until checkpoint recovery or reset. An unprocessed S3 object and staged backfill rows do not reserve a close. Reflected changes refresh drafts, and eligible late changes replay the live ledger without rewriting an issued invoice. Existing correction windows and restrictions on deprecating invoiced events still apply.

## Queued scheduler contract

The [private socket](DEVELOPMENT.md#private-runtime-controls) accepts `initialize.settings.execution`. Omit it for the original inline behavior, fingerprint and inspection format. The object accepts `mode` (default `inline`, or `queued`), `delay_seconds` (a map from stage to unsigned 32-bit seconds, default empty) and `paused` (a list of stages, default empty). Only queued mode accepts nonempty delay and pause settings. With `queued`, the initial configuration appears in the `execution` reply field and participates in the fixture fingerprint. The [scheduler](src/runtime/scheduler/queue.rs) persists subsequent control changes in the scope's SQLite row and checkpoints. Reset reinstates the initial configuration.

The stage vocabulary is `s3`, `metering`, `rating`, `ledger`, `invoice`, `alert`, `webhook`, `backfill`, `subscription_change_expiry`, `migration`, `customer_cleanup`, `provider`, `accounting_sweep`, `follow_up` and `deliver`. The last two drive the private adjustment fixture. This contract covers the scheduler. Separate producers connect accepted usage to metering and the subsequent billing stages. A stage name alone does not publish an economic result.

### Controls and ordering

| Private command | Effect in queued mode |
| --- | --- |
| `delay` with `stage`, `seconds` | Add that many virtual seconds to the requested due time of each new job in this stage. Zero clears the delay. Existing deadlines and retry intervals stay fixed. |
| `pause` or `resume` with `stage` | Skip that stage or make it eligible again. Resume does no work itself. |
| `step` | Run at most one eligible job due now, including one delivery attempt. Return `count`, `now` and `next_due` even if more work is due. |
| `drain` with `limit` | Run eligible work due now, including newly due children, without moving the clock. |
| `advance` with `to` | Run eligible work through the specified UTC instant, then stop there. |
| `arrange` with `operation` set to `stage`, `stage` and `outcomes` | Replace a non-delivery stage's pre-commit script. Consume `timeout`, `rejection` or `success` in order, then default to success. Use the existing `deliver` operation or signed receiver for delivery outcomes. |
| `inspect` | Keep the existing trace and add `queue` with `delay_seconds`, `paused`, `revisions`, `event_sequence`, `events` and `exhausted`. The usual query filters apply to trace rows, including events by occurrence time. |

Order eligible jobs by `(due, priority, sequence)`, with smaller numbers first. Paused jobs remain in `pending` and are excluded from `next_due`. Overdue jobs run at the current clock, including webhook signatures and retry calculations. Neither step nor drain changes time. A drain limit of 0–100,000 or the advance limit of 100,000 counts attempts. If eligible work remains through the target, return `job_limit` with the committed count, current time and pending trace. Never jump past unfinished eligible work.

### Bounded workers and clock ownership

Queued initialization also accepts process options `workers` (1–8, default 1) and `auto_tick_ms` (20–60,000 milliseconds, omitted for manual time). These appear in the initialization reply when specified. They stay outside the fingerprint and checkpoint, so a restart can resize the pool without changing IDs. The default manual driver runs only during a private clock command.

For live runs, `auto_tick_ms` reserves the scope's clock until process exit. Each tick targets the starting virtual instant plus elapsed monotonic time. Skipped ticks do not accumulate on a queue. Restart, reset and restore anchor the next tick to the stored clock. Downtime adds no virtual time. A competing automatic initialization or manual clock command is rejected while that owner is alive. Inspection, ingestion and stage controls remain available during work.

The [worker pool](src/runtime/scheduler/workers.rs) dispatches a contiguous group of equal-deadline jobs through one bounded Tokio channel per slot. Each group uses at most the configured number of slots, the remaining attempt budget and 16 MiB of **encoded input** for replicas. A single large snapshot runs serially. The limit applies to concurrent replicas. Fixture size, decoded objects and retained billing history can exceed it. Excess work stays in SQLite under the existing [admission limits](#queued-acceptance-and-overload).

* Blocking workers parse immutable S3 versions and calculate meter totals and prices. Each cumulative calculation sees the precise report membership through its position in the group. Publication rechecks the scheduler head after each commit. An earlier failure or a new higher-priority job invalidates the remaining results.
* Single jobs and stateful work such as charging quotas, posting credits and evaluating crossings run in order on a blocking worker. The scheduler copies the current row, computes effects and encodes the new row outside the SQLite lock. A short conditional update compares the original bytes, including generation and attempt sequence. On a conflict, the driver discards the uncommitted results and reads fresh state. A generation change rejects the drive. Only a committed attempt consumes the job budget.
* The scope reservation spans dispatch through publication, including signed delivery. Acknowledgement conflicts retry the database update without another send. Process death releases the reservation and discards transient claims. Pending jobs, their inputs and any committed predecessors remain recoverable. SIGINT and SIGTERM stop dispatch, release held workers, finish an in-flight acknowledgement where possible and flush local telemetry. Workers run under the service's mandatory offline policy.

Private `workers` reports process-local `capacity`, current `active` counts by stage and `claims` keyed by generation and attempt sequence. A claim moves through `dispatched`, `computing` and `calculated`, or `sending` for a signed delivery. `peak_computing` counts overlapping calculations by stage. `saturated` counts groups with an extra candidate beyond the available width. These diagnostics stay out of deterministic `inspect` and checkpoints. For interruption tests, `hold` with a non-webhook `stage` stops publication after calculation until `release`. A held calculation owns no SQLite transaction. Use a receiver to stall a signed delivery.

Run `cargo test --frozen -j 2 --test runtime --test release --test s3 workers -- --test-threads=1 --nocapture` for [clock and shutdown](tests/runtime/workers.rs), [parallel calculations, shared credits and restart](tests/release/queued_workers.rs) and [concurrent file versions](tests/s3/queued.rs).

### Job and observer fields

In queued mode each `pending`, `executed` or `exhausted` trace carries the following fields. Read `State::is_queued()`, `State::pending_jobs()`, `State::queue_snapshot()` and `State::stage_events()` on the same state to observe a consistent revision. Inline snapshots have no queue. Domain code uses `State::schedule_with_input(due, priority, correlation, parent, kind, StageInput { cause, input_revision })` inside the producer transaction. The job kind determines its stage.

| Fields | Meaning |
| --- | --- |
| `scope`, `id`, `parent`, `correlation` | Scope object with `run`, `account`, `mode`. Identify a logical job by scope and ID across retries. Parent is the originating job ID or null. Use an opaque correlation to follow related work. |
| `kind`, `stage`, `cause`, `input_revision` | Scheduler operation, stage, source (`http`, `s3`, `scheduler` or `fixture`) and u64 producer revision. Existing scheduled work defaults to the current usage revision. Children inherit the initiating input unless explicitly supplied. |
| `attempt`, `priority`, `sequence` | One-based attempt, signed priority and scope-local insertion sequence. Each retry takes a fresh sequence. Delivery traces also expose `event_id` and signed deliveries include `endpoint_id`. |
| `enqueued_at`, `delay_seconds`, `due` | Virtual insertion instant of this attempt, configured stage delay in whole seconds (zero on retries), and earliest execution instant including any explicit wait. |

For signed delivery, join `outbox[].id` to `pending[].event_id` or `attempts[].id`. Queued webhook intents include `event_type` for pinned catalog entries. They include `customer_id` only when the corresponding customer, invoice, subscription or backfill identifies a local customer at publication. Custom fixture event names, arbitrary properties and message bodies stay private.

The last 1,024 committed stage events are kept in order. Each has `event_sequence` (scope-local u64 starting at one), `at`, `transition`, `outcome` and `job` (the trace above). Transitions are `enqueued`, `started`, `completed`, `retry`, `exhausted` and `canceled`. Outcome is `success`, `rejection`, `timeout` or null when no result was recorded. A retry describes the failed attempt, followed by an enqueue for its successor. Observe after SQLite commit. On a gap or a restore/reset generation change, rebuild from the snapshot. Never expose job payloads, receiver secrets or replay keys.

All instants above and `now` are virtual RFC 3339 UTC ending in Z. Compute virtual wait from start minus enqueue and virtual lateness from start minus due, both in milliseconds. Measure real elapsed time separately with a monotonic clock in milliseconds. A simulated delay is never a measured duration.

### Commit, retry and recovery

Each queued attempt commits its domain effects, completion and successors in the same scope transaction. If a handler returns an error or fails its pre-commit script, the scheduler discards its changes and retries after 1 then 2 virtual seconds. Three failures exhaust the job. If the SQLite write itself fails, the whole attempt rolls back and the original job remains pending. Earlier commits stand.

Delivery keeps its seven existing backoffs and eight-attempt budget. Disabling an endpoint cancels its pending deliveries. A terminal failure remains visible in `exhausted`, creates no further work and does not block unrelated jobs. Recover by restoring a checkpoint before failure or resetting the fixture. Domain-specific scheduling such as S3 cursor continuation remains under the domain's own policy.

A restart reads pending work from the same SQLite snapshot. Webhook I/O leaves the intent pending until its acknowledgement commits, so a crash can redeliver the same event. One queued clock driver per scope holds a [reservation](src/runtime/reservation.rs) through I/O. Restore and reset advance a durable scope generation outside replayable job identity. A second driver or a stale completion returns `control_rejected`, even when the replacement job has the same ID and sequence. A receiver may already have observed the request.

Run the [offline scheduler tests](tests/runtime/queued.rs) with `cargo test --frozen -j 2 --test runtime queued::`. They follow a real backfill through a failed reflection, a committed successor and signed delivery retries.

## Follow two events through the integration test

The [tiered billing test](tests/release/scenarios.rs) runs two isolated scopes against one database. Follow the first split in either scope.

| Stage | What the test verifies |
| --- | --- |
| Upload | Event `a` reports 90,000 units. Replaying the request and resending the event leave one report. A conflicting request gets `409`. |
| Measure | Event `b` adds 60,000 units. Search finds two reports. The metric sums `units` for `calls` and returns 150,000. |
| Rate | The first 10,000 units cost $10, the next 90,000 cost $72 and the last 50,000 cost $25. The subtotal is $107. |
| Close | At period end, manual issuance returns `400` during the 12-hour reporting grace period. The balance stays untouched. |
| Settle | After grace, the test funds the customer balance and issues the invoice. Tax adds $8.56. One $115.56 debit pays the invoice in full. |
| Deliver | The receiver returns `500`. After a restart, the twin retries five virtual seconds later with the same body and a new signature. Replaying issuance leaves one debit. |

Run the test from the repository root with the [local prerequisites](DEVELOPMENT.md#start-and-verify).

```sh
cargo test --frozen --test release scenarios::parallel_restore_and_restart -- --exact
```

## Bill in credits and invoice the overage in USD

The [shared allowance test](tests/monitor/shared-allowance.test.mjs) drives the [52-second recording](showcase/README.md). Juniper Studio has one 100-credit grant for March 1–7, 2026 UTC. Two metrics each use `COUNT(*)` filtered by event name. The plan has two seven-day unit prices in `credits`, both with `conversion_rate` set to `0.05` and an invoice currency of `USD`. These are fictional simulator terms.

| Input | Meter calculation | Credits applied | Amount due |
| --- | ---: | ---: | ---: |
| Chat messages over HTTP | 30 × 1 = 30 credits | 30 | $0.00 |
| Coding agent runs in local S3 JSONL | 18 × 5 = 90 credits | 70 | $1.00 |
| Total | 120 credits | 100 | **$1.00** |

The [ledger](src/ledger/drawdown.rs) applies credits from the same grant to both prices. The [invoice](src/invoices/lines.rs) converts only the uncovered part of the agent line, **(90 − 70) × $0.05 = $1.00**. The test compares that calculation with the upcoming and issued lines. When the clock reaches March 8 at 12:01 UTC, both new weekly counts read zero. The closed week still shows 30 messages and 18 runs. The grant does not renew.

### Single-meter credit test

The separate [credit billing test](tests/release/scenarios.rs#L592) starts with 100 prepaid credits. Each call costs **2 credits**. The customer pays **$0.25 per credit** for usage beyond that balance. The twin sends a low-balance webhook before the customer runs out.

The plan sets the invoice currency to `USD`. Its usage price sets `currency` to `credits`, `unit_config.unit_amount` to `"2"` and `conversion_rate` to `0.25`. The metric sums `units` on `calls` events. The [ledger](src/ledger/drawdown.rs) applies prepaid credits before the [invoice code](src/invoices/lines.rs) converts the uncovered amount to USD.

| Upload | New charge | Credits left | Result |
| --- | ---: | ---: | --- |
| 40 calls | 80 credits | 20 | The balance equals the threshold. No webhook fires. |
| 5 more calls | 10 credits | 10 | The balance crosses below 20. One signed webhook fires. |
| Retry the 5 calls with the same event key | 0 credits | 10 | No second debit or alert. |
| 15 more calls | 30 credits | 0 | The last 10 prepaid credits cover part of the charge. The remaining 20 cost $5.00. |

At issuance, the invoice shows 60 calls, a line subtotal of 120 credits and 100 credits applied. The amount due is **(120 − 100) × $0.25 = $5.00**.

### When the webhook fires

The test creates a `credit_balance_dropped` alert for the customer in `credits` with a threshold of 20. It registers a webhook endpoint for `customer.credit_balance_dropped`. The [alert evaluator](src/alerts/evaluate.rs) checks whether the previous balance was at least 20 and the new balance is below 20. Further consumption below 20 stays quiet.

The test drains scheduled work after the crossing and verifies the signature, customer, alert ID, pricing unit and threshold before advancing to invoice issuance. The payload’s `balance_threshold` is `"20"`. To see the remaining 10 credits, the test reads `GET /v1/customers/{customer_id}/credits/balance?currency=credits`.

```sh
cargo test --frozen --test release scenarios::usage_credits_alert_and_usd_overage -- --exact
```
