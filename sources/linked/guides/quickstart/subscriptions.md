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

# Manage subscriptions

> [!NOTE]
>
> **Why timeline-based subscriptions matter:** Subscriptions in Orb are modeled as timelines—every change is reversible and precisely timestamped. Sales can backdate enterprise pricing to contract effective dates. Product can test subscription migrations with previews before committing. Finance maintains complete audit trails showing exactly how pricing evolved over time. This is only possible because Orb's diff engine recalculates billing deterministically—never as side effects.

## Creating a new customer

In the quickstart so far, you've already [ingested some events](https://docs.withorb.com/quickstart/ingest.md) into Orb and [created a plan](https://docs.withorb.com/quickstart/pricing.md). Now, let's create a customer, so we can subscribe them to our plan.

> [!NOTE]
>
> You'll notice that in the events we've ingested so far, we've been tagging them with `external_customer_id = demo_customer`. This `external_customer_id` is effectively an alias for an Orb customer that doesn't exist yet. Let's go ahead and create the corresponding customer through the Orb UI now.

In your Orb test mode environment, navigate to the [Customer list](https://app.withorb.com/customers) and click the action to add a new customer. Fill in the form with some sample customer information (this guide uses "Bruce Wayne Enterprises" as the customer name), and set the `external_customer_id` to `demo_customer`. Keep the default Invoice method (we'll revisit what this means in the next guide) and set the time zone to UTC.

![](https://mintcdn.com/orb-9bba378a/81AJlpHJ0tfWnzrL/images/create_customer.png?fit=max\&auto=format\&n=81AJlpHJ0tfWnzrL\&q=85\&s=dfe9733162a3adf582ae302fcbf815a0)

## Provisioning the subscription

From the customer page for Bruce Wayne Enterprises, let's click "Add subscription", which will send us into the creation flow. Select the "Basic" plan we created in the [plans](https://docs.withorb.com/quickstart/pricing.md) guide for this example.

Select a start date for the subscription of today to reflect that their subscription should start immediately. On the later "Subscription settings" step, we'll also keep the default billing cycle of "1st of the month", which means that every billing period boundary other than the first will fall on the 1st. This is a common choice for SaaS businesses, but you can also choose to align billing with the start date of the subscription so you can bill on every 22nd of the month if the subscription starts on the 22nd.

> [!NOTE]
>
> Aligning billing to the first of the month will cause any in-advance fees to be prorated according to the length of the resulting first period. For example, if you're provisioning a subscription on the 15th of the month, the first period will be 15 days long, and you'll charge your customer approximately half of the in-advance fixed fee on their first invoice.

![](https://mintcdn.com/orb-9bba378a/mmAvm-wURvmz4Fz_/images/subscription_start_date.png?fit=max\&auto=format\&n=mmAvm-wURvmz4Fz_\&q=85\&s=56ba4803b6f0df112e08868d22cc75a5)

While this customer is subscribed to our base plan, we’ve negotiated some custom terms with them, including a change to the amount of their in-advance fixed fee. Click "Edit" on the fixed fee price, change the per-unit amount from \$1,000 to \$750, and click "Save". This is where you'll specify any custom negotiated discounts, minimums, and other changes to the price for this customer.

![](https://mintcdn.com/orb-9bba378a/2A5OiQ38Rzt8eVDS/images/override_fixed_fee.png?fit=max\&auto=format\&n=2A5OiQ38Rzt8eVDS\&q=85\&s=240692bb905a0b1437a827bb8606568e)

We can click "Next" to continue forward to the "Subscription settings" step. Keep the default "1st of the month" billing cycle here. This step also lets you add coupons, a trial period, and invoice settings, and the "Invoices" panel previews the invoices this subscription will generate.

![](https://mintcdn.com/orb-9bba378a/mmAvm-wURvmz4Fz_/images/subscription_review.png?fit=max\&auto=format\&n=mmAvm-wURvmz4Fz_\&q=85\&s=a85207c5e3dded48ed869868f579b493)

Depending on when you're creating your subscription, your total will vary according to the prorated amount of the in-advance fixed fee. Proceed to create the subscription with the "Create" button! Since this subscription has an in-advance fixed fee, you'll see an immediate invoice generated for this customer.

Once you're back on the customer page, you should see the newly active subscription. Note that by default, the Orb dashboard creates the subscription as of the *beginning* of the current day, so you may already see some usage from previously ingested events.

![](https://mintcdn.com/orb-9bba378a/TFjsittdTxe63RXZ/images/active_subscription.png?fit=max\&auto=format\&n=TFjsittdTxe63RXZ\&q=85\&s=08fa1307747d6d30fdcd9e4b6d8970af)

In the Invoice history section further down the page, we can see two invoices: one that was "issued" from the in-advance fee and the one that is in "draft" and set to be issued on the 1st of the following month, as configured.

Click to view the already-issued invoice in this table.

![](https://mintcdn.com/orb-9bba378a/2A5OiQ38Rzt8eVDS/images/invoice_history.png?fit=max\&auto=format\&n=2A5OiQ38Rzt8eVDS\&q=85\&s=17ed829c9c96db30c4f057920e8973dc)

On this invoice page, we can see that the initial invoice is charging the customer for the in-advance fixed fee. Since the billing alignment is for the first and our subscription began on the 10th, the service period we are charging this customer for is from the 10th to the 1st of the next month. Therefore, the fee is prorated for the shortened service period.

![](https://mintcdn.com/orb-9bba378a/2A5OiQ38Rzt8eVDS/images/first_invoice.png?fit=max\&auto=format\&n=2A5OiQ38Rzt8eVDS\&q=85\&s=4ec021bf1bf8e4cc9e1a06cc27025074)

Let’s go back and view the "draft" invoice. We can also view the draft invoice from the subscription card at the top by clicking on the date under "Next invoice".

![](https://mintcdn.com/orb-9bba378a/mmAvm-wURvmz4Fz_/images/upcoming_invoice.png?fit=max\&auto=format\&n=mmAvm-wURvmz4Fz_\&q=85\&s=ed740548f9d8d4dcd7be6acce62b5a33)

This invoice, with an invoice number suffixed with `DRAFT`, is for the *current* billing period, and contains both the in-arrears usage charges and the in-advance fixed fee for the following month. Note that it's scheduled to issue on the first of the following month. This draft invoice will automatically be updated as new usage is ingested into Orb.

## (Optional) Provisioning a contract

> [!NOTE]
>
> Contracts are in early access. If you don't see the Contracts page in your
> account, contact your Orb representative.

Not every deal fits a plan. When a customer negotiates a one-off agreement, you can create a **contract**: a subscription priced directly from your Pricebook, without a plan. See [How Pricebook, plans, and subscriptions fit together](https://docs.withorb.com/product-catalog/subscriptions-overview.md) for when to use one.

From the customer page for Bruce Wayne Enterprises, add a contract (you can also start from the **Contracts** page and pick the customer). Give the contract a name, keep the currency as USD, and set an end date one year from today. Contracts always have a fixed end date.

Next, add prices:

1. Choose **Select an existing price from Pricebook** and pick the usage price you created in the [catalog](https://docs.withorb.com/quickstart/catalog.md) step. The contract references that shared price, so it reports under the same product as your plan.
2. Choose **Create a new price** and add a fixed annual platform fee of \$10,000 that only this customer pays. Orb also adds the new price to your Pricebook.

Review the invoice preview and create the contract. It shows up on the customer page next to the plan-based subscription and bills the same way. Usage from `demo_customer` events now accrues on both.

In the next step of this quickstart, we'll dive deeper into how we can prepare these invoices for our customers, and start to charge them through a payments integration.


This documentation is built and hosted on [Mintlify](https://mintlify.com), a developer documentation platform.