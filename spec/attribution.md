# Who used the service, who pays and which terms apply

Treat the event customer, the subscription owner, the license holder and the payer as separate roles. The following cases combine the guide rules into proposed integration checks. All routes have the /v1 prefix.

## Customer hierarchy

[Aliases](https://docs.withorb.com/events-and-metrics/customer-aliases) resolve an external customer identifier within an account. When given a choice of customer identifiers, send one. Preserve URL-encoded characters in transit. Resolve the identifier before deciding whether a price includes that customer's usage.

[Hierarchy](https://docs.withorb.com/product-catalog/customer-hierarchy) is feature-gated. A parent has at most 100 children. An existing relationship prevents adding a customer to a different hierarchy. Keep the relationship graph separate from the set of customers whose usage a price interval includes.

* Create a parent P and children A and B. Fund P and A independently. Set a parent subscription price to include only A via `usage_customer_ids`. Send matching usage for A and B. Only A contributes to this price. Check P's invoice, tax settings and ledger. A's own credits stay intact. For a separate subscription owned solely by A, check the opposite ledger effect.
* Add C to the hierarchy. Existing prices require explicit inclusion. Edit an interval and repeat. Check aggregated deductions on P without expecting a split ledger entry per child.
* Compare a plan change with a migration. A plan change terminates the intervals and loses their scoped selections. Migration preserves the selection on existing intervals and defaults new intervals to the whole hierarchy. Check the actual schedule before sending the next usage batch.
* Exercise the restriction on manual phases at creation. After a phase trigger creates intervals, test editing their customer selection via [price intervals](https://docs.withorb.com/api-reference/price-interval/add-or-edit-price-intervals).

## Licensed usage

[License configuration](https://docs.withorb.com/product-catalog/license-pricing) links an account-wide license type to an event property. A subscription supports one license price under the documented fixed-fee and unit-usage constraints. A provisioned quantity and the identity occupying a seat are different facts.

| Operation | Required observable behavior |
|---|---|
| [Create](https://docs.withorb.com/api-reference/license/create-a-new-license-for-a-user) | Supply subscription, license type and external license ID. Start at local midnight of the given date or today. A future start remains inactive until that date. |
| [Deactivate](https://docs.withorb.com/api-reference/license/deactivate-license) | An explicit end date cuts off at its start. Omission ends coverage at the end of today. Test both against the same customer-local clock. |
| [Set states in bulk](https://docs.withorb.com/api-reference/license/set-license-states-in-bulk) | Default limit 100. Validate the whole batch and report all invalid operations. Repeating an achieved state yields unchanged. Activation supersedes later scheduled licenses for the same external ID. Deactivation cancels starts on or after its date. |
| [Usage by external ID](https://docs.withorb.com/api-reference/license/get-usage-for-a-license-by-external-license-id) | Use `/licenses/external_licenses/{external_license_id}/usage`. Resolve the currently active window for the subscription and type. Expect 404 in a gap even for a historical query. |
| [Usage by internal ID](https://docs.withorb.com/api-reference/license/get-usage-for-a-specific-license) | Use `/licenses/{license_id}/usage` for the historical occupant. Default range is the current billing period. Supply historical dates explicitly for the comparison. |

[Allocations](https://docs.withorb.com/product-catalog/license-allocations) apply to attributed usage on explicitly eligible same-currency unit prices. Grant the full period allowance by default even when activation is mid-period. Covered amounts are excluded from invoice adjustments. The remaining usage can consume shared credits, then become overage. With overage write-off enabled, waive the excess without consuming shared credits. Allocation credits have zero cost basis. Keep the license fee separate.

**Acceptance arithmetic.** Give each of two active licenses 10 units of credit, with 4 shared. Bill 16 credit units for the first license on a covered price. Its pool reaches zero, the second keeps 10, shared reaches zero and 2 remain billable before other adjustments. Repeat from reset with write-off enabled. Shared stays at 4 and 6 are waived. Exercise [license alerts](https://docs.withorb.com/product-catalog/license-alerting) for depletion and replenishment. Verify affected license IDs even when delivery is aggregated. Capture the precise batching window separately.

## Coupon identity

[Create](https://docs.withorb.com/api-reference/coupon/create-coupon) requires a code and a discount discriminated by `discount_type` (amount or percentage). The [NewCoupon schema](../sources/orb-openapi.json) bounds duration to 1–120 months or null for unlimited, and finite redemption limits to 1–1,000,000,000. Exercise redemption during creation, plan change and [explicit redemption](https://docs.withorb.com/api-reference/subscription/redeem-coupon) at a chosen effective time.

[Archive](https://docs.withorb.com/api-reference/coupon/archive-coupon) hides the coupon from active lists and stops new redemptions. Its code becomes reusable. Store the durable coupon ID with the redemption. Reuse the code for a different discount and query [linked subscriptions](https://docs.withorb.com/api-reference/coupon/list-coupon-subscriptions) separately by ID. Capture how existing redemptions appear after archiving and which error wins for simultaneous last-slot redemptions. Those outcomes need confirmation.
