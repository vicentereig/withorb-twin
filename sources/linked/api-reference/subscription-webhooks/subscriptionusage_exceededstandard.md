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

# Subscription usage exceeded (standard payload)

> Issued when a billable metric in a subscription exceeds a pre-configured quantity threshold.

What an endpoint configured for standard payloads receives: `subscription` is a summary rather than the full resource. Other endpoints receive the [expanded payload](/api-reference/subscription-webhooks/subscriptionusage_exceeded).



## OpenAPI

````yaml /api-reference/orb-openapi.json webhook subscription.usage_exceeded.standard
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
  subscription.usage_exceeded.standard:
    post:
      tags:
        - Subscription webhooks
      summary: subscription.usage_exceeded.standard
      description: >-
        Issued when a billable metric in a subscription exceeds a pre-configured
        quantity threshold.


        What an endpoint configured for standard payloads receives:
        `subscription` is a summary rather than the full resource. Other
        endpoints receive the [expanded
        payload](/api-reference/subscription-webhooks/subscriptionusage_exceeded).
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
              $ref: '#/components/schemas/UsageThresholdStandardWebhookEventMessage'
        required: true
      responses:
        2XX:
          description: Any 2xx acknowledges receipt.
      security: []
components:
  schemas:
    UsageThresholdStandardWebhookEventMessage:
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
            - subscription.usage_exceeded
          description: The event this payload describes.
        payload_style:
          type: string
          enum:
            - expanded
            - standard
          description: >-
            The serialization style this payload was rendered in, as configured
            on the endpoint.
        subscription:
          $ref: '#/components/schemas/SubscriptionSummary'
        properties:
          $ref: '#/components/schemas/UsageThresholdWebhookEventProperties'
      type: object
      required:
        - id
        - created_at
        - type
        - payload_style
        - subscription
        - properties
      title: UsageThresholdStandardWebhookEventMessage
      description: >-
        Issued when a billable metric in a subscription exceeds a pre-configured
        quantity threshold.
      x-orb-webhook-event: subscription.usage_exceeded
    SubscriptionSummary:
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
        id:
          type: string
          title: Id
          examples:
            - VDGsT23osdLb84KD
        status:
          type: string
          enum:
            - active
            - ended
            - upcoming
          title: Status
        name:
          type: string
          title: Name
          description: The name of the subscription.
        start_date:
          type: string
          format: date-time
          title: Start Date
          description: The date Orb starts billing for this subscription.
        end_date:
          oneOf:
            - type: string
              format: date-time
            - type: 'null'
          title: End Date
          description: The date Orb stops billing for this subscription.
        created_at:
          type: string
          format: date-time
          title: Created At
        plan:
          oneOf:
            - $ref: '#/components/schemas/PlanMinified'
            - type: 'null'
        customer:
          $ref: '#/components/schemas/CustomerMinified'
      type: object
      required:
        - metadata
        - id
        - status
        - name
        - start_date
        - end_date
        - created_at
        - plan
        - customer
      title: SubscriptionSummary
      description: >-
        A subscription's own fields, with its plan and customer as references,
        as listed by List subscription summaries

        and carried in standard webhook payloads. Fetch the subscription for its
        price intervals, billing periods, plan

        phases and other derived fields.
    UsageThresholdWebhookEventProperties:
      properties:
        billable_metric_id:
          type: string
          title: Billable Metric Id
        timeframe_start:
          type: string
          format: date-time
          title: Timeframe Start
        timeframe_end:
          type: string
          format: date-time
          title: Timeframe End
        quantity_threshold:
          oneOf:
            - type: number
            - type: 'null'
          title: Quantity Threshold
        evaluated_quantity:
          oneOf:
            - type: number
            - type: 'null'
          title: Evaluated Quantity
        alert_configuration:
          $ref: '#/components/schemas/AlertJsonDump'
      type: object
      required:
        - billable_metric_id
        - timeframe_start
        - timeframe_end
        - quantity_threshold
        - evaluated_quantity
        - alert_configuration
      title: UsageThresholdWebhookEventProperties
    PlanMinified:
      properties:
        id:
          oneOf:
            - type: string
            - type: 'null'
          title: Id
          examples:
            - m2t5akQeh2obwxeU
        external_plan_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Plan Id
          description: >-
            An optional user-defined ID for this plan resource, used throughout
            the system as an alias for this Plan. Use this field to identify a
            plan by an existing identifier in your system.
          examples:
            - m2t5akQeh2obwxeU
        name:
          oneOf:
            - type: string
            - type: 'null'
          title: Name
          examples:
            - Example plan
        billing_entity_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Billing Entity Id
          description: The id of the default billing entity of this plan.
      type: object
      required:
        - id
        - external_plan_id
        - name
      title: PlanMinified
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
    AlertJsonDump:
      properties:
        id:
          type: string
          title: Id
          description: Also referred to as alert_id in this documentation.
          examples:
            - XuxCbt7x9L82yyeF
        type:
          oneOf:
            - type: string
              enum:
                - credit_balance_depleted
                - credit_balance_dropped
                - credit_balance_recovered
            - type: string
              enum:
                - usage_exceeded
                - cost_exceeded
                - spend_exceeded
            - type: string
              enum:
                - license_balance_threshold_reached
          title: Type
          description: The type of alert. This must be a valid alert type.
          examples:
            - >-
              "usage_exceeded", "cost_exceeded", "credit_balance_depleted",
              "credit_balance_recovered", or "credit_balance_dropped"
        created_at:
          type: string
          format: date-time
          title: Created At
          description: The creation time of the resource in Orb.
        enabled:
          type: boolean
          title: Enabled
          description: Whether the alert is enabled or disabled.
        thresholds:
          oneOf:
            - items:
                $ref: '#/components/schemas/ThresholdJsonDump'
              type: array
            - type: 'null'
          title: Thresholds
          description: >-
            The thresholds that define the conditions under which the alert will
            be triggered.
        customer:
          oneOf:
            - $ref: '#/components/schemas/CustomerMinified'
            - type: 'null'
          description: The customer the alert applies to.
        plan:
          oneOf:
            - $ref: '#/components/schemas/PlanMinifiedWithVersion'
            - type: 'null'
          description: The plan the alert applies to.
        subscription:
          oneOf:
            - $ref: '#/components/schemas/SubscriptionMinified'
            - type: 'null'
          description: The subscription the alert applies to.
        metric:
          oneOf:
            - $ref: '#/components/schemas/BillableMetricMinified'
            - type: 'null'
          description: The metric the alert applies to.
        license_type:
          oneOf:
            - $ref: '#/components/schemas/LicenseTypeMinified'
            - type: 'null'
          description: >-
            The license type the alert applies to. Only present for license
            alerts.
        currency:
          oneOf:
            - type: string
            - type: 'null'
          title: Currency
          description: >-
            The name of the currency the credit balance or invoice cost is
            denominated in.
        grouping_keys:
          oneOf:
            - items:
                type: string
              type: array
            - type: 'null'
          title: Grouping Keys
          description: >-
            The property keys to group cost alerts by. Only present for cost
            alerts with grouping enabled.
        price_filters:
          oneOf:
            - items:
                $ref: '#/components/schemas/PriceFilter'
              type: array
            - type: 'null'
          title: Price Filters
          description: >-
            Filters scoping which prices are included in spend and grouped cost
            alert evaluation. Alerts use the price_id, item_id, and price_type
            fields only; the alert's pricing unit is reported by currency.
        threshold_overrides:
          oneOf:
            - items:
                $ref: '#/components/schemas/ThresholdOverrideJsonDump'
              type: array
            - type: 'null'
          title: Threshold Overrides
          description: >-
            Per-group threshold overrides. Each override maps a specific
            combination of grouping_keys values to a replacement threshold list.
            Only present for grouped cost alerts that have at least one
            override.
        balance_alert_status:
          oneOf:
            - items:
                $ref: '#/components/schemas/BalanceAlertStatusJsonDump'
              type: array
            - type: 'null'
          title: Balance Alert Status
          description: >-
            The current status of the alert. This field is only present for
            credit balance alerts.
      type: object
      required:
        - id
        - type
        - created_at
        - enabled
        - thresholds
        - customer
        - plan
        - subscription
        - metric
        - currency
      title: AlertJsonDump
      description: >-
        [Alerts within Orb](/product-catalog/configuring-alerts) monitor
        spending,

        usage, or credit balance and trigger webhooks when a threshold is
        exceeded.


        Alerts created through the API can be scoped to either customers or
        subscriptions.
    ThresholdJsonDump:
      properties:
        value:
          type: string
          title: Value
          description: >-
            The value at which an alert will fire. For credit balance alerts,
            the alert will fire at or below this value. For usage and cost
            alerts, the alert will fire at or above this value.
      type: object
      required:
        - value
      title: ThresholdJsonDump
      description: >-
        Thresholds are used to define the conditions under which an alert will
        be triggered.
    PlanMinifiedWithVersion:
      properties:
        id:
          oneOf:
            - type: string
            - type: 'null'
          title: Id
          examples:
            - m2t5akQeh2obwxeU
        external_plan_id:
          oneOf:
            - type: string
            - type: 'null'
          title: External Plan Id
          description: >-
            An optional user-defined ID for this plan resource, used throughout
            the system as an alias for this Plan. Use this field to identify a
            plan by an existing identifier in your system.
          examples:
            - m2t5akQeh2obwxeU
        name:
          oneOf:
            - type: string
            - type: 'null'
          title: Name
          examples:
            - Example plan
        billing_entity_id:
          oneOf:
            - type: string
            - type: 'null'
          title: Billing Entity Id
          description: The id of the default billing entity of this plan.
        plan_version:
          type: string
          title: Plan Version
      type: object
      required:
        - id
        - external_plan_id
        - name
        - plan_version
      title: PlanMinifiedWithVersion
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
    BillableMetricMinified:
      properties:
        id:
          type: string
          title: Id
      type: object
      required:
        - id
      title: BillableMetricMinified
    LicenseTypeMinified:
      properties:
        id:
          type: string
          title: Id
      type: object
      required:
        - id
      title: LicenseTypeMinified
      description: Minified license type for alert serialization.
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
    ThresholdOverrideJsonDump:
      properties:
        group_keys:
          oneOf:
            - items:
                type: string
              type: array
            - type: 'null'
          title: Group Keys
          description: >-
            The subset of the alert's grouping_keys this override binds. Null
            when the override targets one exact group across every grouping key.
        group_values:
          items:
            type: string
          type: array
          title: Group Values
          description: >-
            The values identifying this group, ordered to match group_keys when
            set and the alert's grouping_keys otherwise.
        thresholds:
          items:
            $ref: '#/components/schemas/ThresholdJsonDump'
          type: array
          title: Thresholds
          description: >-
            The thresholds applied to this group. An empty list means the group
            is silenced.
      type: object
      required:
        - group_values
        - thresholds
      title: ThresholdOverrideJsonDump
      description: |-
        A per-group threshold override on a grouped cost alert.

        An empty `thresholds` list means the group is silenced (never fires).
        A non-empty list fully replaces the default thresholds for that group.
    BalanceAlertStatusJsonDump:
      properties:
        threshold_value:
          type: string
          title: Threshold Value
          description: The value of the threshold that defines the alert status.
        in_alert:
          type: boolean
          title: In Alert
          description: Whether the alert is currently in-alert or not.
      type: object
      required:
        - threshold_value
        - in_alert
      title: BalanceAlertStatusJsonDump
      description: >-
        Alert status is used to determine if an alert is currently in-alert or
        not.
  securitySchemes:
    APIKeyAuth:
      type: http
      description: API Keys can be issued in the Orb's web application.
      scheme: bearer

````

This documentation is built and hosted on [Mintlify](https://mintlify.com), a developer documentation platform.