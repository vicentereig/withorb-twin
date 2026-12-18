# Two uploads, one event

[Watch the 32-second recording](github.mp4) · [WebVTT captions](github.vtt)

## Repeat the retry

1. Start a fresh twin with the [quickstart](../README.md#quickstart). Open [the monitor](http://127.0.0.1:18765/monitor/) in a browser and wait for **Live**.
2. In a second terminal, run the [ping and upload](../README.md#upload-an-event-with-curl). Repeat the identical upload. Leave the request key `upload`, event ID `row` and quantity `7` unchanged.
3. Select **Request replayed**. Both uploads returned HTTP 200. Only the retry has `idempotent-replayed: true`.
4. Run the [dated search](../README.md#find-the-event-with-either-client) for the last minute of February 28, 2026 UTC. Follow **Event search** in the inspector. The search returns one event and the meter stays at seven units.

## Repeat the controlled runs

The recording advances the virtual clock five seconds before the retry. The ordinary quickstart leaves the clock fixed, so the activity numbers differ. To check the recorded sequence, run the [browser integration tests](../tests/monitor/browser.test.mjs) from the repository root with cached Rust dependencies, Chrome and a local install of `puppeteer-core`. Set `HALLMARK_PUPPETEER` to the directory containing its `node_modules`.

```sh
CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo build --frozen -j 2 --bin orb-twin
node --test --test-name-pattern='live retry|credits, failed attempt' tests/monitor/browser.test.mjs
```

The [usage cassette](../tests/vcr/usage.json) starts at March 1, 2026 midnight UTC. The event occurs one second earlier. The recording keeps the feed live through the retry. The first test also exercises pause and resume. Look for meter update #3, replay #5 and search #6.

At 00:27 the recording switches to a **separate prepaid run**. This time the event occurs at the start of the subscription, exactly midnight. Seven calls at USD 1 each use USD 7 of the USD 12 grant. The test checks the subscription quantity, one debit against that grant and the USD 5 balance after a replay and a duplicate event.

Both runs use synthetic data on loopback. The terminal shows the recorded client prompts and selected HTTP fields. The edit crops the live browser, highlights the selection rule and extends the holds for reading. Elapsed video time does not measure server latency.
