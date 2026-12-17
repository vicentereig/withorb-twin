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

# Invoice edited (standard payload)

> Issued when a draft invoice has been edited.

What an endpoint configured for standard payloads receives: `invoice` is a summary rather than the full resource. Other endpoints receive the [expanded payload](/api-reference/invoice-and-credit-note-webhooks/invoiceedited).



## OpenAPI

````yaml /api-reference/orb-openapi.json webhook invoice.edited.standard
openapi: 3.1.0
info:
  title: API Reference
  description: >-
    Orb's API is built with the following principles in mind:


    1. **Predictable developer experience**: Where applicable, the Orb API uses
    industry-standard patterns such as

    cursor-based pagination and standardized error output. To help with
    debugging in critical API

    actions, the API always strives to provide detailed and actionable error
    messages. Aliases

    such as external customer IDs aid in fast integration times.

    2. **Reliably real time**: Orb's event-based APIs, such as event ingestion
    are designed to handle extremely high

    throughput and scale with concurrent load. Orb also provides a real-time
    event-level credits

    ledger and a highly performant webhooks architecture.

    3. **Flexibility at the forefront**: Features like timezone localization and
    the ability to amend historical usage

    show the flexible nature of the platform.


    You can download the latest OpenAPI spec
    [here](https://api.withorb.com/spec.json) - pass `?version=3.0` for an

    OpenAPI 3.0-compatible spec.
  contact:
    name: Orb, Inc.
    url: https://www.withorb.com/
    email: team@withorb.com
  version: '1.0'
servers:
  - url: https://api.withorb.com/v1
    description: Production server
security:
  - APIKeyAuth: []
tags:
  - name: Alert
    description: >-
      [Alerts within Orb](/product-catalog/configuring-alerts) monitor spending,

      usage, or credit balance and trigger webhooks when a threshold is
      exceeded.


      Alerts created through the API can be scoped to either customers or
      subscriptions.
  - name: Availability
  - name: Billing entity
    description: >-
      A billing entity is a legal entity an account invoices from, with its own
      legal name, address and tax

      registrations.
  - name: Coupon
    description: >-
      A coupon represents a reusable discount configuration that can be applied
      either as a fixed or percentage amount to an invoice or subscription.
      Coupons are activated using a redemption code, which applies the discount
      to a subscription or invoice. The duration of a coupon determines how long
      it remains available for use by end users.
  - name: Credit
    description: >-
      The [Credit Ledger Entry resource](/product-catalog/prepurchase) models
      prepaid credits within Orb.
  - name: Credit note
    description: >-
      The [Credit Note](/invoicing/credit-notes) resource represents a credit
      that has been applied to a

      particular invoice.
  - name: Customer
    description: >-
      A customer is a buyer of your products, and the other party to the billing
      relationship.


      In Orb, customers are assigned system generated identifiers automatically,
      but it's often desirable to have these

      match existing identifiers in your system. To avoid having to denormalize
      Orb ID information, you can pass in an

      `external_customer_id` with your own identifier. See

      [Customer ID Aliases](/events-and-metrics/customer-aliases) for further
      information about how these

      aliases work in Orb.


      In addition to having an identifier in your system, a customer may exist
      in a payment provider solution like

      Stripe. Use the `payment_provider_id` and the `payment_provider` enum
      field to express this mapping.


      A customer also has a timezone (from the standard [IANA timezone
      database](https://www.iana.org/time-zones)), which

      defaults to your account's timezone. See [Timezone
      localization](/essentials/timezones) for

      information on what this timezone parameter influences within Orb.
  - name: Dimensional Price Group
  - name: Event
    description: >-
      The [Event](/core-concepts#event) resource represents a usage event that
      has been created for a

      customer. Events are the core of Orb's usage-based billing model, and are
      used to calculate the usage charges for

      a given billing period.
  - name: Invoice
    description: >-
      An [`Invoice`](/core-concepts#invoice) is a fundamental billing entity,
      representing the request for payment for

      a single subscription. This includes a set of line items, which correspond
      to prices in the subscription's plan and

      can represent fixed recurring fees or usage-based fees. They are generated
      at the end of a billing period, or as

      the result of an action, such as a cancellation.
  - name: Item
    description: >-
      The Item resource represents a sellable product or good. Items are
      associated with all line items, billable metrics,

      and prices and are used for defining external sync behavior for invoices
      and tax calculation purposes.
  - name: License
  - name: LicenseType
    description: >-
      The LicenseType resource represents a type of license that can be assigned
      to users.

      License types are used during billing by grouping metrics on the
      configured grouping key.
  - name: Metric
    description: >-
      The Metric resource represents a calculation of a quantity based on
      events.

      Metrics are defined by the query that transforms raw usage events into
      meaningful values for your customers.
  - name: Migration
    description: >-
      A migration moves a plan's subscriptions onto one of the plan's versions.
      Each subscription is migrated

      asynchronously, either immediately or at a scheduled time, and the
      migration reports its overall status as it

      progresses.
  - name: Payment gateway connection
    description: >-
      A payment gateway connection is one Stripe account or one Adyen merchant
      account that a billing entity collects

      payments through.
  - name: Plan
    description: >-
      The [Plan](/core-concepts#plan-and-price) resource represents a plan that
      can be subscribed to by a

      customer. Plans define the billing behavior of the subscription. You can
      see more about how to configure prices

      in the [Price resource](/reference/price).
  - name: Price
    description: >-
      The Price resource represents a price that can be billed on a
      subscription, resulting in a charge on an invoice in

      the form of an invoice line item. Prices take a quantity and determine an
      amount to bill.


      Orb supports a few different pricing models out of the box. Each of these
      models is serialized differently in a

      given Price object. The model_type field determines the key for the
      configuration object that is present.


      For more on the types of prices, see [the core concepts
      documentation](/core-concepts#plan-and-price)
  - name: Price interval
    description: >-
      The Price Interval resource represents a period of time for which a price
      will bill on a subscription. A

      subscription’s price intervals define its billing behavior.
  - name: Subscription
    description: >-
      A [subscription](/core-concepts#subscription) represents the purchase of a
      plan by a customer.


      By default, subscriptions begin on the day that they're created and renew
      automatically for each billing cycle at

      the cadence that's configured in the plan definition.


      Subscriptions also default to **beginning of month alignment**, which
      means the first invoice issued for the

      subscription will have pro-rated charges between the `start_date` and the
      first of the following month. Subsequent

      billing periods will always start and end on a month boundary (e.g.
      subsequent month starts for monthly billing).


      Depending on the plan configuration, any _flat_ recurring fees will be
      billed either at the beginning (in-advance)

      or end (in-arrears) of each billing cycle. Plans default to **in-advance
      billing**. Usage-based fees are billed in

      arrears as usage is accumulated. In the normal course of events, you can
      expect an invoice to contain usage-based

      charges for the previous period, and a recurring fee for the following
      period.
  - name: Subscription Change
  - name: Webhook endpoint
    description: >-
      A webhook endpoint is an HTTPS URL that Orb sends [webhook
      events](/integrations-and-exports/webhooks) to.
  - name: Accounting sync webhooks
    description: >-
      Payloads Orb delivers for accounting sync events. Endpoint configuration,
      retries and signature verification are covered in the [webhooks
      guide](https://docs.withorb.com/integrations-and-exports/webhooks).
  - name: Automation webhooks
    description: >-
      Payloads Orb delivers for automation events. Endpoint configuration,
      retries and signature verification are covered in the [webhooks
      guide](https://docs.withorb.com/integrations-and-exports/webhooks).
  - name: Billing entity webhooks
    description: >-
      Payloads Orb delivers for billing entity events. Endpoint configuration,
      retries and signature verification are covered in the [webhooks
      guide](https://docs.withorb.com/integrations-and-exports/webhooks).
  - name: Customer webhooks
    description: >-
      Payloads Orb delivers for customer events. Endpoint configuration, retries
      and signature verification are covered in the [webhooks
      guide](https://docs.withorb.com/integrations-and-exports/webhooks).
  - name: Dunning webhooks
    description: >-
      Payloads Orb delivers for dunning events. Endpoint configuration, retries
      and signature verification are covered in the [webhooks
      guide](https://docs.withorb.com/integrations-and-exports/webhooks).
  - name: Invoice and credit note webhooks
    description: >-
      Payloads Orb delivers for invoice & credit note events. Endpoint
      configuration, retries and signature verification are covered in the
      [webhooks
      guide](https://docs.withorb.com/integrations-and-exports/webhooks).
  - name: Payment method webhooks
    description: >-
      Payloads Orb delivers for payment method events. Endpoint configuration,
      retries and signature verification are covered in the [webhooks
      guide](https://docs.withorb.com/integrations-and-exports/webhooks).
  - name: Plan webhooks
    description: >-
      Payloads Orb delivers for plan events. Endpoint configuration, retries and
      signature verification are covered in the [webhooks
      guide](https://docs.withorb.com/integrations-and-exports/webhooks).
  - name: Price and billable metric webhooks
    description: >-
      Payloads Orb delivers for price & billable metric events. Endpoint
      configuration, retries and signature verification are covered in the
      [webhooks
      guide](https://docs.withorb.com/integrations-and-exports/webhooks).
  - name: Subscription webhooks
    description: >-
      Payloads Orb delivers for subscription events. Endpoint configuration,
      retries and signature verification are covered in the [webhooks
      guide](https://docs.withorb.com/integrations-and-exports/webhooks).
  - name: System webhooks
    description: >-
      Payloads Orb delivers for system events. Endpoint configuration, retries
      and signature verification are covered in the [webhooks
      guide](https://docs.withorb.com/integrations-and-exports/webhooks).
paths: {}
webhooks:
  invoice.edited.standard:
    post:
      tags:
        - Invoice and credit note webhooks
      summary: invoice.edited.standard
      description: >-
        Issued when a draft invoice has been edited.


        What an endpoint configured for standard payloads receives: `invoice` is
        a summary rather than the full resource. Other endpoints receive the
        [expanded
        payload](/api-reference/invoice-and-credit-note-webhooks/invoiceedited).
      parameters:
        - description: >-
            `v1=` followed by the hex HMAC-SHA256 of `v1:{X-Orb-Timestamp}:{raw
            request body}`, keyed by the endpoint's webhook secret. The header
            may carry several space-separated signatures during a secret
            rotation; a receiver accepts the delivery when any `v1` signature
            matches. Compare in constant time, and sign the bytes as received
            rather than a re-serialized body.
          required: true
          schema:
            type: string
          name: X-Orb-Signature
          in: header
        - description: >-
            When the delivery was signed, ISO 8601 to milliseconds. It is part
            of the signed message, so a receiver must reject timestamps outside
            its tolerance to stop replays.
          required: true
          schema:
            type: string
            format: date-time
          name: X-Orb-Timestamp
          in: header
      requestBody:
        content:
          application/json:
            schema:
              $ref: '#/components/schemas/InvoiceEditedStandardWebhookEventMessage'
        required: true
      responses:
        2XX:
          description: Any 2xx acknowledges receipt.
      security: []
components:
  schemas:
    InvoiceEditedStandardWebhookEventMessage:
      properties:
        id:
          type: string
          description: The ID of this webhook event.
        created_at:
          type: string
          format: date-time
          description: The time at which this event was created, to the second.
        type:
          type: string
          enum:
            - invoice.edited
          description: The event this payload describes.
        payload_style:
          type: string
          enum:
            - expanded
            - standard
          description: >-
            The serialization style this payload was rendered in, as configured
            on the endpoint.
        invoice:
          $ref: '#/components/schemas/InvoiceSummary'
        properties:
          $ref: '#/components/schemas/InvoiceEditedWebhookEventProperties'
      type: object
      required:
        - id
        - created_at
        - type
        - payload_style
        - invoice
        - properties
      title: InvoiceEditedStandardWebhookEventMessage
      description: Issued when a draft invoice has been edited.
      x-orb-webhook-event: invoice.edited
    InvoiceSummary:
      properties:
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        voided_at:
          oneOf:
            - type: string
              format: date-time
            - type: 'null'
          title: Voided At
          description: >-
            If the invoice has a status of `void`, this gives a timestamp when
            the invoice was voided.
        paid_at:
          oneOf:
            - type: string
              format: date-time
            - type: 'null'
          title: Paid At
          description: >-
            If the invoice has a status of `paid`, this gives a timestamp when
            the invoice was paid.
        issued_at:
          oneOf:
            - type: string
              format: date-time
            - type: 'null'
          title: Issued At
          description: >-
            If the invoice has been issued, this will be the time it
            transitioned to `issued` (even if it is now in a different state.)
        scheduled_issue_at:
          oneOf:
            - type: string
              format: date-time
            - type: 'null'
          title: Scheduled Issue At
          description: >-
            If the invoice is in draft, this timestamp will reflect when the
            invoice is scheduled to be issued.
        auto_collection:
          $ref: '#/components/schemas/AutoCollection'
        issue_failed_at:
          oneOf:
            - type: string
              format: date-time
            - type: 'null'
          title: Issue Failed At
          description: >-
            If the invoice failed to issue, this will be the last time it failed
            to issue (even if it is now in a different state.)
        sync_failed_at:
          oneOf:
            - type: string
              format: date-time
            - type: 'null'
          title: Sync Failed At
          description: >-
            If the invoice failed to sync, this will be the last time an
            external invoicing provider sync was attempted. This field will
            always be `null` for invoices using Orb Invoicing.
        payment_failed_at:
          oneOf:
            - type: string
              format: date-time
            - type: 'null'
          title: Payment Failed At
          description: >-
            If payment was attempted on this invoice but failed, this will be
            the time of the most recent attempt.
        payment_started_at:
          oneOf:
            - type: string
              format: date-time
            - type: 'null'
          title: Payment Started At
          description: >-
            If payment was attempted on this invoice, this will be the start
            time of the most recent attempt. This field is especially useful for
            delayed-notification payment mechanisms (like bank transfers), where
            payment can take 3 days or more.
        amount_due:
          type: string
          title: Amount Due
          description: >-
            This is the final amount required to be charged to the customer and
            reflects the application of the customer balance to the `total` of
            the invoice.
          examples:
            - '8.00'
        created_at:
          type: string
          format: date-time
          title: Created At
          description: The creation time of the resource in Orb.
          examples:
            - '2022-05-01T07:01:31+00:00'
        currency:
          type: string
          title: Currency
          description: An ISO 4217 currency string or `credits`
          examples:
            - USD
        customer:
          $ref: '#/components/schemas/CustomerMinified'
        billing_entity_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Billing Entity Id
          description: The id of the billing entity that issues this invoice.
        due_date:
          oneOf:
            - type: string
              format: date-time
            - type: 'null'
          title: Due Date
          description: >-
            When the invoice payment is due. The due date is null if the invoice
            is not yet finalized.
          examples:
            - '2022-05-30T07:00:00+00:00'
        service_period_start:
          oneOf:
            - type: string
              format: date-time
            - type: 'null'
          title: Service Period Start
          description: >-
            The earliest `start_date` of the invoice's line items, including any
            line items hidden because they have zero quantity. This is `null`
            when the invoice has no line items.
          examples:
            - '2022-05-01T07:00:00+00:00'
        service_period_end:
          oneOf:
            - type: string
              format: date-time
            - type: 'null'
          title: Service Period End
          description: >-
            The latest `end_date` of the invoice's line items, including any
            line items hidden because they have zero quantity. This is `null`
            when the invoice has no line items.
          examples:
            - '2022-06-01T07:00:00+00:00'
        id:
          type: string
          title: Id
        invoice_pdf:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Pdf
          description: The link to download the PDF representation of the `Invoice`.
          examples:
            - >-
              https://assets.withorb.com/invoice/rUHdhmg45vY45DX/qEAeuYePaphGMdFb
        invoice_number:
          type: string
          title: Invoice Number
          description: >-
            Automatically generated invoice number to help track and reconcile
            invoices. Invoice numbers have a prefix such as `RFOBWG`. These can
            be sequential per account or customer.
          examples:
            - JYEFHK-00001
        subscription:
          oneOf:
            - $ref: '#/components/schemas/SubscriptionMinified'
            - type: 'null'
        total:
          type: string
          title: Total
          description: The total after any minimums and discounts have been applied.
          examples:
            - '8.00'
        customer_balance_transactions:
          items:
            $ref: '#/components/schemas/CustomerBalanceTransaction'
          type: array
          title: Customer Balance Transactions
        status:
          type: string
          enum:
            - issued
            - paid
            - synced
            - void
            - draft
          title: Status
        invoice_source:
          type: string
          enum:
            - subscription
            - partial
            - one_off
          title: Invoice Source
        shipping_address:
          oneOf:
            - $ref: '#/components/schemas/Address'
            - type: 'null'
        billing_address:
          oneOf:
            - $ref: '#/components/schemas/Address'
            - type: 'null'
        hosted_invoice_url:
          oneOf:
            - type: string
            - type: 'null'
          title: Hosted Invoice Url
          description: >-
            A URL for the customer-facing invoice portal. This URL expires 60
            days after the link is generated, or 30 days after the invoice's due
            date — whichever is later.
        will_auto_issue:
          type: boolean
          title: Will Auto Issue
          description: >-
            This is true if the invoice will be automatically issued in the
            future, and false otherwise.
        eligible_to_issue_at:
          oneOf:
            - type: string
              format: date-time
            - type: 'null'
          title: Eligible To Issue At
          description: >-
            If the invoice has a status of `draft`, this will be the time that
            the invoice will be eligible to be issued, otherwise it will be
            `null`. If `auto-issue` is true, the invoice will automatically
            begin issuing at this time.
        customer_tax_id:
          oneOf:
            - $ref: '#/components/schemas/CustomerTaxId'
            - type: 'null'
        customer_tax_ids:
          items:
            $ref: '#/components/schemas/CustomerTaxId'
          type: array
          title: Customer Tax Ids
          description: >-
            Every customer tax ID on the invoice. `customer_tax_id` is the first
            of these by code.
        memo:
          oneOf:
            - type: string
            - type: 'null'
          title: Memo
          description: >-
            Free-form text which is available on the invoice PDF and the Orb
            invoice portal.
        credit_notes:
          items:
            $ref: '#/components/schemas/CreditNoteSummary'
          type: array
          title: Credit Notes
          description: A list of credit notes associated with the invoice
        payment_received_at:
          oneOf:
            - type: string
              format: date-time
            - type: 'null'
          title: Payment Received At
          description: >-
            When payment for this invoice was received. For an invoice manually
            marked as paid, this is the `payment_received_date` that was
            supplied. For an invoice paid through a payment provider, this is
            the settlement time reported by that provider. It is `null` for an
            invoice that became `paid` without a payment, such as a $0 invoice
            or one fully covered by credit notes. By contrast, `paid_at` is when
            the invoice reached the `paid` status in Orb.
        payment_attempts:
          items:
            $ref: '#/components/schemas/PaymentAttempt'
          type: array
          title: Payment Attempts
          description: A list of payment attempts associated with the invoice
        invoice_date:
          type: string
          format: date-time
          title: Invoice Date
          description: The scheduled date of the invoice
          examples:
            - '2022-05-01T07:00:00+00:00'
      type: object
      required:
        - metadata
        - voided_at
        - paid_at
        - issued_at
        - scheduled_issue_at
        - auto_collection
        - issue_failed_at
        - sync_failed_at
        - payment_failed_at
        - payment_started_at
        - amount_due
        - created_at
        - currency
        - customer
        - billing_entity_id
        - due_date
        - service_period_start
        - service_period_end
        - id
        - invoice_pdf
        - invoice_number
        - subscription
        - total
        - customer_balance_transactions
        - status
        - invoice_source
        - shipping_address
        - billing_address
        - hosted_invoice_url
        - will_auto_issue
        - eligible_to_issue_at
        - customer_tax_id
        - customer_tax_ids
        - memo
        - credit_notes
        - payment_received_at
        - payment_attempts
        - invoice_date
      title: InvoiceSummary
      description: >-
        An invoice without its line items, subtotal, discounts, minimums or
        maximums. Fetch the invoice for those.
    InvoiceEditedWebhookEventProperties:
      properties:
        previous_attributes:
          $ref: '#/components/schemas/InvoiceEditedPreviousAttributes'
      type: object
      required:
        - previous_attributes
      title: InvoiceEditedWebhookEventProperties
    AutoCollection:
      properties:
        next_attempt_at:
          oneOf:
            - type: string
              format: date-time
            - type: 'null'
          title: Next Attempt At
          description: >-
            If the invoice is scheduled for auto-collection, this field will
            reflect when the next attempt will occur. If dunning has been
            exhausted, or auto-collection is not enabled for this invoice, this
            field will be `null`.
        previously_attempted_at:
          oneOf:
            - type: string
              format: date-time
            - type: 'null'
          title: Previously Attempted At
          description: >-
            If Orb has ever attempted payment auto-collection for this invoice,
            this field will reflect when that attempt occurred. In conjunction
            with `next_attempt_at`, this can be used to tell whether the invoice
            is currently in dunning (that is, `previously_attempted_at` is
            non-null, and `next_attempt_at` is non-null), or if dunning has been
            exhausted (`previously_attempted_at` is non-null, but
            `next_attempt_at` is null).
        enabled:
          oneOf:
            - type: boolean
            - type: 'null'
          title: Enabled
          description: True only if auto-collection is enabled for this invoice.
        num_attempts:
          oneOf:
            - type: integer
            - type: 'null'
          title: Num Attempts
          description: Number of auto-collection payment attempts.
      type: object
      required:
        - next_attempt_at
        - previously_attempted_at
        - enabled
        - num_attempts
      title: AutoCollection
    CustomerMinified:
      properties:
        id:
          type: string
          title: Id
        external_customer_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Customer Id
      type: object
      required:
        - id
        - external_customer_id
      title: CustomerMinified
    SubscriptionMinified:
      properties:
        id:
          type: string
          title: Id
          examples:
            - VDGsT23osdLb84KD
      type: object
      required:
        - id
      title: SubscriptionMinified
    CustomerBalanceTransaction:
      properties:
        id:
          type: string
          title: Id
          description: A unique id for this transaction.
          examples:
            - cgZa3SXcsPTVyC4Y
        created_at:
          type: string
          format: date-time
          title: Created At
          description: The creation time of this transaction.
          examples:
            - '2022-05-01T07:01:31+00:00'
        starting_balance:
          type: string
          title: Starting Balance
          description: >-
            The original value of the customer's balance prior to the
            transaction, in the customer's currency.
          examples:
            - '33.00'
        ending_balance:
          type: string
          title: Ending Balance
          description: >-
            The new value of the customer's balance prior to the transaction, in
            the customer's currency.
          examples:
            - '22.00'
        amount:
          type: string
          title: Amount
          description: The value of the amount changed in the transaction.
          examples:
            - '11.00'
        action:
          type: string
          enum:
            - applied_to_invoice
            - manual_adjustment
            - prorated_refund
            - revert_prorated_refund
            - return_from_voiding
            - credit_note_applied
            - credit_note_voided
            - overpayment_refund
            - external_payment
            - small_invoice_carryover
            - prepaid_commit_cancel
          title: Action
        description:
          oneOf:
            - type: string
            - type: 'null'
          title: Description
          description: >-
            An optional description provided for manual customer balance
            adjustments.
          examples:
            - An optional description
        invoice:
          oneOf:
            - $ref: '#/components/schemas/InvoiceTiny'
            - type: 'null'
        type:
          type: string
          enum:
            - increment
            - decrement
          title: Type
        credit_note:
          oneOf:
            - $ref: '#/components/schemas/CreditNoteTiny'
            - type: 'null'
      type: object
      required:
        - id
        - created_at
        - starting_balance
        - ending_balance
        - amount
        - action
        - description
        - invoice
        - type
        - credit_note
      title: CustomerBalanceTransaction
    Address:
      properties:
        line1:
          oneOf:
            - type: string
            - type: 'null'
          title: Line1
        line2:
          oneOf:
            - type: string
            - type: 'null'
          title: Line2
        city:
          oneOf:
            - type: string
            - type: 'null'
          title: City
        state:
          oneOf:
            - type: string
            - type: 'null'
          title: State
        postal_code:
          oneOf:
            - type: string
            - type: 'null'
          title: Postal Code
        country:
          oneOf:
            - type: string
            - type: 'null'
          title: Country
      type: object
      required:
        - line1
        - line2
        - city
        - state
        - postal_code
        - country
      title: Address
    CustomerTaxId:
      properties:
        country:
          type: string
          enum:
            - AD
            - AE
            - AL
            - AM
            - AO
            - AR
            - AT
            - AU
            - AW
            - AZ
            - BA
            - BB
            - BD
            - BE
            - BF
            - BG
            - BH
            - BJ
            - BO
            - BR
            - BS
            - BY
            - CA
            - CD
            - CH
            - CL
            - CM
            - CN
            - CO
            - CR
            - CV
            - CY
            - CZ
            - DE
            - DK
            - DO
            - EC
            - EE
            - EG
            - ES
            - ET
            - EU
            - FI
            - FO
            - FR
            - GB
            - GE
            - GI
            - GN
            - GR
            - HK
            - HR
            - HU
            - ID
            - IE
            - IL
            - IN
            - IS
            - IT
            - JP
            - KE
            - KG
            - KH
            - KR
            - KZ
            - LA
            - LI
            - LK
            - LT
            - LU
            - LV
            - MA
            - MD
            - ME
            - MK
            - MR
            - MT
            - MX
            - MY
            - NG
            - NL
            - 'NO'
            - NP
            - NZ
            - OM
            - PE
            - PH
            - PL
            - PT
            - PY
            - RO
            - RS
            - RU
            - SA
            - SE
            - SG
            - SI
            - SK
            - SN
            - SR
            - SV
            - TH
            - TJ
            - TR
            - TW
            - TZ
            - UA
            - UG
            - US
            - UY
            - UZ
            - VE
            - VN
            - ZA
            - ZM
            - ZW
          title: Country
        type:
          type: string
          enum:
            - ad_nrt
            - ae_trn
            - al_tin
            - am_tin
            - ao_tin
            - ar_cuit
            - eu_vat
            - au_abn
            - au_arn
            - aw_tin
            - az_tin
            - ba_tin
            - bb_tin
            - bd_bin
            - bf_ifu
            - bg_uic
            - bh_vat
            - bj_ifu
            - bo_tin
            - br_cnpj
            - br_cpf
            - bs_tin
            - by_tin
            - ca_bn
            - ca_gst_hst
            - ca_pst_bc
            - ca_pst_mb
            - ca_pst_sk
            - ca_qst
            - cd_nif
            - ch_uid
            - ch_vat
            - cl_tin
            - cm_niu
            - cn_tin
            - co_nit
            - cr_tin
            - cv_nif
            - de_stn
            - do_rcn
            - ec_ruc
            - eg_tin
            - es_cif
            - et_tin
            - eu_oss_vat
            - fo_vat
            - gb_vat
            - ge_vat
            - gi_tin
            - gn_nif
            - hk_br
            - hr_oib
            - hu_tin
            - id_npwp
            - il_vat
            - in_gst
            - is_vat
            - it_cf
            - jp_cn
            - jp_rn
            - jp_trn
            - ke_pin
            - kg_tin
            - kh_tin
            - kr_brn
            - kz_bin
            - la_tin
            - li_uid
            - li_vat
            - lk_vat
            - ma_vat
            - md_vat
            - me_pib
            - mk_vat
            - mr_nif
            - mx_rfc
            - my_frp
            - my_itn
            - my_sst
            - ng_tin
            - no_vat
            - no_voec
            - np_pan
            - nz_gst
            - om_vat
            - pe_ruc
            - ph_tin
            - pl_nip
            - py_ruc
            - ro_tin
            - rs_pib
            - ru_inn
            - ru_kpp
            - sa_vat
            - sg_gst
            - sg_uen
            - si_tin
            - sn_ninea
            - sr_fin
            - sv_nit
            - th_vat
            - tj_tin
            - tr_tin
            - tw_vat
            - tz_vat
            - ua_vat
            - ug_tin
            - us_ein
            - uy_ruc
            - uz_tin
            - uz_vat
            - ve_rif
            - vn_tin
            - za_vat
            - zm_tin
            - zw_tin
          title: Type
        value:
          type: string
          title: Value
      type: object
      required:
        - country
        - type
        - value
      title: CustomerTaxId
      description: >-
        Tax IDs are commonly required to be displayed on customer invoices,
        which are added to the headers of invoices.



        ### Supported Tax ID Countries and Types



        | Country | Type | Description |

        |---------|------|-------------|

        | Albania | `al_tin` | Albania Tax Identification Number |

        | Andorra | `ad_nrt` | Andorran NRT Number |

        | Angola | `ao_tin` | Angola Tax Identification Number |

        | Argentina | `ar_cuit` | Argentinian Tax ID Number |

        | Armenia | `am_tin` | Armenia Tax Identification Number |

        | Aruba | `aw_tin` | Aruba Tax Identification Number |

        | Australia | `au_abn` | Australian Business Number (AU ABN) |

        | Australia | `au_arn` | Australian Taxation Office Reference Number |

        | Austria | `eu_vat` | European VAT Number |

        | Azerbaijan | `az_tin` | Azerbaijan Tax Identification Number |

        | Bahamas | `bs_tin` | Bahamas Tax Identification Number |

        | Bahrain | `bh_vat` | Bahraini VAT Number |

        | Bangladesh | `bd_bin` | Bangladesh Business Identification Number |

        | Barbados | `bb_tin` | Barbados Tax Identification Number |

        | Belarus | `by_tin` | Belarus TIN Number |

        | Belgium | `eu_vat` | European VAT Number |

        | Benin | `bj_ifu` | Benin Tax Identification Number (Identifiant Fiscal
        Unique) |

        | Bolivia | `bo_tin` | Bolivian Tax ID |

        | Bosnia and Herzegovina | `ba_tin` | Bosnia and Herzegovina Tax
        Identification Number |

        | Brazil | `br_cnpj` | Brazilian CNPJ Number |

        | Brazil | `br_cpf` | Brazilian CPF Number |

        | Bulgaria | `bg_uic` | Bulgaria Unified Identification Code |

        | Bulgaria | `eu_vat` | European VAT Number |

        | Burkina Faso | `bf_ifu` | Burkina Faso Tax Identification Number
        (Numéro d'Identifiant Fiscal Unique) |

        | Cambodia | `kh_tin` | Cambodia Tax Identification Number |

        | Cameroon | `cm_niu` | Cameroon Tax Identification Number (Numéro
        d'Identifiant fiscal Unique) |

        | Canada | `ca_bn` | Canadian BN |

        | Canada | `ca_gst_hst` | Canadian GST/HST Number |

        | Canada | `ca_pst_bc` | Canadian PST Number (British Columbia) |

        | Canada | `ca_pst_mb` | Canadian PST Number (Manitoba) |

        | Canada | `ca_pst_sk` | Canadian PST Number (Saskatchewan) |

        | Canada | `ca_qst` | Canadian QST Number (Québec) |

        | Cape Verde | `cv_nif` | Cape Verde Tax Identification Number (Número
        de Identificação Fiscal) |

        | Chile | `cl_tin` | Chilean TIN |

        | China | `cn_tin` | Chinese Tax ID |

        | Colombia | `co_nit` | Colombian NIT Number |

        | Congo-Kinshasa | `cd_nif` | Congo (DR) Tax Identification Number
        (Número de Identificação Fiscal) |

        | Costa Rica | `cr_tin` | Costa Rican Tax ID |

        | Croatia | `eu_vat` | European VAT Number |

        | Croatia | `hr_oib` | Croatian Personal Identification Number (OIB) |

        | Cyprus | `eu_vat` | European VAT Number |

        | Czech Republic | `eu_vat` | European VAT Number |

        | Denmark | `eu_vat` | European VAT Number |

        | Dominican Republic | `do_rcn` | Dominican RCN Number |

        | Ecuador | `ec_ruc` | Ecuadorian RUC Number |

        | Egypt | `eg_tin` | Egyptian Tax Identification Number |

        | El Salvador | `sv_nit` | El Salvadorian NIT Number |

        | Estonia | `eu_vat` | European VAT Number |

        | Ethiopia | `et_tin` | Ethiopia Tax Identification Number |

        | European Union | `eu_oss_vat` | European One Stop Shop VAT Number for
        non-Union scheme |

        | Faroe Islands | `fo_vat` | Faroe Islands VAT Number |

        | Finland | `eu_vat` | European VAT Number |

        | France | `eu_vat` | European VAT Number |

        | Georgia | `ge_vat` | Georgian VAT |

        | Germany | `de_stn` | German Tax Number (Steuernummer) |

        | Germany | `eu_vat` | European VAT Number |

        | Gibraltar | `gi_tin` | Gibraltar Tax Identification Number |

        | Greece | `eu_vat` | European VAT Number |

        | Guinea | `gn_nif` | Guinea Tax Identification Number (Número de
        Identificação Fiscal) |

        | Hong Kong | `hk_br` | Hong Kong BR Number |

        | Hungary | `eu_vat` | European VAT Number |

        | Hungary | `hu_tin` | Hungary Tax Number (adószám) |

        | Iceland | `is_vat` | Icelandic VAT |

        | India | `in_gst` | Indian GST Number |

        | Indonesia | `id_npwp` | Indonesian NPWP Number |

        | Ireland | `eu_vat` | European VAT Number |

        | Israel | `il_vat` | Israel VAT |

        | Italy | `eu_vat` | European VAT Number |

        | Italy | `it_cf` | Italian Codice Fiscale Number |

        | Japan | `jp_cn` | Japanese Corporate Number (*Hōjin Bangō*) |

        | Japan | `jp_rn` | Japanese Registered Foreign Businesses' Registration
        Number (*Tōroku Kokugai Jigyōsha no Tōroku Bangō*) |

        | Japan | `jp_trn` | Japanese Tax Registration Number (*Tōroku Bangō*) |

        | Kazakhstan | `kz_bin` | Kazakhstani Business Identification Number |

        | Kenya | `ke_pin` | Kenya Revenue Authority Personal Identification
        Number |

        | Kyrgyzstan | `kg_tin` | Kyrgyzstan Tax Identification Number |

        | Laos | `la_tin` | Laos Tax Identification Number |

        | Latvia | `eu_vat` | European VAT Number |

        | Liechtenstein | `li_uid` | Liechtensteinian UID Number |

        | Liechtenstein | `li_vat` | Liechtenstein VAT Number |

        | Lithuania | `eu_vat` | European VAT Number |

        | Luxembourg | `eu_vat` | European VAT Number |

        | Malaysia | `my_frp` | Malaysian FRP Number |

        | Malaysia | `my_itn` | Malaysian ITN |

        | Malaysia | `my_sst` | Malaysian SST Number |

        | Malta | `eu_vat` | European VAT Number |

        | Mauritania | `mr_nif` | Mauritania Tax Identification Number (Número
        de Identificação Fiscal) |

        | Mexico | `mx_rfc` | Mexican RFC Number |

        | Moldova | `md_vat` | Moldova VAT Number |

        | Montenegro | `me_pib` | Montenegro PIB Number |

        | Morocco | `ma_vat` | Morocco VAT Number |

        | Nepal | `np_pan` | Nepal PAN Number |

        | Netherlands | `eu_vat` | European VAT Number |

        | New Zealand | `nz_gst` | New Zealand GST Number |

        | Nigeria | `ng_tin` | Nigerian Tax Identification Number |

        | North Macedonia | `mk_vat` | North Macedonia VAT Number |

        | Northern Ireland | `eu_vat` | Northern Ireland VAT Number |

        | Norway | `no_vat` | Norwegian VAT Number |

        | Norway | `no_voec` | Norwegian VAT on e-commerce Number |

        | Oman | `om_vat` | Omani VAT Number |

        | Paraguay | `py_ruc` | Paraguayan RUC Number |

        | Peru | `pe_ruc` | Peruvian RUC Number |

        | Philippines | `ph_tin` | Philippines Tax Identification Number |

        | Poland | `eu_vat` | European VAT Number |

        | Poland | `pl_nip` | Polish Tax ID Number |

        | Portugal | `eu_vat` | European VAT Number |

        | Romania | `eu_vat` | European VAT Number |

        | Romania | `ro_tin` | Romanian Tax ID Number |

        | Russia | `ru_inn` | Russian INN |

        | Russia | `ru_kpp` | Russian KPP |

        | Saudi Arabia | `sa_vat` | Saudi Arabia VAT |

        | Senegal | `sn_ninea` | Senegal NINEA Number |

        | Serbia | `rs_pib` | Serbian PIB Number |

        | Singapore | `sg_gst` | Singaporean GST |

        | Singapore | `sg_uen` | Singaporean UEN |

        | Slovakia | `eu_vat` | European VAT Number |

        | Slovenia | `eu_vat` | European VAT Number |

        | Slovenia | `si_tin` | Slovenia Tax Number (davčna številka) |

        | South Africa | `za_vat` | South African VAT Number |

        | South Korea | `kr_brn` | Korean BRN |

        | Spain | `es_cif` | Spanish NIF Number (previously Spanish CIF Number)
        |

        | Spain | `eu_vat` | European VAT Number |

        | Sri Lanka | `lk_vat` | Sri Lanka VAT Number |

        | Suriname | `sr_fin` | Suriname FIN Number |

        | Sweden | `eu_vat` | European VAT Number |

        | Switzerland | `ch_uid` | Switzerland UID Number |

        | Switzerland | `ch_vat` | Switzerland VAT Number |

        | Taiwan | `tw_vat` | Taiwanese VAT |

        | Tajikistan | `tj_tin` | Tajikistan Tax Identification Number |

        | Tanzania | `tz_vat` | Tanzania VAT Number |

        | Thailand | `th_vat` | Thai VAT |

        | Turkey | `tr_tin` | Turkish Tax Identification Number |

        | Uganda | `ug_tin` | Uganda Tax Identification Number |

        | Ukraine | `ua_vat` | Ukrainian VAT |

        | United Arab Emirates | `ae_trn` | United Arab Emirates TRN |

        | United Kingdom | `gb_vat` | United Kingdom VAT Number |

        | United States | `us_ein` | United States EIN |

        | Uruguay | `uy_ruc` | Uruguayan RUC Number |

        | Uzbekistan | `uz_tin` | Uzbekistan TIN Number |

        | Uzbekistan | `uz_vat` | Uzbekistan VAT Number |

        | Venezuela | `ve_rif` | Venezuelan RIF Number |

        | Vietnam | `vn_tin` | Vietnamese Tax ID Number |

        | Zambia | `zm_tin` | Zambia Tax Identification Number |

        | Zimbabwe | `zw_tin` | Zimbabwe Tax Identification Number |
    CreditNoteSummary:
      properties:
        id:
          type: string
          title: Id
        credit_note_number:
          type: string
          title: Credit Note Number
        reason:
          type: string
          title: Reason
        total:
          type: string
          title: Total
        voided_at:
          oneOf:
            - type: string
              format: date-time
            - type: 'null'
          title: Voided At
          description: >-
            If the credit note has a status of `void`, this gives a timestamp
            when the credit note was voided.
          examples:
            - '2022-05-01T07:01:31+00:00'
        type:
          type: string
          title: Type
        memo:
          oneOf:
            - type: string
            - type: 'null'
          title: Memo
          description: An optional memo supplied on the credit note.
      type: object
      required:
        - id
        - credit_note_number
        - reason
        - total
        - voided_at
        - type
        - memo
      title: CreditNoteSummary
    PaymentAttempt:
      properties:
        id:
          type: string
          title: Id
          description: The ID of the payment attempt.
        payment_provider:
          oneOf:
            - type: string
              enum:
                - stripe
                - adyen
            - type: 'null'
          title: Payment Provider
          description: The payment provider that attempted to collect the payment.
        payment_provider_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Payment Provider Id
          description: The ID of the payment attempt in the payment provider.
        amount:
          type: string
          title: Amount
          description: The amount of the payment attempt.
        succeeded:
          type: boolean
          title: Succeeded
          description: Whether the payment attempt succeeded.
        created_at:
          type: string
          format: date-time
          title: Created At
          description: The time at which the payment attempt was created.
        receipt_pdf:
          oneOf:
            - type: string
            - type: 'null'
          title: Receipt Pdf
          description: >-
            URL to the downloadable PDF version of the receipt. This field will
            be `null` for payment attempts that did not succeed.
          examples:
            - >-
              https://assets.withorb.com/receipt/rUHdhmg45vY45DX/qEAeuYePaphGMdFb
      type: object
      required:
        - id
        - payment_provider
        - payment_provider_id
        - amount
        - succeeded
        - created_at
        - receipt_pdf
      title: PaymentAttempt
    InvoiceEditedPreviousAttributes:
      properties:
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
        discounts:
          oneOf:
            - items:
                $ref: '#/components/schemas/InvoiceLevelDiscount'
              type: array
            - type: 'null'
          title: Discounts
        line_items:
          oneOf:
            - items:
                $ref: '#/components/schemas/InvoiceLineItem'
              type: array
            - type: 'null'
          title: Line Items
        subtotal:
          oneOf:
            - type: string
            - type: 'null'
          title: Subtotal
        total:
          oneOf:
            - type: string
            - type: 'null'
          title: Total
        amount_due:
          oneOf:
            - type: string
            - type: 'null'
          title: Amount Due
        metadata:
          oneOf:
            - additionalProperties:
                type: string
              type: object
            - type: 'null'
          title: Metadata
        net_terms:
          oneOf:
            - type: integer
            - type: 'null'
          title: Net Terms
        due_date:
          oneOf:
            - type: string
            - type: 'null'
          title: Due Date
      type: object
      title: InvoiceEditedPreviousAttributes
      description: >-
        `due_date` is an ISO-8601 string rather than a datetime: the untyped
        message called

        `.isoformat()` on it, so it keeps microseconds where the webhook JSON
        provider would have

        truncated them.
    InvoiceTiny:
      properties:
        id:
          type: string
          title: Id
          description: The Invoice id
          examples:
            - gXcsPTVyC4YZa3Sc
      type: object
      required:
        - id
      title: InvoiceTiny
    CreditNoteTiny:
      properties:
        id:
          type: string
          title: Id
          description: The id of the Credit note
      type: object
      required:
        - id
      title: CreditNoteTiny
    Minimum:
      properties:
        minimum_amount:
          type: string
          title: Minimum Amount
          description: Minimum amount applied
        filters:
          items:
            $ref: '#/components/schemas/PriceFilter'
          type: array
          title: Filters
          description: The filters that determine which prices to apply this minimum to.
        applies_to_price_ids:
          items:
            type: string
          type: array
          title: Applies To Price Ids
          description: >-
            List of price_ids that this minimum amount applies to. For plan/plan
            phase minimums, this can be a subset of prices.
          deprecated: true
      type: object
      required:
        - minimum_amount
        - filters
        - applies_to_price_ids
      title: Minimum
    Maximum:
      properties:
        maximum_amount:
          type: string
          title: Maximum Amount
          description: Maximum amount applied
        filters:
          items:
            $ref: '#/components/schemas/PriceFilter'
          type: array
          title: Filters
          description: The filters that determine which prices to apply this maximum to.
        applies_to_price_ids:
          items:
            type: string
          type: array
          title: Applies To Price Ids
          description: >-
            List of price_ids that this maximum amount applies to. For plan/plan
            phase maximums, this can be a subset of prices.
          deprecated: true
      type: object
      required:
        - maximum_amount
        - filters
        - applies_to_price_ids
      title: Maximum
    InvoiceLevelDiscount:
      oneOf:
        - $ref: '#/components/schemas/PercentageDiscount'
        - $ref: '#/components/schemas/AmountDiscount'
        - $ref: '#/components/schemas/TrialDiscount'
        - $ref: '#/components/schemas/TieredPercentageDiscount'
      discriminator:
        propertyName: discount_type
        mapping:
          amount: '#/components/schemas/AmountDiscount'
          percentage: '#/components/schemas/PercentageDiscount'
          tiered_percentage: '#/components/schemas/TieredPercentageDiscount'
          trial: '#/components/schemas/TrialDiscount'
    InvoiceLineItem:
      properties:
        amount:
          type: string
          title: Amount
          description: >-
            The final amount for a line item after all adjustments and pre paid
            credits have been applied.
          examples:
            - '7.00'
        end_date:
          type: string
          format: date-time
          title: End Date
          description: >-
            The end date of the range of time applied for this line item's
            price.
          examples:
            - '2022-02-01T08:00:00+00:00'
        grouping:
          oneOf:
            - type: string
            - type: 'null'
          title: Grouping
          description: >-
            [DEPRECATED] For configured prices that are split by a grouping key,
            this will be populated with the key and a value. The `amount` and
            `subtotal` will be the values for this particular grouping.
        adjustments:
          items:
            $ref: '#/components/schemas/MonetaryAdjustment'
          type: array
          title: Adjustments
          description: >-
            All adjustments applied to the line item in the order they were
            applied based on invoice calculations (ie. usage discounts -> amount
            discounts -> percentage discounts -> minimums -> maximums).
        name:
          type: string
          title: Name
          description: The name of the price associated with this line item.
          examples:
            - Fixed Fee
        quantity:
          type: number
          title: Quantity
          description: >-
            Either the fixed fee quantity or the usage during the service
            period.
          examples:
            - 1
        start_date:
          type: string
          format: date-time
          title: Start Date
          description: >-
            The start date of the range of time applied for this line item's
            price.
          examples:
            - '2022-02-01T08:00:00+00:00'
        subtotal:
          type: string
          title: Subtotal
          description: >-
            The line amount before any adjustments, rounded to the invoicing
            currency's precision.
          examples:
            - '9.00'
        adjusted_subtotal:
          type: string
          title: Adjusted Subtotal
          description: >-
            The line amount after any adjustments and before overage conversion,
            credits and partial invoicing. Unlike `subtotal` and `amount`, this
            is not rounded to the currency's precision, so it matches the
            `adjusted_subtotal` in data exports. To find the effect of
            adjustments, use `adjustments` rather than the difference between
            `subtotal` and `adjusted_subtotal`. Each adjustment amount is
            rounded to the currency's precision, so a sub-cent adjustment can
            show as zero.
          examples:
            - '5.00'
        credits_applied:
          type: string
          title: Credits Applied
          description: The number of prepaid credits applied.
          examples:
            - '6.00'
        partially_invoiced_amount:
          type: string
          title: Partially Invoiced Amount
          description: Any amount applied from a partial invoice
          examples:
            - '4.00'
        sub_line_items:
          items:
            $ref: '#/components/schemas/InvoiceSubLineItem'
          type: array
          title: Sub Line Items
          description: >-
            For complex pricing structures, the line item can be broken down
            further in `sub_line_items`.
        tax_amounts:
          items:
            $ref: '#/components/schemas/TaxAmount'
          type: array
          title: Tax Amounts
          description: >-
            An array of tax rates and their incurred tax amounts. Empty if no
            tax integration is configured.
        id:
          type: string
          title: Id
          description: A unique ID for this line item.
        price:
          $ref: '#/components/schemas/Price'
        usage_customer_ids:
          oneOf:
            - items:
                type: string
              type: array
            - type: 'null'
          title: Usage Customer Ids
          description: >-
            A list of customer ids that were used to calculate the usage for
            this line item.
        filter:
          oneOf:
            - type: string
            - type: 'null'
          title: Filter
          description: >-
            An additional filter that was used to calculate the usage for this
            line item.
      type: object
      required:
        - amount
        - end_date
        - grouping
        - adjustments
        - name
        - quantity
        - start_date
        - subtotal
        - adjusted_subtotal
        - credits_applied
        - partially_invoiced_amount
        - sub_line_items
        - tax_amounts
        - id
        - price
        - usage_customer_ids
        - filter
      title: InvoiceLineItem
    PriceFilter:
      properties:
        field:
          type: string
          enum:
            - price_id
            - item_id
            - price_type
            - currency
            - pricing_unit_id
          title: Field
          description: The property of the price to filter on.
        operator:
          type: string
          enum:
            - includes
            - excludes
          title: Operator
          description: Should prices that match the filter be included or excluded.
        values:
          items:
            type: string
          type: array
          uniqueItems: true
          title: Values
          description: The IDs or values that match this filter.
      type: object
      required:
        - field
        - operator
        - values
      title: PriceFilter
    PercentageDiscount:
      properties:
        discount_type:
          type: string
          enum:
            - percentage
          title: Discount Type
        applies_to_price_ids:
          oneOf:
            - items:
                type: string
              type: array
            - type: 'null'
          title: Applies To Price Ids
          description: >-
            List of price_ids that this discount applies to. For plan/plan phase
            discounts, this can be a subset of prices.
          examples:
            - - h74gfhdjvn7ujokd
              - 7hfgtgjnbvc3ujkl
        filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Filters
          description: The filters that determine which prices to apply this discount to.
        reason:
          oneOf:
            - type: string
            - type: 'null'
          title: Reason
        percentage_discount:
          type: number
          maximum: 1
          minimum: 0
          title: Percentage Discount
          description: >-
            Only available if discount_type is `percentage`. This is a number
            between 0 and 1.
          examples:
            - 0.15
      type: object
      required:
        - discount_type
        - percentage_discount
      title: PercentageDiscount
    AmountDiscount:
      properties:
        discount_type:
          type: string
          enum:
            - amount
          title: Discount Type
        applies_to_price_ids:
          oneOf:
            - items:
                type: string
              type: array
            - type: 'null'
          title: Applies To Price Ids
          description: >-
            List of price_ids that this discount applies to. For plan/plan phase
            discounts, this can be a subset of prices.
          examples:
            - - h74gfhdjvn7ujokd
              - 7hfgtgjnbvc3ujkl
        filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Filters
          description: The filters that determine which prices to apply this discount to.
        reason:
          oneOf:
            - type: string
            - type: 'null'
          title: Reason
        amount_discount:
          type: string
          title: Amount Discount
          description: Only available if discount_type is `amount`.
      type: object
      required:
        - discount_type
        - amount_discount
      title: AmountDiscount
    TrialDiscount:
      properties:
        discount_type:
          type: string
          enum:
            - trial
          title: Discount Type
        applies_to_price_ids:
          oneOf:
            - items:
                type: string
              type: array
            - type: 'null'
          title: Applies To Price Ids
          description: >-
            List of price_ids that this discount applies to. For plan/plan phase
            discounts, this can be a subset of prices.
          examples:
            - - h74gfhdjvn7ujokd
              - 7hfgtgjnbvc3ujkl
        filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Filters
          description: The filters that determine which prices to apply this discount to.
        reason:
          oneOf:
            - type: string
            - type: 'null'
          title: Reason
        trial_amount_discount:
          oneOf:
            - type: string
            - type: 'null'
          title: Trial Amount Discount
          description: Only available if discount_type is `trial`
        trial_percentage_discount:
          oneOf:
            - type: number
            - type: 'null'
          title: Trial Percentage Discount
          description: Only available if discount_type is `trial`
      type: object
      required:
        - discount_type
      title: TrialDiscount
    TieredPercentageDiscount:
      properties:
        discount_type:
          type: string
          enum:
            - tiered_percentage
          title: Discount Type
        applies_to_price_ids:
          oneOf:
            - items:
                type: string
              type: array
            - type: 'null'
          title: Applies To Price Ids
          description: >-
            List of price_ids that this discount applies to. For plan/plan phase
            discounts, this can be a subset of prices.
          examples:
            - - h74gfhdjvn7ujokd
              - 7hfgtgjnbvc3ujkl
        filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Filters
          description: The filters that determine which prices to apply this discount to.
        reason:
          oneOf:
            - type: string
            - type: 'null'
          title: Reason
        tiers:
          items:
            $ref: '#/components/schemas/PercentageTier'
          type: array
          title: Tiers
          description: >-
            Only available if discount_type is `tiered_percentage`. The ordered,
            contiguous bands of cumulative eligible spend, each discounted at
            its own percentage (progressive fill-a-tier).
      type: object
      required:
        - discount_type
        - tiers
      title: TieredPercentageDiscount
    MonetaryAdjustment:
      oneOf:
        - $ref: '#/components/schemas/MonetaryUsageDiscountAdjustment'
        - $ref: '#/components/schemas/MonetaryAmountDiscountAdjustment'
        - $ref: '#/components/schemas/MonetaryPercentageDiscountAdjustment'
        - $ref: '#/components/schemas/MonetaryTieredPercentageDiscountAdjustment'
        - $ref: '#/components/schemas/MonetaryMinimumAdjustment'
        - $ref: '#/components/schemas/MonetaryMaximumAdjustment'
      discriminator:
        propertyName: adjustment_type
        mapping:
          amount_discount: '#/components/schemas/MonetaryAmountDiscountAdjustment'
          maximum: '#/components/schemas/MonetaryMaximumAdjustment'
          minimum: '#/components/schemas/MonetaryMinimumAdjustment'
          percentage_discount: '#/components/schemas/MonetaryPercentageDiscountAdjustment'
          tiered_percentage_discount: '#/components/schemas/MonetaryTieredPercentageDiscountAdjustment'
          usage_discount: '#/components/schemas/MonetaryUsageDiscountAdjustment'
    InvoiceSubLineItem:
      oneOf:
        - $ref: '#/components/schemas/MatrixSubLineItem'
        - $ref: '#/components/schemas/TierSubLineItem'
        - $ref: '#/components/schemas/OtherSubLineItem'
      discriminator:
        propertyName: type
        mapping:
          '''null''': '#/components/schemas/OtherSubLineItem'
          matrix: '#/components/schemas/MatrixSubLineItem'
          tier: '#/components/schemas/TierSubLineItem'
    TaxAmount:
      properties:
        tax_rate_description:
          type: string
          title: Tax Rate Description
          description: The human-readable description of the applied tax rate.
        tax_rate_percentage:
          oneOf:
            - type: string
            - type: 'null'
          title: Tax Rate Percentage
          description: The tax rate percentage, out of 100.
        amount:
          type: string
          title: Amount
          description: The amount of additional tax incurred by this tax rate.
        tax_reason:
          oneOf:
            - $ref: '#/components/schemas/TaxabilityReason'
            - type: 'null'
          description: >-
            Why this tax was or was not charged, such as reverse_charge or
            customer_exempt. Null on tax calculated before reasons were
            recorded.
      type: object
      required:
        - tax_rate_description
        - tax_rate_percentage
        - amount
      title: TaxAmount
    Price:
      oneOf:
        - $ref: '#/components/schemas/UnitPrice'
        - $ref: '#/components/schemas/TieredPrice'
        - $ref: '#/components/schemas/BulkPrice'
        - $ref: '#/components/schemas/BulkWithFiltersPrice'
        - $ref: '#/components/schemas/PackagePrice'
        - $ref: '#/components/schemas/MatrixPrice'
        - $ref: '#/components/schemas/ThresholdTotalAmountPrice'
        - $ref: '#/components/schemas/TieredPackagePrice'
        - $ref: '#/components/schemas/TieredWithMinimumPrice'
        - $ref: '#/components/schemas/GroupedTieredPrice'
        - $ref: '#/components/schemas/GroupedTieredMatrixPrice'
        - $ref: '#/components/schemas/TieredPackageWithMinimumPrice'
        - $ref: '#/components/schemas/PackageWithAllocationPrice'
        - $ref: '#/components/schemas/UnitWithPercentPrice'
        - $ref: '#/components/schemas/MatrixWithAllocationPrice'
        - $ref: '#/components/schemas/TieredMatrixWithAllocationPrice'
        - $ref: '#/components/schemas/MatrixWithThresholdDiscountsPrice'
        - $ref: '#/components/schemas/TieredWithProrationPrice'
        - $ref: '#/components/schemas/UnitWithProrationPrice'
        - $ref: '#/components/schemas/GroupedAllocationPrice'
        - $ref: '#/components/schemas/BulkWithProrationPrice'
        - $ref: '#/components/schemas/GroupedWithProratedMinimumPrice'
        - $ref: '#/components/schemas/GroupedWithMeteredMinimumPrice'
        - $ref: '#/components/schemas/GroupedWithMinMaxThresholdsPrice'
        - $ref: '#/components/schemas/MatrixWithDisplayNamePrice'
        - $ref: '#/components/schemas/GroupedTieredPackagePrice'
        - $ref: '#/components/schemas/MaxGroupTieredPackagePrice'
        - $ref: '#/components/schemas/ScalableMatrixWithUnitPricingPrice'
        - $ref: '#/components/schemas/ScalableMatrixWithTieredPricingPrice'
        - $ref: '#/components/schemas/CumulativeGroupedBulkPrice'
        - $ref: '#/components/schemas/CumulativeGroupedAllocationPrice'
        - $ref: '#/components/schemas/DailyCreditAllowancePrice'
        - $ref: '#/components/schemas/MeteredAllowancePrice'
        - $ref: '#/components/schemas/MinimumCompositePrice'
        - $ref: '#/components/schemas/PercentCompositePrice'
        - $ref: '#/components/schemas/EventOutputPrice'
        - $ref: '#/components/schemas/UnitWithMultiplierPrice'
      description: >-
        The Price resource represents a price that can be billed on a
        subscription, resulting in a charge on an invoice in

        the form of an invoice line item. Prices take a quantity and determine
        an amount to bill.


        Orb supports a few different pricing models out of the box. Each of
        these models is serialized differently in a

        given Price object. The model_type field determines the key for the
        configuration object that is present.


        For more on the types of prices, see [the core concepts
        documentation](/core-concepts#plan-and-price)
      discriminator:
        propertyName: model_type
        mapping:
          bulk: '#/components/schemas/BulkPrice'
          bulk_with_filters: '#/components/schemas/BulkWithFiltersPrice'
          bulk_with_proration: '#/components/schemas/BulkWithProrationPrice'
          cumulative_grouped_allocation: '#/components/schemas/CumulativeGroupedAllocationPrice'
          cumulative_grouped_bulk: '#/components/schemas/CumulativeGroupedBulkPrice'
          daily_credit_allowance: '#/components/schemas/DailyCreditAllowancePrice'
          event_output: '#/components/schemas/EventOutputPrice'
          grouped_allocation: '#/components/schemas/GroupedAllocationPrice'
          grouped_tiered: '#/components/schemas/GroupedTieredPrice'
          grouped_tiered_matrix: '#/components/schemas/GroupedTieredMatrixPrice'
          grouped_tiered_package: '#/components/schemas/GroupedTieredPackagePrice'
          grouped_with_metered_minimum: '#/components/schemas/GroupedWithMeteredMinimumPrice'
          grouped_with_min_max_thresholds: '#/components/schemas/GroupedWithMinMaxThresholdsPrice'
          grouped_with_prorated_minimum: '#/components/schemas/GroupedWithProratedMinimumPrice'
          matrix: '#/components/schemas/MatrixPrice'
          matrix_with_allocation: '#/components/schemas/MatrixWithAllocationPrice'
          matrix_with_display_name: '#/components/schemas/MatrixWithDisplayNamePrice'
          matrix_with_threshold_discounts: '#/components/schemas/MatrixWithThresholdDiscountsPrice'
          max_group_tiered_package: '#/components/schemas/MaxGroupTieredPackagePrice'
          metered_allowance: '#/components/schemas/MeteredAllowancePrice'
          minimum_composite: '#/components/schemas/MinimumCompositePrice'
          package: '#/components/schemas/PackagePrice'
          package_with_allocation: '#/components/schemas/PackageWithAllocationPrice'
          percent: '#/components/schemas/PercentCompositePrice'
          scalable_matrix_with_tiered_pricing: '#/components/schemas/ScalableMatrixWithTieredPricingPrice'
          scalable_matrix_with_unit_pricing: '#/components/schemas/ScalableMatrixWithUnitPricingPrice'
          threshold_total_amount: '#/components/schemas/ThresholdTotalAmountPrice'
          tiered: '#/components/schemas/TieredPrice'
          tiered_matrix_with_allocation: '#/components/schemas/TieredMatrixWithAllocationPrice'
          tiered_package: '#/components/schemas/TieredPackagePrice'
          tiered_package_with_minimum: '#/components/schemas/TieredPackageWithMinimumPrice'
          tiered_with_minimum: '#/components/schemas/TieredWithMinimumPrice'
          tiered_with_proration: '#/components/schemas/TieredWithProrationPrice'
          unit: '#/components/schemas/UnitPrice'
          unit_with_multiplier: '#/components/schemas/UnitWithMultiplierPrice'
          unit_with_percent: '#/components/schemas/UnitWithPercentPrice'
          unit_with_proration: '#/components/schemas/UnitWithProrationPrice'
    PercentageTier:
      properties:
        lower_bound:
          type: number
          minimum: 0
          title: Lower Bound
          description: Exclusive lower bound of cumulative spend for this tier.
        upper_bound:
          oneOf:
            - type: number
            - type: 'null'
          title: Upper Bound
          description: >-
            Inclusive upper bound of cumulative spend for this tier; null for
            the final open-ended tier.
        percentage:
          type: number
          maximum: 1
          minimum: 0
          title: Percentage
          description: >-
            The percentage (between 0 and 1) discounted from spend that falls
            within this tier.
      type: object
      required:
        - lower_bound
        - percentage
      title: PercentageTier
      description: >-
        One band of a tiered percentage discount. Bounds are denominated in the
        discount's currency.

        `lower_bound` is the exclusive start of the band and `upper_bound` is
        the inclusive end;

        `upper_bound` is null only for the open-ended final tier.
    MonetaryUsageDiscountAdjustment:
      properties:
        id:
          type: string
          title: Id
        is_invoice_level:
          type: boolean
          title: Is Invoice Level
          description: >-
            True for adjustments that apply to an entire invoice, false for
            adjustments that apply to only one price.
        filters:
          items:
            $ref: '#/components/schemas/PriceFilter'
          type: array
          title: Filters
          description: The filters that determine which prices to apply this adjustment to.
        applies_to_price_ids:
          items:
            type: string
          type: array
          title: Applies To Price Ids
          description: The price IDs that this adjustment applies to.
          deprecated: true
        reason:
          oneOf:
            - type: string
            - type: 'null'
          title: Reason
          description: The reason for the adjustment.
        replaces_adjustment_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Adjustment Id
          description: >-
            The adjustment id this adjustment replaces. This adjustment will
            take the place of the replaced adjustment in plan version
            migrations.
        adjustment_type:
          type: string
          enum:
            - usage_discount
          title: Adjustment Type
        usage_discount:
          type: number
          title: Usage Discount
          description: >-
            The number of usage units by which to discount the price this
            adjustment applies to in a given billing period.
        amount:
          type: string
          title: Amount
          description: The value applied by an adjustment.
      type: object
      required:
        - id
        - is_invoice_level
        - filters
        - applies_to_price_ids
        - reason
        - replaces_adjustment_id
        - adjustment_type
        - usage_discount
        - amount
      title: MonetaryUsageDiscountAdjustment
    MonetaryAmountDiscountAdjustment:
      properties:
        id:
          type: string
          title: Id
        is_invoice_level:
          type: boolean
          title: Is Invoice Level
          description: >-
            True for adjustments that apply to an entire invoice, false for
            adjustments that apply to only one price.
        filters:
          items:
            $ref: '#/components/schemas/PriceFilter'
          type: array
          title: Filters
          description: The filters that determine which prices to apply this adjustment to.
        applies_to_price_ids:
          items:
            type: string
          type: array
          title: Applies To Price Ids
          description: The price IDs that this adjustment applies to.
          deprecated: true
        reason:
          oneOf:
            - type: string
            - type: 'null'
          title: Reason
          description: The reason for the adjustment.
        replaces_adjustment_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Adjustment Id
          description: >-
            The adjustment id this adjustment replaces. This adjustment will
            take the place of the replaced adjustment in plan version
            migrations.
        adjustment_type:
          type: string
          enum:
            - amount_discount
          title: Adjustment Type
        amount_discount:
          type: string
          title: Amount Discount
          description: >-
            The amount by which to discount the prices this adjustment applies
            to in a given billing period.
        amount:
          type: string
          title: Amount
          description: The value applied by an adjustment.
      type: object
      required:
        - id
        - is_invoice_level
        - filters
        - applies_to_price_ids
        - reason
        - replaces_adjustment_id
        - adjustment_type
        - amount_discount
        - amount
      title: MonetaryAmountDiscountAdjustment
    MonetaryPercentageDiscountAdjustment:
      properties:
        id:
          type: string
          title: Id
        is_invoice_level:
          type: boolean
          title: Is Invoice Level
          description: >-
            True for adjustments that apply to an entire invoice, false for
            adjustments that apply to only one price.
        filters:
          items:
            $ref: '#/components/schemas/PriceFilter'
          type: array
          title: Filters
          description: The filters that determine which prices to apply this adjustment to.
        applies_to_price_ids:
          items:
            type: string
          type: array
          title: Applies To Price Ids
          description: The price IDs that this adjustment applies to.
          deprecated: true
        reason:
          oneOf:
            - type: string
            - type: 'null'
          title: Reason
          description: The reason for the adjustment.
        replaces_adjustment_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Adjustment Id
          description: >-
            The adjustment id this adjustment replaces. This adjustment will
            take the place of the replaced adjustment in plan version
            migrations.
        adjustment_type:
          type: string
          enum:
            - percentage_discount
          title: Adjustment Type
        percentage_discount:
          type: number
          maximum: 1
          minimum: 0
          title: Percentage Discount
          description: >-
            The percentage (as a value between 0 and 1) by which to discount the
            price intervals this adjustment applies to in a given billing
            period.
        amount:
          type: string
          title: Amount
          description: The value applied by an adjustment.
      type: object
      required:
        - id
        - is_invoice_level
        - filters
        - applies_to_price_ids
        - reason
        - replaces_adjustment_id
        - adjustment_type
        - percentage_discount
        - amount
      title: MonetaryPercentageDiscountAdjustment
    MonetaryTieredPercentageDiscountAdjustment:
      properties:
        id:
          type: string
          title: Id
        is_invoice_level:
          type: boolean
          title: Is Invoice Level
          description: >-
            True for adjustments that apply to an entire invoice, false for
            adjustments that apply to only one price.
        filters:
          items:
            $ref: '#/components/schemas/PriceFilter'
          type: array
          title: Filters
          description: The filters that determine which prices to apply this adjustment to.
        applies_to_price_ids:
          items:
            type: string
          type: array
          title: Applies To Price Ids
          description: The price IDs that this adjustment applies to.
          deprecated: true
        reason:
          oneOf:
            - type: string
            - type: 'null'
          title: Reason
          description: The reason for the adjustment.
        replaces_adjustment_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Adjustment Id
          description: >-
            The adjustment id this adjustment replaces. This adjustment will
            take the place of the replaced adjustment in plan version
            migrations.
        adjustment_type:
          type: string
          enum:
            - tiered_percentage_discount
          title: Adjustment Type
        tiers:
          items:
            $ref: '#/components/schemas/PercentageTier'
          type: array
          title: Tiers
          description: >-
            The ordered, contiguous bands of cumulative eligible spend, each
            discounted at its own percentage (progressive fill-a-tier), applied
            to the prices this adjustment covers in a given billing period.
        amount:
          type: string
          title: Amount
          description: The value applied by an adjustment.
      type: object
      required:
        - id
        - is_invoice_level
        - filters
        - applies_to_price_ids
        - reason
        - replaces_adjustment_id
        - adjustment_type
        - tiers
        - amount
      title: MonetaryTieredPercentageDiscountAdjustment
    MonetaryMinimumAdjustment:
      properties:
        id:
          type: string
          title: Id
        is_invoice_level:
          type: boolean
          title: Is Invoice Level
          description: >-
            True for adjustments that apply to an entire invoice, false for
            adjustments that apply to only one price.
        filters:
          items:
            $ref: '#/components/schemas/PriceFilter'
          type: array
          title: Filters
          description: The filters that determine which prices to apply this adjustment to.
        applies_to_price_ids:
          items:
            type: string
          type: array
          title: Applies To Price Ids
          description: The price IDs that this adjustment applies to.
          deprecated: true
        reason:
          oneOf:
            - type: string
            - type: 'null'
          title: Reason
          description: The reason for the adjustment.
        replaces_adjustment_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Adjustment Id
          description: >-
            The adjustment id this adjustment replaces. This adjustment will
            take the place of the replaced adjustment in plan version
            migrations.
        adjustment_type:
          type: string
          enum:
            - minimum
          title: Adjustment Type
        minimum_amount:
          type: string
          title: Minimum Amount
          description: >-
            The minimum amount to charge in a given billing period for the
            prices this adjustment applies to.
        item_id:
          type: string
          title: Item Id
          description: The item ID that revenue from this minimum will be attributed to.
        prorated:
          type: boolean
          title: Prorated
          description: >-
            If true, the minimum amount is prorated for partial billing periods.
            If false, the full minimum amount is enforced in every billing
            period it applies to.
          default: true
        amount:
          type: string
          title: Amount
          description: The value applied by an adjustment.
      type: object
      required:
        - id
        - is_invoice_level
        - filters
        - applies_to_price_ids
        - reason
        - replaces_adjustment_id
        - adjustment_type
        - minimum_amount
        - item_id
        - amount
      title: MonetaryMinimumAdjustment
    MonetaryMaximumAdjustment:
      properties:
        id:
          type: string
          title: Id
        is_invoice_level:
          type: boolean
          title: Is Invoice Level
          description: >-
            True for adjustments that apply to an entire invoice, false for
            adjustments that apply to only one price.
        filters:
          items:
            $ref: '#/components/schemas/PriceFilter'
          type: array
          title: Filters
          description: The filters that determine which prices to apply this adjustment to.
        applies_to_price_ids:
          items:
            type: string
          type: array
          title: Applies To Price Ids
          description: The price IDs that this adjustment applies to.
          deprecated: true
        reason:
          oneOf:
            - type: string
            - type: 'null'
          title: Reason
          description: The reason for the adjustment.
        replaces_adjustment_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Adjustment Id
          description: >-
            The adjustment id this adjustment replaces. This adjustment will
            take the place of the replaced adjustment in plan version
            migrations.
        adjustment_type:
          type: string
          enum:
            - maximum
          title: Adjustment Type
        maximum_amount:
          type: string
          title: Maximum Amount
          description: >-
            The maximum amount to charge in a given billing period for the
            prices this adjustment applies to.
        amount:
          type: string
          title: Amount
          description: The value applied by an adjustment.
      type: object
      required:
        - id
        - is_invoice_level
        - filters
        - applies_to_price_ids
        - reason
        - replaces_adjustment_id
        - adjustment_type
        - maximum_amount
        - amount
      title: MonetaryMaximumAdjustment
    MatrixSubLineItem:
      properties:
        amount:
          type: string
          title: Amount
          description: The total amount for this sub line item.
          examples:
            - '9.00'
        name:
          type: string
          title: Name
          examples:
            - Tier One
        quantity:
          type: number
          title: Quantity
          examples:
            - 5
        grouping:
          oneOf:
            - $ref: '#/components/schemas/SubLineItemGrouping'
            - type: 'null'
        type:
          type: string
          enum:
            - matrix
          title: Type
        scaled_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Scaled Quantity
          description: >-
            The scaled quantity for this line item for specific pricing
            structures
        matrix_config:
          $ref: '#/components/schemas/SubLineItemMatrixConfig'
      type: object
      required:
        - amount
        - name
        - quantity
        - grouping
        - type
        - matrix_config
      title: MatrixSubLineItem
    TierSubLineItem:
      properties:
        amount:
          type: string
          title: Amount
          description: The total amount for this sub line item.
          examples:
            - '9.00'
        name:
          type: string
          title: Name
          examples:
            - Tier One
        quantity:
          type: number
          title: Quantity
          examples:
            - 5
        grouping:
          oneOf:
            - $ref: '#/components/schemas/SubLineItemGrouping'
            - type: 'null'
        type:
          type: string
          enum:
            - tier
          title: Type
        tier_config:
          $ref: '#/components/schemas/TierSubLineItemTierConfig'
      type: object
      required:
        - amount
        - name
        - quantity
        - grouping
        - type
        - tier_config
      title: TierSubLineItem
    OtherSubLineItem:
      properties:
        amount:
          type: string
          title: Amount
          description: The total amount for this sub line item.
          examples:
            - '9.00'
        name:
          type: string
          title: Name
          examples:
            - Tier One
        quantity:
          type: number
          title: Quantity
          examples:
            - 5
        grouping:
          oneOf:
            - $ref: '#/components/schemas/SubLineItemGrouping'
            - type: 'null'
        type:
          type: string
          enum:
            - '''null'''
          title: Type
      type: object
      required:
        - amount
        - name
        - quantity
        - grouping
        - type
      title: OtherSubLineItem
    TaxabilityReason:
      type: string
      enum:
        - taxed
        - reverse_charge
        - customer_exempt
        - product_exempt
        - not_registered
        - zero_rated
        - not_taxed_other
      title: TaxabilityReason
    UnitPrice:
      properties:
        model_type:
          type: string
          enum:
            - unit
          title: Model Type
          description: The pricing model type
        unit_config:
          $ref: '#/components/schemas/UnitConfig'
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - unit_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: UnitPrice
    TieredPrice:
      properties:
        model_type:
          type: string
          enum:
            - tiered
          title: Model Type
          description: The pricing model type
        tiered_config:
          $ref: '#/components/schemas/TieredConfig'
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - tiered_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: TieredPrice
    BulkPrice:
      properties:
        model_type:
          type: string
          enum:
            - bulk
          title: Model Type
          description: The pricing model type
        bulk_config:
          $ref: '#/components/schemas/BulkConfig'
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - bulk_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: BulkPrice
    BulkWithFiltersPrice:
      properties:
        model_type:
          type: string
          enum:
            - bulk_with_filters
          title: Model Type
          description: The pricing model type
        bulk_with_filters_config:
          $ref: '#/components/schemas/BulkWithFiltersConfig'
          description: Configuration for bulk_with_filters pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - bulk_with_filters_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: BulkWithFiltersPrice
    PackagePrice:
      properties:
        model_type:
          type: string
          enum:
            - package
          title: Model Type
          description: The pricing model type
        package_config:
          $ref: '#/components/schemas/PackageConfig'
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - package_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: PackagePrice
    MatrixPrice:
      properties:
        model_type:
          type: string
          enum:
            - matrix
          title: Model Type
          description: The pricing model type
        matrix_config:
          $ref: '#/components/schemas/MatrixConfig'
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - matrix_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: MatrixPrice
    ThresholdTotalAmountPrice:
      properties:
        model_type:
          type: string
          enum:
            - threshold_total_amount
          title: Model Type
          description: The pricing model type
        threshold_total_amount_config:
          $ref: '#/components/schemas/ThresholdTotalAmountConfig'
          description: Configuration for threshold_total_amount pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - threshold_total_amount_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: ThresholdTotalAmountPrice
    TieredPackagePrice:
      properties:
        model_type:
          type: string
          enum:
            - tiered_package
          title: Model Type
          description: The pricing model type
        tiered_package_config:
          $ref: '#/components/schemas/TieredPackagePricingConfig'
          description: Configuration for tiered_package pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - tiered_package_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: TieredPackagePrice
    TieredWithMinimumPrice:
      properties:
        model_type:
          type: string
          enum:
            - tiered_with_minimum
          title: Model Type
          description: The pricing model type
        tiered_with_minimum_config:
          $ref: '#/components/schemas/TieredPricingWithMinimumConfig'
          description: Configuration for tiered_with_minimum pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - tiered_with_minimum_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: TieredWithMinimumPrice
    GroupedTieredPrice:
      properties:
        model_type:
          type: string
          enum:
            - grouped_tiered
          title: Model Type
          description: The pricing model type
        grouped_tiered_config:
          $ref: '#/components/schemas/GroupedTieredConfig'
          description: Configuration for grouped_tiered pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - grouped_tiered_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: GroupedTieredPrice
    GroupedTieredMatrixPrice:
      properties:
        model_type:
          type: string
          enum:
            - grouped_tiered_matrix
          title: Model Type
          description: The pricing model type
        grouped_tiered_matrix_config:
          $ref: '#/components/schemas/GroupedTieredMatrixConfig'
          description: Configuration for grouped_tiered_matrix pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - grouped_tiered_matrix_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: GroupedTieredMatrixPrice
    TieredPackageWithMinimumPrice:
      properties:
        model_type:
          type: string
          enum:
            - tiered_package_with_minimum
          title: Model Type
          description: The pricing model type
        tiered_package_with_minimum_config:
          $ref: '#/components/schemas/TieredPackagePricingWithMinimumConfig'
          description: Configuration for tiered_package_with_minimum pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - tiered_package_with_minimum_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: TieredPackageWithMinimumPrice
    PackageWithAllocationPrice:
      properties:
        model_type:
          type: string
          enum:
            - package_with_allocation
          title: Model Type
          description: The pricing model type
        package_with_allocation_config:
          $ref: '#/components/schemas/PackageWithAllocationConfig'
          description: Configuration for package_with_allocation pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - package_with_allocation_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: PackageWithAllocationPrice
    UnitWithPercentPrice:
      properties:
        model_type:
          type: string
          enum:
            - unit_with_percent
          title: Model Type
          description: The pricing model type
        unit_with_percent_config:
          $ref: '#/components/schemas/UnitWithPercentConfig'
          description: Configuration for unit_with_percent pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - unit_with_percent_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: UnitWithPercentPrice
    MatrixWithAllocationPrice:
      properties:
        model_type:
          type: string
          enum:
            - matrix_with_allocation
          title: Model Type
          description: The pricing model type
        matrix_with_allocation_config:
          $ref: '#/components/schemas/MatrixWithAllocationConfig'
          description: Configuration for matrix_with_allocation pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - matrix_with_allocation_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: MatrixWithAllocationPrice
    TieredMatrixWithAllocationPrice:
      properties:
        model_type:
          type: string
          enum:
            - tiered_matrix_with_allocation
          title: Model Type
          description: The pricing model type
        tiered_matrix_with_allocation_config:
          $ref: '#/components/schemas/TieredMatrixWithAllocationConfig'
          description: Configuration for tiered_matrix_with_allocation pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - tiered_matrix_with_allocation_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: TieredMatrixWithAllocationPrice
    MatrixWithThresholdDiscountsPrice:
      properties:
        model_type:
          type: string
          enum:
            - matrix_with_threshold_discounts
          title: Model Type
          description: The pricing model type
        matrix_with_threshold_discounts_config:
          $ref: '#/components/schemas/MatrixWithThresholdDiscountsConfig'
          description: Configuration for matrix_with_threshold_discounts pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - matrix_with_threshold_discounts_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: MatrixWithThresholdDiscountsPrice
    TieredWithProrationPrice:
      properties:
        model_type:
          type: string
          enum:
            - tiered_with_proration
          title: Model Type
          description: The pricing model type
        tiered_with_proration_config:
          $ref: '#/components/schemas/TieredWithProrationConfig'
          description: Configuration for tiered_with_proration pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - tiered_with_proration_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: TieredWithProrationPrice
    UnitWithProrationPrice:
      properties:
        model_type:
          type: string
          enum:
            - unit_with_proration
          title: Model Type
          description: The pricing model type
        unit_with_proration_config:
          $ref: '#/components/schemas/UnitWithProrationConfig'
          description: Configuration for unit_with_proration pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - unit_with_proration_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: UnitWithProrationPrice
    GroupedAllocationPrice:
      properties:
        model_type:
          type: string
          enum:
            - grouped_allocation
          title: Model Type
          description: The pricing model type
        grouped_allocation_config:
          $ref: '#/components/schemas/GroupedAllocationConfig'
          description: Configuration for grouped_allocation pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - grouped_allocation_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: GroupedAllocationPrice
    BulkWithProrationPrice:
      properties:
        model_type:
          type: string
          enum:
            - bulk_with_proration
          title: Model Type
          description: The pricing model type
        bulk_with_proration_config:
          $ref: '#/components/schemas/BulkWithProrationConfig'
          description: Configuration for bulk_with_proration pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - bulk_with_proration_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: BulkWithProrationPrice
    GroupedWithProratedMinimumPrice:
      properties:
        model_type:
          type: string
          enum:
            - grouped_with_prorated_minimum
          title: Model Type
          description: The pricing model type
        grouped_with_prorated_minimum_config:
          $ref: '#/components/schemas/GroupedWithProratedMinimumConfig'
          description: Configuration for grouped_with_prorated_minimum pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - grouped_with_prorated_minimum_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: GroupedWithProratedMinimumPrice
    GroupedWithMeteredMinimumPrice:
      properties:
        model_type:
          type: string
          enum:
            - grouped_with_metered_minimum
          title: Model Type
          description: The pricing model type
        grouped_with_metered_minimum_config:
          $ref: '#/components/schemas/GroupedWithMeteredMinimumConfig'
          description: Configuration for grouped_with_metered_minimum pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - grouped_with_metered_minimum_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: GroupedWithMeteredMinimumPrice
    GroupedWithMinMaxThresholdsPrice:
      properties:
        model_type:
          type: string
          enum:
            - grouped_with_min_max_thresholds
          title: Model Type
          description: The pricing model type
        grouped_with_min_max_thresholds_config:
          $ref: '#/components/schemas/GroupedWithMinMaxThresholdsConfig'
          description: Configuration for grouped_with_min_max_thresholds pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - grouped_with_min_max_thresholds_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: GroupedWithMinMaxThresholdsPrice
    MatrixWithDisplayNamePrice:
      properties:
        model_type:
          type: string
          enum:
            - matrix_with_display_name
          title: Model Type
          description: The pricing model type
        matrix_with_display_name_config:
          $ref: '#/components/schemas/MatrixWithDisplayNameConfig'
          description: Configuration for matrix_with_display_name pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - matrix_with_display_name_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: MatrixWithDisplayNamePrice
    GroupedTieredPackagePrice:
      properties:
        model_type:
          type: string
          enum:
            - grouped_tiered_package
          title: Model Type
          description: The pricing model type
        grouped_tiered_package_config:
          $ref: '#/components/schemas/GroupedTieredPackagePricingConfig'
          description: Configuration for grouped_tiered_package pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - grouped_tiered_package_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: GroupedTieredPackagePrice
    MaxGroupTieredPackagePrice:
      properties:
        model_type:
          type: string
          enum:
            - max_group_tiered_package
          title: Model Type
          description: The pricing model type
        max_group_tiered_package_config:
          $ref: '#/components/schemas/MaxGroupTieredPackageConfig'
          description: Configuration for max_group_tiered_package pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - max_group_tiered_package_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: MaxGroupTieredPackagePrice
    ScalableMatrixWithUnitPricingPrice:
      properties:
        model_type:
          type: string
          enum:
            - scalable_matrix_with_unit_pricing
          title: Model Type
          description: The pricing model type
        scalable_matrix_with_unit_pricing_config:
          $ref: '#/components/schemas/ScalableMatrixWithUnitPricingConfig'
          description: Configuration for scalable_matrix_with_unit_pricing pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - scalable_matrix_with_unit_pricing_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: ScalableMatrixWithUnitPricingPrice
    ScalableMatrixWithTieredPricingPrice:
      properties:
        model_type:
          type: string
          enum:
            - scalable_matrix_with_tiered_pricing
          title: Model Type
          description: The pricing model type
        scalable_matrix_with_tiered_pricing_config:
          $ref: '#/components/schemas/ScalableMatrixWithTieredPricingConfig'
          description: Configuration for scalable_matrix_with_tiered_pricing pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - scalable_matrix_with_tiered_pricing_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: ScalableMatrixWithTieredPricingPrice
    CumulativeGroupedBulkPrice:
      properties:
        model_type:
          type: string
          enum:
            - cumulative_grouped_bulk
          title: Model Type
          description: The pricing model type
        cumulative_grouped_bulk_config:
          $ref: '#/components/schemas/CumulativeGroupedBulkConfig'
          description: Configuration for cumulative_grouped_bulk pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - cumulative_grouped_bulk_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: CumulativeGroupedBulkPrice
    CumulativeGroupedAllocationPrice:
      properties:
        model_type:
          type: string
          enum:
            - cumulative_grouped_allocation
          title: Model Type
          description: The pricing model type
        cumulative_grouped_allocation_config:
          $ref: '#/components/schemas/CumulativeGroupedAllocationConfig'
          description: Configuration for cumulative_grouped_allocation pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - cumulative_grouped_allocation_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: CumulativeGroupedAllocationPrice
    DailyCreditAllowancePrice:
      properties:
        model_type:
          type: string
          enum:
            - daily_credit_allowance
          title: Model Type
          description: The pricing model type
        daily_credit_allowance_config:
          $ref: '#/components/schemas/DailyCreditAllowanceConfig'
          description: Configuration for daily_credit_allowance pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - daily_credit_allowance_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: DailyCreditAllowancePrice
    MeteredAllowancePrice:
      properties:
        model_type:
          type: string
          enum:
            - metered_allowance
          title: Model Type
          description: The pricing model type
        metered_allowance_config:
          $ref: '#/components/schemas/MeteredAllowanceConfig'
          description: Configuration for metered_allowance pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - metered_allowance_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: MeteredAllowancePrice
    MinimumCompositePrice:
      properties:
        model_type:
          type: string
          enum:
            - minimum_composite
          title: Model Type
          description: The pricing model type
        minimum_composite_config:
          $ref: '#/components/schemas/MinimumCompositeConfig'
          description: Configuration for minimum_composite pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - minimum_composite_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: MinimumCompositePrice
    PercentCompositePrice:
      properties:
        model_type:
          type: string
          enum:
            - percent
          title: Model Type
          description: The pricing model type
        percent_config:
          $ref: '#/components/schemas/PercentCompositeConfig'
          description: Configuration for percent pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - percent_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: PercentCompositePrice
    EventOutputPrice:
      properties:
        model_type:
          type: string
          enum:
            - event_output
          title: Model Type
          description: The pricing model type
        event_output_config:
          $ref: '#/components/schemas/EventOutputConfig'
          description: Configuration for event_output pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - event_output_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: EventOutputPrice
    UnitWithMultiplierPrice:
      properties:
        model_type:
          type: string
          enum:
            - unit_with_multiplier
          title: Model Type
          description: The pricing model type
        unit_with_multiplier_config:
          $ref: '#/components/schemas/UnitWithMultiplierConfig'
          description: Configuration for unit_with_multiplier pricing
        metadata:
          additionalProperties:
            type: string
          type: object
          title: Metadata
          description: >-
            User specified key-value pairs for the resource. If not present,
            this defaults to an empty dictionary. Individual keys can be removed
            by setting the value to `null`, and the entire metadata mapping can
            be cleared by setting `metadata` to `null`.
        id:
          type: string
          title: Id
        name:
          type: string
          title: Name
        external_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Price Id
        replaces_price_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Replaces Price Id
          description: >-
            The price id this price replaces. This price will take the place of
            the replaced price in plan version migrations.
        price_type:
          type: string
          enum:
            - usage_price
            - fixed_price
            - composite_price
          title: Price Type
        created_at:
          type: string
          format: date-time
          title: Created At
        cadence:
          type: string
          enum:
            - one_time
            - monthly
            - quarterly
            - semi_annual
            - annual
            - custom
          title: Cadence
        billing_mode:
          type: string
          enum:
            - in_advance
            - in_arrear
          title: Billing Mode
        billing_cycle_configuration:
          $ref: '#/components/schemas/BillingCycleConfiguration'
        invoicing_cycle_configuration:
          oneOf:
            - $ref: '#/components/schemas/BillingCycleConfiguration'
            - type: 'null'
        billable_metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricTiny'
            - type: 'null'
        dimensional_price_configuration:
          oneOf:
            - $ref: '#/components/schemas/DimensionalPriceConfiguration'
            - type: 'null'
        fixed_price_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Fixed Price Quantity
        plan_phase_order:
          oneOf:
            - type: integer
            - type: 'null'
          title: Plan Phase Order
        currency:
          type: string
          title: Currency
        conversion_rate:
          oneOf:
            - type: number
            - type: 'null'
          title: Conversion Rate
        conversion_rate_config:
          oneOf:
            - $ref: '#/components/schemas/ConversionRateConfig'
            - type: 'null'
        item:
          $ref: '#/components/schemas/ItemSlim'
        credit_allocation:
          oneOf:
            - $ref: '#/components/schemas/Allocation'
            - type: 'null'
        composite_price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Composite Price Filters
        invoice_grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Invoice Grouping Key
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseType'
            - type: 'null'
        discount:
          oneOf:
            - $ref: '#/components/schemas/Discount'
            - type: 'null'
          deprecated: true
        minimum:
          oneOf:
            - $ref: '#/components/schemas/Minimum'
            - type: 'null'
          deprecated: true
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          deprecated: true
        maximum:
          oneOf:
            - $ref: '#/components/schemas/Maximum'
            - type: 'null'
          deprecated: true
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          deprecated: true
      type: object
      required:
        - model_type
        - unit_with_multiplier_config
        - metadata
        - id
        - name
        - external_price_id
        - replaces_price_id
        - price_type
        - created_at
        - cadence
        - billing_mode
        - billing_cycle_configuration
        - invoicing_cycle_configuration
        - billable_metric
        - fixed_price_quantity
        - plan_phase_order
        - currency
        - conversion_rate
        - conversion_rate_config
        - item
        - credit_allocation
        - composite_price_filters
        - invoice_grouping_key
        - discount
        - minimum
        - minimum_amount
        - maximum
        - maximum_amount
      title: UnitWithMultiplierPrice
    SubLineItemGrouping:
      properties:
        key:
          type: string
          title: Key
          examples:
            - region
        value:
          oneOf:
            - type: string
            - type: 'null'
          title: Value
          description: No value indicates the default group
          examples:
            - west
      type: object
      required:
        - key
        - value
      title: SubLineItemGrouping
    SubLineItemMatrixConfig:
      properties:
        dimension_values:
          items:
            oneOf:
              - type: string
              - type: 'null'
          type: array
          title: Dimension Values
          description: The ordered dimension values for this line item.
      type: object
      required:
        - dimension_values
      title: SubLineItemMatrixConfig
    TierSubLineItemTierConfig:
      properties:
        first_unit:
          type: number
          title: First Unit
          examples:
            - 1
        last_unit:
          oneOf:
            - type: number
            - type: 'null'
          title: Last Unit
          examples:
            - 1000
        unit_amount:
          type: string
          title: Unit Amount
          examples:
            - '3.00'
      type: object
      required:
        - first_unit
        - last_unit
        - unit_amount
      title: TierSubLineItemTierConfig
    UnitConfig:
      properties:
        unit_amount:
          type: string
          title: Unit Amount
          description: Rate per unit of usage
        scaling_factor:
          oneOf:
            - type: number
            - type: 'null'
          title: Scaling Factor
          description: Optional multiplier applied to rated quantity before unit_amount.
          deprecated: true
        prorated:
          type: boolean
          title: Prorated
          description: >-
            If true, subtotals from this price are prorated based on the service
            period
          default: false
      additionalProperties: false
      type: object
      required:
        - unit_amount
      title: UnitConfig
      description: Configuration for unit pricing
    BillingCycleConfiguration:
      properties:
        duration:
          type: integer
          title: Duration
        duration_unit:
          type: string
          enum:
            - day
            - month
          title: Duration Unit
      type: object
      required:
        - duration
        - duration_unit
      title: BillingCycleConfiguration
    BillableMetricTiny:
      properties:
        id:
          type: string
          title: Id
      type: object
      required:
        - id
      title: BillableMetricTiny
    DimensionalPriceConfiguration:
      properties:
        dimensional_price_group_id:
          type: string
          title: Dimensional Price Group Id
        dimension_values:
          items:
            type: string
          type: array
          title: Dimension Values
      type: object
      required:
        - dimensional_price_group_id
        - dimension_values
      title: DimensionalPriceConfiguration
    ConversionRateConfig:
      oneOf:
        - $ref: '#/components/schemas/UnitConversionRateConfig'
        - $ref: '#/components/schemas/TieredConversionRateConfig'
      discriminator:
        propertyName: conversion_rate_type
        mapping:
          tiered: '#/components/schemas/TieredConversionRateConfig'
          unit: '#/components/schemas/UnitConversionRateConfig'
    ItemSlim:
      properties:
        id:
          type: string
          title: Id
          description: The Orb-assigned unique identifier for the item.
        name:
          type: string
          title: Name
          description: The name of the item.
      type: object
      required:
        - id
        - name
      title: ItemSlim
      description: >-
        A minimal representation of an Item containing only the essential
        identifying information.
    Allocation:
      properties:
        currency:
          type: string
          title: Currency
        allows_rollover:
          type: boolean
          title: Allows Rollover
        custom_expiration:
          oneOf:
            - $ref: '#/components/schemas/CustomExpiration'
            - type: 'null'
        filters:
          items:
            $ref: '#/components/schemas/PriceFilter'
          type: array
          title: Filters
        license_type_id:
          oneOf:
            - type: string
            - type: 'null'
          title: License Type Id
      type: object
      required:
        - currency
        - allows_rollover
        - custom_expiration
      title: Allocation
    LicenseType:
      properties:
        id:
          type: string
          title: Id
          description: The Orb-assigned unique identifier for the license type.
        name:
          type: string
          title: Name
          description: The name of the license type.
        grouping_key:
          type: string
          title: Grouping Key
          description: >-
            The key used for grouping licenses of this type. This is typically a
            user identifier field.
      type: object
      required:
        - id
        - name
        - grouping_key
      title: LicenseType
      description: >-
        The LicenseType resource represents a type of license that can be
        assigned to users.

        License types are used during billing by grouping metrics on the
        configured grouping key.
    Discount:
      oneOf:
        - $ref: '#/components/schemas/PercentageDiscount'
        - $ref: '#/components/schemas/TrialDiscount'
        - $ref: '#/components/schemas/UsageDiscount'
        - $ref: '#/components/schemas/AmountDiscount'
        - $ref: '#/components/schemas/TieredPercentageDiscount'
      discriminator:
        propertyName: discount_type
        mapping:
          amount: '#/components/schemas/AmountDiscount'
          percentage: '#/components/schemas/PercentageDiscount'
          tiered_percentage: '#/components/schemas/TieredPercentageDiscount'
          trial: '#/components/schemas/TrialDiscount'
          usage: '#/components/schemas/UsageDiscount'
    TieredConfig:
      properties:
        tiers:
          items:
            $ref: '#/components/schemas/Tier'
          type: array
          minItems: 1
          title: Tiers
          description: >-
            Tiers for rating based on total usage quantities into the specified
            tier
        prorated:
          type: boolean
          title: Prorated
          description: >-
            If true, subtotals from this price are prorated based on the service
            period
          default: false
      additionalProperties: false
      type: object
      required:
        - tiers
      title: TieredConfig
      description: Configuration for tiered pricing
    BulkConfig:
      properties:
        tiers:
          items:
            $ref: '#/components/schemas/BulkTier'
          type: array
          minItems: 1
          title: Tiers
          description: Bulk tiers for rating based on total usage volume
      additionalProperties: false
      type: object
      required:
        - tiers
      title: BulkConfig
      description: Configuration for bulk pricing
    BulkWithFiltersConfig:
      properties:
        tiers:
          items:
            $ref: '#/components/schemas/BulkWithFiltersTier'
          type: array
          minItems: 2
          title: Tiers
          description: Bulk tiers for rating based on total usage volume
        filters:
          items:
            $ref: '#/components/schemas/FilterRule'
          type: array
          minItems: 1
          title: Filters
          description: Property filters to apply (all must match)
      additionalProperties: false
      type: object
      required:
        - tiers
        - filters
      title: BulkWithFiltersConfig
      description: >-
        Bulk pricing with event filtering applies bulk pricing tiers based on
        total usage volume,

        but only charges for events that match specified property filters.


        How it works:

        1. **Tier Selection**: Uses the customer's total usage quantity to
        determine which bulk pricing tier applies

        2. **Event Filtering**: Only counts events where the specified property
        filters match (supports single or multiple filters)

        3. **Billing**: Charges the filtered quantity at the rate determined by
        the total usage tier


        Example:

        - Total usage: 150 events

        - Bulk tiers: 0-99 = $1.00, 100+ = $0.80

        - Filters: region="us-east-1" AND environment="production"

        - Filtered events: 75 events matching both filters

        - Result: 75 events × $0.80 = $60.00 (rate determined by 150 total, but
        only 75 charged)


        This allows customers to get bulk discounts based on their total volume
        while only paying

        for usage in specific regions, environments, or other filtered
        categories.
    PackageConfig:
      properties:
        package_amount:
          type: string
          title: Package Amount
          description: A currency amount to rate usage by
        package_size:
          type: integer
          minimum: 1
          title: Package Size
          description: >-
            An integer amount to represent package size. For example, 1000 here
            would divide usage by 1000 before multiplying by package_amount in
            rating
      additionalProperties: false
      type: object
      required:
        - package_amount
        - package_size
      title: PackageConfig
      description: Configuration for package pricing
    MatrixConfig:
      properties:
        dimensions:
          items:
            oneOf:
              - type: string
              - type: 'null'
          type: array
          title: Dimensions
          description: One or two event property values to evaluate matrix groups by
        default_unit_amount:
          type: string
          title: Default Unit Amount
          description: >-
            Default per unit rate for any usage not bucketed into a specified
            matrix_value
        scaling_factor:
          oneOf:
            - type: number
            - type: 'null'
          title: Scaling Factor
          description: >-
            Optional multiplier applied to default-bucket quantity before
            default_unit_amount.
          deprecated: true
        matrix_values:
          items:
            $ref: '#/components/schemas/MatrixValue'
          type: array
          minItems: 1
          title: Matrix Values
          description: Matrix values configuration
      additionalProperties: false
      type: object
      required:
        - dimensions
        - default_unit_amount
        - matrix_values
      title: MatrixConfig
      description: Configuration for matrix pricing
    ThresholdTotalAmountConfig:
      properties:
        consumption_table:
          items:
            $ref: '#/components/schemas/TieredTotalThreshold'
          type: array
          minItems: 2
          title: Consumption Table
          description: >-
            When the quantity consumed passes a provided threshold, the
            configured total will be charged
        prorate:
          oneOf:
            - type: boolean
            - type: 'null'
          title: Prorate
          description: If true, the unit price will be prorated to the billing period
          default: false
      additionalProperties: false
      type: object
      required:
        - consumption_table
      title: ThresholdTotalAmountConfig
      description: Configuration for tiered total pricing
    TieredPackagePricingConfig:
      properties:
        tiers:
          items:
            $ref: '#/components/schemas/TieredPackageTierItem'
          type: array
          minItems: 2
          title: Tiers
          description: >-
            Apply tiered pricing after rounding up the quantity to the package
            size. Tiers are defined using exclusive lower bounds. The tier
            bounds are defined based on the total quantity rather than the
            number of packages, so they must be multiples of the package size.
        package_size:
          type: string
          title: Package Size
      additionalProperties: false
      type: object
      required:
        - tiers
        - package_size
      title: TieredPackagePricingConfig
      description: Configuration for tiered package pricing
    TieredPricingWithMinimumConfig:
      properties:
        tiers:
          items:
            $ref: '#/components/schemas/TieredPricingWithMinimumTierItem'
          type: array
          minItems: 2
          title: Tiers
          description: >-
            Tiered pricing with a minimum amount dependent on the volume tier.
            Tiers are defined using exclusive lower bounds.
        hide_zero_amount_tiers:
          type: boolean
          title: Hide Zero Amount Tiers
          description: >-
            If true, tiers with an accrued amount of 0 will not be included in
            the rating.
        prorate:
          type: boolean
          title: Prorate
          description: If true, the unit price will be prorated to the billing period
      additionalProperties: false
      type: object
      required:
        - tiers
      title: TieredPricingWithMinimumConfig
      description: Configuration for tiered pricing with minimum
    GroupedTieredConfig:
      properties:
        tiers:
          items:
            $ref: '#/components/schemas/GroupedTieredTier'
          type: array
          minItems: 2
          title: Tiers
          description: >-
            Apply tiered pricing to each segment generated after grouping with
            the provided key
        grouping_key:
          type: string
          minLength: 1
          title: Grouping Key
          description: The billable metric property used to group before tiering
      additionalProperties: false
      type: object
      required:
        - tiers
        - grouping_key
      title: GroupedTieredConfig
      description: Configuration for grouped tiered pricing
    GroupedTieredMatrixConfig:
      properties:
        dimension:
          type: string
          minLength: 1
          title: Dimension
          description: The billable metric property used to group usage before tiering
        default_unit_amount:
          type: string
          title: Default Unit Amount
          description: >-
            Per unit rate for usage whose dimension value has no configured
            tiers
        tiers:
          items:
            $ref: '#/components/schemas/GroupedTieredMatrixTier'
          type: array
          minItems: 1
          title: Tiers
          description: >-
            Graduated tiers keyed by dimension value; usage for a value is
            tiered only against its own rows
      additionalProperties: false
      type: object
      required:
        - dimension
        - default_unit_amount
        - tiers
      title: GroupedTieredMatrixConfig
      description: Configuration for grouped tiered matrix pricing
    TieredPackagePricingWithMinimumConfig:
      properties:
        tiers:
          items:
            $ref: '#/components/schemas/TieredPackageWithMinimumTierItem'
          type: array
          minItems: 2
          title: Tiers
          description: >-
            Apply tiered pricing after rounding up the quantity to the package
            size. Tiers are defined using exclusive lower bounds.
        package_size:
          type: number
          title: Package Size
      additionalProperties: false
      type: object
      required:
        - tiers
        - package_size
      title: TieredPackagePricingWithMinimumConfig
      description: Configuration for tiered package pricing with minimum
    PackageWithAllocationConfig:
      properties:
        package_amount:
          type: string
          title: Package Amount
        package_size:
          type: string
          title: Package Size
        allocation:
          type: string
          title: Allocation
      additionalProperties: false
      type: object
      required:
        - package_amount
        - package_size
        - allocation
      title: PackageWithAllocationConfig
      description: Configuration for package pricing with usage allocation
    UnitWithPercentConfig:
      properties:
        unit_amount:
          type: string
          title: Unit Amount
          description: Rate per unit of usage
        percent:
          type: string
          title: Percent
          description: What percent, out of 100, of the calculated total to charge
      additionalProperties: false
      type: object
      required:
        - unit_amount
        - percent
      title: UnitWithPercentConfig
      description: Configuration for unit pricing with percentage
    MatrixWithAllocationConfig:
      properties:
        dimensions:
          items:
            oneOf:
              - type: string
              - type: 'null'
          type: array
          title: Dimensions
          description: One or two event property values to evaluate matrix groups by
        default_unit_amount:
          type: string
          title: Default Unit Amount
          description: >-
            Default per unit rate for any usage not bucketed into a specified
            matrix_value
        scaling_factor:
          oneOf:
            - type: string
            - type: 'null'
          title: Scaling Factor
          description: >-
            Optional multiplier applied to default-bucket quantity before
            default_unit_amount.
          deprecated: true
        allocation:
          type: string
          title: Allocation
          description: Usage allocation
        matrix_values:
          items:
            $ref: '#/components/schemas/MatrixWithAllocationValueItem'
          type: array
          minItems: 1
          title: Matrix Values
          description: Matrix values configuration
      additionalProperties: false
      type: object
      required:
        - dimensions
        - default_unit_amount
        - allocation
        - matrix_values
      title: MatrixWithAllocationConfig
      description: Configuration for matrix pricing with usage allocation
    TieredMatrixWithAllocationConfig:
      properties:
        dimensions:
          items:
            type: string
            minLength: 1
          type: array
          maxItems: 2
          minItems: 1
          title: Dimensions
          description: One or two event property values to evaluate matrix cells by
        allocation:
          type: string
          title: Allocation
          description: Usage allocation, pooled across all matrix cells
        default_unit_amount:
          type: string
          title: Default Unit Amount
          description: Per unit rate for usage whose matrix cell has no configured tiers
        tiers:
          items:
            $ref: '#/components/schemas/TieredMatrixWithAllocationTier'
          type: array
          minItems: 1
          title: Tiers
          description: >-
            Graduated tiers keyed by matrix cell; usage in a cell is tiered only
            against its own rows
      additionalProperties: false
      type: object
      required:
        - dimensions
        - allocation
        - default_unit_amount
        - tiers
      title: TieredMatrixWithAllocationConfig
      description: >-
        Configuration for matrix pricing with per-cell tiers and a pooled usage
        allocation
    MatrixWithThresholdDiscountsConfig:
      properties:
        first_dimension:
          type: string
          title: First Dimension
          description: First matrix dimension key.
        second_dimension:
          oneOf:
            - type: string
            - type: 'null'
          title: Second Dimension
          description: Optional second matrix dimension key.
        default_unit_amount:
          type: string
          title: Default Unit Amount
          description: >-
            Unit price used for usage that does not match any defined matrix
            cell.
        matrix_values:
          items:
            $ref: '#/components/schemas/MatrixCell'
          type: array
          minItems: 1
          title: Matrix Values
          description: Per-cell unit prices.
        threshold_discount_groups:
          items:
            $ref: '#/components/schemas/ThresholdDiscountGroup'
          type: array
          title: Threshold Discount Groups
      additionalProperties: false
      type: object
      required:
        - first_dimension
        - default_unit_amount
        - matrix_values
      title: MatrixWithThresholdDiscountsConfig
      description: >-
        Matrix pricing with per-dimension-subset threshold discounts.


        Each threshold-discount group targets a subset of matrix cells and
        applies a two-rate

        discount: a baseline % on spend at or below a threshold, and a steeper %
        on spend above.
    TieredWithProrationConfig:
      properties:
        tiers:
          items:
            $ref: '#/components/schemas/TieredWithProrationTier'
          type: array
          minItems: 1
          title: Tiers
          description: >-
            Tiers for rating based on total usage quantities into the specified
            tier with proration
      additionalProperties: false
      type: object
      required:
        - tiers
      title: TieredWithProrationConfig
      description: Configuration for tiered pricing with proration
    UnitWithProrationConfig:
      properties:
        unit_amount:
          type: string
          title: Unit Amount
          description: Rate per unit of usage
      additionalProperties: false
      type: object
      required:
        - unit_amount
      title: UnitWithProrationConfig
      description: Configuration for unit pricing with proration
    GroupedAllocationConfig:
      properties:
        grouping_key:
          type: string
          minLength: 1
          title: Grouping Key
          description: >-
            How to determine the groups that should each be allocated some
            quantity
        overage_unit_rate:
          type: string
          title: Overage Unit Rate
          description: Unit rate for post-allocation
        allocation:
          type: string
          title: Allocation
          description: Usage allocation per group
      additionalProperties: false
      type: object
      required:
        - grouping_key
        - overage_unit_rate
        - allocation
      title: GroupedAllocationConfig
      description: Configuration for grouped allocation pricing
    BulkWithProrationConfig:
      properties:
        tiers:
          items:
            $ref: '#/components/schemas/BulkTierWithProration'
          type: array
          minItems: 2
          title: Tiers
          description: Bulk tiers for rating based on total usage volume
      additionalProperties: false
      type: object
      required:
        - tiers
      title: BulkWithProrationConfig
      description: Configuration for bulk pricing with proration
    GroupedWithProratedMinimumConfig:
      properties:
        grouping_key:
          type: string
          minLength: 1
          title: Grouping Key
          description: How to determine the groups that should each have a minimum
        unit_rate:
          type: string
          title: Unit Rate
          description: The amount to charge per unit
        minimum:
          type: string
          title: Minimum
          description: The minimum amount to charge per group
      additionalProperties: false
      type: object
      required:
        - grouping_key
        - unit_rate
        - minimum
      title: GroupedWithProratedMinimumConfig
      description: Configuration for grouped with prorated minimum pricing
    GroupedWithMeteredMinimumConfig:
      properties:
        grouping_key:
          type: string
          minLength: 1
          title: Grouping Key
          description: >-
            Used to partition the usage into groups. The minimum amount is
            applied to each group.
        pricing_key:
          type: string
          title: Pricing Key
          description: Used to determine the unit rate
        scaling_key:
          type: string
          title: Scaling Key
          description: Used to determine the unit rate scaling factor
        scaling_factors:
          items:
            $ref: '#/components/schemas/GroupedWithMeteredMinimumScalingFactorItem'
          type: array
          minItems: 1
          title: Scaling Factors
          description: Scale the unit rates by the scaling factor.
        unit_amounts:
          items:
            $ref: '#/components/schemas/GroupedWithMeteredMinimumUnitAmountItem'
          type: array
          minItems: 1
          title: Unit Amounts
          description: >-
            Apply per unit pricing to each pricing value. The minimum amount is
            applied any unmatched usage.
        minimum_unit_amount:
          type: string
          title: Minimum Unit Amount
          description: The minimum amount to charge per group per unit
      additionalProperties: false
      type: object
      required:
        - grouping_key
        - pricing_key
        - scaling_key
        - scaling_factors
        - unit_amounts
        - minimum_unit_amount
      title: GroupedWithMeteredMinimumConfig
      description: Configuration for grouped with metered minimum pricing
    GroupedWithMinMaxThresholdsConfig:
      properties:
        grouping_key:
          type: string
          minLength: 1
          title: Grouping Key
          description: The event property used to group before applying thresholds
        per_unit_rate:
          type: string
          title: Per Unit Rate
          description: The base price charged per group
        minimum_charge:
          type: string
          title: Minimum Charge
          description: The minimum amount to charge each group, regardless of usage
        maximum_charge:
          type: string
          title: Maximum Charge
          description: The maximum amount to charge each group
      additionalProperties: false
      type: object
      required:
        - grouping_key
        - per_unit_rate
        - minimum_charge
        - maximum_charge
      title: GroupedWithMinMaxThresholdsConfig
      description: Configuration for grouped with minimum and maximum thresholds pricing
    MatrixWithDisplayNameConfig:
      properties:
        dimension:
          type: string
          title: Dimension
          description: Used to determine the unit rate
        unit_amounts:
          items:
            $ref: '#/components/schemas/MatrixWithDisplayNameUnitAmountItem'
          type: array
          minItems: 1
          title: Unit Amounts
          description: Apply per unit pricing to each dimension value
      additionalProperties: false
      type: object
      required:
        - dimension
        - unit_amounts
      title: MatrixWithDisplayNameConfig
      description: Configuration for matrix with display name pricing
    GroupedTieredPackagePricingConfig:
      properties:
        tiers:
          items:
            $ref: '#/components/schemas/GroupedTieredPackageTierItem'
          type: array
          minItems: 2
          title: Tiers
          description: >-
            Apply tiered pricing after rounding up the quantity to the package
            size. Tiers are defined using exclusive lower bounds.
        package_size:
          type: string
          title: Package Size
        grouping_key:
          type: string
          minLength: 1
          title: Grouping Key
          description: The event property used to group before tiering
      additionalProperties: false
      type: object
      required:
        - tiers
        - package_size
        - grouping_key
      title: GroupedTieredPackagePricingConfig
      description: Configuration for grouped tiered package pricing
    MaxGroupTieredPackageConfig:
      properties:
        tiers:
          items:
            $ref: '#/components/schemas/MaxGroupTieredTierItem'
          type: array
          minItems: 2
          title: Tiers
          description: >-
            Apply tiered pricing to the largest group after grouping with the
            provided key.
        package_size:
          type: string
          title: Package Size
        grouping_key:
          type: string
          minLength: 1
          title: Grouping Key
          description: >-
            The event property used to group before tiering the group with the
            highest value
      additionalProperties: false
      type: object
      required:
        - tiers
        - package_size
        - grouping_key
      title: MaxGroupTieredPackageConfig
      description: Configuration for max group tiered package pricing
    ScalableMatrixWithUnitPricingConfig:
      properties:
        grouping_key:
          oneOf:
            - type: string
              minLength: 1
            - type: 'null'
          title: Grouping Key
          description: The property used to group this price
        unit_price:
          type: string
          title: Unit Price
          description: The final unit price to rate against the output of the matrix
        first_dimension:
          type: string
          title: First Dimension
          description: Used to determine the unit rate
        second_dimension:
          oneOf:
            - type: string
            - type: 'null'
          title: Second Dimension
          description: Used to determine the unit rate (optional)
        matrix_scaling_factors:
          items:
            $ref: '#/components/schemas/ScalableMatrixWithUnitScalingFactor'
          type: array
          minItems: 1
          title: Matrix Scaling Factors
          description: Apply a scaling factor to each dimension
        prorate:
          oneOf:
            - type: boolean
            - type: 'null'
          title: Prorate
          description: If true, the unit price will be prorated to the billing period
          default: false
      additionalProperties: false
      type: object
      required:
        - unit_price
        - first_dimension
        - matrix_scaling_factors
      title: ScalableMatrixWithUnitPricingConfig
      description: Configuration for scalable matrix with unit pricing
    ScalableMatrixWithTieredPricingConfig:
      properties:
        tiers:
          items:
            $ref: '#/components/schemas/ScalableMatrixWithTieredTierEntry'
          type: array
          minItems: 2
          title: Tiers
        first_dimension:
          type: string
          title: First Dimension
          description: Used for the scalable matrix first dimension
        second_dimension:
          oneOf:
            - type: string
            - type: 'null'
          title: Second Dimension
          description: Used for the scalable matrix second dimension (optional)
        matrix_scaling_factors:
          items:
            $ref: '#/components/schemas/ScalableMatrixWithTieredScalingFactor'
          type: array
          minItems: 1
          title: Matrix Scaling Factors
          description: Apply a scaling factor to each dimension
      additionalProperties: false
      type: object
      required:
        - tiers
        - first_dimension
        - matrix_scaling_factors
      title: ScalableMatrixWithTieredPricingConfig
      description: Configuration for scalable matrix with tiered pricing
    CumulativeGroupedBulkConfig:
      properties:
        group:
          type: string
          title: Group
        dimension_values:
          items:
            $ref: '#/components/schemas/CumulativeGroupedBulkDimensionValue'
          type: array
          minItems: 1
          title: Dimension Values
          description: Each tier lower bound must have the same group of values.
      additionalProperties: false
      type: object
      required:
        - group
        - dimension_values
      title: CumulativeGroupedBulkConfig
      description: Configuration for cumulative grouped bulk pricing
    CumulativeGroupedAllocationConfig:
      properties:
        grouping_key:
          type: string
          minLength: 1
          title: Grouping Key
          description: The event property used to group usage before applying allocations
        group_allocation:
          type: string
          title: Group Allocation
          description: The allocation per individual group
        cumulative_allocation:
          type: string
          title: Cumulative Allocation
          description: The overall allocation across all groups
        unit_amount:
          type: string
          title: Unit Amount
          description: The amount to charge for each unit outside of the allocation
      additionalProperties: false
      type: object
      required:
        - grouping_key
        - group_allocation
        - cumulative_allocation
        - unit_amount
      title: CumulativeGroupedAllocationConfig
      description: >-
        Configuration for cumulative grouped allocation pricing.


        This rating function groups usage by a grouping key and applies both
        per-group

        and cumulative allocations. For each group (ordered by group value), it
        calculates

        the larger of the group overage and the incremental cumulative overage.
    DailyCreditAllowanceConfig:
      properties:
        event_day_property:
          type: string
          minLength: 1
          title: Event Day Property
          description: >-
            Event property whose value identifies the day bucket the event
            belongs to (e.g. 'event_day' set to an ISO date string in the
            customer's timezone). The allowance resets per distinct value of
            this property.
        dimensions:
          items:
            oneOf:
              - type: string
              - type: 'null'
          type: array
          maxItems: 2
          minItems: 1
          title: Dimensions
          description: One or two event property values to evaluate matrix groups by
        default_unit_amount:
          type: string
          title: Default Unit Amount
          description: >-
            Default per-unit credit rate for any usage not bucketed into a
            specified matrix_value
        daily_allowance:
          type: string
          title: Daily Allowance
          description: Credits granted per day. Lose-it-or-use-it; does not roll over.
        matrix_values:
          items:
            $ref: '#/components/schemas/DailyCreditAllowanceMatrixValue'
          type: array
          minItems: 1
          title: Matrix Values
          description: Per-dimension credit rates
      additionalProperties: false
      type: object
      required:
        - event_day_property
        - dimensions
        - default_unit_amount
        - daily_allowance
        - matrix_values
      title: DailyCreditAllowanceConfig
      description: >-
        Pricing model that gives a daily credit budget across one or more
        dimensional rates.


        Each event is rated in credits at a per-dimension `unit_amount`. Events
        are bucketed into

        days via an `event_day_property` set on the event (e.g. an ISO date
        string in the customer's

        timezone, supplied at ingest by the customer). Within each day the first
        `daily_allowance`

        credits are free; usage beyond that is charged in full. The allowance
        does not roll over.


        Use cases: shared daily AI-token budgets where different models have
        different credit costs.
    MeteredAllowanceConfig:
      properties:
        grouping_key:
          type: string
          minLength: 1
          title: Grouping Key
          description: >-
            Event property used to partition the metric into consumption and
            allowance quantities (e.g. 'event_name'). The metric is queried with
            this key and the two values below select which partition is which.
        consumption_grouping_value:
          type: string
          minLength: 1
          title: Consumption Grouping Value
          description: >-
            The grouping_key value whose summed quantity represents consumption
            (e.g. 'download'). Charged at unit_amount.
        allowance_grouping_value:
          type: string
          minLength: 1
          title: Allowance Grouping Value
          description: >-
            The grouping_key value whose summed quantity represents the
            allowance for this period (e.g. 'storage_snapshot' emitting 3 × avg
            storage). Capped at consumption — credit can never exceed actual
            usage.
        unit_amount:
          type: string
          title: Unit Amount
          description: >-
            Per-unit price applied to gross consumption and to the allowance
            credit.
        consumption_display_name:
          type: string
          minLength: 1
          title: Consumption Display Name
          description: Sub-line label for the gross consumption row (e.g. 'bytes gotten').
          default: Consumption
        allowance_display_name:
          type: string
          minLength: 1
          title: Allowance Display Name
          description: Sub-line label for the credit row (e.g. 'Up to 3x free egress').
          default: Allowance credit
      additionalProperties: false
      type: object
      required:
        - grouping_key
        - consumption_grouping_value
        - allowance_grouping_value
        - unit_amount
      title: MeteredAllowanceConfig
      description: >-
        Charges a per-unit rate on consumption above an allowance whose size is
        itself

        metered from usage in the same period. Both quantities come from a
        single billable

        metric, partitioned by `grouping_key`.


        The line item shows two sub-lines under one parent: the gross
        consumption row and

        a (negative) allowance credit row. The parent line equals the net
        charge, never

        negative — so adjustments, tax, prepaid credits, and rev rec all behave
        like any

        other usage line.


        Use cases: free egress proportional to bytes stored; free outbound
        bandwidth

        proportional to compute hours; free messages proportional to seat count;
        free

        output tokens proportional to input tokens.
    MinimumCompositeConfig:
      properties:
        minimum_amount:
          type: string
          title: Minimum Amount
          description: The minimum amount to apply
        prorated:
          type: boolean
          title: Prorated
          description: >-
            If true, subtotals from this price are prorated based on the service
            period
      additionalProperties: false
      type: object
      required:
        - minimum_amount
      title: MinimumCompositeConfig
      description: Configuration for minimum composite price
    PercentCompositeConfig:
      properties:
        percent:
          type: number
          maximum: 1
          exclusiveMinimum: 0
          title: Percent
          description: Fraction of the component subtotals to charge (0 < percent <= 1).
        minimum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Minimum Amount
          description: Minimum amount to charge. If unset, the fee is bounded below by 0.
        maximum_amount:
          oneOf:
            - type: string
            - type: 'null'
          title: Maximum Amount
          description: Maximum amount to charge. If unset, the fee has no upper bound.
        prorated:
          type: boolean
          title: Prorated
          description: >-
            If true, the minimum_amount is prorated based on the service period.
            The maximum_amount is an absolute cap (never prorated), and the
            percent applied to upstream subtotals is never prorated either.
      additionalProperties: false
      type: object
      required:
        - percent
      title: PercentCompositeConfig
      description: >-
        Configuration for a percent composite price.


        Charges ``percent`` of the sum of upstream subtotals matched by this

        price's composite filters. Optional ``minimum_amount`` and
        ``maximum_amount`` clamp the

        computed amount — leave both null for a pure pass-through percentage.


        Canonical bounded use case — service charge of the form

        "monthly fee = greater of X% of usage and $A, capped at $B":

            PercentCompositeConfig(
                percent=Decimal("0.08"),
                minimum_amount=MonetaryAmount(Decimal("5000")),
                maximum_amount=MonetaryAmount(Decimal("50000")),
            )

            upstream sum $0          → fee $5,000 (minimum_amount)
            upstream sum $50,000     → fee $5,000 (minimum_amount; 8% = $4K < minimum_amount)
            upstream sum $100,000    → fee $8,000 (within bounds)
            upstream sum $1,000,000  → fee $50,000 (maximum_amount)
    EventOutputConfig:
      properties:
        unit_rating_key:
          type: string
          minLength: 1
          title: Unit Rating Key
          description: The key in the event data to extract the unit rate from.
        grouping_key:
          oneOf:
            - type: string
            - type: 'null'
          title: Grouping Key
          description: >-
            An optional key in the event data to group by (e.g., event ID). All
            events will also be grouped by their unit rate.
        default_unit_rate:
          oneOf:
            - type: string
            - type: 'null'
          title: Default Unit Rate
          description: >-
            If provided, this amount will be used as the unit rate when an event
            does not have a value for the `unit_rating_key`. If not provided,
            events missing a unit rate will be ignored.
      additionalProperties: false
      type: object
      required:
        - unit_rating_key
      title: EventOutputConfig
    UnitWithMultiplierConfig:
      properties:
        unit_amount:
          type: string
          title: Unit Amount
          description: List price per unit, before the event's multiplier is applied.
        multiplier_key:
          type: string
          minLength: 1
          title: Multiplier Key
          description: >-
            Event property holding the multiplier applied to unit_amount (e.g.
            0.8 for a 20% discount). Events without a number between 0 and 1000
            with at most 12 decimal places are charged at unit_amount.
        display_name_key:
          type: string
          minLength: 1
          title: Display Name Key
          description: >-
            Event property holding the sub-line label for the event's rate (e.g.
            'Off-peak').
        default_display_name:
          type: string
          minLength: 1
          title: Default Display Name
          description: >-
            Sub-line label for list-price events that don't set
            display_name_key. Unlabeled events with another multiplier are
            labeled by their multiplier (e.g. '0.8× rate').
      additionalProperties: false
      type: object
      required:
        - unit_amount
        - multiplier_key
        - display_name_key
        - default_display_name
      title: UnitWithMultiplierConfig
      description: >-
        Unit pricing where each event carries its own price multiplier.


        Usage is grouped by the multiplier and display name event properties.
        Each group is

        charged `quantity × unit_amount × multiplier` and shown as its own
        sub-line, labeled

        with the display name from the event, so quantities stay in raw units
        while the

        amount reflects the discount (or premium) applied at event emission
        time.
    UnitConversionRateConfig:
      properties:
        conversion_rate_type:
          type: string
          enum:
            - unit
          title: Conversion Rate Type
        unit_config:
          $ref: '#/components/schemas/ConversionRateUnitConfig'
      additionalProperties: false
      type: object
      required:
        - conversion_rate_type
        - unit_config
      title: UnitConversionRateConfig
    TieredConversionRateConfig:
      properties:
        conversion_rate_type:
          type: string
          enum:
            - tiered
          title: Conversion Rate Type
        tiered_config:
          $ref: '#/components/schemas/ConversionRateTieredConfig'
      additionalProperties: false
      type: object
      required:
        - conversion_rate_type
        - tiered_config
      title: TieredConversionRateConfig
    CustomExpiration:
      properties:
        duration:
          type: integer
          title: Duration
        duration_unit:
          type: string
          enum:
            - day
            - month
          title: Duration Unit
      type: object
      required:
        - duration
        - duration_unit
      title: CustomExpiration
    UsageDiscount:
      properties:
        discount_type:
          type: string
          enum:
            - usage
          title: Discount Type
        applies_to_price_ids:
          oneOf:
            - items:
                type: string
              type: array
            - type: 'null'
          title: Applies To Price Ids
          description: >-
            List of price_ids that this discount applies to. For plan/plan phase
            discounts, this can be a subset of prices.
          examples:
            - - h74gfhdjvn7ujokd
              - 7hfgtgjnbvc3ujkl
        filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Filters
          description: The filters that determine which prices to apply this discount to.
        reason:
          oneOf:
            - type: string
            - type: 'null'
          title: Reason
        usage_discount:
          type: number
          title: Usage Discount
          description: >-
            Only available if discount_type is `usage`. Number of usage units
            that this discount is for
      type: object
      required:
        - discount_type
        - usage_discount
      title: UsageDiscount
    Tier:
      properties:
        first_unit:
          type: number
          title: First Unit
          description: Exclusive tier starting value
        last_unit:
          oneOf:
            - type: number
            - type: 'null'
          title: Last Unit
          description: >-
            Inclusive tier ending value. This value is null if and only if this
            is the last tier.
        unit_amount:
          type: string
          title: Unit Amount
          description: Amount per unit
      additionalProperties: false
      type: object
      required:
        - first_unit
        - unit_amount
      title: Tier
      description: Configuration for a single tier
    BulkTier:
      properties:
        maximum_units:
          oneOf:
            - type: number
            - type: 'null'
          title: Maximum Units
          description: Upper bound for this tier
        unit_amount:
          type: string
          title: Unit Amount
          description: Amount per unit
      additionalProperties: false
      type: object
      required:
        - unit_amount
      title: BulkTier
      description: Configuration for a single bulk pricing tier
    BulkWithFiltersTier:
      properties:
        tier_lower_bound:
          oneOf:
            - type: string
            - type: 'null'
          title: Tier Lower Bound
          description: The lower bound for this tier
        unit_amount:
          type: string
          title: Unit Amount
          description: Amount per unit
      additionalProperties: false
      type: object
      required:
        - unit_amount
      title: BulkWithFiltersTier
      description: Configuration for a single bulk pricing tier
    FilterRule:
      properties:
        property_key:
          type: string
          minLength: 1
          title: Property Key
          description: Event property key to filter on
        property_value:
          type: string
          minLength: 1
          title: Property Value
          description: Event property value to match
      additionalProperties: false
      type: object
      required:
        - property_key
        - property_value
      title: FilterRule
      description: Configuration for a single property filter
    MatrixValue:
      properties:
        unit_amount:
          type: string
          title: Unit Amount
          description: Unit price for the specified dimension_values
        scaling_factor:
          oneOf:
            - type: number
            - type: 'null'
          title: Scaling Factor
          description: Optional multiplier applied to rated quantity before unit_amount.
          deprecated: true
        dimension_values:
          items:
            oneOf:
              - type: string
              - type: 'null'
          type: array
          title: Dimension Values
          description: One or two matrix keys to filter usage to this Matrix value by
      additionalProperties: false
      type: object
      required:
        - unit_amount
        - dimension_values
      title: MatrixValue
      description: Configuration for a single matrix value
    TieredTotalThreshold:
      properties:
        threshold:
          type: string
          title: Threshold
        total_amount:
          type: string
          title: Total Amount
          description: Total amount for this threshold
      additionalProperties: false
      type: object
      required:
        - threshold
        - total_amount
      title: TieredTotalThreshold
      description: Configuration for a single threshold
    TieredPackageTierItem:
      properties:
        tier_lower_bound:
          type: string
          title: Tier Lower Bound
        per_unit:
          type: string
          title: Per Unit
          description: Price per package
      additionalProperties: false
      type: object
      required:
        - tier_lower_bound
        - per_unit
      title: TieredPackageTierItem
      description: Configuration for a single tier with business logic
    TieredPricingWithMinimumTierItem:
      properties:
        tier_lower_bound:
          type: string
          title: Tier Lower Bound
        unit_amount:
          type: string
          title: Unit Amount
          description: Per unit amount
        minimum_amount:
          type: string
          title: Minimum Amount
      additionalProperties: false
      type: object
      required:
        - tier_lower_bound
        - unit_amount
        - minimum_amount
      title: TieredPricingWithMinimumTierItem
      description: Configuration for a single tier
    GroupedTieredTier:
      properties:
        tier_lower_bound:
          type: string
          title: Tier Lower Bound
        unit_amount:
          type: string
          title: Unit Amount
          description: Per unit amount
      additionalProperties: false
      type: object
      required:
        - tier_lower_bound
        - unit_amount
      title: GroupedTieredTier
      description: Configuration for a single tier
    GroupedTieredMatrixTier:
      properties:
        dimension_value:
          type: string
          title: Dimension Value
          description: The dimension value this tier applies to
        tier_lower_bound:
          type: string
          title: Tier Lower Bound
        unit_amount:
          type: string
          title: Unit Amount
          description: Per unit amount
      additionalProperties: false
      type: object
      required:
        - dimension_value
        - tier_lower_bound
        - unit_amount
      title: GroupedTieredMatrixTier
      description: Configuration for a single tier scoped to a dimension value
    TieredPackageWithMinimumTierItem:
      properties:
        tier_lower_bound:
          type: string
          title: Tier Lower Bound
        per_unit:
          type: string
          title: Per Unit
        minimum_amount:
          type: string
          title: Minimum Amount
      additionalProperties: false
      type: object
      required:
        - tier_lower_bound
        - per_unit
        - minimum_amount
      title: TieredPackageWithMinimumTierItem
      description: Configuration for a single tier
    MatrixWithAllocationValueItem:
      properties:
        unit_amount:
          type: string
          title: Unit Amount
          description: Unit price for the specified dimension_values
        scaling_factor:
          oneOf:
            - type: string
            - type: 'null'
          title: Scaling Factor
          description: Optional multiplier applied to rated quantity before unit_amount.
          deprecated: true
        dimension_values:
          items:
            oneOf:
              - type: string
              - type: 'null'
          type: array
          title: Dimension Values
          description: >-
            One or two matrix keys to filter usage to this Matrix value by. For
            example, ["region", "tier"] could be used to filter cloud usage by a
            cloud region and an instance tier.
      additionalProperties: false
      type: object
      required:
        - unit_amount
        - dimension_values
      title: MatrixWithAllocationValueItem
      description: Configuration for a single matrix value
    TieredMatrixWithAllocationTier:
      properties:
        dimension_values:
          items:
            type: string
            minLength: 1
          type: array
          maxItems: 2
          minItems: 1
          title: Dimension Values
          description: The matrix cell this tier applies to, as one or two dimension values
        tier_lower_bound:
          type: string
          title: Tier Lower Bound
          description: >-
            Exclusive tier starting value. The tier runs up to and including the
            next bound configured for the same matrix cell.
        unit_amount:
          type: string
          title: Unit Amount
          description: Per unit amount
      additionalProperties: false
      type: object
      required:
        - dimension_values
        - tier_lower_bound
        - unit_amount
      title: TieredMatrixWithAllocationTier
      description: Configuration for a single tier scoped to one matrix cell
    MatrixCell:
      properties:
        first_dimension_value:
          type: string
          title: First Dimension Value
        second_dimension_value:
          oneOf:
            - type: string
            - type: 'null'
          title: Second Dimension Value
        unit_amount:
          type: string
          title: Unit Amount
      additionalProperties: false
      type: object
      required:
        - first_dimension_value
        - unit_amount
      title: MatrixCell
    ThresholdDiscountGroup:
      properties:
        description:
          oneOf:
            - type: string
            - type: 'null'
          title: Description
        cell_coordinates:
          type: string
          title: Cell Coordinates
          description: >-
            Semicolon-separated list of matrix cell coordinates targeted by this
            group. Each coordinate is `first,second` when the matrix has two
            dimensions, or just `first` for a single-dimension matrix. Example:
            `blue,circle;green,triangle`.
        threshold_amount:
          type: string
          title: Threshold Amount
        below_threshold_discount_percentage:
          type: string
          title: Below Threshold Discount Percentage
          description: >-
            Discount rate applied to spend at or below the threshold. Set to 0
            for no baseline discount.
        above_threshold_discount_percentage:
          type: string
          title: Above Threshold Discount Percentage
          description: Discount rate applied to spend above the threshold.
      additionalProperties: false
      type: object
      required:
        - cell_coordinates
        - threshold_amount
        - below_threshold_discount_percentage
        - above_threshold_discount_percentage
      title: ThresholdDiscountGroup
    TieredWithProrationTier:
      properties:
        tier_lower_bound:
          type: string
          title: Tier Lower Bound
          description: Inclusive tier starting value
        unit_amount:
          type: string
          title: Unit Amount
          description: Amount per unit
      additionalProperties: false
      type: object
      required:
        - tier_lower_bound
        - unit_amount
      title: TieredWithProrationTier
      description: Configuration for a single tiered with proration tier
    BulkTierWithProration:
      properties:
        tier_lower_bound:
          oneOf:
            - type: string
            - type: 'null'
          title: Tier Lower Bound
          description: The lower bound for this tier
        unit_amount:
          type: string
          title: Unit Amount
          description: Cost per unit
      additionalProperties: false
      type: object
      required:
        - unit_amount
      title: BulkTierWithProration
      description: Configuration for a single bulk pricing tier with proration
    GroupedWithMeteredMinimumScalingFactorItem:
      properties:
        scaling_value:
          type: string
          title: Scaling Value
        scaling_factor:
          type: string
          title: Scaling Factor
      additionalProperties: false
      type: object
      required:
        - scaling_value
        - scaling_factor
      title: GroupedWithMeteredMinimumScalingFactorItem
      description: Configuration for a scaling factor
    GroupedWithMeteredMinimumUnitAmountItem:
      properties:
        pricing_value:
          type: string
          title: Pricing Value
        unit_amount:
          type: string
          title: Unit Amount
          description: Per unit amount
      additionalProperties: false
      type: object
      required:
        - pricing_value
        - unit_amount
      title: GroupedWithMeteredMinimumUnitAmountItem
      description: Configuration for a unit amount
    MatrixWithDisplayNameUnitAmountItem:
      properties:
        display_name:
          type: string
          title: Display Name
          description: Display name for this dimension value
        dimension_value:
          type: string
          title: Dimension Value
          description: The dimension value
        unit_amount:
          type: string
          title: Unit Amount
          description: Per unit amount
      additionalProperties: false
      type: object
      required:
        - display_name
        - dimension_value
        - unit_amount
      title: MatrixWithDisplayNameUnitAmountItem
      description: Configuration for a unit amount item
    GroupedTieredPackageTierItem:
      properties:
        tier_lower_bound:
          type: string
          title: Tier Lower Bound
        per_unit:
          type: string
          title: Per Unit
          description: Per package
      additionalProperties: false
      type: object
      required:
        - tier_lower_bound
        - per_unit
      title: GroupedTieredPackageTierItem
      description: Configuration for a single tier
    MaxGroupTieredTierItem:
      properties:
        tier_lower_bound:
          type: string
          title: Tier Lower Bound
        unit_amount:
          type: string
          title: Unit Amount
          description: Per unit amount
      additionalProperties: false
      type: object
      required:
        - tier_lower_bound
        - unit_amount
      title: MaxGroupTieredTierItem
      description: Configuration for a single tier
    ScalableMatrixWithUnitScalingFactor:
      properties:
        first_dimension_value:
          type: string
          title: First Dimension Value
        second_dimension_value:
          oneOf:
            - type: string
            - type: 'null'
          title: Second Dimension Value
        scaling_factor:
          type: string
          title: Scaling Factor
      additionalProperties: false
      type: object
      required:
        - first_dimension_value
        - scaling_factor
      title: ScalableMatrixWithUnitScalingFactor
      description: Configuration for a single matrix scaling factor
    ScalableMatrixWithTieredTierEntry:
      properties:
        tier_lower_bound:
          type: string
          title: Tier Lower Bound
        unit_amount:
          type: string
          title: Unit Amount
      additionalProperties: false
      type: object
      required:
        - tier_lower_bound
        - unit_amount
      title: ScalableMatrixWithTieredTierEntry
      description: Configuration for a single tier entry with business logic
    ScalableMatrixWithTieredScalingFactor:
      properties:
        first_dimension_value:
          type: string
          title: First Dimension Value
        second_dimension_value:
          oneOf:
            - type: string
            - type: 'null'
          title: Second Dimension Value
        scaling_factor:
          type: string
          title: Scaling Factor
      additionalProperties: false
      type: object
      required:
        - first_dimension_value
        - scaling_factor
      title: ScalableMatrixWithTieredScalingFactor
      description: Configuration for a single matrix scaling factor
    CumulativeGroupedBulkDimensionValue:
      properties:
        tier_lower_bound:
          type: string
          title: Tier Lower Bound
          description: Tier lower bound
        grouping_key:
          type: string
          minLength: 1
          title: Grouping Key
          description: Grouping key value
        unit_amount:
          type: string
          title: Unit Amount
          description: Unit amount for this combination
      additionalProperties: false
      type: object
      required:
        - tier_lower_bound
        - grouping_key
        - unit_amount
      title: CumulativeGroupedBulkDimensionValue
      description: Configuration for a dimension value entry
    DailyCreditAllowanceMatrixValue:
      properties:
        unit_amount:
          type: string
          title: Unit Amount
          description: >-
            Credits charged per unit of usage matching the specified
            dimension_values
        dimension_values:
          items:
            oneOf:
              - type: string
              - type: 'null'
          type: array
          title: Dimension Values
          description: >-
            One or two matrix keys to filter usage to this value by. For
            example, ["model"] could be used to apply a different credit rate to
            each AI model.
      additionalProperties: false
      type: object
      required:
        - unit_amount
        - dimension_values
      title: DailyCreditAllowanceMatrixValue
      description: Per-dimension credit price for the daily credit allowance model.
    ConversionRateUnitConfig:
      properties:
        unit_amount:
          type: string
          title: Unit Amount
          description: Amount per unit of overage
      additionalProperties: false
      type: object
      required:
        - unit_amount
      title: ConversionRateUnitConfig
    ConversionRateTieredConfig:
      properties:
        tiers:
          items:
            $ref: '#/components/schemas/ConversionRateTier'
          type: array
          title: Tiers
          description: >-
            Tiers for rating based on total usage quantities into the specified
            tier
      additionalProperties: false
      type: object
      required:
        - tiers
      title: ConversionRateTieredConfig
    ConversionRateTier:
      properties:
        first_unit:
          type: number
          title: First Unit
          description: Exclusive tier starting value
        last_unit:
          oneOf:
            - type: number
            - type: 'null'
          title: Last Unit
          description: >-
            Inclusive tier ending value. If null, this is treated as the last
            tier
        unit_amount:
          type: string
          title: Unit Amount
          description: Amount per unit of overage
      additionalProperties: false
      type: object
      required:
        - first_unit
        - unit_amount
      title: ConversionRateTier
  securitySchemes:
    APIKeyAuth:
      type: http
      description: API Keys can be issued in the Orb's web application.
      scheme: bearer

````

This documentation is built and hosted on [Mintlify](https://mintlify.com), a developer documentation platform.