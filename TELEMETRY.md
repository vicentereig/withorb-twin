# Inspect queued billing with local OpenTelemetry

Capture is off by default. For a synthetic run, pass `--control DIR --telemetry PATH` to the binary. Choose a new control directory and a fresh JSONL file in a trusted local directory. With the [private controls](DEVELOPMENT.md#private-runtime-controls), initialize the scope with `settings.execution.mode` set to `queued`. The process starts its own trace and metric providers after installing the offline policy. Inline runs skip capture. No collector, outbound connection or environment setup is required.

The service creates the file with mode 0600 and refuses to overwrite an existing destination. Setup failure leaves billing available with capture disabled. Use a fresh path for each restart and the same `--database` file to continue pending traces. Capture settings stay outside the fixture fingerprint.

## Read the file

Send the scoped private command `{"op":"telemetry_flush"}` before inspecting the final records. Check all three reply fields. `enabled` confirms initialization. `flushed` confirms collection and the writer barrier. A positive `dropped` count reports lost records since process start, even if a later flush succeeds.

Find a trace ID in `inspect.pending[].trace_id` or `inspect.queue.events[].job.trace_id`. These optional fields contain only the validated trace ID. To follow the full chain across files, set `TRACE_ID` and run

```sh
jq -c --arg id "$TRACE_ID" 'select(.type == "span" and
  (.trace_id == $id or any(.links[]; .trace_id == $id))) |
  {name,trace_id,span_id,parent_span_id,attributes,events,links}' first.jsonl second.jsonl
```

The SDK collects metrics every five seconds and on flush. Counters and histograms are cumulative within one process. Read the latest point per name and label set. Summing successive snapshots would count earlier work multiple times. To inspect the queue over time, run

```sh
jq -c 'select(.type == "metric" and (.name | startswith("orb.queue.") or . == "orb.workers.active")) |
  [.unix_ms,.name,.labels,.value]' first.jsonl
```

## Follow a job

* A committed HTTP batch or the accepted chunks of one S3 transaction produce an `accept` span. Request replays, rejected batches and rolled-back writes contribute no rows. A repeated event in a successful batch counts as a duplicate. Staged backfill requests count at intake and remain separate from billing until reflection.
* The [scheduler](ARCHITECTURE.md#queued-scheduler-contract) stores a private trace parent and timing metadata with each instrumented job. A worker span uses its stage name and parents committed successors, including retries. Metering leads to rating and ledger posting. Invoice refresh and alert evaluation are siblings. Signed delivery spans dispatch through acknowledgement.
* An `enqueue` span identifies a producer outside usage acceptance. A scheduled backfill keeps its timer parent and links the first 16 contributing requests, including across restart or early close. Cumulative metering and rating each link the preceding successful publication of that stage, preserving the current input's parent and lag origin.
* Each worker claim has its own tentative observations. A discarded calculation or failed SQLite write contributes no completed stage or row counts. If a signed dispatch already committed, a fenced or rolled-back acknowledgement ends that span as `canceled`. A process kill can leave a dispatch without an exported result.
* A failed attempt carries a `retry` or `exhausted` event and an enumerated reason. S3 read and acknowledgement failures schedule fresh cursor jobs. Their retry spans remain linked by parent ID even though the scheduler attempt number starts over. Quota and capacity waits alone do not count as failures.

## Interpret the metrics

| Signal | Meaning |
| --- | --- |
| `orb.queue.depth` | Pending jobs in the last committed snapshot seen by this process, including paused and in-flight work. |
| `orb.queue.oldest` | Real age in ms of the oldest queued job, sampled even while paused. Zero on drain. Omitted if the oldest job predates capture. |
| `orb.workers.active` | Process-local attempts in computation, awaiting ordered commit or awaiting a signed acknowledgement. Short attempts can fall between collections. |
| `orb.rows.accepted`, `orb.rows.duplicate` | Newly stored rows and duplicates by acceptance source. |
| `orb.queue.wait`, `orb.processing` | Histograms in ms from enqueue to worker start when known, and from operation start through settlement. Processing includes ordered publication and any time held for testing. |
| `orb.retries`, `orb.failures.terminal` | Retry decisions and exhausted jobs. A discarded speculative result increments neither. |
| `orb.notification.lag` | Real ms from acceptance through successful signed delivery, including waits and failed attempts. Requires a known acceptance origin. |

Gauges use only `stage`. Other instruments use `stage` and `source` from fixed vocabularies. The exporter excludes customer, job and event IDs, credentials, replay keys, contact data, raw payloads and free-form errors.

Durations use a monotonic clock within a process. Across restarts the SDK adapter falls back to UTC milliseconds and skips negative intervals. Affected attempts record `clock.skew`. The span fields `virtual_wait_ms`, `virtual_lateness_ms` and configured `delay_seconds` refer only to the virtual clock. Timestamps ending in `unix_ms` describe real UTC.

## Limits and offline checks

A shared 512-record queue drops overflow. Only the writer touches the sink during export. It stops writing after an I/O failure or the 16 MiB file limit. Start a new capture to resume. The private flush and SIGINT/SIGTERM shutdown collect metrics off the billing path and give the writer the remainder of a 500 ms budget. Abrupt termination may lose buffered data.

Run `cargo test --frozen -j 2 --test telemetry --test telemetry_runtime -- --test-threads=1 --nocapture`. The [joined service tests](tests/telemetry_runtime/joined.rs) compare the same mixed HTTP, JSONL and CSV bill with capture disabled and enabled. They check four held workers, discarded results, link bounds, histogram totals, delivery retries and a blocked then failing writer. To retain the mixed-input JSONL, set `ORB_TEST_JOINED_CAPTURE` to a new absolute file path for that test. The tests use Twin's offline policy.
