# One weekly allowance for chat and code

[Watch the 52-second recording](github.mp4) · [WebVTT captions](github.vtt) · [Poster](poster.png) · [Invoice calculation](../ARCHITECTURE.md#bill-in-credits-and-invoice-the-overage-in-usd)

Juniper Studio has **100 credits for March 1–7, 2026 UTC**. A chat message costs **1 credit** and a coding agent run costs **5 credits**. Both spend the same grant.

[Grok’s pricing page](https://grok.com/pricing) and [usage limits guide](https://grok.com/help/models-and-usage/usage-limits) inspired the shared weekly pool and variable consumption. The workspace, grant, fixed rates, alert, billing model and overage are fictional simulator choices. They describe no Grok prices or entitlements.

## Follow the balance

| Video | What to look for |
| --- | --- |
| 00:00 | The grant starts at 100. Both weekly meters read zero. |
| 00:05 | 20 chat messages arrive over HTTP. The balance falls to 80. |
| 00:09 | 12 agent runs arrive in a local S3 JSONL file. They cost 60 credits. |
| 00:13 | Exactly 20 credits remain. The alert stays armed. |
| 00:17 | 10 more messages drop the balance to 10. The receiver verifies one signed webhook and returns HTTP 204 at 00:21. |
| 00:25 | The client resends the ten event keys. At 00:27 the inspector shows 0 accepted rows, 10 duplicates and no new effect. |
| 00:30 | Six final runs cost 30 credits. The last 10 prepaid credits leave 20 to bill. |
| 00:36 | The upcoming agent line shows 90 credits in usage and 70 applied. Chat used the other 30 prepaid credits. |
| 00:40 | The twin issues the invoice. The inspector shows **20 credits × $0.05 = $1.00**. |
| 00:47 | The closed week shows 30 messages and 18 runs. The new week starts at zero with no new grant. |

The retry is a fresh HTTP request with the original event keys. The [quickstart](../README.md#upload-an-event-with-curl) separately demonstrates replay with an HTTP request key.

## Run the test and record it

Use the [offline browser prerequisites](../tests/monitor/README.md#offline-verification), cached Cargo dependencies and FFmpeg on PATH. Set `HALLMARK_PUPPETEER` to the directory containing the local `node_modules`. Run from the repository root in a terminal where the twin can install its sandbox.

```sh
set -e
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build --frozen -j 2 --bin orb-twin
mkdir -p target/showcase/shots
MONITOR_SHOTS=target/showcase/shots node --test tests/monitor/shared-allowance.test.mjs
MONITOR_ALLOWANCE_RECORD=target/showcase/weekly.webm node --test tests/monitor/shared-allowance.test.mjs
```

The [test](../tests/monitor/shared-allowance.test.mjs) starts a fresh loopback twin with four queued workers. A separate client drives HTTP, local S3 and the virtual clock. Chrome observes the live monitor. The test compares it with REST, checks all 48 accepted events, verifies the unchanged ledger on retry and validates the webhook signature. It checks both invoice lines before and after issuance.

The first run also covers phone layouts. Inspect `desktop-allowance-12-posted.png`, `desktop-allowance-alert.png`, `desktop-allowance-duplicate.png` and `desktop-allowance-issued-line.png` in `target/showcase/shots/`. The recording run holds the desktop at 1440 × 900. The silent edit crops that single capture, adds titles and extends four holds. The clock measures simulated time. Screen timings can vary between runs.

## Verify the media and original scenarios

```sh
ffprobe -v error -count_frames -show_entries stream=codec_name,width,height,r_frame_rate,nb_read_frames target/showcase/weekly.webm
ffprobe -v error -show_entries stream=codec_name,width,height,pix_fmt,r_frame_rate,nb_frames:format=duration,size showcase/github.mp4
ffmpeg -v error -xerror -i showcase/github.mp4 -f null -
ffprobe -v error -select_streams s -show_entries packet=pts_time,duration_time -of csv=p=0 showcase/github.vtt
node --test --test-concurrency=1 tests/monitor/*.test.mjs
cargo test --frozen -j 2 --test release -- scenarios::parallel_restore_and_restart scenarios::usage_credits_alert_and_usd_overage --exact --test-threads=2
```

The source run produced 710 VP9 frames at 15 fps. The edit adds 20 frames at the start, 15 at the threshold, 15 after delivery and 20 at the end before rendering titles at 30 fps. The MP4 has 1,560 frames at 1920 × 1080, H.264 with `yuv420p` and fast start. The 14 caption cues cover 52 seconds. The poster uses the upcoming invoice view from the same recording.
