# Billing journey evidence

[The integration tests](../tests/release/scenarios.rs) contain the ordered requests, JSON bodies, headers, status checks and subsequent reads. [The release audit](../tests/release/audit.rs) checks the required successful claims, repeated operations and rejected branches. Steps below are one-based in the emitted traces. Only successful public calls earn HTTP claims. A denied operation has a digest but no claim.

All observations are **twin-only**. **Documented** below identifies the rules checked against the 13 December 2026 [snapshot](../spec/snapshot.md) and its [full text](../sources/llms-full.txt). Fixture amounts, exact local errors, execution timing, defaults, allocation order and control operations are twin-only unless explicitly attributed to the documentation. **Unresolved** identifies the decisive hosted probe under the [separate capture protocol](../spec/testing.md). There are no hosted observations.

Each journey starts with a fresh synthetic test account, a fixture scope and a private SQLite checkpoint. Default time is March 1, 2026 at 00:00 UTC. Requests use the local bearer key and JSON under `/v1`. Every run checks authenticated ping and a rejected key. The subscription customer alias is `shared`. Unless specified, the metered price sums `units` for `calls` at USD 1 monthly in arrears. The default service window is March 1 inclusive to April 1 exclusive. Runs compare full normalized replies on restoration. Virtual time, delivery sinks, restart, injected failure and restoration are [private controls](../spec/runtime.md).

## JOURNEYS-01 · onboarding

**Documented** · See lines 23861–23932 and 24011–24073, [usage](../spec/events.md) and [invoice eligibility and attempts](../spec/invoices.md). A metric filters reported events. The payment attempt and invoice state establish settlement.

**Twin-only** · Steps 3–12 read the synthetic seller, create the customer, enable automatic collection with a synthetic Stripe mapping and grant USD 5 and 11 tokens. Ingest `eligible` (7 calls) and `excluded` (42 other units) before creating either metric. Search finds both. Steps 13–29 publish both filters, evaluate 7 and 42 separately and create a mixed plan covering the earlier timestamp. Schedule, usage, raw search and upcoming invoice agree. Only the calls metric contributes to the USD 7 line. The USD 31 platform line has quantity one. A USD 5 debit leaves USD 33 to pay and an untouched token ledger.

Steps 30–44 reject premature issue with 400, read back the unchanged draft, advance past grace, sync a default test card and issue. One successful attempt pays USD 33. Steps 45–61 restore before sync. Issuance without a method leaves an issued invoice with a failed USD 33 attempt. Create a portal session, then use a synthetic single-use token on `POST /invoices/{id}/pay`, key `checkout`. Replay returns the same 200 and a replay marker. A fresh payment on the paid invoice returns 400. GET shows one success plus the original failure, historical amount due 33.00 and unchanged ledgers.

**Unresolved** · Compare first and terminal GETs after an actual test-mode decline and authorized sandbox checkout, including attempt order, timestamps and paid `amount_due`. The token request is a checkout substitute.

## JOURNEYS-02 · T1-east and T1-west

**Documented** · Lines 2098–2136 cover HTTP idempotency. Lines 17136–17165 give 150,000 calls, USD 107.00 subtotal, 8.56 tax and 115.56 total.

**Twin-only** · Two concurrent scopes share a database and reuse keys. Steps 9–13 post 90,000 under `Idempotency-Key: upload`, replay it, reject a changed batch with 409, submit the same event key in a fresh batch and add 60,000. Usage and dated search find 150,000 across two originals. A separate partition of 1 and 149,999 yields the same amounts. Steps 17–28 reject early issue with 400, verify the draft and empty cash history, then fund USD 115.56 and retry with key `issue`. Three tiers yield 10.00, 72.00 and 25.00. The fixture uses 8% tax and zero buffer. A single debit links to one paid invoice with zero due. Steps 29–38 restart after a 500 callback, verify the same signed event payload at +5 seconds, replay issue with the same key and repeat the invoice, customer and transaction reads.

**Unresolved** · With known grace, buffer and tax settings compare exact issue eligibility, tax-inclusive fields, 409 body and replay after an unsuccessful issue.

## JOURNEYS-03 · T2-utc and T2-pacific

**Documented** · Lines 10509–10540 and 11983–11990 describe customer-local calendars and event time during grace.

**Twin-only** · Start February 1 at 10:00 UTC. At March 1 08:30 UTC ingest one unit dated 07:00 UTC. Steps 12–14 and 20–22 read both invoice periods and query both usage windows after a jump and a stepped advance from the same checkpoint.

