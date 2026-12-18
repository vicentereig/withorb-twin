# Local billing monitor

Run the twin from the repository root. Open [/monitor/](http://127.0.0.1:18765/monitor/) on its listener. Cargo embeds [the monitor files](../../src/runtime/live/monitor/) into the executable. Rebuild and restart after changing them. The root `monitor` link points to the same sources for local tooling. A run still needs the pinned `fixtures/` and `sources/` directories.

```sh
CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo build --frozen -j 2 --bin orb-twin
target/debug/orb-twin --port 18765
```

The browser subscribes with the default synthetic key. A custom run can prompt for its local key. It stays in memory. Selecting a customer filters activity and pins that customer's current figures. Select a row to inspect the event and follow related records. Tab enters the feed once and then reaches the inspector. Up and Down step through desktop rows. Home and End reach the newest and oldest visible entries. Enter opens the focused row on a phone. Escape returns to the list.

The feed keeps the last 500 frames received. Earlier entries can be absent from a snapshot. Pause freezes the visible state while the adapter continues applying confirmed updates. Catch up shows the latest state. An expired cursor or a different generation discards the old state and requests a snapshot. The run, account and mode remain scoped to the first successful subscription. Loading a new run at the same address may require authenticating again.

**Saved runs** starts with a copy of [the synthetic cassette](../vcr/usage.json), checked for equality in the browser suite. Open a sanitized VCR cassette or [release trace](../release/audit.rs) as JSON. Compare aligns another file by step position and field. Missing values, nulls, strings and array order stay distinct. The browser does no alias normalization or hosted lookup. Source labels reflect the file's metadata. A digest alone cannot establish the value of an omitted field. Files up to 8 MiB stay in the current page and need reopening after reload.

## Offline verification

Use Node 22 or newer and local Chrome or Chromium. Browser automation uses `puppeteer-core` (tested with 25.17.0). Set `HALLMARK_PUPPETEER` to an existing directory containing its `node_modules`, or install it once in a tools directory outside the checkout. Set `CHROME_PATH` when Chrome is outside the default macOS location or Chromium is outside `/usr/bin/chromium`. Once the tools and Cargo cache are available, build as above and run from the repository root.

```sh
node --test --test-concurrency=1 tests/monitor/*.test.mjs
node tests/monitor/review.mjs
```

The first command starts disposable loopback twins on ephemeral ports and drives a separate HTTP client while the browser is connected. Set `MONITOR_SHOTS` to an existing directory to save the evidence PNGs. The second command uses the optional Hallmark skill at `$HALLMARK_DIR` (default `~/.agents/skills/hallmark`) to render both views against the four cassette steps. Its captures go to `.hallmark/shots/`. macOS needs a terminal in which the twin can install its own offline sandbox.

Set `MONITOR_REVIEW` to the Hallmark skill directory during the browser suite to render the inline and queued invoice views too. To record the four-worker browser run, use local FFmpeg on PATH and set `MONITOR_RECORD` to a WebM file path. Recording keeps the desktop viewport fixed and pauses between observations. Run the normal suite separately for phone captures.

```sh
MONITOR_RECORD=target/monitor.webm node --test --test-name-pattern='four workers' tests/monitor/visual.test.mjs
```

## What the checks establish

- The [worker-backed journey](visual.test.mjs) compares the meter, balance, upcoming invoice and threshold with REST through a delayed HTTP report, a local S3 JSONL upload, a repeated row and a final report. It checks a held ledger calculation, an offline interval during a signed 500 to 204 retry and the eventual 5.00 USD invoice. The browser reads the same stream throughout. Three intake traces match local exported spans. The private control socket and exporter stay in the test process.
- The [live adapter](../../src/runtime/live/README.md) distinguishes the worker claim, durable attempt, paused stage and paused screen. Open Run queue for the entire run, including future scheduled jobs. A dashed history row shows the committed balance while work is pending. Only a committed debit adds hatching. Select the row to inspect the attempt or follow the cause.
- [Usage](../../spec/events.md) distinguishes HTTP replay from row deduplication. The cassette repeats request key `upload`. The replay links to the dated search returning one `row` with seven units. Only an executed batch supplies duplicate counts. The reported meter is an all-time sum of numeric `properties.units`. The configured meter uses its subscription period. They must never be added together.
- The separate billing run starts with an active subscription and USD 12 in [prepaid credit](../../spec/balances.md). An upload, a request replay and a row duplicate leave seven calls, one USD 7 debit and USD 5 available. Correcting usage to nine leaves USD 3. A separate pool exercises exhaustion and reversal. The [invoice](../../spec/invoices.md) run checks a decline, replay and pending second attempt, then settles it while the browser is offline. The twin can retain the historical `amount_due` on a paid invoice, as the [release suite](../release/scenarios.rs) records.
- [Subscription changes](../../spec/subscriptions.md) use the configured plan names and effective instant. The test compares reads before and at the boundary, with a closed period of nine calls and a new reading of zero.
- [Virtual clock, reset, restore and revocation](../../spec/runtime.md) are private local controls. The long-disconnect case sends 1,050 more rows while paused and offline. After cursor expiry the snapshot contains 256 activity frames and the complete 1,057-unit total. All observations here are synthetic. The suite cannot establish behavior on a hosted Orb account.
