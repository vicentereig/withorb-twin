# Catalog handoff

The [production routes](../catalog.rs) use the HTTP dispatcher's scoped SQLite transaction. Run `cargo test --frozen --test catalog` for the [offline integration suite](../../../tests/catalog.rs). On macOS, the service needs a parent that allows its outbound sandbox to initialize. The [synthetic item tape](../../../tests/parity/41/items.json) runs through strict playback and two loopback passes separated by a restore. The catalog suite also checks signed local deliveries from price edits and draft publication. These tests do not measure hosted behavior.

## Private fixtures and the quickstart

[The quickstart](../../../sources/llms-full.txt#L22529) accepts a mixture of existing price IDs and inline prices. The pinned [AddPlanPriceParams](../../../spec/schemas.tsv) disallows `price_id`. The public endpoint follows the pinned schema, including the prohibition on that field.

The separate fixture path uses `initialize.settings.providers.catalog.shared_prices`, keyed by external plan ID. Each value is an ordered array of references. Each reference takes either `price_id` or `external_price_id`, plus `plan_phase_order` for phased plans. During creation the twin appends these references after the inline entries. The reference must resolve to an active price in the plan currency. Two plans can point to the same ID. The fixture never adds a new public route or changes version operations.

For wire compatibility with the guide, a future opt-in contract could substitute a union **only** for `NewPlan.prices.items` with a strict object containing `price_id` and optional phase order as the second branch. Preserve array order, resolve references inside the same transaction, and leave the shared version-change schema alone. Validate against sanitized playback before enabling this profile.

Other fields under the same private catalog object seed upstream references.

* `metrics` maps metric IDs to their item IDs. A null value binds to the first successful price's item. The built-in `metric_synthetic` works this way without configuration. Both standalone and dimensional prices enforce the binding. The scoped metric store takes precedence when a published metric exists.
* `billing_entities` lists active seller IDs. `licenses` maps license IDs to objects containing `name` and `grouping_key`. These provide references only.

## State for downstream readers

The scoped `State.resources["catalog"]` contains items, metric bindings, allocation item IDs, dimensional groups, prices, adjustments and plans. Keys of maps are internal IDs. Prices hold the wire row, an add-on flag, archival instant and private allocation data. Group counts include active catalog prices. Both [group queries](../../../sources/llms-full.txt#L1665) omit prices created inline for subscription overrides, including when listing archived prices. The [pinned add-on list](../../../sources/linked/reference/price.md#L13) includes only standalone POST /prices creations, even after archival. Archived IDs remain readable.

Plans are in creation order. Each has shared `info`, phase definitions (including billing alignment), a one-based `default_version`, ordered `versions`, and an optional draft based on the last version. Each version holds `created_at`, price links with ID and phase, and adjustment snapshots. Pricing terms and lineage survive removal, draft replacement, discard and promotion. Read current price metadata and item labels through the linked ID. The adjustment book retains original definitions, while versions snapshot remapped targets.

The pinned [price models](../../../spec/pricing.md#L105) classify both `percent` and `minimum_composite` as composite prices. Neither accepts a billable metric. The [license guide](../../../sources/llms-full.txt#L20825) permits one fixed license fee per plan. A license type on unit usage marks allocation eligibility. An ordinary allocation grants shared credits. Neither counts as another license fee.

For a new subscription or scheduled arrival, resolve the alias once, require an active plan, and select the explicit one-based version or resolve the default at request time. Store the resulting internal plan ID and version on the assignment. A later promotion must leave this pin intact. The catalog exposes numbered terms. Subscription assignments, migrations, alert inheritance, webhook producers and rating are downstream work.

## Local choices pending recordings

* Plan creation and both publication paths check the resulting prices across all phases together. With a fixed license fee present, only fixed fees and ungrouped unit usage are allowed. A version draft may hold incompatible prices until publication. A failed publish returns 400 and preserves the draft and default. The `license_allocation_price` wrapper requires a license type and a fixed fee even at draft save.

* Ordinary plan reads show the default. Neither publication path promotes unless requested. Plan alias lookup prefers active, then draft, then archived, with newest insertion winning ties. A draft-status plan exposes its initial terms as version 1 but cannot publish or promote. A version draft keeps its initial creation time across replacement saves. Invalid publication includes a newly added price archived after save or a missing targeted price. Existing archived links remain valid.
* Omitted phases use a single implicit evergreen phase represented by null. Explicit phases require contiguous order starting at one, final evergreen duration and matching phase orders on changes. Phase names and the legacy plan product are synthesized. Absent plan descriptions read as empty strings. No trial is seeded by default.
* Price and group aliases are unique within their own collections. Duplicate aliases on standalone price and group creation use the [local duplicate-resource 400 convention](../../../spec/http.md#L60). Duplicate dimension tuples retain distinct IDs. Missing row names join the ordered values with a comma and space. Unit and tiered rates use unsigned decimal strings. Tier boundaries start at zero and meet exactly. Tier boundaries and exponent-form batch rates use the [rating parser](../../rating/mod.rs#L38) with exact decimal arithmetic and its local size limits. String rates and the original allocation terms are retained. The wire allocation projects its quantity as a number.
* Omitted billing mode is arrears, missing fixed quantity stays null, and one-time prices use a one-month placeholder in the required billing cycle field. One-time cadence still identifies nonrecurring charges. Model configs are stored with their own discriminator. Advanced model economics, allocation posting and adjustment arithmetic are outside catalog storage.
