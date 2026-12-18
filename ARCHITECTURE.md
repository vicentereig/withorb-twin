# Orb Twin architecture

A `200` from `POST /v1/ingest` can mean a new report, a duplicate event or a replayed request. For a fresh, valid batch, Orb Twin records new events and reconciles credits and invoices in one SQLite transaction. Issuance can wait for the reporting window to close. The virtual clock drives scheduled work, including webhook retries.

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
    Reports --> View
    Edits["Amendments and deprecations"] --> View
    View --> Reads["Usage, costs and alerts"]
    View --> Charges["Match subscription, evaluate metric and rate usage"]
    Terms["Customers, terms and prices"] --> Charges
    Charges --> Ledger["Apply prepaid credits"]
    Ledger -->|Balance crosses below threshold| Alert["Queue low-balance webhook"]
    Ledger --> Draft["Convert uncovered charges and update drafts"]
    Draft --> Issue["Issue invoice and apply available balance"]
    Issue --> Delivery["Deliver signed webhook to subscribed endpoint"]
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

Each new report keeps its original body, receipt time and arrival sequence. A batch that adds ordinary events increments `events.version` once. The event timestamp determines when service occurred. The sequence preserves arrival order even when timestamps match.

[Local S3 delivery](src/s3/delivery.rs) parses JSONL or CSV and passes batches through the same validator via `events::accept`. A throttled file can resume at the next minute boundary.

## 3. Decide which reports count

[`events::effective`](src/events/projection.rs) rebuilds the current set of events from stored reports. It selects the latest amendment and excludes deprecated reports. Readers resolve customer identities against current state, so an accepted event can start matching a customer later.

A [backfill](src/events/backfills.rs) stages historical events in a separate key space. Each event must fall within `[timeframe_start, timeframe_end)` and match the backfill’s customer if one is specified. Staging leaves effective usage unchanged. At reflection, the scheduler makes those rows visible together. A replacement backfill also hides matching older reports. Reverting it removes that layer and exposes any reports still eligible underneath.

This distinction matters when debugging. Event volume counts accepted reports even after a reversal. Event search can show deprecated originals. Neither count tells you how many units a metric will bill.

## 4. Turn events into charges

[Usage reporting](src/metrics/usage.rs) evaluates the requested period and grouping. [Billing](src/licenses/usage.rs) independently matches each event to the customer and price intervals active at the event timestamp. One event can match several prices.

For each eligible price, the billable metric filters and aggregates the rows. The [rating code](src/rating/evaluation.rs) applies the price model to cumulative quantities. [Recurring invoice lines](src/invoices/recurring.rs) collect the quantity and cost left after applicable license coverage.

On a successful fresh ingest, the dispatcher runs [ledger reconciliation](src/ledger/drawdown.rs) and then [invoice reconciliation](src/invoices/mod.rs) before committing. The ledger recalculates applicable prepaid credit use. The invoice code refreshes drafts and checks which invoices can issue. The [runtime](src/runtime/mod.rs) saves the updated scope and any keyed response together. If reconciliation fails, the transaction rolls back. Transport quota stays consumed.

The [HTTP monitor](showcase/github.mp4) shows a replay that leaves usage unchanged. The dispatcher marks a replay with `replayed`. For an executed batch, it reports `accepted` and `duplicates` from the change in arrival sequence.

## 5. Advance time, issue and deliver

The [scheduler](src/runtime/scheduler.rs) runs jobs in order of virtual time, priority and insertion sequence. Use `advance` to move the clock and `drain` to process due work. Scheduled transitions also run reconciliation. This lets a future-dated event become billable without another upload.

At [issuance](src/invoices/routes.rs), the twin calculates tax and applies available customer balance. A subscribed endpoint can receive a signed `invoice.issued` [webhook](src/webhooks/mod.rs). Delivery retries run separately from invoice issuance.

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

The [credit billing test](tests/release/scenarios.rs#L563) starts with 100 prepaid credits. Each call costs **2 credits**. The customer pays **$0.25 per credit** for usage beyond that balance. The twin sends a low-balance webhook before the customer runs out.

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
