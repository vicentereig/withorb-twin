# Orb documentation snapshot · 13 December 2026

**All 451 indexed pages are present.** The [page manifest](../sources/pages.tsv) reconciles the [full export](https://docs.withorb.com/llms-full.txt), [Markdown index](https://docs.withorb.com/llms.txt) and [sitemap](https://docs.withorb.com/sitemap.xml). No indexed page needed a copy in `sources/extra`. This measures coverage of the pinned documentation. Runtime parity remains unverified.

## Page audit

Each input yields 451 distinct page URLs. Removing the terminal `.md` from the index's page links gives exactly the export's `Source:` URLs. The index also lists the API definition, two category files, two package files and three optional external destinations. These are outside the page count.

* **449 `covered`** rows match the sitemap literally.
* **2 `covered_sitemap_alias`** rows retain both spellings. The sitemap uses [Salesforce](https://docs.withorb.com/integrations-and-exports/salesforce) and [tax](https://docs.withorb.com/integrations-and-exports/tax). The export and index append `/index` at export lines 14,462–14,481 and 15,559–15,767 respectively. The saved [Salesforce](../sources/linked/integrations-and-exports/salesforce.md) and [tax](../sources/linked/integrations-and-exports/tax.md) Markdown bodies match after removing site boilerplate and the export's source line, normalizing same-site links and trimming outer whitespace. This supports those two aliases only.

Ranges in [llms-full.txt](../sources/llms-full.txt) are one-based and inclusive. Each starts at the title immediately before a `Source:` line and includes separators through the line before the next title. Lines 1–4 are the export preamble. The final [usage dashboard](https://docs.withorb.com/usage-cost/usage-dashboard) page ends at line 25,043. The manifest also records each link's line in [llms.txt](../sources/llms.txt) and each `<loc>` line in [sitemap.xml](../sources/sitemap.xml). All pages have body text. The export warns of possible truncation. URL coverage alone cannot establish that every paragraph, image or interactive widget survived.

## Contract audit

The [published definition](https://docs.withorb.com/api-reference/orb-openapi.json) is pinned as [OpenAPI 3.1.0](../sources/orb-openapi.json), with `info.version` set to `1.0`. The manifest's `kind` determines how to read `operation`.

| Kind | Pages | Verified join |
|---|---:|---|
| `prose` | 162 | No operation marker. Includes nine general API reference pages. |
| `http` | 198 | Each method and path occurs once across [150 paths](paths.tsv), relative to `/v1`. Counts are 79 GET, 85 POST, 23 PUT and 11 DELETE. |
| `webhook` | 91 | Each base key occurs once. The `standard_webhook` column adds 36 alternate keys, accounting for all [127 callback schemas](webhooks.tsv). |

All 289 marked page bodies equal their OpenAPI operation descriptions after trimming outer whitespace. All 4,018 `$ref` occurrences resolve locally to 793 distinct targets. Use the JSON for parameters, response bodies and [component schemas](schemas.tsv). The description text alone omits these details.

**Documented distinction.** [New webhook endpoints default to standard payloads](https://docs.withorb.com/integrations-and-exports/webhooks/payload-styles). Older endpoints created before styles retain expanded payloads until changed. Retries preserve the original style. [Invoice issued](https://docs.withorb.com/api-reference/invoice-and-credit-note-webhooks/invoiceissued) and its [standard form](https://docs.withorb.com/api-reference/invoice-and-credit-note-webhooks/invoiceissuedstandard) describe one event type. Counting both as separate events would overstate coverage.

## Links beyond the index

The separate [link audit](../sources/linked.tsv) records 60 additional paths. Of 51 saved responses, 36 supply the standard webhook variants, ten resolve to indexed pages and two confirm the aliases above. Two unindexed guides are already archived, [accounting sync](https://docs.withorb.com/integrations-and-exports/accounting) ([local copy](../sources/linked/integrations-and-exports/accounting.md)) and [simulations](https://docs.withorb.com/simulations/introduction) ([local copy](../sources/linked/simulations/introduction.md)). The [remaining introduction](../sources/linked/api-reference/introduction.md) is a Mintlify starter sample and supplies no Orb contract.

**Inferred replacements for nine recorded 404s.** Five links in [price changes](https://docs.withorb.com/product-catalog/price-changes) use `/api-reference/plan/` for migration operations now indexed under [migration](https://docs.withorb.com/api-reference/migration/create-migration). Use the matching slugs there for create, fetch by ID, list, list subscriptions and cancel by ID. The other four topics have [set default version](https://docs.withorb.com/api-reference/plan/set-plan-version-as-default), [update trial](https://docs.withorb.com/api-reference/subscription/update-trial-for-subscription), [subscription edits](https://docs.withorb.com/product-catalog/editing-subscriptions) including separate [proration guidance](https://docs.withorb.com/product-catalog/subscription-plan-change#prorations-for-in-advance-fees), and [alerting](https://docs.withorb.com/usage-alerting/overview) references. These topic matches establish neither redirects nor additional API routes.

## Offline verification

From `sources/`, both `shasum -a 256 -c SHA256SUMS` and `shasum -a 256 -c linked.sha256` passed for the [four originals](../sources/SHA256SUMS) and [51 linked files](../sources/linked.sha256). No billing API calls were made.

**Proposed refresh procedure.** Pin the inputs together. Repeat the URL and operation joins in both directions offline, locally and in GitHub Actions. Review duplicates, empty bodies, unmatched keys and changed descriptions before replacing the manifest.
