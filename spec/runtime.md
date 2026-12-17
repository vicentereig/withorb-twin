# Headless execution contract

Everything in this chapter is a proposal for the twin. Only the public /v1 boundary aims to match Orb. The control interface belongs to the test harness. No server, containers, credentials, cassettes or CI jobs are supplied here.

## One target for local development and GitHub Actions

Package one foreground process as a versioned executable and an OCI image with the same entry point. Bind to loopback by default. Allow an explicit container interface for a private job network. Print the resolved base URL and readiness as machine-readable startup output. Inside a runner job use its published host port. Inside a container job use the service DNS name and container port. Configure the client transport with the complete base URL ending in /v1. Check for an accidental double prefix and reject outbound calls to the production hostname in replay mode.

Start clean for every CI job. Default to disposable storage, with opt-in local persistence for debugging. Pin the snapshot digest, timezone database, fixture revision, clock instant and ID seed. No access to Orb, external payment services, email, tax providers or cloud storage is required for offline execution. Provide fixture-backed adapters and a local webhook receiver. Allow callbacks only to explicitly designated test destinations.

Use [GET /ping](https://docs.withorb.com/api-reference/availability/check-availability) with a fixture key as the readiness check. Require 200 and a string `response`, then confirm a wrong key fails. This also catches a client talking to the wrong service. A healthy process with a mismatched fixture digest must fail setup.

## Test-only controls

Use a separate local socket or private admin listener. Never expose these commands under /v1. Each command must select exactly one run. A worker can use a separate process instead of sharing namespaces.

| Command | Input | Observable result |
|---|---|---|
| Initialize | Run ID, account and mode, synthetic keys, seed, clock, timezone, grace windows, feature flags, provider fixtures | Empty isolated store or named fixture revision, fingerprint and public base URL |
| Checkpoint | Label after a consistent transaction boundary | Immutable reference including the clock, ID allocator, replay records, pending jobs and delivery attempts |
| Restore | Checkpoint for this fixture revision | Exact prior state. Invalidate jobs from the abandoned future and clear the receiver's later observations |
| Advance | Absolute UTC instant at or after current time | Process due work in chronological order through that instant, including jobs created by earlier jobs. Return a count and next due time |
| Drain | Maximum jobs at the current instant | Reach quiescence without advancing to a future retry. Fail with the pending trace if the bound is exceeded |
| Arrange failure | Adapter, matching operation, ordered outcomes | Deterministic timeout, rejection or success for each matching attempt |
| Inspect | Correlation ID or customer and time window | Redacted request, state changes, rating trace, pending work, callbacks and attempts |
| Reset | Run ID and fixture revision | Invalidate outstanding work and restore the initial fingerprint. No cross-run effects |

Order simultaneous work by due instant, explicit fixture priority and stable insertion sequence. This tie-break is a local convention until observed. Record dependencies where order matters. Conformance tests should accept any documented ordering. Never use sleeps to wait for simulated deadlines. Bound real startup and network waits independently.

## Release gates

1. **Wire compatibility.** Verify every claimed operation against [the pinned schema](../sources/orb-openapi.json), including unions, required versus nullable, query serialization, error bodies and SDK deserialization. Track coverage by operation and scenario. A schema match alone earns no behavioral claim.
2. **State compatibility.** Run each scenario through public HTTP with a new seed, then repeat from the same checkpoint. Compare normalized responses, subsequent reads, itemized money, ledger deltas and captured callbacks. Allow normalization only for explicitly volatile values. Preserve ID equality across references.
3. **Isolation.** Race two jobs with identical customer aliases, event keys and request keys. Neither job may see the other's data or notifications. Stop and restart during a queued retry in persistence mode. The receiver may see a retry, but the ledger must show a single economic effect.
4. **CI equivalence.** Run the same suite from a local client and from a clean Linux job using identical inputs. Compare normalized traces and the fixture fingerprint. Report the first divergent step and retain redacted artifacts on failure.
5. **Explicit gaps.** An unmodeled operation or provider outcome fails with a clearly identified local diagnostic and fails the coverage gate. Do not silently contact production or return a plausible empty collection.

## Cross-domain integration tests to specify first

These are test designs. Expected assertions draw on the linked sources. No scenario has been executed against Orb.

| ID | Arrange and act | Assert after readback |
|---|---|---|
| T1 | Create a customer, a sum metric, a monthly tiered price and an arrears subscription. Submit 150,000 units in split reports with unique keys, then replay one within grace. Use the [published tier schedule and 8% tax](https://docs.withorb.com/invoicing/invoice-calculation-examples). | Usage 150,000. First 10,000 at 0.001, next 90,000 at 0.0008, remainder at 0.0005. Subtotal USD 107.00, tax 8.56, total 115.56. Repartition events without changing the amount. |
| T2 | On clean monthly accounts in UTC and America/Los_Angeles, submit the same March 1 07:00 UTC usage inside grace. Advance through both local period ends and grace windows. | The [billing month](https://docs.withorb.com/essentials/timezones) differs. Each unit appears once. Restore and advance in smaller increments to the same final state. |
| T3 | Preview an advance-fee creation, stage it, attempt a conflicting edit, then branch from a checkpoint into application, cancellation and expiry. | [Pending change](https://docs.withorb.com/essentials/pending-changes) and ordinary subscription reads differ until apply. Only apply creates the live subscription. No repeated application. Compare projected amounts independently of temporary IDs. |
| T4 | Rate 200 units at USD 0.10, apply 10% off and a 50 minimum, then apply 12 eligible prepaid USD. No tax, prior partials or balance. Branch to a fixed-fee-only invoice. | Usage subtotal 20 becomes 18 then 50, leaving 38. The [fixed-only exception](https://docs.withorb.com/invoicing/invoice-calculations) prevents forcing that branch up to 50. |
| T5 | Backdate cancellation of a paid advance period with refund configured. Compare dry run, a forced transaction failure and successful commit. Reject the first outbound callback. | Preserve original paid evidence. Only the commit compensates unused service. [Atomic changes](https://docs.withorb.com/architecture/billing-architecture) leave no partial ledger entry. Delivery retries do not duplicate compensation. |
| T6 | Replace historical usage with a backfill, wait for reflection, then revert. Compare an open period and a previously issued credit-backed period. | Search and billable usage distinguish archived facts. Verify the [issued-invoice limitation](https://docs.withorb.com/events-and-metrics/reporting-errors) independently of the revised raw totals. |

## Convert the onboarding guides into a clean-account suite

[How Orb works](https://docs.withorb.com/how-orb-works) and the [quickstart](https://docs.withorb.com/quickstart-guide) permit a useful regression test. Start with raw usage before defining the metric. A system that only increments known metric counters at ingest will miss historical usage. Use an existing customer, a matching service window and an account configured for the chosen backdate.

| Setup in the guides | Headless assertion |
|---|---|
| [Settings](https://docs.withorb.com/tutorials/settings), [Postman](https://docs.withorb.com/essentials/postman) and [first event](https://docs.withorb.com/tutorials/first-usage-event) | Inject sender details, pricing units, provider fixtures and a test key. Send one qualifying and one excluded event over HTTP. Check both raw reports independently of invoice eligibility. |
| [First metric](https://docs.withorb.com/tutorials/first-billable-metric) and [first plan](https://docs.withorb.com/tutorials/first-plan) | Publish the filter after ingest, add a fixed and a metered component, and verify that changing the event filter changes the matching quantity without replaying ingestion. Use a new metric definition when required. |
| [Provisioning](https://docs.withorb.com/quickstart/subscriptions) and [first subscription](https://docs.withorb.com/tutorials/first-subscription) | Include the earlier event time in the first service interval. Read the schedule, usage and invoice independently. Exclude the second event. Verify the configured review and issuance gates. |
| [Credit setup](https://docs.withorb.com/tutorials/first-custom-credits) and [multiple pools](https://docs.withorb.com/tutorials/multiple-custom-credits) | Exhaust one pool while a differently denominated pool remains funded. Check overage, untouched second balance and separate ledger histories. |
| [Invoice setup](https://docs.withorb.com/quickstart/invoicing) and [first payment](https://docs.withorb.com/tutorials/first-payment) | Capture recipient and seller metadata locally. Branch into automatic collection and a simulated portal payment. Ensure both paths settle once and expose the corresponding invoice status without sending real mail or money. |

[Login roles](https://docs.withorb.com/essentials/authentication) govern the hosted application. Keep these separate from API key scopes. [Audit logs](https://docs.withorb.com/essentials/audit-logs) are an Enterprise preview. If modeled, emit action, timestamp, actor, targets, request context and mode, excluding request and response bodies. Keep debug traces in a separate private channel. There is no reason to invent public login or audit routes for this suite.
