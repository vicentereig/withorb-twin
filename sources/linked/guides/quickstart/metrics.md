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

# Create a billable metric

Now that we have usage events in Orb, the next step is to decide how to use them.

A billable metric defines an aggregation over usage events — it's a query definition that Orb maintains for the relevant customers as new events stream in. In more technical terms, Orb maintains a materialized aggregate over your event datastream.

> [!NOTE]
>
> **Why query-based metrics matter:** Because metrics are queries (not pre-aggregated counters), you can create a new metric today and Orb instantly calculates it across all historical usage—no re-ingestion required. Product teams can experiment with different billing models, Finance can create retroactive metrics for analysis, and Engineering never needs to rebuild pipelines when pricing strategy changes.

## Simple count

To get started, let’s create a billable metric that just counts all the events you’ve ingested.

1. Navigate to the [metric creation page](https://app.withorb.com/metrics/new) by clicking "Usage" in the left sidebar and then "+ New metric" on the "Billable metrics" tab.
2. Select "Simple event filters"
3. Update the `event_name` filter to "matches any value".
4. Click "Preview" to see a sample of usage events — here, you’ll see the events you’ve ingested into your account.
5. Click "Next" and ensure the calculation type is set to "Count"
6. Click "Next", and enter "Count all events" for the name.
7. Under "Item", fill in "Count" then click "Publish".

![Simple Count](https://mintcdn.com/orb-9bba378a/w7VuLoqrCaLK7or4/images/simple_count_metric.png?fit=max\&auto=format\&n=w7VuLoqrCaLK7or4\&q=85\&s=f25d9450554e1928447625f4d4408b40)

Although we aren't going to do this yet, when you associate a Price to this metric (which will determine how to charge for the constantly updating aggregate value),
you'll assign a price cadence. The cadence determines the time period over which this metric is evaluated (e.g. "Monthly" means we evaluate the metric over the last month of usage events every month),
and also determines how often this price will charge for the duration of the subscription.

The "Price model" determines how Orb turns the output of the billable metric into an amount to charge the customer.

## Refining your metric

We’ve now created a billable metric, so now let’s start tuning the attributes of the metric. With these attributes, you’ll be able to refine your metric to meet the needs of your business.

A billable metric is composed of **filters** and an **analysis** function. Filters enable you to only consider the events relevant to your metric. The analysis determines how Orb turns all of the filtered events into a single number. The "Count all events" metric didn’t filter out any events and the analysis was just a count.

Let’s create a new metric that filters to a single event name and counts the distinct values of an event property you’ve ingested:

1. Navigate to the metric creation page under "+ New metric" > "Simple event filters".
2. Update the `event_name` filter to match a single event name. If you don’t remember which events you’ve ingested, feel free to preview with a "matches any value" filter and pick one.
3. Once selected, hit "Next" to proceed to the next page.
4. Update the "Calculation" to "Unique".
5. Set "Over property" to a property you’ve ingested where there are multiple distinct values.
6. The "Sample events" pane will automatically update when you set this property.
7. Click "Next", and name the metric "Count distinct".
8. Under "Item", fill in "Count distinct" then click "Publish".

This metric, unlike "Count all events", depends on the values in the usage events you’ve ingested. Usage events that don’t match the `event_name` you selected will not be considered in the analysis. The output of the analysis will depend on the values of the property you selected.

> [!NOTE]
>
> Note that you’ll never need to explicitly include a filter for the customer or time range, because Orb will always include those filters when evaluating a metric in the relevant context. For example, based on the plan in which the metric is used, the same billable metric may be evaluated over a monthly
> or quarterly time range.

Now that we’ve gone over the basics of metric creation, you can create a metric to support your business’s billing needs. You can create multiple metrics with different analyses over the same event stream, enabling you to change the way you charge without ingesting new events.

## Advanced metrics

### Computed properties

If you want to aggregate over a transformation of properties in your usage events, Orb supports computed properties. When defining the aggregation for your metric, instead of selecting an event property, select "Computed property…" at the top of the list. This will open an editor where you can define the transformation.

For example, if you provided file storage as part of your offering and wanted to charge for megabytes downloaded, but your event property is `bytes_downloaded`, you could use a computed property: `bytes_downloaded / 1000000`. Conditional expressions are also supported, so if you wanted to charge double for fast downloads (denoted by `download_speed: fast` in the event properties), you might configure the following computed property:

![Computed property](https://mintcdn.com/orb-9bba378a/TFjsittdTxe63RXZ/images/computed_property.png?fit=max\&auto=format\&n=TFjsittdTxe63RXZ\&q=85\&s=eb9d20783e7e38d34b0beaa923d43c85)

### Custom SQL

Although the basic Orb interface allows you to configure metrics with a series of conditional statements and some preset analysis functions, you may want to define a metric that is more complex. Just as with the basic definitions, Orb automatically parses the SQL you provide and appends the filters for a specific customer and timeframe when evaluating the metric in the context of a subscription.

Orb’s web application allows you to switch to SQL, exposing the underlying custom SQL editor. You can do this by clicking the "Convert to SQL" button during the data aggregation step or by selecting a "Custom SQL query" at the beginning of the metric creation flow.

In the SQL editor, you can define a query over the table `events`. For example, counting all events would look like:

```
SELECT COUNT(1) FROM events
```

You also have access to all of the properties from the usage events you’ve ingested. You can filter and aggregate over them as if they were columns on the `events` table. For example, if a file storage company wanted to charge for the number of distinct file paths downloaded more than 100 times, they could use the following metric:

```
SELECT COUNT(1)
FROM (
  SELECT COUNT(1) as c
  FROM events
  WHERE event_name = 'download'
  GROUP BY file_path
)
WHERE c > 100
```

Downstream of your metric definition, Orb supports all billing features, even if your metric contains complex aggregations and subqueries. You’ll get the same robust pricing functionality and usage visualizations as you’d get with simple metrics.

Congratulations! You’ve successfully set up billable metrics and are able to create new metrics as your business needs evolve. You’re now ready to build the product catalog that ties pricing to your metric.


This documentation is built and hosted on [Mintlify](https://mintlify.com), a developer documentation platform.