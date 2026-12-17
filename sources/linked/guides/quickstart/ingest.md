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

# Ingest events

## What's in an event?

An event is a primitive in Orb and is the basis for any usage-based pricing in your strategy. [Unlike subscription billing providers](https://www.withorb.com/blog/metered-billing-vs-usage-based-billing-what-are-the-key-differences) which provide metered billing, usage reporting in Orb isn’t simply a single aggregate value that the system consumes periodically and multiplies with a price amount.

Orb's events model makes it easy to send in a raw stream of data, and allows you to construct queries on that stream in the product. Not only is sending in a set of raw events less upfront work for you and your team, it avoids re-integration when your billing strategy changes.

> [!TIP]
>
> Think of events as the rows in a database table. Once you've ingested events, you configure queries ("billable metrics") over those rows, which are automatically materialized by Orb as new events stream in.
>
> Customers typically send hundreds or thousands of events a minute to Orb, which prevents your team from maintaining expensive aggregation data infrastructure.

> [!NOTE]
>
> **Why immutable events matter:** Unlike streaming aggregation systems that lock billing logic at ingestion time, Orb's immutable event store enables cross-functional flexibility. Engineering sends raw events once. Product defines and iterates on metrics without re-ingestion. Finance gets complete audit trails showing how every charge originated. Sales can apply backdated contract pricing to historical usage.

You'll want to put thought into designing your events, but let's get a couple events into the platform right away.

## Ingesting your first event

To get the ball rolling, we'll use Orb's batch events API to ingest two example events.
First, we’ll need an API key so Orb can ingest events into your account.
Orb’s API uses `Bearer` token authentication.
To start, ensure that you're in Test Mode and create an API key for testing from [Developers → API keys](https://app.withorb.com/api-keys) in the Orb webapp.

Even though you haven't set up any customers in Orb just yet, we can still start
sending in some events.

Events in Orb must be tagged with a timestamp, so let's first get the current
time as an ISO 8601 string. In your terminal, run:

```bash theme={null}
date -u +"%Y-%m-%dT%H:%M:%SZ"
```

This should return something like `2023-02-20T00:00:00Z`, which is an ISO formatted current timestamp. Copy this value so we can use it in the next step.

Paste the following cURL command into your terminal, replacing the `<TOKEN>` with your copied API token and `<TIMESTAMP>` with the timestamp you just generated.

```bash theme={null}
curl --location --request POST 'https://api.withorb.com/v1/ingest' \
--header 'Authorization: Bearer <TOKEN>' \
--header 'Content-Type: application/json' \
--data-raw '{
    "events": [
        {
            "idempotency_key": "ingesting-events-guide-1",
            "external_customer_id": "demo_customer",
            "event_name": "function_compute",
            "properties": {
                "app_id": "DO1X6mLzDPa7",
                "execution_ms": 55737,
                "function_id": "hLvenfMutA5j",
                "provisioned_memory_gb": 8
            },
            "timestamp": "<TIMESTAMP>"
        },
        {
            "idempotency_key": "ingesting-events-guide-2",
            "external_customer_id": "demo_customer",
            "event_name": "function_compute",
            "properties": {
                "app_id": "aMwoQ3ldnJXA",
                "execution_ms": 23647,
                "function_id": "g6OidvuWCvT8",
                "provisioned_memory_gb": 8
            },
            "timestamp": "<TIMESTAMP>"
        }
    ]}'
```

In response, you’ll see:

```json theme={null}
{
  "validation_failed": []
}
```

As that response suggests, both events (which are identified by their idempotency keys) passed validation and were accepted with no errors.

To see these events in Orb, open your test mode account and go to **Usage** > **Events**. You should see rows in the table that correspond to these two events. If you click in for more details, you'll see a timeline of what processing Orb has done on these events— for now, they don't match any real customers in the platform so you'll just see that they've been ingested at the relevant timestamp.

![Events tab](https://mintcdn.com/orb-9bba378a/2A5OiQ38Rzt8eVDS/images/events-tab-timeline.png?fit=max\&auto=format\&n=2A5OiQ38Rzt8eVDS\&q=85\&s=a9e786444a9eefbe5e7d8edd87827a59)

Before we move on, let's just run that same cURL command one more time to see what happens! With this second run, you'll get the same response and no errors. However, if you check the Events tab again, you'll still see only two events.
Because these events share idempotency keys with events that were already ingested, Orb deduplicates them. This idempotency property is a very important part of building a billing events pipeline. You want to make sure you never double count the same usage!
We'll dive deeper into this in the sections below.

## The event schema

As you can tell from our example above, you don't need to do any setup to start sending in events. Orb doesn't
require you to declare your event schema upfront or have your event body conform to a specific shape.

Only the following restrictions apply:

* Each event must contain a few first-class fields, including an `idempotency_key` (for deduplication), a customer identifier (for attribution), and a timestamp (to assign the event to an appropriate billing period).
* Events also have a schema-less dictionary of key/value pairs. The values in these pairs must be primitives (numbers, strings, or booleans) with no nesting allowed - arrays and objects are not permitted. Numeric values must be between `-9223372036854775808` and `9223372036854775807`.

> [!NOTE]
>
> An **idempotency key** helps Orb determine which events are conceptually duplicates and should not be ingested multiple times.
> After all, in normal use, you may have lots of events that look exactly the same to Orb but you do want to count them multiple times!
>
> Idempotency keys should therefore be unique to the 'occurrence' or the action in your product. For example, if every transaction in your system has a corresponding UUID, you can use that UUID as the idempotency key. If you're ingesting events from a database, you can use the primary key of the table as the idempotency key.
>
> Note that idempotency key deduplication is guaranteed only during the [grace period](https://docs.withorb.com/events-and-metrics/reporting-errors.md#reporting-grace-period) window.

## Types of events

Typically, events map to one of the following:

1. User action: When a user triggers an action in your application, you may want to send an event to capture a record of it. Depending on your use case, this might capture a user login, file download, triggered verification, or a refreshed dashboard.
2. Background task: In many cases, a user action will trigger an asynchronous task that executes in the background. For example, you might log an event every time a job finishes, an image is processed, or a model is trained.
3. Regular heartbeat: Especially if you’re an infrastructure provider, you may want to send an event over a regular time interval that indicates that a resource is active, alongside any metadata over that timeframe.

## Productionizing your events pipeline

Orb offers plenty of different ways to send in data, ranging from the direct API integration to solutions that involve regular exports from your existing data warehouse via cloud storage like S3.

To learn in more detail about these approaches and dive into event ingestion, check out the [ingestion guide](https://docs.withorb.com/events-and-metrics/event-ingestion.md).


This documentation is built and hosted on [Mintlify](https://mintlify.com), a developer documentation platform.