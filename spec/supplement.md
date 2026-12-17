# Documentation beyond the index

The [supplemental manifest](../sources/linked.tsv) follows internal Markdown links and hrefs found in the full export and their linked documents. Paths in the manifest are relative to the workspace root. Of 60 linked paths outside the main URL set, 51 returned Markdown, including 10 redirects to indexed destinations. The other nine returned HTTP 404 both with and without the Markdown extension. The [checksums](../sources/linked.sha256) cover the 51 responses. This counts fetched paths, not unique articles.

## Additional evidence

* **Payload variants.** All 36 additional standard webhook pages name an exact .standard key in the pinned schema. The [webhook index](webhooks.tsv) links each to its local copy. Their embedded schemas let readers inspect the smaller resource representations alongside the expanded ones.
* **Simulations.** The [simulation introduction](../sources/linked/simulations/introduction.md) selects historical usage by time range and plan, then compares a baseline with hypothetical scenarios. Five scenarios is a recommendation. Proposed check — change one rate for a frozen cohort, verify the sum of subscription deltas against the aggregate delta, then confirm ordinary invoices, terms and balances are identical to the checkpoint. There is no public simulations route in the pinned paths.
* **Accounting.** The [accounting sync guide](../sources/linked/integrations-and-exports/accounting.md) describes operator retries after sync failures and says resyncing an invoice also resyncs related payments and credit notes. Model this separately from webhook redelivery. Check provider-specific documentation before generalizing the retry policy. Keep [tax](../sources/linked/integrations-and-exports/tax.md) and [Salesforce](../sources/linked/integrations-and-exports/salesforce.md) behavior tied to their provider guides.
* **Template content.** The [unindexed API introduction](../sources/linked/api-reference/introduction.md) contains Mintlify starter instructions. Exclude it from product behavior.

## Broken links and current topics

These are topic matches from the indexed documentation. They are not redirects observed from Orb.

| Broken path under docs.withorb.com | Current topic |
|---|---|
| /api-reference/plan/create-migration | [Create migration](https://docs.withorb.com/api-reference/migration/create-migration) |
| /api-reference/plan/cancel-migration-by-id | [Cancel by ID](https://docs.withorb.com/api-reference/migration/cancel-migration-by-id) |
| /api-reference/plan/fetch-migration-by-id | [Fetch by ID](https://docs.withorb.com/api-reference/migration/fetch-migration-by-id) |
| /api-reference/plan/list-all-migrations | [List migrations](https://docs.withorb.com/api-reference/migration/list-all-migrations) |
| /api-reference/plan/list-migration-subscriptions | [Migration subscriptions](https://docs.withorb.com/api-reference/migration/list-migration-subscriptions) |
| /api-reference/plan/set-default-version | [Set plan version as default](https://docs.withorb.com/api-reference/plan/set-plan-version-as-default) |
| /api-reference/subscription/update-trial | [Update trial](https://docs.withorb.com/api-reference/subscription/update-trial-for-subscription) |
| /product-catalog/modifying-subscriptions | [Edit subscriptions](https://docs.withorb.com/product-catalog/editing-subscriptions) |
| /product-catalog/configuring-alerts | [Usage alerts](https://docs.withorb.com/usage-alerting/overview) |

## Non-page entries

[Orb's API-hosted definition](https://api.withorb.com/spec.json) matched the [downloaded document](../sources/orb-openapi.json) byte for byte (SHA-256 `98aea846097385e9603d828301dfa574c21f6ea2c1efaf77478593a38939e09c`). One copy serves both locations.

The [index](../sources/llms.txt) also lists four ancillary files outside its page inventory. Requests to their published paths returned 404. These are separate from the nine article links above.

* `/integrations-and-exports/_category_.yml`
* `/integrations-and-exports/salesforce/_category_.yml`
* `/open-api-to-postman/package-lock.json`
* `/open-api-to-postman/package.json`
