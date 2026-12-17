# How an event becomes a bill

The central compatibility requirement is that a client can change the past and observe the right consequences now. A replay of stored HTTP responses alone cannot satisfy that requirement. A client can create new IDs, change the effective date, or submit the same events in a different order.

## What Orb documents

[Query-based billing](https://docs.withorb.com/architecture/query-based-billing) describes two paths. Low-latency counters in Redis/MemoryDB drive alerts. Billing reads raw events from a columnar store, resolves corrections at read time and applies metric definitions and versioned commercial terms. Orb tracks dependencies to invalidate stale invoice fragments. The stream can lead the invoice read. Neither a webhook arrival nor a current counter proves the final amount.

[Billing architecture](https://docs.withorb.com/architecture/billing-architecture) describes a second separation. A subscription edit computes the invoices implied by the new timeline, compares them with existing records and validates an atomic set of changes called an InvoiceDiff. It may edit or remove drafts, create invoices, void or compensate issued records, and change ledger entries. A paid invoice remains evidence of what happened. A credit note can compensate for unused service. The public description does not establish a database schema, message broker, service topology, or transaction protocol across external providers.

```mermaid
flowchart TD
  E[Accepted events] --> C[Fast counters] --> A[Threshold evaluation] --> W[Webhook delivery]
  E --> R[Raw events]
  X[Corrections and backfills] --> V[Effective event set]
  R --> V
  V --> M[Metric per service interval]
  S[Subscription timeline and plan versions] --> M
  S --> P[Rate and apply billing terms]
  M --> P
  L[Credit and payment history] --> P
  P --> D[Compare expected with existing documents]
  I[Invoices and credit notes] --> D
  D --> H[Preview or stage]
  D --> T[Atomic billing change]
  T --> I
  T --> L
  T --> W
```

Arrows express logical dependencies inferred from the guides. They make no promise about network order. The preview branch represents the client-visible result, which may omit internal changes.

## Proposed local model

Use one process, one isolated transactional store per test run and a controllable scheduler. Full recomputation for the affected customer and currency is a reasonable starting point for small fixtures. Preserve stable business identities when matching a recomputed line to a previous one. A cache or worker split should be invisible to the contract suite.

| Durable input or record | Identity and history to preserve | Derived reads or effects |
|---|---|---|
| Account, mode, configuration | Key scope, timezone, grace windows, currency definitions, provider settings, feature flags | Request defaults, validation, scheduled work |
| Customer and related identities | Internal ID, external ID, aliases, parent and billing entity links, effective timezone | Routing, aggregation, invoice recipient |
| Usage | Original event, supplied key, event and arrival times, resolution, amendment/deprecation and backfill history | Search, metric inputs, alerts and costs |
| Commercial terms | Item, metric, price, plan and version, coupon, adjustment, interval and schedule references | Effective rates and eligibility for a service instant |
| Subscription | Customer, timeline revisions, phases, quantities, licenses, scheduled actions, pending change | Entitlement, expected service and billing windows |
| Financial records | Invoice, lines, credit note, payments, prepaid blocks, ledger entries, balance transactions | Open amount, available credits, receipts, reconciliation |
| Delivery and replay | Request fingerprint and response, job due time, logical notification and individual attempts | Retries, deduplication and trace logs |

Scope all keys and lookups to an account and mode. Retain the source request and revision behind each derived line for local diagnostics. Exclude diagnostic fields from Orb responses. Use exact decimal arithmetic and preserve public field types. Keep distinct units for metric quantities, pricing currency, settlement currency and monetary balances. Store actual timestamps separately from customer-local dates.

### Processing a change

1. Authenticate, select the namespace and resolve identifiers. Match a supported operation in [the HTTP inventory](paths.tsv), then enforce the operation schema and guide-specific constraints. Handle request replay separately from event deduplication.
2. Freeze the request instant. Resolve effective dates using the customer's calendar. Derive boundaries from the billing anchor, phases, price intervals, license changes and scheduled actions. Keep a record of the version applicable on each segment.
3. For each affected window, resolve active events including overlays. Aggregate at the metric's required scope. Avoid summing distinct counts or independently resetting a tier ladder at every internal segment. Apply the relevant price, proration, eligibility and adjustment rules at their declared scope.
4. Calculate proposed financial effects against the existing book. Track past deductions so recomputation cannot spend the same credit twice. Compare economic content before allocating IDs. A no-op must leave existing financial identities and delivery counts stable unless the operation explicitly emits a separate event.
5. Validate the entire change. Choose dry run, staged change or commit according to the request. Serialize overlapping writes to a shared balance. Commit financial changes and durable notification intents together. Deliver callbacks separately. A delivery failure must never replay the charge.
6. Re-read through the public API. Assert state as well as response shape. Save a private trace of the effective inputs, grouping, intermediate amounts, chosen revisions and reasons for each document action.

These are proposed evaluation steps. They do not establish an undocumented order for simultaneous actions or a universal formula for every pricing model.

### Three independent time axes

| Axis | Decides | Regression to catch |
|---|---|---|
| Effective time | Which service period, price, entitlement and expiry apply | A late event charged at the rate in effect on arrival |
| Observation time | Which facts the request could see and whether reporting is allowed | A preview that leaks a future correction |
| Scheduled time | Invoice issuance, change expiry, retries and later processing | A clock jump that loses intermediate work |

Use UTC instants for comparison and calendar arithmetic in the configured zone for local boundaries. [Timezone localization](https://docs.withorb.com/essentials/timezones) places a March 1 event at 07:00 UTC in February in Los Angeles and March in UTC. Include a daylight-saving transition and a short month in the acceptance suite. Specify interval inclusivity per field. A universal 24-hour day is incorrect.

## Resolve broad claims using the narrower contract

| Question | Decision for compatibility |
|---|---|
| Can every operation be previewed? | [Dry run](https://docs.withorb.com/essentials/dry-run) excludes ingestion, amendment and deprecation. These may execute normally. Check the response header `Orb-Dry-Run: true`. Reject a dry run with an idempotency key. |
| Is the response a complete diff? | [Changed resources](https://docs.withorb.com/essentials/previews) can include lookahead invoices and omit draft removals. Compare readbacks. In payable-only mode inspect just immediately payable created invoices. Preview IDs are disposable. |
| Does staging grant access? | [Pending changes](https://docs.withorb.com/essentials/pending-changes) persist intent and lock conflicting mutations. A staged creation is unavailable by subscription ID until apply. Verify expiry at 24 hours, single use and no automatic rollback after external payment failure. |
| Does a historical correction rewrite every bill? | [Reporting errors](https://docs.withorb.com/events-and-metrics/reporting-errors) explicitly limits the effect on credit deductions in issued invoices. Keep the historical event view and issued financial evidence separately testable. |
| Are new prices automatically eligible for existing license credits? | [License allocations](https://docs.withorb.com/product-catalog/license-allocations) freeze the selected set on save. Check the new version's explicit price associations. |

Where the guides and wire schema disagree, retain both observations and record a discriminating sandbox test. For response types start with the pinned schema. For business behavior start with the most specific endpoint or feature guide. Treat unresolved behavior as unverified. Never infer support from a 200-shaped fixture.
