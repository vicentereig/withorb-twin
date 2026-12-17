# Invoice reconciliation

The HTTP transaction and virtual scheduler run reconciliation after ledger
replay. A recurring document belongs to a subscription, invoice instant,
phase and trial flag. Refresh preserves the draft ID, edits and manual lines.
For a terms change, `InvoiceDiff` compares both schedules over the same
reports. A late report alone cannot rewrite an issued charge. Preview uses
projected ledger inputs. Apply checks the current terms and settlement state
again before committing replacements, balance postings and credits together.

SQLite stores the public documents under `customer.invoice.*`. Private
`invoice.settings.*` records carry the matching key and draft overrides.
Issuance saves the initial document and seller under `invoice.original.*`
and `invoice.seller.*`. A later metadata edit or URL rotation leaves these
snapshots intact.

## Local choices where the pinned sources leave gaps

- The scope shares a `TEST-` number sequence. Preview does not spend numbers.
  Lists compare `amount` against total and combine filters. They sort by the
  selected date, falling back to invoice date, then by ID, both descending.
  Cache requests get a fresh projection. Upcoming selects the next invoice
  instant strictly after virtual now.
- Recurring automatic issuance defaults to enabled. Eligibility includes
  equality. Usage waits for `grace_seconds.reports` (default 43,200) plus
  `providers.invoices.buffer_seconds` (default zero). Fixed advance-only
  renewal work runs one virtual second after the boundary to allow changes
  at that instant. Eligible manual requests settle inline. An automatic
  calculation failure leaves a draft for the next reconciliation.
- Check the fixed-only minimum exception across the scheduled document.
  A metered line with no reports counts as usage even if the minimum
  targets a fixed fee alone. A later quarterly bill cannot qualify a
  monthly fee. For a renewal combining closing arrears and a new advance
  fee, a minimum targeting both applies once to the arrears. An advance
  fee targeted alone can qualify on that same mixed document. These
  boundary choices also govern projected costs and prepaid demand.
