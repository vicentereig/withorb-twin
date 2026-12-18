import {test} from 'node:test';
import {execFileSync} from 'node:child_process';
import assert from 'node:assert/strict';
import {createHmac} from 'node:crypto';
import {once} from 'node:events';
import {createServer} from 'node:http';
import {createRequire} from 'node:module';
import {connect} from 'node:net';
import {join} from 'node:path';
import {setTimeout as delay} from 'node:timers/promises';
import {cassette, scope, twin} from './twin.mjs';

const require = createRequire(import.meta.url);
const puppeteer = require(require.resolve('puppeteer-core', {
  paths: [process.env.HALLMARK_PUPPETEER, process.cwd()].filter(Boolean),
}));
const chrome = process.env.CHROME_PATH || (process.platform === 'darwin'
  ? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome' : '/usr/bin/chromium');
const phone = {width: 390, height: 844};
const desktop = {width: 1440, height: 900};
const at = seconds => new Date(Date.parse(cassette.anchor) + seconds * 1000).toISOString().replace('.000Z', 'Z');

function review(local) {
  if (!process.env.MONITOR_REVIEW) return;
  execFileSync(process.execPath, [join(process.env.MONITOR_REVIEW, 'scripts/sloplint.mjs'),
    'src/runtime/live/monitor', '--scope', 'app', '--genre', 'modern-minimal', '--render', '--url', local.url],
  {stdio: 'inherit', timeout: 60000});
}

async function checkDelivery(page, states) {
  assert.equal(await page.$$eval('#instrument .delivery, #instrument .job, #instrument .input', rows => rows.length), 1);
  assert.deepEqual(await page.$$eval('.delivery .pip', nodes => nodes.map(n => n.classList[1])), states);
  assert.equal(await page.$eval('.delivery .pips', n => n.ariaLabel.split(', ').length), states.length);
}

async function checkFocus(page) {
  await page.waitForSelector('.delivery:focus-visible');
  const {left, textLeft, shadow} = await page.$eval('.delivery', n => ({
    left: n.getBoundingClientRect().left,
    textLeft: n.querySelector('.disclose-inner').getBoundingClientRect().left,
    shadow: getComputedStyle(n).boxShadow,
  }));
  assert.ok(left >= 7 && textLeft >= left, JSON.stringify({left, textLeft}));
  assert.match(shadow, /-4px.*-7px/);
}

async function open(t, execution, options) {
  const local = await twin({execution, ...options});
  t.after(() => local.close());
  const browser = await puppeteer.launch({executablePath: chrome, headless: true});
  t.after(() => browser.close());
  const page = await browser.newPage();
  const errors = [];
  let documents = 0;
  page.on('pageerror', e => errors.push(e.message));
  page.on('console', m => { if (m.type() === 'error') errors.push(m.text()); });
  page.on('request', r => {
    if (r.isNavigationRequest()) documents++;
    if (!r.url().startsWith(local.url) && !r.url().startsWith('data:')) errors.push(r.url());
  });
  page.setDefaultTimeout(6000);
  await page.setViewport(phone);
  await page.emulateMediaFeatures([{name: 'prefers-reduced-motion', value: 'reduce'}]);
  await page.goto(local.url);
  const text = s => page.$eval(s, n => n.innerText);
  async function wait(s, value) {
    try {
      await page.waitForFunction((sel, part) => document.querySelector(sel)?.innerText.includes(part), {}, s, value);
    } catch (e) {
      throw Error(s + ' expected ' + value + '\n' + await text('body') + '\n' + errors.join('\n'), {cause: e});
    }
  }
  await wait('#status', 'Live');
  async function shot(label) {
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    if (process.env.MONITOR_SHOTS) {
      await page.screenshot({path: join(process.env.MONITOR_SHOTS, label + '.png')});
    }
  }
  const done = async () => {
    assert.deepEqual(errors, []);
    assert.equal(documents, 1);
  };
  return {local, page, text, wait, shot, done};
}

// As in tests/webhooks/receiver.rs, the private socket carries real signed HTTP
// after the attach reply. This server never listens on a network interface.
async function receiver(t, local, eventType, reply) {
  const url = 'https://receiver.example.invalid/monitor';
  const endpoint = await local.create('/webhook_endpoints', {
    url, enabled_event_types: [eventType], payload_style: 'expanded',
  });
  const socket = connect(local.control);
  t.after(() => socket.destroy());
  socket.write(JSON.stringify({scope, command: {op: 'webhook_receiver', url}}) + '\n');
  const [response] = await once(socket, 'data', {signal: AbortSignal.timeout(3000)});
  assert.deepEqual(JSON.parse(response.toString()), {attached: true});
  const received = [];
  const server = createServer(async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const raw = Buffer.concat(chunks);
    const mac = createHmac('sha256', endpoint.secret).update('v1:' + req.headers['x-orb-timestamp'] + ':').update(raw);
    assert.equal(req.headers['x-orb-signature'], 'v1=' + mac.digest('hex'));
    const payload = JSON.parse(raw);
    assert.equal(payload.type, eventType);
    received.push(payload);
    res.writeHead(await reply(received.length));
    res.end();
  });
  server.emit('connection', socket);
  return received;
}

