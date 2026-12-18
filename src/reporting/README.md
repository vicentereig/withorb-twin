# Private reporting and close

Run `cargo test --frozen --test reporting`. The [Rust integration suite](../../tests/reporting.rs) exercises the private Unix socket, scoped SQLite, generated REST handlers and a local signed webhook receiver. The [pinned guide](../../sources/llms-full.txt#L22889) and [reporting spec](../../spec/integrations.md#revenue-and-receivables) describe the source behavior. The controls, timing and accounting choices below are synthetic twin policies. The snapshot assigns no public reporting operations.

## Inputs and report grain

Send the private command with `op` set to `reporting`. The [action](control.rs) selects a `kind` from the following table. Runtime scope, checkpoint and restore rules apply. No command schedules HTTP, mail or provider work.

| Kind | Inputs and result |
| --- | --- |
| `record` | Accepts a revision identifier in `source` and a complete [line](journal.rs) in `line`. Replaying an identical source returns `recorded=false`. A conflicting source or change of line currency or existing dimensions rejects the write. The first bill may supply a missing invoice ID. |
| `invoice_line` | Accepts `source`, `invoice`, `line` IDs and optional boolean `implementation`. Reads an issued fixed fee, its frozen tax-exclusive amount and subsequent notes or void from the service. Import again with a fresh source after a billing change. |
| `report` | Takes `currency`, account-local dates `start` inclusive and `end` exclusive, optional `monthly` and a distinct list of `axes`. Returns flows, closing balances, pivot rows and signed events with original dates and revision IDs. |
| `lock` | Takes the first day of a completed `month`, a synthetic admin `key` and `status` of `pending`, `closed` or `open`. Returns the lock history. |
| `history` | Returns the ordered transitions. An empty history means all months are open. |
| `aging` | Takes `currency` and `as_of`. Reads issued documents, customer calendars, settlements, adjustments and voids directly. Returns invoice rows and bucket totals. |
| `capped_tiers` | Takes decimal `quantity` and `tiers` with `min`, `unit_price` and `max_total`. Selects the highest qualifying minimum, rates all units and caps the result. |
| `simulate` | Takes `name`, historical instants `start` and `end`, distinct subscription IDs in `subscriptions`, and named `scenarios` with price replacements keyed by original ID and optional replacement adjustments. Returns per-customer and per-currency comparisons. |

Journal ingestion is explicit. The [billing tests](../../tests/reporting/billing.rs) read daily periodic costs and a matching scoped credit debit from the public APIs and submit their separate journal lines. A usage line receives only the remaining credit-ineligible charges. The block line receives units drawn on the service date and its own cost basis. A frozen invoice alone lacks the daily usage and block attribution. The driver determines when usage has cleared grace and when revisions are ready. There is no background journal sweep or emulated dashboard lag.

Each line has an ID, currency, customer dimension, half-open service interval and tagged service. Amounts are nonnegative decimal strings. The driver supplies tax-exclusive bills, notes, priced daily usage and minimum shortfalls. A source covers one line revision. Daily shares use exact rational arithmetic through aggregation. Output uses the [rating formatter](../rating/mod.rs), which rounds repeating decimals at 28 places. The local service interval limit is 36,600 days.

- Spread fixed amounts and each line's share of a minimum over service days. Recognize implementation fees on day one. For discounted daily charges consume the fixed discount in date order and then apply the percentage in points, following the [billing order](../../sources/llms-full.txt#L19413). The upstream rater handles maximums and proration.
- Count imported service days and cancellation cutoffs in the subscription billing timezone. For a one-off use the customer timezone available at import. Event `start` and `end` follow this calendar. Post each daily share at local midnight converted to the account date, summing shares when two midnights fall on one date. Apply locks after conversion. Invoice, note and void dates already use the account clock.
- Reconcile against the frozen invoice total less line taxes, independent of collections and import order. Keep posted line amounts when they already sum to that net. Otherwise assign each residual cent to a different unconverted advance line with the largest rounding error in the required direction, breaking ties in frozen invoice order. Validate credits against the original posted line. These allocation and midnight conventions are local choices.
- Defer the full cost of an invoiced block on its effective date even across installments. Recognize draws at basis. Zero-basis activity earns zero. Use the day after the stated expiry for the residual, following the recognition guide where the close checklist differs.
- Record billing by invoice date, even if issuance is later. Apply notes and voids by action date. A voided bill reverses its remaining net.
- To settle an unbilled accrual, resubmit the same line ID under a fresh source with the first bill and its invoice ID. The twin links earlier events and pivots to that invoice on dates open at the time of the link. [Closed rows](../../tests/reporting/parity_53.rs) keep their original dimensions. The line balance carries forward across the link. This timing is a local choice.
- For a recurring fixed fee, freeze each positive-quantity credit's service dates in the billing timezone. Spread its posted net over only those days. Manual amount credits carry zero quantity and spread over the original period, even when the caller supplied dates.
- For a cancellation, reverse the remaining daily service after applying quantity reductions. If multiple notes start at termination, the local rule treats the last one posted on the invoice as the cancellation. A backdate before a reduction subtracts the full posted credit. When a cutoff splits a reduction, allow up to half a cent of prior rounding per split credit before rounding the cancellation. Put any residue on the last served day.
- Reimport older snapshots with a fresh source to apply these rules under the current locks. For complex corrections spanning multiple lines or repricing without a quantity reduction, supply reconciled line revisions directly.
- Compute deferred and unbilled per line before grouping. Totals include opening history for closing balances. Rows show period changes in those balances. Pivots support customer, plan, subscription plan, item, price, metric, block, invoice and credit note. Missing dimensions are null. The fixed-fee importer uses the assignment at service start for both plan fields. Explicit inputs can distinguish them.

## Close and history

Set pending, drain due work through the runtime, then close the same month. Close checks the actual queue and synthetic key policy inside the write transaction. Future jobs do not block close. Each transition captures the resulting first open month. Closing also closes all earlier months and reopening opens all later ones. Read the highest sequence number for the current boundary.

Each revision keeps the boundary in effect at recording time. The [projection](revenue.rs) calculates the difference between successive service schedules, rolls locked dates forward to the first open day and groups catch-ups by revision, line and note. Reopening affects subsequent revisions. Previously posted catch-ups stay in place. This policy and the choice of billing date require upstream comparison.

## Receivables and application boundaries

[Aging](aging.rs) uses the customer's next local midnight as an exclusive cutoff. The frozen collectible amount includes tax and cash applied at issuance. The twin replays only the invoice's subsequent balance transactions before that cutoff. A release increases the amount due and a reapplication reduces it. If the customer spends released cash on another bill, voiding the adjustment can reopen the first invoice for more than its original amount due. Cash movements leave revenue unchanged.

Active adjustment credits reduce the collectible amount to a minimum of zero. Failed and synced bills remain collectible until payment, full credit or void. Payment received date takes precedence over the date the payment was recorded. Day 91 starts the last bucket. A one-off has no plan. The live view uses the current customer timezone and retained invoices. It cannot reconstruct deleted customers or historical timezone changes.

The [application fixture](../../tests/reporting/self_service.rs) owns trial and product access decisions. It checks active, funded, effective blocks with matching item filters, pages through credits and rechecks on activation or delayed delivery. It uses public trial, plan change, payment and top-up operations. No entitlement state or purchase cap lives in the service.

The [rating implementation](../rating/README.md) supplies the sole custom function and simulations. They use read-only inputs. Simulations compare pre-tax costs before shared credits, excluding trial intervals, grants and fixed quantity transitions. There is no uploaded code, deployment, churn model or completion email. The suite compares the entire serialized state along with invoice and balance reads before and after the comparison.