- An arrears interval closing mid-cycle bills on its end date unless
  deferred. For `can_defer_billing`, use the next scheduled invoice.
  Locally, take the earliest recurring invoice boundary active just
  before service ends, capped at the price's billing cycle end. An
  exact boundary stays on that bill. The line still ends at the actual
  service cutoff. See the [two cadences](../../sources/llms-full.txt#L16856).
  Only lines on the same bill can make it a mixed invoice.
  The ledger uses the closing invoice date to select adjustments and
  the last service day to post fixed fees and minimums on empty usage.
  Intermediate installments share one prepaid history. When an edit
  moves the final bill, compare the old schedule against the original
  ledger and the new schedule against the projected ledger. Local daily
  costs subtract the opening usage at the prior installment's terms.
  Prepaid demand uses each installment's own adjustments and revisits
  the last service day at close even if no more usage arrived.
- Draft advance fees use covered local calendar days over the natural
  billing cycle. For recurring tiered, bulk, package, tiered package and
  package-with-allocation fees, rate both full quantities and prorate
  the signed price difference. A higher price opens a separate charge.
  An unchanged price updates the terms without a financial document.
  A lower price reduces draft service or credits a finalized charge.
  A future reduction is checked against the correction guard on submission
  and posts only at cutover. The allocation model deducts included
  units before rounding up to a whole package.
- For fixed fees in arrears, rate the full quantity in each service
  segment, then multiply by the local days in that segment divided by
  the days in the natural billing cycle. Sum the exact shares before
  applying adjustments and prepaid credits. For instance, a March
  package of ten seats at 31 costs 10 for ten days. With eleven seats
  for the remaining 21 days, two packages add 42. The displayed quantity
  is the sum of the time-weighted quantities. Each tier uses its own
  weighted quantity, including a tier entered only briefly. Round the
  cumulative tier amounts and display the differences so the cents add
  up to the subtotal. These display rules are local choices.
- For advance tiered and package fees a line covers the seats above the old
  quantity through the new quantity, inclusive of the upper bound.
  At renewal the new charge starts at seat one. The local allocation
  rule removes the highest seats first, even across multiple documents.
  Readding a seat opens a fresh charge. Tier details show the opening
  quantity in each tier and the amount for the days actually covered.
- Bulk prices can fall when the quantity increases. The local rule
  allocates service by full price instead of seat order. Each charge
  covers the difference between the old and new monthly or cycle prices.
  Subsequent drops consume the highest portion first. Line quantities
  show the absolute change in seats. Repricing can credit a line with
  zero seats removed. Private settings store both quantity endpoints
  and the quantity at the remaining price cap if another edit replaces
  a transition at the purchase instant. This prevents a second charge
  for service already restored by a new invoice.
- Cost projections weight each full price by the days at that quantity.
  At issue the private settings freeze the lower bound, remaining seats
  and sum of each full-cycle price difference times days covered. To
  correct a charge, recompute this sum on the revised timeline and
  reverse the unused fraction of the original net and gross amounts,
  less previous credits. This preserves the line's share of discounts.
  Older invoices without this basis retain the previous calculation.
- For linear fees a decrease removes the same proportion of remaining
  units from each open charge. A draft keeps its opening quantity and line ID while
  its subtotal reflects the reduced service. The private invoice settings
  retain the surviving quantity and billed unit-days at issue.
  When a cancellation cuts through a reduced draft that has since issued,
  or predates a posted decrease, recompute each charge's service up to the
  cutoff using the corrected quantity history. Divide unused unit-days by
  billed unit-days and apply that fraction to the original line amounts.
  Subtract the credits already posted on that line, including their rounding.
  Cap the new credit at both the line and invoice balances available for
  credit. Ordinary decreases remain incremental. The local fixture uses the
  quantity active at cutoff on the note even if later days had fewer units.
  A scheduled reduction takes effect at its cutoff. SQLite stores the next
  cutoff per subscription under `invoice.reduction.*`. At that instant the
  scheduler checks current terms and posts any credit in the same transaction
  that consumes the cutoff. Unscheduling removes the pending reduction.
  A request that forbids corrections cannot schedule a credit against an
  existing finalized charge.
- A voided document contributes no seats or credit capacity to its
  replacement. Removing or moving a mid-cycle increase removes its draft
  or voids its unpaid invoice, even if the edit arrives at the same instant.
  The opening seats receive credit only if their service also changed.
  For each surviving advance line affected by a rewritten transition,
  recompute the covered unit-days once over the revised history. Record
  the line ID in private invoice settings under `reconciled_lines` even
  when the change requires only a credit or no monetary posting. Future
  reductions and cancellation guards use that history instead of inferring
  surviving seats from historical credit quantities. Compare
  the resulting reversal with posted credits and any supplemental charges
  net of their own notes. A further reduction produces a credit note. A
  restored charge produces a subscription invoice dated at the edit, with
  the normal automatic or manual issuance setting. Its single correction
  line represents the net difference over the affected billing window.
  The private `correction_for` setting links it to the original line,
  so later edits can revise an open draft or credit finalized supplements
  before the original charge. Supplemental lines add no seats. A change
  to the date alone may credit money with zero additional seats removed.
  These document and allocation choices are inferred for the local twin.
- Threshold checks run on writes and scheduled wakes. The cap counts
  partials for a customer and service start. Each active usage prefix uses
  its parent invoice date for adjustments. The combined incremental amount
  across cadences triggers one partial. A partial carries fixed prices
  at zero and defers flat discounts and bounds. Subsequent bills deduct
  the amount already billed per price interval and billing period start.
  Rebuild it from signed increments on effective invoices, less active
  credits on the same line. A historical negative line already reduced
  the bill and has no capacity to fund a credit. Each partial keeps the
  offset recorded at issue. If a regular
  charge changes during grace or is replaced, later bills count the revised
  charge and the partial's own increment once each. Within one diff, process
  regular invoices in date order and carry each retained or projected
  increment forward. A replacement can change the increment on a later
  issued invoice. When a regular cut
  and a threshold crossing coincide, the local scheduler counts the regular
  invoice first, including during grace. Fully funded allocations skip
  an empty overage bill when the grant already has a funding document.
- At any arrears cut, the adjusted, converted charge can fall below the
  amount already billed. The guides leave the reversal mechanism open.
  For a fixed fee with shorter invoicing cycles, the local ledger draws
  prepaid funds at service close. Apply any excess over the final
  increment to earlier bills using the same credit rules as usage.
  Locally, test the threshold against the net change across prices. For
  instance, reversing 20 of calls and adding 30 of bytes crosses a
  threshold of 10. Charge 30 on the new partial and credit 20 on the
  original invoice at issue. This keeps all 30 available for credit if
  the bytes are later retracted too. Below threshold the reversal waits
  for the next partial or scheduled cut.
  For both intermediate and final cuts,
  upcoming and draft lines apply only the portion still owed under
  `partially_invoiced_amount`. The excess goes in private
  `closing_credits` by interval. Deduct a draft's pending credit when
  projecting later bills. Once it issues, only the posted note reduces
  the offset. Each regular draft refresh recomputes it through grace.
  A partial that needs credit from an unissued line waits for that
  charge. This dependency alone does not set `issue_failed_at`. An
  unrelated partial can still issue immediately. At a shared instant,
  process the regular cut before threshold crossings, then process
  those crossings in invoice number order. For an intermediate cut,
  private `intermediate_credits` identifies each interval whose credit
  can only use strictly earlier charges. A final cut can also reverse
  a partial at the same instant, for example on cancellation.
- When a draft partial reserves a credit, its applied offset plus
  the reservation measures the prior charge. If that charge changes,
  rerate the affected line through the original crossing before
  computing the next invoice. Preserve the document and line IDs,
  unrelated increments and manual edits. The private `report_sequence`
  captures the last arrival at the crossing. Include late reports for
  the source cut and corrections to the original reports. Exclude new
  reports for the next window, even at the exact same timestamp as the
  crossing. Older drafts without this field use the invoice instant
  alone. These ordering and reservation rules are local assumptions.
- Credit notes apply to finalized charges only.
  At issuance, match the same subscription, price interval and billing
  start, then credit the newest matching charges first. Group lines into
  one note per source invoice, with a proportional share of its original
  synthetic tax. Reduce unpaid amounts or refund paid amounts to customer
  balance. Preserve issued lines and deduct credits only from the matching
  line of a shared partial. The note ID derives from both invoice IDs.
  Posting and closing the draft share one transaction. When issuing several
  drafts together, earlier cuts precede the close. A manual close requiring
  credit against an unissued charge must wait for that charge to issue.
- A prior credit can leave part of a threshold invoice outstanding. A
  backdated cancellation voids later issued partials through the ledger,
  returning any applied cash once. A price replacement instead credits
  only the affected usage lines. Subtract the amounts and tax cents on
  earlier active notes before issuing another credit. The last credit
  takes the exact remaining tax to avoid rounding the same cent twice.
  Keep the other prices on a shared partial and count their offsets on
  later bills. On a shared draft, remove the invalid usage lines and
  their pending credits in place.
- In mixed renewals, closing usage bounds exclude the next advance fee.
  The catalog placeholder `metric_synthetic` defaults to an event count
  without a metric definition.
- Native trials use the [cost fixture](../costs/README.md) to select one
  maximum usage discount across the trial. A plan ID in
  `providers.costs.trial_maximums` takes precedence over its external
  plan ID, then `providers.costs.trial_maximum` supplies the fallback.
  Zero or omission means a full waiver in this private fixture. The public
  plan API has no field for this maximum. Capped trials expose an amount
  discount and allocate it in proportion to list costs. For prices in the
  invoice currency, round cumulative net amounts in line order to distribute
  any residual cent. Preserve unrounded adjusted subtotals.
- For discounted one-offs, rebuild each inline charge from the quantity,
  scaling factor and unit rate. For added lines, private invoice settings
  retain the supplied total by line ID until deletion. The derived unit rate
  can repeat. Older drafts without this field use the stored unit rate on
  the next line edit or at issue. Previously issued documents remain unchanged.
- One-off drafts show independently rounded lines. Sum exact discounted
  shares before rounding the total. At issue, before tax, post full-price
  lines first. As in the [reporting journal](../reporting/README.md),
  assign each residual cent to a different fee with the largest rounding
  error in that direction, breaking ties in invoice order. Starting with
  the exact full-price total, add discounted lines in invoice order and
  round running gross and net totals separately. Each discounted line
  receives the difference from the cents already posted.
  Keep the net between zero and the signed gross and reserve enough
  capacity for the remaining lines to reach the invoice total. The posted
  discount is the net less the gross. This local rule keeps discounts
  off unrelated items and gives credit notes the issued cents, including
  half-cent ties. See the [credit tests](../../tests/payments/rounding.rs).
- A filtered one-off discount uses the signed spend of its eligible items.
  At zero or negative spend, fixed and percentage discounts have no effect.
  Cap a fixed discount at the eligible net charge and split it proportionally
  among positive charges, leaving manual credits intact. On positive net
  spend, a percentage continues to scale each eligible signed line.
  The [sign conventions](../../sources/llms-full.txt#L17413) document
  reductions. The allocation across signed inputs is a local choice.
- For [shared adjustments](../../sources/llms-full.txt#L17633) in arrears,
  preserve exact shares through prepaid deductions and conversion. Within
  each final effective invoice adjustment, round the running sum in invoice
  line order. Each price takes the difference from the preceding rounded
  sum. Use those cents for both the prior partial offset and any excess
  credit on that price. Track adjustment displays separately in the pricing
  currency. The order and rounding method are local choices. They leave
  unrounded `adjusted_subtotal` and frozen partial lines intact.
- For recurring advance fees in the invoice currency, keep the exact
  combined adjusted charge as a numerator and denominator in private
  `advance_total` settings. Rebuild it on every rating pass and add manual
  lines separately. This preserves half-cent ties when each displayed
  share repeats. Earlier drafts without that setting use their existing
  adjusted subtotals until the next refresh.
- Drafts and creation previews display individually rounded fees. Record
  any differences for posting by interval in private `advance_postings`
  settings while the exact shares are available. Refresh them with the
  draft and apply them before tax at automatic, manual or checkout issue.
  Allocate the advance total in invoice order. A line receives the
  difference between the rounded running charges before and after the
  line. Use the same preceding charge for its tiers, subtotal and each
  adjustment. This local rounding choice keeps each posted cent on a
  source line even when every individual fee is below half a cent.
  Unrounded adjusted subtotals stay separate. Corrections can then
  reverse the posted fees and their taxes without using a manual line
  or an arrears charge. Previously issued invoices are not rewritten.
- Amounts round half up to two decimals. The optional synthetic
  `providers.invoices.tax_fraction` applies per line at issue before cash.
  Final totals include tax. Net terms count the invoice day as day one
  unless `providers.invoices.terms_from_issue` selects the issue day.

## Verification and limits

`cargo test --frozen -j 1 --test invoices -- --test-threads=2` drives the
production routes and virtual clock with synthetic data. See
[`tests/invoices.rs`](../../tests/invoices.rs) for the correction,
threshold, checkout, restart and T1–T4 scenarios. The
[review regressions](../../tests/invoices/reconciliation.rs) also check
draft and issued quantity reductions, transition replacement, staged
restoration of paid fees, cancellation after void and replacement,
backdated cancellation, posted credit rounding, SQLite restart and replay, mixed
monthly and quarterly offsets, threshold crossings at monthly boundaries,
backdated previews and pending changes, trial caps, usage reported during
grace, reversals across prices and cuts, refund replay, simultaneous
threshold crossings during grace, revised or retracted credit sources,
final caps or discounts below the amount already billed, and
cancellation or price replacement after a closing credit.
The [tiered seat tests](../../tests/invoices/tiers.rs) check immediate and
scheduled increases and decreases, free tiers, replacement of future
changes, draft refresh, preview, staged checkout, paid and unpaid
corrections, multiple documents and unchanged recomputation.
The [bulk and package tests](../../tests/invoices/nonlinear.rs) also check
price changes in both directions, unchanged package counts, paid and
unpaid corrections, permission checks, cost reads, SQLite restart and
repeated edits or cancellation at purchase.
The [arrears tests](../../tests/invoices/arrears.rs) check
immediate and scheduled cutoffs, changes across pricing bands, staged
edits, tier rounding, prepaid balances, cost projections, cumulative
package charges and credits at the quarterly close. They also cover
deferred monthly installments with an expiring discount, prepaid
minimums, an empty last installment and an end on the scheduled cut.
The [minimum tests](../../tests/invoices/minimum.rs) compare separate and
deferred closing bills with ledger debits, costs and balances across
SQLite restart and checkpoint replay.
The [distribution tests](../../tests/invoices/distribution.rs) check
signed draft edits, recurring adjustments, prepaid and cash settlement,
per-price closing credits after restart and zero-service cancellations
of paid and unpaid advances, including correction guards and dry runs.

[Payments](../payments/README.md) handles collection and [provider adapters](../providers/README.md) handle external synchronization. Provider liability remains outside the fixture. Hosted links and PDF versions are opaque
`.invalid` references. One-off lines are fixed fees and reject usage
discounts. Tier details, mixed cadences, currencies with other precision
and mid-cycle corrections beyond the tested combinations need independent
parity checks.