async function setup(local) {
  const {request, create} = local;
  const c = await create('/customers', {name: 'Shared', email: 'shared@example.invalid',
    external_customer_id: 'shared', timezone: 'UTC'});
  const credits = '/customers/' + c.id + '/credits';
  await create(credits + '/ledger_entry', {entry_type: 'increment', currency: 'credits', amount: 100});
  const item = await create('/items', {name: 'units'});
  const metric = await create('/metrics', {name: 'calls', item_id: item.id, description: null, status: 'active',
    sql: "SELECT SUM(units) FROM events WHERE event_name = 'calls'"});
  const price = {name: 'Calls', currency: 'credits', cadence: 'monthly', item_id: item.id,
    billable_metric_id: metric.id, model_type: 'unit', unit_config: {unit_amount: '2'}, conversion_rate: 0.25};
  const plan = await create('/plans', {name: 'Metered', currency: 'USD', prices: [{price}]});
  const sub = await create('/subscriptions', {external_customer_id: 'shared', plan_id: plan.id, auto_issuance: true});
  const rule = await create('/alerts/external_customer_id/shared', {type: 'credit_balance_dropped', currency: 'credits',
    thresholds: [{value: 20}]});
  const report = (key, units, alias = 'shared') => ({event_name: 'calls', external_customer_id: alias,
    timestamp: at(0), properties: {units}, idempotency_key: key});
  const upload = (key, units) => request('POST', '/ingest', {events: [report(key, units)]});
  return {credits, usage: '/subscriptions/' + sub.id + '/usage', report, upload, customer: c.id,
    upcoming: '/invoices/upcoming?subscription_id=' + sub.id, alert: '/alerts/' + rule.id};
}