| Zone | February start UTC | March start UTC | April start UTC | February / March units and USD |
|---|---|---|---|---|
| UTC | Feb 1 00:00 | Mar 1 00:00 | Apr 1 00:00 | 0 / 1 |
| America/Los_Angeles | Feb 1 08:00 | Mar 1 08:00 | Apr 1 07:00 | 1 / 0 |

**Unresolved** · Observe both usage ranges and issued service boundaries on equivalent accounts after real grace has elapsed.

## JOURNEYS-04 · T3

**Documented** · Lines 10077–10300 and [pending changes](../spec/subscriptions.md#preview-stage-and-commit) cover the staging header, edit lock and 24-hour expiry.

**Twin-only** · Steps 6–17 create an advance subscription with `Include-Changed-Resources: true`, first with `Dry-Run: true`, then with `Create-Pending-Subscription-Change: true`. Both 201 projections show USD 31.00. Only staging persists a pending record. GET of the projected subscription returns 404. Step 13, PUT with `net_terms=1`, returns 404 with type suffix `404-resource-not-found` and title and detail `Subscription not found`. The pending record is unchanged. Ordinary subscriptions and invoices remain empty.

Steps 18–24 cancel. Steps 25–33 verify pending one second before expiry and cancelled at expiry. Steps 34–40 apply. Each branch rejects a subsequent apply with 400 and clears the pending list. Only apply yields one live subscription and one USD 31 invoice.

**Unresolved** · Repeat the competing PUT and apply after each terminal state. Compare error status, type and detail, change status, ordinary lists and expiration visibility.

## JOURNEYS-05 · T4

**Documented** · Lines 17517–17713, especially 17653, and [invoice calculation](../spec/invoices.md) cover adjustment order and the fixed-only exception.

**Twin-only** · Grant USD 12. Supply the minimum before the discount in the plan request. Steps 8–14 rate 200 × USD 0.10. The line's 20.00 subtotal and −2.00 discount yield 18.00 before a +32.00 minimum. The adjusted subtotal is 50.00. One debit consumes 12, leaving zero prepaid and 38.00 due. Steps 15–19 restore before plan creation and use only a USD 31 advance fee. Its sole adjustment is −3.10, with 27.90 due, no minimum and no prepaid debit.

**Unresolved** · Compare the two invoice line arrays, intermediate precision, due amounts and ledger under equivalent prepaid eligibility and no tax.

## JOURNEYS-06 · T5

**Documented** · Lines 3908–3923 permit a backdate after the latest paid invoice. Lines 4773–4905 and 16295–16326 describe atomic changes and callback retries.

**Twin-only** · Pay a March 1 advance invoice with USD 31 of customer cash. On March 16 call `POST /subscriptions/{id}/cancel` with `requested_date`, March 11, `allow_invoice_credit_or_void=true` and changed resources enabled. Step 14 previews a USD 21 refund with dry run. Step 20 aborts a SQLite write during cancellation with key `cancel` (500). Both branches preserve the paid invoice, subscription, zero cash balance, empty note list and transaction history.

Step 26 commits with the same key. Step 33 replays it. Step 41 verifies the signed callback after receiver 500 then 204 at +5 seconds. After each branch, list and fetch the refund, match the paid invoice and transaction references, and require exactly one USD 21 credit, 21.00 balance and ended subscription. The original paid invoice gains only a note summary. No funds are transferred externally.

**Unresolved** · Observe note fields, dates, balance posting and callback bytes and ordering on a separately authorized test cancellation.

## JOURNEYS-07 · T6-open and T6-issued

**Documented** · Lines 11967–12012 distinguish archived usage from changes to deductions already shown on an issued invoice. See [backfill transitions](../spec/events.md#a-time-range).

**Twin-only** · Grant USD 10, ingest 7 and advance to March 3 or past April 1 grace. Steps 12–21 create a March 1–2 replacement and stage 9 through `POST /ingest?backfill_id=…`. Before close only the original is visible and the ledger still debits 7. Close, drain and GET the backfill. Step 24 rejects another upload with 400. After reflection and again after reversion, search by ID, compare both deprecation flags, usage, debit, balance and invoice list. Usage and the single effective debit follow 7 → 9 → 7, leaving 3 → 1 → 3. Only the open branch checks the upcoming line at steps 29 and 37. The issued invoice stays byte-equivalent as normalized JSON, including its 7.00 credit application.

**Unresolved** · Poll for reflected and reverted on separate open and issued test periods, then compare archive visibility, adjustment rows, ledger identity and issued history independently.
