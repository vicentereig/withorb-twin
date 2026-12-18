# Orb Twin monitor review

Overview shows the customer, virtual time, committed balance, work in flight and outcome. The [Department of Time timeline](https://www.thedot.space/) informed the aligned time, activity and outcome columns. The tangible interface references in [Geoff McFetridge’s interview](https://www.pushing-pixels.org/2018/04/05/screen-graphics-of-her-interview-with-geoff-mcfetridge.html) informed the warm paper and restrained color. No reference images ship with the application.

## Four-worker run

The [browser journey](../tests/monitor/visual.test.mjs) drives a second client against the local Twin. Each pair of captures below uses the prefixes `desktop-worker-` and `phone-worker-`. The browser stays on one document throughout.

| Capture suffix | What to inspect |
| --- | --- |
| paused-stage.png and paused-view.png | A paused metering stage leaves the observer live. Pausing the observer holds the visible state until Catch up. |
| first-metered.png and held.png | The meter confirms 40 units. The pending row has a dashed edge. The held ledger calculation leaves the full 100 credits available. |
| first-posted.png and cross-evaluated.png | The first committed debit leaves 20 credits exactly on the threshold. Five units from the local S3 upload leave 10 credits and trigger the alert after evaluation. |
| attempt.png and duplicate.png | The inspector links HTTP 500 on attempt one to the scheduled retry and the original crossing. A repeated input leaves 10 credits with a hollow marker. |
| stale.png and recovered.png | The dated reading stays muted while offline. After recovery the same notification shows HTTP 204 on attempt two. |
| preview.png and issued.png | The uncovered amount appears after invoice calculation. The issued line shows 5.00 USD, 60 March units and zero April units. |

The final app review covered inline and queued invoices, live replay and saved step 4. Hallmark rendered each view at 1280, 1440 and 1920 pixels plus full-page 1440 and 375 captures. Each run returned 0 FAIL, 0 REFLEX and 0 WARN. The existing gate 23 dismissal covers the accent on the invoice amount.

In the phone review, a wrapped time label and repeated job rows pushed delivery below the first screen. The compact layout now fits the issued result and its delivery at 320×844 and 390×844. Long identifiers use a full-width selectable line in evidence. Further details and the activity log remain scrollable. Keyboard focus returns to the originating control or its surviving queue. These checks use Chrome viewport emulation and reduced motion. Physical devices and screen readers remain untested.

## Evidence from the local browser suite

The PNG names below refer to the captures made by [the browser tests](../tests/monitor/browser.test.mjs). The [test instructions](../tests/monitor/README.md) include the offline commands.

| Capture | What to inspect |
| --- | --- |
| desktop-retry.png | The selected retry has no new effect. Its earlier meter row shows +7 units. The right side confirms seven units across the customer’s reported usage. |
| phone-feed.png and phone-retry.png | The short clay rule marks the replay. The inspector shows no new effect and links to the observed search result. Back restores the filtered feed and selected row. |
| desktop-search.png | Follow the replay link to the returned count, seven units, deprecation flag and exact UTC bounds. HTTP replay skipped ingestion, so only a new batch can show row duplicate counts. |
| paused.png and stale.png | Pausing holds the visible meter and counts later frames. A disconnect labels figures stale. A resumed snapshot or stream is required before Live returns. |
| automatic-debit.png and meter.png | A request replay and a row duplicate follow the original seven calls. One USD 7 debit leaves USD 5 available. Correcting usage to nine changes the available balance to USD 3. |
| declined.png, pending.png and settlement.png | The invoice still shows USD 10.00 due after the decline. The second attempt stays pending until settlement during disconnect. On reconnect the paid invoice labels the original amount as historical. The separate pool still holds 18 credits. |
| expired.png and keyboard.png | A paused observer misses 1,050 rows. Recovery shows the 1,057-unit total with a fresh snapshot notice. Tab reaches the customer pane directly from the selected activity. |
| rollover.png | The old plan gives way to Next at midnight UTC. The prior period closed with nine calls. The new meter starts at zero while all-time usage remains nine. |
| saved-desktop.png and saved-phone.png | Step 4 holds the UTC bounds and the returned event fields. The browser test separately verifies the replay header at step 3. |
| comparison.png | The first changed field distinguishes the captured number from a deliberately modified decimal string. Both inputs are synthetic. |

## Earlier activity and saved-run review

The first render flagged oversized two-line rows in both views. The desktop rows now occupy 52 pixels and phone rows keep a larger touch area. The in-thread finish review found a duplicated phone navigation control on desktop, an outdated phone step number and an ambiguous paid-invoice label. The recaptures and browser assertions verify all three fixes. Keyboard focus, reduced motion, initial and empty views, pause, reconnect and reset are covered by the UI and integration checks. Screen-reader announcement timing uses one polite activity update per two seconds. No assistive-technology session was run.

The final rendered check ran on the populated activity and saved replay views at 1280, 1440 and 1920 pixels plus full-page 1440 and 375 captures. It returned 0 FAIL, 0 REFLEX and 0 WARN with no waivers. There are no stock assets, material slots or hosted observations. Sanitized hosted evidence would be the most useful additional material for comparison.