test('live input, equality, crossing, signed 500 then 204, duplicate, stale and issued overage',
  {timeout: 90000}, async t => {
    const {local, page, text, wait, shot, done} = await open(t);
    const {credits, usage, upload} = await setup(local);
    const received = await receiver(t, local, 'customer.credit_balance_dropped', n => n === 1 ? 500 : 204);
    const {advance, command, get} = local;
    await advance(at(1));
    await wait('.balance', '100');
    await wait('.ruler', '20 threshold');
    await shot('phone-grant');
    const compare = async (balance, units) => {
      const current = (await get(credits + '/balance?currency=credits')).balance;
      const used = (await get(usage)).data[0].usage[0].quantity;
      assert.deepEqual([current, used], [balance, units]);
      await wait('.position', used + ' units');
      assert.equal(await text('.balance'), String(current));
      assert.equal(await text('.at > b'), String(current));
    };
    await upload('first', 40);
    await command('drain', {limit: 100});
    await compare(20, 40);
    await wait('.rule', 'Armed');
    assert.equal(received.length, 0);
    await shot('phone-equality');
    await page.click('#pause');
    await wait('.at', 'Held');
    await upload('cross', 5);
    await command('drain', {limit: 100});
    await wait('#pause', 'Catch up');
    assert.equal(await text('.balance'), '20');
    await shot('phone-held');
    await page.click('#pause');
    await wait('.delivery', 'HTTP 500');
    await compare(10, 45);
    await wait('.rule', 'In alert');
    assert.match(await text('.delivery'), /Attempt 2 due .*00:00:06 UTC/);
    assert.deepEqual(await page.$$eval('.delivery .pip', nodes => nodes.map(n => n.className)),
      ['pip err', 'pip wait']);
    await shot('phone-retrying');
    await page.focus('.delivery');
    await page.keyboard.press('Enter');
    await wait('#proof', 'Inspect crossing');
    await shot('phone-cause');
    await page.click('#proof > button');
    await wait('#proof', 'Threshold updated');
    await page.keyboard.press('Escape');
    await page.waitForSelector('.delivery:focus');
    await upload('cross', 5);
    await command('drain', {limit: 100});
    await wait('.outcome', 'Duplicate');
    await compare(10, 45);
    assert.equal(await page.$('.at .spent'), null);
    assert.equal(await page.$$eval('.spent', rows => rows.length), 2);
    assert.equal(await page.$$eval('.cut.repeat', rows => rows.length), 1);
    assert.equal(await page.$('.cut.repeat .spent'), null);
    await shot('phone-duplicate');
    await advance(at(6));
    await wait('.delivery', 'HTTP 204');
    await checkDelivery(page, ['err', 'done']);
    assert.equal(received.length, 2);
    assert.deepEqual(received[0], received[1]);
    // Close the live socket before Chromium disables the network. Otherwise
    // an automatic reconnect can race the synthetic offline event.
    await page.evaluate(() => dispatchEvent(new Event('offline')));
    await wait('.at', 'Last seen');
    await page.setOfflineMode(true);
    await upload('overage', 15);
    await advance('2026-04-01T12:00:01Z');
    assert.equal(await text('.balance'), '10');
    assert.match(await text('#clock'), /Last virtual time.*1 Mar 2026.*00:00:06 UTC/);
    assert.ok(await page.evaluate(() => {
      const marker = document.querySelector('.at small');
      return getComputedStyle(marker, '::before').content === 'none'
        && getComputedStyle(marker).color === getComputedStyle(document.querySelector('.balance')).color
        && ['#clock .utc', '#message .utc'].every(s => document.querySelector(s).getClientRects().length === 1);
    }));
    await shot('phone-stale');
    await page.setOfflineMode(false);
    await page.evaluate(() => dispatchEvent(new Event('online')));
    await wait('.at', 'Now');
    await wait('.cash', '$5.00');
    const invoice = (await get('/invoices')).data[0];
    const line = invoice.line_items[0];
    assert.equal(invoice.status, 'issued');
    assert.equal(invoice.amount_due, '5.00');
    assert.equal(await text('.cash b'), '$' + line.amount);
    assert.equal(await text('.balance'), String((await get(credits + '/balance?currency=credits')).balance));
    assert.equal(await text('.position .reading-line b'), line.quantity + ' units');
    assert.deepEqual(await page.$$eval('.cut > b', rows => rows.map(n => n.innerText)), ['100', '20', '10', '10', '0']);
    assert.equal(await page.$$eval('.spent', rows => rows.length), 3);
    assert.equal(await page.$$eval('.cut.overrun .overrun-pin', rows => rows.length), 1);
    assert.equal(await page.$$eval('.cut.repeat', rows => rows.length), 1);
    assert.deepEqual(await page.$$eval('.cut', rows => rows.map(n => n.ariaLabel.split(',')[0])),
      ['Grant', '40 units', '5 units', '5 units again', '15 units']);
    assert.ok(await page.$eval('.at', n => getComputedStyle(n).transitionProperty === 'none'
      || parseFloat(getComputedStyle(n).transitionDuration) < .001));
    for (const width of [320, 390, 768, 1024, 1440, 1920]) {
      await page.setViewport({width, height: width < 768 ? phone.height : desktop.height});
      await page.evaluate(() => scrollTo(0, 0));
      await checkFocus(page);
      assert.ok(await page.$eval('#pause svg', n => n.getBoundingClientRect().width > 0));
      await shot(width + '-overage');
      assert.ok(await page.$$eval('.cut', rows => rows.every(b => b.ariaLabel && b.clientWidth >= b.scrollWidth)));
      assert.ok(await page.evaluate(() => {
        const tag = document.querySelector('.threshold-label');
        const ruler = document.querySelector('.ruler');
        if (!tag || !ruler) return false;
        const t = tag.getBoundingClientRect();
        const r = ruler.getBoundingClientRect();
        return t.left >= r.left - 1 && t.right <= r.right + 1;
      }));
    }
    await page.setViewport(desktop);
    review(local);
    await page.click('.cash');
    await wait('#proof', line.id);
    await wait('#proof', line.credits_applied + ' credits');
    await shot('desktop-invoice');
    await page.keyboard.press('Escape');
    await page.click('#log-link');
    await page.click('[data-kind="request.duplicate"]');
    await wait('#event', 'Usage accepted');
    await page.click('#live-link');
    await page.focus('.at');
    await page.keyboard.press('Space');
    await wait('#proof', 'Credits used');
    await command('revoke', {key: 'twin-synthetic-test'});
    await wait('#notice', 'local key');
    await page.waitForSelector('#instrument[hidden]');
    assert.equal(await page.$('#inspection[open]'), null);
    assert.equal(await text('#proof'), '');
    await done();
  });

test('seven-unit cassette replay has one reported change and linked evidence', async t => {
  const {local, page, wait, text, shot, done} = await open(t);
  for (let i = 0; i < cassette.interactions.length; i++) await local.step(i);
  await wait('#instrument', 'Request replayed');
  await wait('#feed', '/events/search');
  assert.equal(await text('.reading-line b'), '7 units');
  assert.equal(await page.$$eval('[data-kind="meter.updated"]', rows => rows.length), 1);
  assert.equal(await page.$('.balance'), null);
  await shot('phone-replay');
  await page.click('.input:last-child');
  await wait('#proof', '1 event / 7 units');
  await page.click('#proof .readback');
  await wait('#proof', '28 Feb 2026');
  await done();
});

