---
agent:
  instructions: Use this search API to find relevant content across this site with keywords or natural-language queries, instead of crawling individual pages. Results are returned in Markdown.
  endpoint: https://docs.withorb.com/.well-known/search?q={query}
  method: GET
  documentation: https://developers.cloudflare.com/ai-search/how-to/search-for-agents/
---

> ## Documentation Index
> Fetch the complete documentation index at: https://docs.withorb.com/llms.txt
> Use this file to discover all available pages before exploring further.

# Sync to accounting solutions

In order to serve the needs of your business, Orb integrates with your existing accounting systems to help your finance team manage the revenue recognition process.

With the accounting integration, Orb syncs your invoice and payment data to your accounting provider, leaving all revenue recognition logic to your accounting system. This is the simplest integration to initially set up, but requires your finance team to appropriately account for each invoice based on rules that may already be set up in a system like NetSuite.

Orb supports integrating with these external providers for accounting sync:

* [Quickbooks](https://docs.withorb.com/integrations-and-exports/quickbooks.md)
* [Netsuite](https://docs.withorb.com/integrations-and-exports/netsuite-overview.md)

## Invoice accounting sync

The invoice accounting sync will sync and update invoices and associated records in your accounting provider through the lifecycle of the invoice in Orb. The accounting sync runs every 30 minutes to check if any records have not been synced and send them to your accounting provider.

| Orb Object | Alternate Provider Object Name | Actions in Orb that are synced |
| - | - | - |
| Invoice | Invoice | Invoices will be synced after issuance. When an invoice is voided its associated credit memos will be deleted. |
| Customer | Customer | A Customer will be synced only if they have an issued invoice |
| Credit Notes | Credit Memo | Credit memos will be synced after creation. Credit notes can also be voided directly in Orb, and this will cause the associated credit memo to be deleted from your accounting provider. |
| Payments | Payments | Synced after payment has occurred |

### Invoicing accounting sync settings

There are five settings available to configure your invoice accounting sync. These provide the ability to filter down the set of invoices that will be synced and determine whether Orb will generate customers within your accounting provider.

1. **Minimum issue date**: Orb will only sync invoices issued on or after the minimum issue date. This is an optional setting and if it's not set, then Orb will sync all invoices in your account. A common use for this setting would be for migrating to Orb as the source of data in your accounting system. In that case, you would set the minimum issue date to be the date you intend to cut over to using Orb data.
2. **Minimum amount**: Orb will only sync invoices with a total equal or greater than the minimum amount. This is an optional setting and if it's not set, then Orb will sync all invoices in your account. A common use for this setting is to only sync invoices that are collectible in your payment provider.
3. **Create customers**: When on, Orb will create a customer record in your accounting provider if there is no mapping provided when an invoice needs to be synced. When off, Orb will skip syncing any records for all unmapped customers. Customers can be mapped manually via the API or UI. A common use case for this setting is to skip creating customers while migrating to Orb as the accounting data source and mapping all Orb customers to the existing accounting provider customers.
4. **Skip \$0 invoices:** When on, Orb will not sync \$0 invoices. A common use case for this setting is to turn it on so that the all invoices that are synced will impact revenue recognition.
5. **Skip \$0 line items:** When on, Orb will not sync line items that have a total of \$0. A common use case for this setting is to simplify the data provided by Orb in the case that invoices by default have a significant number of line items.

### Configuring an accounting sync

Follow the connection setup for the accounting provider:

Navigate to Settings > Integrations tab > Accounting section, and you should see the configured accounting provider with a configure button like the image below.

![Configure accounting](https://mintcdn.com/orb-9bba378a/81AJlpHJ0tfWnzrL/images/configure-accounting.png?fit=max\&auto=format\&n=81AJlpHJ0tfWnzrL\&q=85\&s=7d209489ec1297e80e7cd65300a7f14a)

When you click **Configure** in the accounting sync settings, you will see the settings listed above and can also map Orb items to external items. Once you have updated the settings and created the accounting sync, you will have the option to enable it. If you have customers already existing in your accounting provider, map your existing customer records to your Orb customers **before** turning on the "Create customer records" setting, so that duplicate customer records are not generated in your accounting provider.

![](https://mintcdn.com/orb-9bba378a/TFjsittdTxe63RXZ/images/NSconfigureaccounting.png?fit=max\&auto=format\&n=TFjsittdTxe63RXZ\&q=85\&s=b7af812b2d7d07c54335fa3c08192ad0)

The view all button on the accounting sync card is the entry point to see the accounting sync record view. The record view shows all attempts to sync records to your accounting provider both successful and failed attempts.

![Record view](https://mintcdn.com/orb-9bba378a/w7VuLoqrCaLK7or4/images/record-view.png?fit=max\&auto=format\&n=w7VuLoqrCaLK7or4\&q=85\&s=6f1f433ce95246aa7a2dfc35ae58f806)

Inside the accounting sync record view, there is also an option to export all of the filtered records.

![Export CSV view](https://mintcdn.com/orb-9bba378a/mmAvm-wURvmz4Fz_/images/view-export-csv.png?fit=max\&auto=format\&n=mmAvm-wURvmz4Fz_\&q=85\&s=872a382f82a88b93ad7b203fa19ba4ce)

### Accounting Sync Status

| Status | Description |
| - | - |
| Synced | Orb Object was successfully synced to accounting provider |
| Resynced | A successfully synced Orb Object was resynced and a new Synced record exists |
| Failed | Orb Object was not synced to accounting provider |
| Retried | A failed record was marked to be retried later |
| Pending | A request has not yet been synced to an accounting provider. Only a status for the netsuite accounting provider |

### Failures and retries

If a record fails to be synced to your accounting provider, it will be shown as failed in the accounting sync record view. When failures occur, they will not be automatically retried. You can check the failure reason by hovering over the failure status. You should be able to resolve the issue in your provider or Orb account before selecting the retry action in the menu. Please reach out to the Orb team if you cannot resolve any failures.

![Failed Record](https://mintcdn.com/orb-9bba378a/mmAvm-wURvmz4Fz_/images/sync-failure.png?fit=max\&auto=format\&n=mmAvm-wURvmz4Fz_\&q=85\&s=8984fb83779b527acdc1dc368b30ec29)

You can retry or resync records via the three dot menu in the accounting sync record table at any time. Resyncing invoice records will cause all related records (payments, and credit notes) to be resynced as well. This is because the existing associated records will not be linked to the correct record, and we recommend deleting all of the associated records before attempting to resync records.


This documentation is built and hosted on [Mintlify](https://mintlify.com), a developer documentation platform.