# Alternate interfaces to the same state

## MCP

[Orb's hosted MCP server](https://docs.withorb.com/api-reference/mcp-server) uses Streamable HTTP at `https://mcp.withorb.com/mcp` with OAuth or a scoped bearer key. The [tool inventory](mcp.tsv) contains 114 names in the guide. Each matches one OpenAPI operation ID after replacing hyphens with underscores. This is a proposed dispatch map. The guide does not establish a complete versioned tool schema or guarantee that tool discovery always returns this exact set.

* Route tools through the same account, permissions, quotas, state and error handling as REST. Map a POST tool's `idempotency_key` to the HTTP header. Convert documented bracket filters such as `created_at[gte]` to the tool argument `created_at_gte`.
* Search events by ingested IDs over at most 30 days. Exclude ingest, amendment and deprecation from the tool surface. Event search and price evaluation can be permitted under read access.
* Return API status and error body on failure. Around 1 MB per result, expect a tool error directing clients to narrow the filter or page. The precise byte threshold and encoding need a capture.
* Proposed gate for an optional local adapter — discover tools with a scoped key, create via REST, fetch via tool, perform an authorized mutation by tool, then verify by REST. Test denial without changing permissions mid-request. Measure whether tools are hidden or fail on invocation before specifying that detail.

## Summary and cost projections

[Summary lists](https://docs.withorb.com/api-reference/summary-lists) preserve the full list's filters, ordering and pagination. Compare ordered IDs across all pages. Route static `/summary` paths ahead of dynamic IDs.

| Read | Contract to test |
|---|---|
| GET /v1/subscriptions/summary | Return ID, name, status, start, end, creation time, metadata and references to plan and customer. Omit interval history and full billing configuration. |
| GET /v1/invoices/summary | Omit line items, subtotal, discounts, minimums and maximums. Compare the summary shape to the corresponding standard webhook. |
| Subscription or customer costs by supported ID | [Orb-Enable](https://docs.withorb.com/api-reference/costs-response-options) accepts `minified_costs,nonzero_price_costs`. The first sets nested price to null and retains price_id. The second removes a per-price entry only when quantity, subtotal and total are all zero in that timeframe. |

Test the four cost flag combinations against the same snapshot. A fully discounted positive quantity survives filtering. A zero-quantity entry with a nonzero amount also survives. Verify null versus omission at the JSON level before SDK parsing.

## Cached reads

[Cached responses](https://docs.withorb.com/api-reference/cached-responses) cover subscription usage and costs, customer costs, credits and ledger by internal or external customer ID, upcoming invoice and individual invoice reads. Avoid assuming support on similarly named paths such as credits/balance. Default reads prioritize freshness. With `Orb-Cache-Control: cache`, a 200 includes `Orb-Cache-Updated-At` in ISO format. Optional integer `Orb-Cache-Max-Age-Seconds` limits tolerated staleness. A current result can report the present time even if it was computed earlier.

**Proposed test.** Prime the cache. Hold refresh jobs, ingest usage, then compare an explicitly cached request with a fresh read and a request beyond its tolerated stale interval. Release refresh and compare again. Repeat after changing the subscription and after a prepaid balance adjustment. Track invalidation by customer and segregate account, mode, permissions, filters, time window and projections. A cached result may already be fresh. Do not require a stale response or a fixed refresh delay in a live recording. Do require that the cached path cannot change billing inputs.