test('queued webhook waits, pauses, starts, retries and delivers on the private receiver',
  {timeout: 45000}, async t => {
    const {local, page, wait, text, shot, done} = await open(t, {mode: 'queued', delay_seconds: {webhook: 2}});
    const {command, advance} = local;
    await wait('.queue', '0 pending');
    const ack = Promise.withResolvers();
    const received = await receiver(t, local, 'resource_event.test', n => n === 1 ? ack.promise : 204);
    await command('webhook', {event_type: 'resource_event.test', fields: {properties: {}}});
    await wait('.job', 'Webhook waiting');
    assert.match(await text('.job'), /Run-wide .*00:00:02 UTC/);
    await wait('.delivery', 'pending');
    await checkDelivery(page, ['wait']);
    await shot('phone-waiting');
    await command('pause', {stage: 'webhook'});
    await advance(at(9));
    await wait('.job', 'Webhook paused');
    await wait('#clock', '00:00:09');
    assert.equal(await text('#status'), 'Live');
    assert.equal(received.length, 0);
    await shot('phone-stalled');
    await command('checkpoint', {label: 'stalled'});
    await page.click('#pause');
    await wait('#status', 'Paused');
    await command('resume', {stage: 'webhook'});
    await wait('#pause', 'Catch up');
    assert.match(await text('.job'), /Webhook paused/);
    await page.click('#pause');
    await wait('.job', 'Webhook ready');
    await wait('.queue', '1 ready');
    const step = command('step');
    try {
      await wait('.queue', '1 active');
      await wait('.job', 'Webhook active');
      assert.match(await text('.job'), /wait 9000 ms/);
      assert.match(await text('.job'), /lag 7000 ms/);
      await checkDelivery(page, ['active']);
      await shot('phone-active');
      await page.click('.job');
      await wait('#proof', '9000 ms');
      await wait('#proof', '7000 ms');
      await wait('#proof', '2 virtual s');
      await wait('#proof', 'Correlation ID');
      await shot('phone-stage');
    } finally {
      ack.resolve(500);
      await step;
    }
    await wait('.delivery', 'HTTP 500');
    assert.match(await text('#proof'), /Job started/);
    await page.keyboard.press('Escape');
    await wait('.job', 'Attempt 2 due');
    await checkFocus(page);
    await checkDelivery(page, ['err', 'wait']);
    assert.match(await text('.delivery'), /wait 9000 ms, lag 7000 ms/);
    // A second observer receives separately serialized entity and activity
    // objects. Its current job must still open attempt 2 and expose result 1.
    const snapshot = await page.browser().newPage();
    try {
      await snapshot.goto(local.url);
      await snapshot.waitForSelector('.delivery.retrying');
      await snapshot.click('.delivery');
      await snapshot.waitForSelector('#proof > button');
      assert.match(await snapshot.$eval('#proof', n => n.innerText), /Attempt\s+2/);
      await snapshot.click('#proof > button');
      assert.match(await snapshot.$eval('#proof', n => n.innerText), /Last attempt\s+1/);
    } finally {
      await snapshot.close();
    }
    const {pending} = await command('inspect');
    assert.equal(pending[0].due, at(14));
    assert.match(await text('.delivery'), /00:00:14 UTC/);
    await shot('phone-queued-retry');
    await page.keyboard.press('Enter');
    await wait('#proof', 'Job enqueued');
    await page.click('#proof > button');
    await wait('#proof', 'Delivery retrying');
    await wait('#proof', 'HTTP status');
    await page.keyboard.press('Escape');
    await advance(at(14));
    await wait('.delivery', 'HTTP 204');
    await wait('.queue', '0 pending, 0 ready, 0 active');
    await checkDelivery(page, ['err', 'done']);
    assert.equal(received.length, 2);
    assert.deepEqual(received[1], received[0]);
    assert.equal(await page.$('.job'), null);
    await page.setViewport(desktop);
    await shot('desktop-queued-delivered');
    await command('restore', {label: 'stalled'});
    await wait('#notice', 'Run reset');
    await wait('.job', 'Webhook paused');
    await page.click('.job');
    await wait('#proof', 'Snapshot at');
    assert.doesNotMatch(await text('#proof'), /9000 ms|7000 ms/);
    await page.click('#proof > button');
    await wait('#proof', 'Current delivery');
    await done();
  });

test('backfill exhaustion leaves REST unchanged and restore clears the interrupted history',
  {timeout: 30000}, async t => {
    const {local, page, wait, shot, done} = await open(t, {mode: 'queued'});
    const {request, advance, command, get} = local;
    const {body} = await request('POST', '/events/backfills', {
      timeframe_start: '2026-02-26T00:00:00Z', timeframe_end: '2026-02-27T00:00:00Z', close_time: at(1),
    });
    const path = '/events/backfills/' + body.id;
    await command('checkpoint', {label: 'before'});
    await command('arrange', {operation: 'stage', stage: 'backfill', outcomes: ['rejection', 'timeout', 'rejection']});
    await advance(at(2));
    await wait('.job', 'Attempt 3 due');
    await advance(at(4));
    await wait('.queue', '1 exhausted');
    assert.equal((await get(path)).status, 'pending');
    await wait('#instrument', 'Backfill / exhausted');
    await shot('phone-exhausted');
    await page.click('.input:last-child');
    await wait('#proof', 'rejection');
    await command('restore', {label: 'before'});
    await wait('.job', 'Attempt 1 due');
    assert.equal(await page.$('#inspection[open]'), null);
    await advance(at(1));
    await wait('.input:last-child', 'completed');
    assert.equal((await get(path)).status, 'reflected');
    await done();
  });

