import {test} from 'node:test';
import {createHash} from 'node:crypto';
import {createRequire} from 'node:module';
import assert from 'node:assert/strict';
import {join, resolve} from 'node:path';
import {readFile, writeFile, mkdtemp, rm} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {cassette, twin} from './twin.mjs';

const require = createRequire(import.meta.url);
const puppeteer = require(require.resolve('puppeteer-core', {
  paths: [process.env.HALLMARK_PUPPETEER, process.cwd()].filter(Boolean),
}));
const chrome = process.env.CHROME_PATH || (process.platform === 'darwin'
  ? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome' : '/usr/bin/chromium');
const desktop = {width: 1440, height: 900};
const phone = {width: 390, height: 844, isMobile: true, hasTouch: true};

async function openMonitor(t, options) {
  const local = await twin(options);
  let browser;
  t.after(async () => {
    try { await browser?.close(); } finally { await local.close(); }
  });
  browser = await puppeteer.launch({executablePath: chrome, headless: true});
  const page = await browser.newPage();
  const errors = [];
  const text = sel => page.$eval(sel, n => n.innerText);
  const wait = async (selector, part) => {
    try {
      await page.waitForFunction((s, value) => document.querySelector(s)?.innerText.includes(value),
        {timeout: 4500}, selector, part);
    } catch (e) {
      throw Error(selector + ' expected ' + part + '\n' + await text('body') + '\n' + errors.join('\n'), {cause: e});
    }
  };
  const shoot = async name => {
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    if (process.env.MONITOR_SHOTS) {
      await page.screenshot({path: join(process.env.MONITOR_SHOTS, name + '.png'),
        fullPage: name === 'phone-retry' || name === 'saved-phone'});
    }
  };
  page.setDefaultTimeout(5000);
  page.on('pageerror', e => errors.push(e.message));
  page.on('response', r => { if (r.status() >= 400) errors.push(r.status() + ' ' + r.url()); });
  await page.setViewport(desktop);
  await page.emulateMediaFeatures([{name: 'prefers-reduced-motion', value: 'reduce'}]);
  await page.goto(local.url);
  await wait('#status', 'Live');
  await wait('#feed', 'Waiting for activity');
  return {local, page, text, wait, shoot, errors};
}

test('live retry, pause, cursor resume, restore and saved evidence', {timeout: 90000}, async t => {
  const {local, page, text, wait, shoot, errors} = await openMonitor(t);
  for (const asset of ['index.html', 'app.js', 'billing.js', 'instrument.js', 'stream.js', 'ui.js', 'saved.js',
    'monitor.css', 'tokens.css', 'base.css', 'usage.json']) {
    const response = await fetch(local.url + asset, {redirect: 'error'});
    assert.equal(response.status, 200);
    const file = await readFile(join('src/runtime/live/monitor', asset), 'utf8');
    assert.ok(await response.text() === file, 'Rebuild orb-twin to embed the latest ' + asset);
  }
  assert.equal(await text('.idle-sheet code'), new URL('/v1', local.url).href);
  assert.ok(await page.$eval('#filters', n => n.hidden));
  assert.ok(await page.$eval('#activity .detail', n => !n.getClientRects().length));
  await shoot('empty');
  await local.command('checkpoint', {label: 'empty'});
  await local.step(0);
  await local.step(1);
  await wait('#customer', '7 units');
  assert.ok(await page.$eval('#filters', n => !n.hidden));
  await page.click('[data-kind="meter.updated"]');
  await page.click('#pause');
  await local.step(2);
  await wait('#pause', 'Catch up');
  assert.doesNotMatch(await text('#feed'), /replayed/);
  assert.match(await text('#event'), /Meter updated/);
  await shoot('paused');
  await page.click('#pause');
  await wait('#feed', 'Request replayed');
  const read = await local.step(3);
  assert.equal(read.data.length, 1);
  assert.equal(read.data[0].properties.units, 7);
  assert.equal(await page.$$eval('[data-kind="meter.updated"]', nodes => nodes.length), 1);
  assert.equal(await text('.measure strong'), '7 units');
  assert.match(await text('#event'), /Meter updated/);
  await page.click('[data-kind="request.replayed"]');
  await wait('#event', 'None');
  await wait('#event .readback', '1 event / 7 units');
  assert.doesNotMatch(await text('#event'), /Duplicates/);
  await shoot('desktop-retry');
  await page.click('#event .readback');
  await wait('#event', '28 Feb 2026');
  assert.match(await text('#event'), /23:59:00 UTC/);
  assert.match(await text('#event'), /00:00:00 UTC/);
  assert.match(await text('#event'), /7 units/);
  await shoot('desktop-search');
  await page.select('select[name=customer]', 'sample');
  await page.select('select[name=meter]', 'reported.units');
  await wait('#feed', 'Meter updated');
  assert.doesNotMatch(await text('#feed'), /Request replayed/);
  await page.click('#clear');
  await page.focus('#feed .row');
  await page.keyboard.press('ArrowDown');
  await wait('#event', 'Request replayed');
  await page.keyboard.press('End');
  await page.keyboard.press('Home');
  await page.setViewport(phone);
  await wait('#event', 'Request accepted');
  await page.click('#live .back');
  await page.click('#more');
  await page.select('select[name=kind]', 'request.replayed');
  await page.click('#more');
  await page.click('#feed .row');
  await wait('#event', 'Request replayed');
  await shoot('phone-retry');
  await page.keyboard.press('Escape');
  assert.equal(await page.$eval('select[name=kind]', s => s.value), 'request.replayed');
  assert.equal(await page.$eval('#feed .row', b => b.getAttribute('aria-current')), 'true');
  assert.ok(await page.$eval('#feed .row', b => b === document.activeElement));
  await page.click('#more');
  await page.click('#clear');
  await page.click('#more');
  await shoot('phone-feed');
  await page.setViewport(desktop);

  // Changing Chrome device emulation can reload the page. Wait for its
  // authenticated snapshot before intentionally interrupting the connection.
  await wait('#status', 'Live');
  await wait('#customer', '7 units');
  await page.evaluate(() => {
    const status = document.querySelector('#status');
    window.phases = [];
    new MutationObserver(() => window.phases.push(status.textContent))
      .observe(status, {childList: true});
  });
  // Deliberately break the browser connection while the other client writes.
  await page.setOfflineMode(true);
  await page.evaluate(() => window.dispatchEvent(new Event('offline')));
  await wait('#status', 'Disconnected');
  await wait('#notice', 'stale');
  assert.ok(await page.evaluate(() => {
    const color = s => getComputedStyle(document.querySelector(s)).color;
    return ['.reading-line b', '.history h2', '.input b'].every(s => color(s) === color('#instrument')
      && color(s) !== color('#subject'));
  }));
  await shoot('stale');
  const {request: upload} = cassette.interactions[1];
  const event = {...upload.body.events[0], idempotency_key: 'second', properties: {units: 2}};
  await local.request('POST', '/ingest', {events: [event]});
  const search = {...cassette.interactions[3].request.body, event_ids: ['row', 'second']};
  const reread = (await local.request('POST', '/events/search', search)).body.data;
  assert.equal(await text('.measure strong'), '7 units');
  await page.setOfflineMode(false);
  await page.evaluate(() => window.dispatchEvent(new Event('online')));
  await wait('#status', 'Live');
  await wait('#customer', reread.reduce((n, r) => n + r.properties.units, 0) + ' units');
  assert.equal(await page.$$eval('[data-kind="usage.accepted"]', nodes => nodes.length), 2);
  assert.ok(await page.evaluate(() => window.phases.includes('Catching up')));

  await local.command('restore', {label: 'empty'});
  await wait('#notice', 'Run reset');
  await wait('#feed', 'Waiting for activity');
  assert.doesNotMatch(await text('#customer'), /9 units/);
  await shoot('reset');
  await page.click('#retry');
  await page.click('#saved-link');
  await wait('#requests', 'Replay');
  await page.click('#requests .replay');
  await wait('#evidence', 'idempotent-replayed: true');
  assert.ok(await page.$eval('#saved .back', el => !el.getClientRects().length));
  await page.setViewport(phone);
  await wait('#evidence', 'Upload replay');
  await page.click('#evidence .plain');
  await wait('#evidence', 'data[0].properties.units');
  assert.equal(await text('#position'), 'Step 4 of 4');
  assert.match(await text('#evidence'), /23:59:00Z/);
  await shoot('saved-phone');
  await page.click('#saved .back');
  assert.equal(await page.$eval('#requests [aria-current=true]', b => b.dataset.id), '3');
  await page.setViewport(desktop);
  await wait('#evidence', 'Event search');
  await shoot('saved-desktop');
  assert.deepEqual(JSON.parse(await readFile('src/runtime/live/monitor/usage.json', 'utf8')), cassette);
  const tmp = await mkdtemp(join(tmpdir(), 'orb-ui-evidence-'));
  t.after(() => rm(tmp, {recursive: true, force: true}));
  const importFile = async (action, data) => {
    const file = resolve(tmp, action + '.json');
    await writeFile(file, JSON.stringify(data));
    const [chooser] = await Promise.all([page.waitForFileChooser(), page.click('#' + action)]);
    await chooser.accept([file]);
  };
  const other = structuredClone(cassette);
  other.interactions[3].reply.body.data[0].properties.units = '7.00000000000000001';
  await importFile('compare', other);
  await wait('.different', '7.00000000000000001');
  await wait('.comparison', 'Hosted behavior remains unobserved');
  await shoot('comparison');
  assert.match(await text('.different'), /reply.body.data\[0\].properties.units/);
  await page.click('#compare');
  const failed = structuredClone(cassette);
  failed.interactions[2].reply = {status: 409, headers: {}, body: {error: 'key mismatch'}};
  await importFile('open', failed);
  await page.waitForSelector('#requests .failed');
  await page.click('#requests .failed');
  await wait('#evidence', 'key mismatch');
  await page.click('#evidence .plain');
  await wait('#evidence', 'Event search');
  const digest = createHash('sha256').update(JSON.stringify(cassette.interactions[0].reply)).digest('hex');
  await importFile('open', {source: 'synthetic', scenario: 'usage', run: 'digest-test',
    steps: [{at: cassette.anchor, claim: null, operation: 'ping', digest}]});
  await wait('#evidence', 'Digest only');
  await wait('#evidence', digest);
  await importFile('open', {interactions: []});
  await wait('#file-error', 'Choose a VCR');
  await page.click('#live-link');
  await wait('#status', 'Live');
  assert.deepEqual(errors, []);
});

test('credits, failed attempt, settlement, correction and plan boundary', {timeout: 90000}, async t => {
  const {local, page, text, wait, shoot, errors} = await openMonitor(t, {outcomes: ['declined', 'processing']});
  const {get, create, request, advance} = local;
  const customer = await create('/customers', {
    name: 'Synthetic', email: 'monitor@example.invalid', external_customer_id: 'sample', timezone: 'UTC',
  });
  const path = '/customers/' + customer.id;
  await wait('#customer', 'sample');
  await page.select('select[name=customer]', customer.id);
  const item = await create('/items', {name: 'calls'});
  const metric = await create('/metrics', {name: 'API calls', item_id: item.id, description: null, status: 'draft',
    sql: "SELECT SUM(units) FROM events WHERE event_name = 'calls'"});
  await request('POST', '/metrics/' + metric.id + '/publish');
  const price = {name: 'Requests', cadence: 'monthly', item_id: item.id, billable_metric_id: metric.id,
    model_type: 'unit', unit_config: {unit_amount: '1'}};
  const plan = (name, p) => create('/plans', {name, currency: 'USD', prices: [{price: p}]});
  const first = await plan('Metered', price);
  const second = await plan('Next', {...price, unit_config: {unit_amount: '2'}});
  const sub = await create('/subscriptions', {external_customer_id: 'sample', plan_id: first.id,
    start_date: '2026-03-01T00:00:00Z', auto_issuance: false});
  const subscription = '/subscriptions/' + sub.id;
  await wait('#customer', 'Metered');
  await request('POST', subscription + '/schedule_plan_change',
    {plan_id: second.id, change_option: 'end_of_subscription_term'});
  await wait('#customer', 'Pending');
  assert.match(await text('#customer'), /Next/);
  assert.equal((await get(subscription)).plan.id, first.id);

  const event = {...cassette.interactions[1].request.body.events[0], timestamp: cassette.anchor};
  await advance('2026-03-01T00:00:03Z');
  const grant = await create(path + '/credits/ledger_entry', {entry_type: 'increment', currency: 'USD', amount: 12});
  await wait('#customer', '12 USD');
  const headers = {'idempotency-key': 'term-usage'};
  const start = performance.now();
  await request('POST', '/ingest', {events: [event]}, 200, headers);
  await wait('#customer', '7 calls');
  t.diagnostic('Upload to visible configured reading ' + (performance.now() - start).toFixed(2) + ' ms');
  await request('POST', '/ingest', {events: [event]}, 200, headers);
  await request('POST', '/ingest', {events: [event]});
  await wait('#feed', 'Duplicate request');
  assert.equal((await get(subscription + '/usage')).data[0].usage[0].quantity, 7);
  assert.equal((await get(path + '/credits/balance?currency=USD')).balance, 5);
  const debits = (await get(path + '/credits/ledger?currency=USD&entry_type=decrement')).data;
  assert.equal(debits.length, 1);
  assert.equal(debits[0].credit_block.id, grant.credit_block.id);
  await wait('#customer', '5 USD');
  assert.equal(await page.$$eval('[data-kind="credit.consumed"]', nodes => nodes.length), 1);
  await page.click('[data-kind="credit.consumed"]');
  await wait('#event', debits[0].id);
  assert.match(await text('#event'), /−7 USD/);
  assert.match(await text('#event'), /Usage accepted/);
  await shoot('automatic-debit');
  await page.select('select[name=subscription]', sub.id);
  await page.select('select[name=meter]', metric.id);
  await wait('#feed', '+7 calls');
  assert.equal(await page.$$eval('[data-kind="meter.updated"]', nodes =>
    nodes.filter(n => n.innerText.includes('+7 calls')).length), 1);
  const {idempotency_key, ...amendment} = event;
  await request('PUT', '/events/' + idempotency_key, {...amendment, properties: {units: 9}});
  const quantity = (await get(subscription + '/usage')).data[0].usage[0].quantity;
  assert.equal(quantity, 9);
  await wait('#customer', quantity + ' calls');
  assert.equal((await get(path + '/credits/balance?currency=USD')).balance, 3);
  await wait('#customer', '3 USD');
  await wait('#feed', '+2 calls');
  await page.click('#feed .row');
  await wait('#event', '7 calls');
  await shoot('meter');
  await page.click('#clear');
  await wait('#feed', 'Usage corrected');
  await page.select('select[name=customer]', customer.id);
  await create(path + '/credits/ledger_entry', {entry_type: 'increment', amount: 25});
  await create(path + '/credits/ledger_entry', {entry_type: 'decrement', amount: 7});
  const balance = await get(path + '/credits/balance?currency=credits');
  assert.equal(balance.balance, 18);
  await wait('#customer', balance.balance + ' credits');
  await wait('#feed', 'Credits used');
  await page.click('[data-kind="credit.consumed"]');
  await wait('#event', '−7 credits');
  await shoot('credit');

  await request('PUT', path, {payment_provider: 'stripe_charge', payment_provider_id: 'cus'});
  await request('POST', path + '/sync_payment_methods_from_gateway', undefined, 204);
  const invoice = await create('/invoices', {external_customer_id: 'sample', currency: 'USD',
    invoice_date: '2026-03-01', will_auto_issue: true, net_terms: 0, auto_collection: false,
    line_items: [{item_id: item.id, name: 'Usage', start_date: '2026-03-01', end_date: '2026-04-01',
      quantity: 1, model_type: 'unit', unit_config: {unit_amount: '10'}}]});
  const inv = '/invoices/' + invoice.id;
  const pay = key => request('POST', inv + '/pay', undefined, 200, {'idempotency-key': key});
  const declined = await pay('attempt-one');
  assert.equal(declined.body.status, 'issued');
  assert.equal(declined.body.payment_attempts[0].succeeded, false);
  await wait('#feed', 'Payment declined');
  assert.equal(await page.$('.payment'), null);
  await wait('#customer', '10.00 USD due');
  await page.click('[data-kind="payment.declined"]');
  await shoot('declined');
  const replays = () => page.$$eval('[data-kind="request.replayed"]', rows => rows.length);
  const previous = await replays();
  assert.equal((await pay('attempt-one')).headers.get('idempotent-replayed'), 'true');
  await page.waitForFunction(count => document.querySelectorAll('[data-kind="request.replayed"]').length === count + 1,
    {}, previous);
  assert.equal((await get(inv)).payment_attempts.length, 1);
  const pending = (await pay('attempt-two')).body;
  assert.equal(pending.status, 'issued');
  await wait('#feed', 'Payment pending');
  await wait('.payment', 'Payment pending');
  assert.equal(await text('.payment small'), pending.amount_due + ' ' + pending.currency);
  assert.ok(await page.$('.payment .pip.wait'));
  assert.ok(await page.$('.toolbar-head [name=pool]'));
  assert.doesNotMatch(await text('#instrument'), /Uncovered amount/);
  await page.click('.payment');
  await wait('#proof', invoice.id);
  await wait('#proof', 'None observed');
  await page.keyboard.press('Escape');
  assert.match(await text('#event'), /Payment declined/);
  await page.click('[data-kind="payment.pending"]');
  await wait('#event', 'None observed');
  await shoot('pending');
  await page.setViewport({width: 320, height: 844});
  await page.click('#live-link');
  await shoot('phone-pending');
  await page.setViewport(desktop);
  await page.setOfflineMode(true);
  await page.evaluate(() => window.dispatchEvent(new Event('offline')));
  await wait('#notice', 'stale');
  const action = {kind: 'settlement', transaction: pending.payment_attempts[0].payment_provider_id,
    success: true, received: '2026-03-01T00:00:03Z'};
  assert.equal((await local.command('payment', {action})).applied, true);
  assert.equal((await local.command('payment', {action})).applied, false);
  assert.equal((await get(inv)).status, 'paid');
  assert.doesNotMatch(await text('#feed'), /Payment succeeded/);
  await page.setOfflineMode(false);
  await page.evaluate(() => window.dispatchEvent(new Event('online')));
  await wait('#status', 'Live');
  await wait('#feed', 'Payment succeeded');
  assert.equal(await page.$('.payment'), null);
  assert.match(await text('#event'), /Payment pending/);
  assert.equal(await page.$$eval('[data-kind="payment.succeeded"]', nodes => nodes.length), 1);
  assert.equal((await get(inv)).status, 'paid');
  assert.equal((await get(inv)).payment_attempts.length, 2);
  await wait('#customer', 'Paid');
  assert.match(await text('#customer'), /10.00 USD historical/);
  assert.doesNotMatch(await text('#customer'), /Paid \/ 10.00 USD due/);
  await page.click('[data-kind="payment.succeeded"]');
  await shoot('settlement');
  await advance('2026-03-31T23:59:59Z');
  assert.equal((await get(subscription)).plan.id, first.id);
  await wait('#clock', '23:59:59');
  assert.match(await text('#customer'), /Pending/);
  await advance('2026-04-01T00:00:00Z');
  assert.equal((await get(subscription)).plan.id, second.id);
  await wait('#feed', 'Plan changed');
  await wait('#feed', 'Period opened');
  await wait('#customer', 'Closed at 9 calls');
  assert.match(await text('#customer'), /0 calls/);
  assert.doesNotMatch(await text('#customer'), /Pending/);
  await page.click('[data-kind="meter.rollover"]');
  await wait('#event', 'Closed total');
  await shoot('rollover');
  const debit = await create(path + '/credits/ledger_entry', {entry_type: 'decrement', amount: 18});
  await wait('#customer', '0 credits (exhausted)');
  await create(path + '/credits/ledger_entry', {entry_type: 'amendment', block_id: debit.credit_block.id, amount: 1});
  await wait('#feed', 'Credits reversed');
  assert.equal((await get(path + '/credits/balance?currency=credits')).balance, 1);
  await wait('#customer', '1 credit');
  assert.doesNotMatch(await text('#customer'), /\b1 credits\b/);
  await local.command('revoke', {key: 'twin-synthetic-test'});
  await wait('#status', 'Disconnected');
  await wait('#notice', 'local key');
  await wait('#feed', 'No snapshot available');
  assert.equal(await page.$eval('select[name=customer]', s => s.value), '');
  assert.doesNotMatch(await text('#customer'), /sample|USD|credits/);
  assert.equal(await page.$eval('#pause', b => b.disabled), true);
  assert.deepEqual(errors, []);
});

test('default CLI run boots without test controls and exposes one result for two uploads', {timeout: 30000}, async t => {
  const {local, page, wait, text, errors} = await openMonitor(t, {controlled: false});
  await page.setViewport({width: 320, height: 720});
  const {request: upload} = cassette.interactions[1];
  await local.request('POST', '/ingest', upload.body, 200, upload.headers);
  await local.request('POST', '/ingest', upload.body, 200, upload.headers);
  await wait('#feed', 'Request replayed');
  await page.click('[data-kind="request.replayed"]');
  await wait('#customer', '7 units');
  assert.match(await text('#event'), /None/);
  assert.match(await text('#event'), /No linked read observed/);
  const event = (await local.request('POST', '/events/search', cassette.interactions[3].request.body)).body;
  assert.deepEqual(event, cassette.interactions[3].reply.body);
  await wait('#event .readback', '1 event / 7 units');
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  assert.deepEqual(errors, []);
});

test('monitor integration recovers a paused, expired cursor and keeps the feed keyboard accessible',
  {timeout: 60000}, async t => {
    const {local, page, text, wait, shoot, errors} = await openMonitor(t);
    await local.step(1);
    await wait('#customer', '7 units');
    await page.click('[data-kind="usage.accepted"]');
    await page.click('#pause');
    await page.setOfflineMode(true);
    await page.evaluate(() => window.dispatchEvent(new Event('offline')));
    await wait('#notice', 'stale');
    const sample = cassette.interactions[1].request.body.events[0];
    // More than the 1,024 retained frames. The last snapshot includes only
    // the most recent 256, but its meter must include the first seven units.
    let expected = 7;
    for (let batch = 0; batch < 3; batch++) {
      const events = Array.from({length: 350}, (_, i) => ({
        ...sample, idempotency_key: 'bulk-' + batch + '-' + i, properties: {units: 1},
      }));
      await local.request('POST', '/ingest', {events});
      const search = {...cassette.interactions[3].request.body, event_ids: events.map(e => e.idempotency_key)};
      const {body} = await local.request('POST', '/events/search', search);
      assert.equal(body.data.length, events.length);
      expected += body.data.reduce((sum, e) => sum + e.properties.units, 0);
    }
    assert.equal(await text('.measure strong'), '7 units');
    await page.setOfflineMode(false);
    await page.evaluate(() => window.dispatchEvent(new Event('online')));
    await wait('#notice', 'History expired');
    await wait('#status', 'Live');
    await wait('#customer', expected + ' units');
    await wait('#event', 'Choose an event');
    assert.equal(await page.$$eval('#feed .row', buttons => buttons.length), 256);
    await shoot('expired');
    await page.click('#retry');
    await page.focus('#feed .row');
    await page.keyboard.press('End');
    const selected = await page.$eval('#feed .row:focus', b => b.dataset.id);
    assert.match(await text('#event'), /\b1 unit\b/);
    assert.ok(await page.$eval('#feed .row:focus', b => b.matches(':focus-visible') && !!b.ariaLabel));
    await local.request('POST', '/ingest', {events: [sample]});
    await wait('#feed', 'Duplicate request');
    assert.equal(await page.$eval('#feed .row:focus', b => b.dataset.id), selected);
    assert.equal(await page.$$eval('#feed .row[tabindex="0"]', buttons => buttons.length), 1);
    await page.keyboard.press('Tab');
    assert.equal(await page.evaluate(() => document.activeElement.id), 'customer');
    assert.equal(await text('.measure strong'), expected + ' units');
    await shoot('keyboard');
    assert.deepEqual(errors, []);
  });
