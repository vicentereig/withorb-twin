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

# Overview

Orb connects to third-party tax providers to calculate tax on Orb invoices and keep your business compliant. Orb supports:

* [Anrok](https://docs.withorb.com/integrations-and-exports/tax/anrok.md)
* [Avalara (AvaTax)](https://docs.withorb.com/integrations-and-exports/tax/avalara.md)
* [Numeral](https://docs.withorb.com/integrations-and-exports/tax/numeral.md)
* [Sphere](https://docs.withorb.com/integrations-and-exports/tax/sphere.md)
* [Stripe Tax](https://docs.withorb.com/integrations-and-exports/tax/stripe.md)
* [TaxJar](https://docs.withorb.com/integrations-and-exports/tax/tax-jar.md)

Your provider maintains tax rates for every nexus and jurisdiction, so you don't have to track changes to tax law or to your own obligations as your sales grow. Because it receives transactions directly from Orb, it can also handle filing and reporting without manual data entry.

Tax integrations apply to invoices issued through Orb Invoicing. Invoices synced to an external invoicing provider get their tax from that provider instead. See [When Orb skips tax calculation](#when-orb-skips-tax-calculation).

# How Orb and your tax provider work together

Orb is the system of record for your invoices. Your tax provider is the source of truth for tax law, rates, and filings. Orb doesn't decide how much tax you owe: it sends invoice data to your provider, applies the result to the invoice, and reports the finalized transaction back.

| **Who** | **Responsible for** |
| - | - |
| Orb | <ul><li>Sending calculation inputs: line items, amounts, adjustments, currency, customer addresses, tax IDs, exemption status, and tax code mappings</li><li>Applying the returned tax amounts to the correct line items and totals</li><li>Displaying tax amounts, your merchant tax IDs, and compliance text (ex: reverse charge note) on the invoice portal and PDF</li><li>Reporting finalized tax amounts to your provider for filing</li></ul> |
| Your tax provider | <ul><li>Determining nexus and jurisdiction obligations</li><li>Calculating tax per line item based on its tax code or category</li><li>Applying exemption certificates and reverse charge treatment for valid customer tax IDs</li><li>Recording committed transactions for filing and remittance in each jurisdiction</li><li>Keeping the records tax authorities require</li></ul> |
| You | <ul><li>Mapping Orb items to tax codes, products, or categories in your tax provider</li></ul> |

# How a tax calculation works

Each provider has its own payload format, but every integration follows the same pattern: Orb sends a calculation request, applies the response to the invoice, and later reports the finalized transaction.

![Tax Diagram](https://mintcdn.com/orb-9bba378a/l3yGfMHievzKKT0q/images/tax-diagram.png?fit=max\&auto=format\&n=l3yGfMHievzKKT0q\&q=85\&s=b42be0dcc14e4d62b5e37c5cb50bd7f4)

## **What Orb sends**

1. **Customer identity and address.** The Orb customer ID and the address used to determine jurisdiction. Where the provider accepts seller or origin details (for example, Avalara's ShipFrom or Numeral's `origin_address`), Orb sends your merchant tax registration.
2. **Line items.** One entry per invoice line item, with its amount, its quantity where applicable, and the external tax code, product ID, or category configured on the Orb item.
3. **Currency and dates.** The invoice currency and the accounting date used to look up rates.
4. **Tax ID and exemption context.** The customer's tax IDs and exemption status, for providers that use them to apply reverse-charge or exemption rules.
5. **Metadata.** Identifiers that link the transaction back to the Orb invoice and its line items, so the response can be reconciled.

Providers calculate tax per line item, so Orb assigns any invoice-level discount to individual line items before sending the request. The discount is split in proportion to each line item's total. For example, a $100 discount on an invoice with a $600 line item and a $400 line item reduces them by $60 and \$40, and tax is calculated on the discounted amounts.

## **What Orb receives**

1. A tax amount for each line item, plus the total tax for the invoice.
2. Jurisdiction and rate details for each line item (such as jurisdiction name, rate, and tax name), for providers that return them. Orb shows these in the dashboard for auditing.
3. Any taxability reasons the provider gives for not taxing a line item, such as an exemption. Supported `tax_reason` values:
   1. `taxed`
   2. `reverse_charge`
   3. `customer_exempt`
   4. `product_exempt`
   5. `zero_rate`

Orb applies the tax amounts to the invoice as soon as the calculation returns.

## **Reporting the transaction**

For most providers, Orb makes a second call once the invoice is issued, registering the transaction with the provider so it can be filed with a tax authority. This call happens at issuance, not when the invoice is paid, so [event backfills](https://docs.withorb.com/events-and-metrics/reporting-errors.md) after issuance don't change the tax already reported.

* **Anrok, Numeral, Stripe Tax, and TaxJar:** Orb creates a reporting transaction that references the original calculation.
* **Avalara:** Orb creates the transaction during calculation, then commits that same transaction once the invoice is issued. The commit only happens when the **Commit tax** setting is on.
* **Sphere:** there's no separate reporting call. Orb re-runs the calculation, and Sphere receives updates through webhooks.

# Setting up customers

## **Addresses**

Orb calculates tax from the customer's shipping address, falling back to the billing address if no shipping address is set. If the customer has no valid address when an invoice is issued, issuance fails and Orb flags the invoice in the dashboard.

You can set customer addresses from the customer details page in the dashboard or through the [API](https://docs.withorb.com/api-reference/customer/update-customer.md).

## **Manual tax exemptions**

There are two ways to manually handle a customer who doesn't owe tax:

* **Exemption certificates in your tax provider.** Create a certificate for the customer in your provider's dashboard, using the Orb customer ID so the provider matches it to the right transactions. With Avalara, you can instead [send the external customer ID](https://docs.withorb.com/integrations-and-exports/tax/avalara.md#configuration-options) as the customer code and file certificates under that. Orb still sends the invoice for calculation, and the provider applies the exemption.
* **Tax-exempt status in Orb.** Mark the customer as tax exempt in their tax configuration, from the dashboard or the [API](https://docs.withorb.com/api-reference/customer/update-customer.md). Orb then skips tax calculation for the customer entirely.

## Reverse charge

Reverse charge is a VAT and GST rule, used in the EU and other non-US jurisdictions, that moves responsibility for reporting and paying tax from the seller to the buyer. When reverse charge applies, you charge 0% tax on the invoice, and your customer accounts for the tax in their own return. Reverse charge is a compliance requirement for businesses selling to eligible customers in the EU and other applicable jurisdictions.

**Eligibility**

A transaction qualifies for reverse charge when the customer has a valid B2B tax ID registered with the relevant tax authority. In the EU, tax IDs are validated against the VAT Information Exchange System (VIES).

Your tax provider, not Orb, validates the customer's tax IDs and decides whether reverse charge applies. When it does, the provider returns a reverse charge exemption in its tax response, and Orb applies it to the invoice.

**How reverse charge works**

Orb makes the tax call when the invoice is finalized and issued. Line items taxed under reverse charge are taxed at 0% and return `tax_reason: "reverse_charge"` in the [invoice](https://docs.withorb.com/api-reference/invoice) and [credit note](https://docs.withorb.com/api-reference/credit-note) APIs and in data exports.

**Reverse charge notes**

When reverse charge applies, Orb prints a tax note on the transaction. Where the note text comes from depends on your provider.

![Reverse Charge 1](https://mintcdn.com/orb-9bba378a/l4ZcpLTDYPqrYie9/images/reverse-charge-1.png?fit=max\&auto=format\&n=l4ZcpLTDYPqrYie9\&q=85\&s=69e0b77fbeac4e063e649a504e38d617)

| **Provider** | **Tax note** |
| - | - |
| Numeral, Sphere, Stripe Tax | Configurable. After connecting the integration, you can customize the note in your own words. |
| Anrok, Avalara | Returned by the provider. The text isn't configurable in Orb. |
| TaxJar | Not applicable. TaxJar supports US sales tax only. |

**Setting up reverse charge**

1. **Add customer tax IDs.** Set each eligible customer's tax IDs on their Orb customer record, from the customer details page or [through the API](https://docs.withorb.com/api-reference/customer/update-customer.md#body-tax-id-one-of-0). Without a tax ID, your provider can't apply reverse charge. See [Customer tax IDs](#customer-tax-ids).
2. **Configure your tax note** (Numeral, Sphere, and Stripe Tax only). Customize the note text in your integration settings.

# Tax IDs

Orb displays both customer and merchant tax IDs on invoices, and sends them to your tax provider as calculation inputs. Merchant tax IDs are managed in Orb, so they work the same way with every provider.

## **Customer tax IDs**

A customer can hold up to 10 tax IDs, one of each type: for example a Canadian GST/HST number and a provincial QST or PST number. Set them from the customer details page or [through the API](https://docs.withorb.com/api-reference/customer/update-customer.md#body-tax-id-one-of-0). Orb sends them to your provider with every calculation and report, and the provider uses them to decide whether a transaction qualifies for a reverse charge in eligible VAT countries.

Anrok, Numeral, and Stripe Tax receive every tax ID. Avalara and Sphere accept one per transaction, so Orb picks the one that fits the sale:

| **Provider** | **Tax ID Orb sends** |
| - | - |
| Avalara | One issued in the country the sale is taxed in, with a federal ID before a provincial one. Otherwise an EU VAT number, for a sale in the EU. If none fits, Orb sends no tax ID. |
| Sphere | The QST number, on an invoice billed to Quebec. Otherwise the one that best fits the sale's country, with a federal ID before a provincial one. |

Invoices, credit notes, and their PDFs show every tax ID the customer holds. In the API, `tax_ids` lists them all, and the older `tax_id` field returns the first by type in alphabetical order (`CA GST/HST` before `CA QST`).

![Tax Customer Ids](https://mintcdn.com/orb-9bba378a/l3yGfMHievzKKT0q/images/tax-customer-ids.png?fit=max\&auto=format\&n=l3yGfMHievzKKT0q\&q=85\&s=160fd4a3a123c88ec5fe81be8fd3e51b)

> [!NOTE]
>
> **A customer's tax IDs are final once an invoice is issued.**
>
> Draft invoices always show the customer's current tax IDs. Issued invoices keep the tax IDs the customer had at issuance, and they can't be changed afterward. To correct them, the invoice must be voided and reissued. Contact Orb Support for help.

## **Merchant tax IDs**

Add your company's tax registration numbers in **Settings > Invoice display**. If your account uses billing entities, they're under **Settings > Company**, or on each entity under **Settings > Entities** if you use [multi-entity billing](https://docs.withorb.com/multi-entity-billing.md). Each tax ID has an **Applies to** setting, and Orb shows it in the invoice's "From" section and on invoice, credit note, and receipt PDFs when the customer's country or region matches. You can add up to 50 tax IDs per account.

The invoice's "From" section lists up to three matching tax IDs in full. With more than three, it shows the first and a "+N more" you can hover to see the rest. PDFs list every matching tax ID.

### Canadian provincial tax IDs

Provincial tax IDs only show on invoices billed to their province:

| **Tax ID** | **Shows on invoices billed to** |
| - | - |
| CA PST-BC | British Columbia |
| CA PST-MB | Manitoba |
| CA PST-SK | Saskatchewan |
| CA QST | Quebec |

**Applies to** is set to the province and can't be changed. Orb reads the province from the invoice's billing address, or its shipping address if it has no billing address. If the province can't be determined, Orb leaves the provincial tax ID off, and your Canadian GST/HST ID still shows.

> [!NOTE]
>
> **Issued invoices keep the address they were issued with.**
>
> The customer address on an issued invoice, credit note, or receipt doesn't change if the customer's address changes later. Orb keeps using that saved address to decide which provincial tax ID to show.

On cross-border invoices, Orb shows the merchant's and customer's country names alongside their addresses, so the tax context is clear.

![Tax Merchant Ids](https://mintcdn.com/orb-9bba378a/l3yGfMHievzKKT0q/images/tax-merchant-ids.png?fit=max\&auto=format\&n=l3yGfMHievzKKT0q\&q=85\&s=f88eb276909154be6b72fd95992d2091)

# Tax presentation on the Orb Invoice

If you use Orb for Invoicing, Orb prints all tax relevant information clearly on the invoice.

![Reverse Charge 3](https://mintcdn.com/orb-9bba378a/l4ZcpLTDYPqrYie9/images/reverse-charge-3.png?fit=max\&auto=format\&n=l4ZcpLTDYPqrYie9\&q=85\&s=f56f9672c781acad211a4f53ffe99c87)

1. **Consolidated tax line**. A single header tax value is shown.
2. **Tax breakdowns**. All tax amounts across all lines are shown on the invoice, and are default broken down by jurisdiction.
3. **Merchant and customer tax IDs**. If configured, Orb prints the tax IDs on the invoice header.
4. **Reverse charge note.** If a transaction is reverse charge exempt, Orb prints the compliance language on the invoice.

To hide per jurisdiction breakdowns on the invoice, toggle the Hide tax breakdown by jurisdiction setting in your account settings. *Settings > Invoice display.*

![Reverse Charge 2](https://mintcdn.com/orb-9bba378a/l4ZcpLTDYPqrYie9/images/reverse-charge-2.png?fit=max\&auto=format\&n=l4ZcpLTDYPqrYie9\&q=85\&s=ad919301e5f116fdd9b6629dafc888ff)

# When Orb skips tax calculation

Orb doesn't calculate tax on an invoice when:

* automatic tax is off for the customer,
* the customer is marked as [tax exempt](#tax-exemptions) in Orb,
* no tax provider is connected, or the integration is disabled, or
* the invoice syncs to an external invoicing provider, such as Stripe Invoicing, Bill.com, or NetSuite.

## **Automatic tax**

Automatic tax controls whether Orb calculates tax for a customer's invoices. You set it for your whole account and can override it for individual customers. Customers without an override follow the account setting. The setting only takes effect once a tax integration is connected.

When automatic tax is off, Orb doesn't contact your tax provider at all, and it skips the address check, so invoices can be issued for customers without a valid address. This is an operational control, not a legal determination. Use it when tax is handled outside Orb: manually, by a marketplace, by an external invoicing system, or by another tax engine.

## **Invoices synced to external invoicing providers**

External invoicing providers usually apply their own tax, so Orb skips its calculation for invoices it syncs to them and doesn't sync any tax line items. This prevents double taxation and supports gradual migrations: customers still invoiced through a provider like Stripe Invoicing keep their existing tax setup until you move them to Orb Invoicing.

## **Timeline events**

Whenever Orb skips tax on an invoice, it records an event on the invoice timeline with the reason, the time of the decision, and any relevant context, such as which external provider the invoice syncs to. Use these events to audit untaxed invoices and find ones that need manual review.

# Credit notes and voids

* **Credit notes.** When you issue a credit note on a taxed invoice, Orb calculates the tax adjustment in proportion to the original transaction and reports it to your provider, so refunds show up correctly in your compliance records.
* **Voids.** Voiding a taxed invoice removes its original tax impact instead of recording a refund. Orb sends the matching void or reversal to your provider so the two systems stay reconciled. For Anrok, the invoice timeline also shows whether the void went through. See [Anrok](https://docs.withorb.com/integrations-and-exports/tax/anrok.md#voiding-invoices).

In both cases, the reversal uses the customer information from the original invoice.


This documentation is built and hosted on [Mintlify](https://mintlify.com), a developer documentation platform.