test('missing receiver exhausts its attempts and disabling the endpoint cancels a later job',
  {timeout: 30000}, async t => {
    const {local, wait, page, text, shot, done} = await open(t, {mode: 'queued', delay_seconds: {webhook: 1}});
    const {create, command, advance, request} = local;
    const endpoint = await create('/webhook_endpoints', {
      url: 'https://receiver.example.invalid/missing', enabled_event_types: ['resource_event.test'],
    });
    const send = () => command('webhook', {event_type: 'resource_event.test', fields: {properties: {}}});
    await send();
    const result = await advance('2026-03-03T00:00:00Z');
    await wait('.delivery.failed', 'timeout');
    await wait('.queue', '1 exhausted');
    assert.equal(result.count, 8);
    assert.match(await text('.delivery.failed'), /Attempt 8/);
    assert.doesNotMatch(await text('.delivery.failed'), /due/);
    assert.equal(await page.$$eval('.delivery.failed .pip.err', nodes => nodes.length), 8);
    await checkDelivery(page, Array(8).fill('err'));
    assert.match(await text('.delivery.failed'), /wait 10h/);
    await shot('phone-failed');
    await page.setViewport({width: 320, height: 844});
    await shot('320-failed');
    await page.click('.delivery.failed');
    await wait('#proof', 'Job exhausted');
    await page.evaluate(() => [...document.querySelectorAll('#proof .related')]
      .find(b => b.innerText.includes('Job exhausted')).click());
    await wait('#proof', '36000000 ms');
    await page.keyboard.press('Escape');
    await send();
    await wait('.delivery.pending', 'Attempt 1 due');
    await request('POST', '/webhook_endpoints/' + endpoint.id + '/disable');
    await wait('#instrument', 'Webhook / canceled');
    await wait('.queue', '0 pending');
    assert.equal(await page.$('.delivery.pending'), null);
    assert.equal(await page.$('.job'), null);
    await done();
  });

test('one signed event keeps attempts independent across two endpoints', async t => {
  const {local, wait, page, shot, done} = await open(t, {mode: 'queued'});
  const type = 'resource_event.test';
  const received = await receiver(t, local, type, () => 204);
  const missing = await local.create('/webhook_endpoints', {
    url: 'https://receiver.example.invalid/missing', enabled_event_types: [type],
  });
  await local.command('webhook', {event_type: type, fields: {properties: {}}});
  await local.command('drain', {limit: 100});
  await wait('.delivery.delivered', 'HTTP 204');
  await wait('.delivery.retrying', 'Attempt 2 due');
  const {pending} = await local.command('inspect');
  assert.equal(received.length, 1);
  assert.equal(pending[0].event_id, received[0].id);
  assert.equal(pending[0].endpoint_id, missing.id);
  assert.equal(await page.$$eval('.delivery', rows => rows.length), 2);
  assert.equal(await page.$eval('.delivery.delivered .pips', n => n.ariaLabel), 'Attempt 1 succeeded');
  assert.equal(await page.$eval('.delivery.retrying .pips', n => n.ariaLabel), 'Attempt 1 unsuccessful, Attempt 2 waiting');
  await shot('phone-endpoints');
  await done();
});

test('pool and threshold selection stay scoped and survive an unrelated commit', async t => {
  const {local, wait, page, text, done} = await open(t);
  const c = await local.create('/customers', {name: 'Pools', email: 'pools@example.invalid',
    external_customer_id: 'pools', timezone: 'UTC'});
  const grant = (currency, amount) => local.create('/customers/' + c.id + '/credits/ledger_entry',
    {entry_type: 'increment', currency, amount});
  await grant('credits', 80);
  const alert = await local.create('/alerts/external_customer_id/pools', {type: 'credit_balance_dropped',
    currency: 'credits', thresholds: [{value: 10}, {value: 20}]});
  await grant('USD', 35);
  await page.waitForSelector('select[name=pool]');
  const pool = c.id + '/credits';
  await page.select('select[name=pool]', pool);
  await page.select('select[name=rule]', alert.id + '/20');
  await wait('.ruler', '20 threshold');
  assert.equal(await page.$eval('.ruled', n => n.style.getPropertyValue('--level')), '25%');
  await grant('USD', 5);
  await wait('#customer', '40 USD');
  assert.equal(await text('.balance'), '80');
  assert.equal(await page.$$eval('.cut', rows => rows.length), 1);
  assert.equal(new URL(page.url()).searchParams.get('rule'), alert.id + '/20');
  await page.select('select[name=pool]', c.id + '/USD');
  await wait('.balance', '40');
  assert.equal(await page.$('.ruled'), null);
  assert.equal(await page.$('.rule'), null);
  await done();
});

test('four workers, delayed HTTP and S3 usage, signed retry and invoice agree with REST at each commit',
  {timeout: 110000}, async t => {
    const {local, page, text, wait, shot, done} = await open(t, {mode: 'queued', workers: 4}, {
      telemetry: true, s3: {
        bucket: 'source-bucket', dead_letter_bucket: 'fail-bucket', region: 'eu-west-1',
        queue_arn: 'arn:aws:sqs:eu-west-1:000000000000:orb-events',
        source_access: ['s3:ListBucket', 's3:GetObject', 's3:GetObjectAcl'],
        dead_letter_access: ['s3:ListBucket', 's3:GetObject', 's3:GetObjectAcl', 's3:PutObject', 's3:PutObjectAcl'],
      },
    });
    const {credits, usage, report, upload, upcoming, alert} = await setup(local);
    const received = await receiver(t, local, 'customer.credit_balance_dropped', n => n === 1 ? 500 : 204);
    const {command, advance, get} = local;
    await advance(at(1));
    for (const stage of ['metering', 'rating', 'ledger', 'invoice', 'alert', 'webhook']) {
      await command('delay', {stage, seconds: stage === 'alert' ? 2 : 1});
    }
    await wait('.ruler', '20 threshold');
    const recording = process.env.MONITOR_RECORD;
    await page.setViewport(desktop);
    const video = recording && await page.screencast({path: recording, format: 'webm', fps: 15});
    if (video) t.after(() => video.stop());
    const capture = async label => {
      await page.mouse.move(2, 2);
      assert.doesNotMatch(await text('body'), /twin-synthetic-test|source-bucket|receiver\.example|traceparent|Bearer /);
      if (video) return delay(950);
      for (const [prefix, size] of [['phone', phone], ['desktop', desktop]]) {
        await page.setViewport(size);
        await page.evaluate(() => scrollTo(0, 0));
        if (label === 'issued') {
          assert.ok(await page.$eval('.delivery', n => n.getBoundingClientRect().bottom <= innerHeight));
        }
        if (label === 'attempt' && prefix === 'phone') {
          const ids = await page.$$eval('#proof .identifier', nodes =>
            nodes.map(n => [n.textContent, n.getClientRects().length]));
          assert.ok(ids.length >= 5 && ids.every(([, lines]) => lines === 1), JSON.stringify(ids));
        }
        await shot(prefix + '-worker-' + label);
      }
    };
    const field = key => page.$$eval('#proof dt', (nodes, label) =>
      nodes.find(n => n.textContent === label)?.nextElementSibling.textContent, key);
    const check = async (units, balance, invoiced, inAlert) => {
      const meter = (await get(usage)).data[0].usage[0].quantity;
      const available = (await get(credits + '/balance?currency=credits')).balance;
      const line = (await get(upcoming)).line_items[0];
      const triggered = (await get(alert)).balance_alert_status[0].in_alert;
      assert.deepEqual([meter, available, line.quantity, triggered], [units, balance, invoiced, inAlert]);
      await wait('.rule', triggered ? 'In alert' : 'Armed');
      await wait('.position .reading-line b', meter + ' units');
      assert.equal(await text('.position .reading-line b'), meter + ' units');
      assert.equal(await text('.balance'), String(available));
      assert.equal(await text('.at > b'), String(available));
      if (line.amount === '0.00') assert.equal(await page.$('.cash'), null);
      else {
        await wait('.cash', '$' + line.amount);
        assert.equal(await text('.money small'), 'Upcoming USD');
        assert.equal(await text('.cash b'), '$5.00');
      }
    };
    await check(0, 100, 0, false);
    await capture('grant');
    const traces = [];
    for (const [index, [key, count, before, after, old, current]] of [
      ['first', 40, 0, 40, 100, 20], ['cross', 5, 40, 45, 20, 10], ['overage', 15, 45, 60, 10, 0],
    ].entries()) {
      const start = 1 + index * 12;
      await advance(at(start));
      const file = index === 1;
      const priorAlert = index === 2;
      if (file) {
        await local.putReport(report(key, count));
        await wait('.position .job', 'Run-wide');
        assert.equal(await page.$('.cut.waiting'), null);
        await check(before, old, before, false);
        await capture('file');
        assert.equal((await command('step')).count, 1);
      } else {
        await upload(key, count);
      }
      const pending = async (stage, total) => {
        await wait('.cut.waiting', stage);
        await wait('.position .job', file ? 'S3' : 'HTTP');
        assert.match(await text('.cut.waiting'), new RegExp('^' + count + ' units'));
        assert.equal(await page.$('.waiting .spent'), null);
        await check(total, old, before, priorAlert);
      };
      await pending('Metering', before);
      await capture(key + '-accepted');
      await page.focus('.cut.waiting');
      await page.keyboard.press('Enter');
      await wait('#proof', 'Input revision');
      assert.equal(await field('Input revision'), String(index + 1));
      assert.equal(await field('Source'), file ? 's3' : 'http');
      const trace = await field('Trace ID');
      assert.match(trace, /^[a-f0-9]{32}$/);
      traces.push(trace);
      if (video) await delay(800);
      await page.keyboard.press('Escape');
      await page.waitForSelector('.cut.waiting:focus');
      if (!index) {
        await command('pause', {stage: 'metering'});
        await wait('.job', 'Metering paused');
        assert.equal(await text('#status'), 'Live');
        await capture('paused-stage');
        await page.click('#pause');
        await wait('#status', 'Paused');
        await command('resume', {stage: 'metering'});
        await advance(at(start + 1));
        await wait('#pause', 'Catch up');
        assert.equal(await text('.position .reading-line b'), '0 units');
        await capture('paused-view');
        await page.click('#pause');
      } else await advance(at(start + 1));
      await pending('Rating', after);
      await capture(key + '-metered');
      await advance(at(start + 2));
      await pending('Ledger', after);
      if (!index) {
        await command('hold', {stage: 'ledger'});
        const posting = advance(at(start + 3));
        try {
          await wait('.job', 'Ledger held before commit');
          await wait('.queue', '1 active');
          assert.ok(await page.$('.job .pip.active'));
          await check(after, old, before, false);
          await capture('held');
          await page.click('.job');
          await wait('#proof', 'Calculated, held before commit');
          assert.equal(await field('Trace ID'), trace);
          assert.equal(await field('Transition'), 'enqueued');
          assert.equal(await field('Usage revision'), '1');
          await capture('calculation');
        } finally {
          await command('release');
          await posting;
        }
        await wait('.balance', '20');
        assert.equal(await field('Worker'), 'Calculated, held before commit');
        await page.keyboard.press('Escape');
        await page.waitForSelector('.queue:focus');
      } else await advance(at(start + 3));
      await wait('.outcome', count + ' units posted');
      assert.equal(await page.$('.cut.waiting'), null);
      assert.equal(await page.$$eval('.spent', rows => rows.length), index + 1);
      await check(after, current, before, priorAlert);
      await capture(key + '-posted');
      await page.click('.at');
      await wait('#proof', 'Credits used');
      assert.equal(await field('Trace ID'), trace);
      if (video) await delay(750);
      await page.click('#proof .readback');
      await wait('#proof', 'Job completed');
      assert.equal(await field('Stage'), 'Ledger');
      assert.equal(await field('Trace ID'), trace);
      assert.equal(await field('Virtual wait'), '1000 ms');
      if (video) await delay(750);
      await page.keyboard.press('Escape');
      await advance(at(start + 4));
      await wait('.position .job', 'Alert waiting');
      await check(after, current, after, priorAlert);
      await advance(at(start + 5));
      await wait('#clock', at(start + 5).slice(11, 19));
      await check(after, current, after, index > 0);
      assert.equal(await page.$('.cut.waiting'), null);
      assert.equal(received.length, priorAlert ? 2 : 0);
      await capture(key + '-evaluated');
      if (!file) continue;
      await wait('.delivery.pending', 'Balance alert waiting');
      await advance(at(start + 6));
      await wait('.delivery.retrying', 'HTTP 500');
      await check(after, current, after, true);
      assert.equal(received.length, 1);
      await capture('retry');
      await page.click('.delivery');
      await wait('#proof', 'Inspect delivery');
      assert.equal(await field('Attempt'), '2');
      assert.equal(await field('Trace ID'), trace);
      if (video) await delay(750);
      await page.click('#proof > button');
      await wait('#proof', 'Inspect crossing');
      assert.equal(await field('Last attempt'), '1');
      assert.equal(await field('Next attempt'), '2');
      assert.equal(await field('HTTP status'), '500');
      assert.equal(await field('Trace ID'), trace);
      assert.match(await field('Cause'), /Job retry .* Attempt 1/);
      await capture('attempt');
      await page.click('#proof > button');
      await wait('#proof', 'Threshold updated');
      assert.equal(await field('Trace ID'), trace);
      if (video) await delay(750);
      await page.keyboard.press('Escape');
      await upload(key, count);
      await wait('.cut.repeat', '5 units again');
      await check(after, current, after, true);
      assert.equal(await page.$('.repeat .spent'), null);
      assert.equal(await page.$$eval('.spent', rows => rows.length), 2);
      await capture('duplicate');
      await page.evaluate(() => dispatchEvent(new Event('offline')));
      await wait('.at', 'Last seen');
      await page.setOfflineMode(true);
      await advance(at(start + 11));
      assert.equal(received.length, 2);
      assert.deepEqual(received[1], received[0]);
      assert.match(await text('#clock'), /1 Mar 2026.*00:00:19 UTC/);
      assert.match(await text('.delivery'), /HTTP 500/);
      await capture('stale');
      await page.setOfflineMode(false);
      await page.evaluate(() => dispatchEvent(new Event('online')));
      await wait('#status', 'Live');
      await wait('.delivery.delivered', 'HTTP 204');
      await check(after, current, after, true);
      assert.equal(await page.$eval('.delivery .pips', n => n.ariaLabel), 'Attempt 1 unsuccessful, Attempt 2 succeeded');
      await capture('recovered');
    }
    await page.click('.cash');
    await wait('#proof', 'upcoming');
    assert.equal(await field('Trace ID'), traces[2]);
    assert.equal(await field('Applied'), '100.00 credits');
    assert.equal(await field('Uncovered'), '5.00 USD');
    assert.equal(await field('Invoice'), undefined);
    await capture('preview');
    await page.keyboard.press('Escape');
    await page.click('#live-link');
    await advance('2026-04-01T12:01:00Z');
    await wait('.outcome', 'Invoice issued');
    const invoice = (await get('/invoices')).data[0];
    assert.equal(invoice.status, 'issued');
    assert.equal(invoice.amount_due, '5.00');
    assert.equal(await text('.cash b'), '$' + invoice.amount_due);
    assert.equal(await text('.position .reading-line b'), invoice.line_items[0].quantity + ' units');
    assert.equal(await text('.balance'), String((await get(credits + '/balance?currency=credits')).balance));
    assert.deepEqual(await page.$$eval('.cut > b', rows => rows.map(n => n.innerText)), ['100', '20', '10', '10', '0']);
    assert.deepEqual(await page.$$eval('.cut', rows => rows.map(n => n.ariaLabel.split(',')[0])),
      ['Grant', '40 units', '5 units', '5 units again', '15 units']);
    assert.equal(await page.$$eval('[data-kind="delivery.delivered"]', rows => rows.length), 1);
    assert.equal(await page.$$eval('[data-kind="credit.consumed"]', rows => rows.length), 3);
    await capture('issued');
    if (!video) {
      await page.setViewport({width: 320, height: 844});
      assert.ok(await page.$eval('.delivery', n => n.getBoundingClientRect().bottom <= innerHeight));
      await shot('320-worker-issued');
      review(local);
    }
    await page.click('.cash');
    await wait('#proof', invoice.id);
    assert.equal(await field('Status'), 'issued');
    if (video) {
      // The screencast emits each frame on the next paint. Include the
      // invoice inspection and return to ensure the issued result is visible.
      await delay(1100);
      await page.keyboard.press('Escape');
      await page.click('#live-link');
      await delay(1400);
      await page.hover('.cash');
      await delay(200);
      await video.stop();
    }
    assert.equal(new Set(traces).size, 3);
    const spans = await local.spans();
    for (const trace of traces) {
      for (const stage of ['metering', 'rating', 'ledger', 'invoice', 'alert']) {
        assert.ok(spans.some(s => s.name === stage && s.trace_id === trace), stage);
      }
    }
    await done();
  });

test('owner collision, mixed batches and later reports cannot label another customer’s job', async t => {
  const {local, page, wait, text, shot, done} = await open(t, {mode: 'queued', paused: ['webhook', 'metering']});
  const {report, customer} = await setup(local);
  const {command, request, create, advance} = local;
  const other = await create('/customers', {name: 'Other', external_customer_id: 'other', email: 'other@example.invalid'});
  await create('/webhook_endpoints', {url: 'https://receiver.example.invalid/missing',
    enabled_event_types: ['resource_event.test']});
  await advance(at(1));
  const {event_id} = await command('webhook', {event_type: 'resource_event.test', fields: {properties: {}}});
  assert.ok(event_id);
  await request('POST', '/ingest', {events: [report(event_id, 8), report('other-input', 7, 'other')]});
  await wait('#feed', 'Usage accepted');
  await page.select('select[name=customer]', customer);
  await wait('#subject', 'shared');
  await wait('.delivery', 'Run-wide');
  await wait('.position .job', 'Run-wide');
  assert.equal(await page.$('.cut.waiting'), null);
  assert.equal(await page.$('#feed [data-kind="delivery.pending"]'), null);
  assert.equal(await page.$('#feed [data-kind="job.enqueued"]'), null);
  await page.click('[data-kind="usage.accepted"]');
  await wait('#event', '8 units');
  assert.doesNotMatch(await text('#event'), /Delivery pending|Webhook/);
  await page.click('#live .back');
  await request('POST', '/ingest', {events: [report('one', 2), report('two', 3)]});
  await wait('.cut.waiting', '2 reports');
  await request('POST', '/ingest', {events: [report('later', 11, 'other')]});
  await wait('.queue', 'pending');
  await page.select('select[name=customer]', other.id);
  await wait('#subject', 'other');
  await wait('.position', '11 units');
  assert.doesNotMatch(await text('.position'), /2 reports/);
  await page.select('select[name=customer]', customer);
  await wait('.cut.waiting', '2 reports');
  assert.doesNotMatch(await text('.position'), /11 units/);
  await page.click('.queue');
  await wait('#proof', 'Worker capacity');
  await wait('#proof', 'Jobs in this run');
  await shot('phone-worker-queue');
  await done();
});
