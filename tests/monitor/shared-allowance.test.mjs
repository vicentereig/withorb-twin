import assert from 'node:assert/strict';
import {test} from 'node:test';
import {setTimeout as delay} from 'node:timers/promises';
import {at, desktop, open, phone, receiver, s3} from './visual.mjs';

// Synthetic workspace economics. A single grant expires when the first
// seven-day usage window closes. The next window has no renewal.
// Set MONITOR_ALLOWANCE_RECORD to a WebM path for a fixed desktop screencast.
const day = 86400;
const expiry = at(7 * day);
const workspace = 'Juniper Studio';
const chat = 'chat messages';
const agent = 'agent runs';

async function setup({create, get}) {
  const customer = await create('/customers', {name: workspace, external_customer_id: workspace,
    email: 'accounts@juniper.example.invalid', timezone: 'UTC'});
  const credits = '/customers/' + customer.id + '/credits';
  const grant = await create(credits + '/ledger_entry', {entry_type: 'increment', currency: 'credits',
    amount: 100, effective_date: at(0), expiry_date: expiry});
  assert.equal(grant.credit_block.expiry_date, expiry);

  async function price(event, unit, product, rate) {
    const item = await create('/items', {name: unit});
    const name = product + ' · ' + rate + (rate === '1' ? ' credit' : ' credits') + ' each';
    const metric = await create('/metrics', {item_id: item.id, name, description: null, status: 'active',
      sql: "SELECT COUNT(*) FROM events WHERE event_name = '" + event + "'"});
    return {price: {name: event, item_id: item.id, billable_metric_id: metric.id, currency: 'credits',
      cadence: 'custom', billing_cycle_configuration: {duration: 7, duration_unit: 'day'},
      model_type: 'unit', unit_config: {unit_amount: rate}, conversion_rate: 0.05}};
  }
  const plan = await create('/plans', {name: 'AI workspace · Weekly allowance', currency: 'USD', prices: [
    await price(chat, 'messages', 'Chat', '1'),
    await price(agent, 'runs', 'Coding agent', '5'),
  ]});
  const published = await get('/plans/' + plan.id);
  assert.deepEqual(published.prices.map(p => [p.name, p.price_type, p.currency, p.unit_config.unit_amount,
    p.conversion_rate]), [[chat, 'usage_price', 'credits', '1', 0.05], [agent, 'usage_price', 'credits', '5', 0.05]]);
  const sub = await create('/subscriptions', {customer_id: customer.id, plan_id: plan.id, auto_issuance: true});
  const rule = await create('/alerts/external_customer_id/' + encodeURIComponent(workspace),
    {type: 'credit_balance_dropped', currency: 'credits', thresholds: [{value: 20}]});
  return {customer, credits, grant, prices: published.prices, rule, usage: '/subscriptions/' + sub.id + '/usage',
    upcoming: '/invoices/upcoming?subscription_id=' + sub.id};
}

test('shared weekly allowance counts chats and coding-agent runs independently through a retry and issued overage',
  {timeout: 120000}, async t => {
    const {local, page, wait, text, shot, done} = await open(t, {mode: 'queued', workers: 4}, {s3});
    const {get, request, advance, command} = local;
    const {customer, credits, grant, prices, rule, usage, upcoming} = await setup(local);
    const received = await receiver(t, local, 'customer.credit_balance_dropped', () => 204);
    await advance(at(1));
    for (const stage of ['metering', 'rating', 'ledger', 'invoice', 'alert', 'webhook']) {
      await command('delay', {stage, seconds: stage === 'alert' ? 2 : 1});
    }
    await wait('#subject', workspace);
    await wait('.ruler', '20 threshold');
    await page.setViewport(desktop);
    const field = key => page.$$eval('#proof dt', (nodes, label) =>
      nodes.find(n => n.textContent === label)?.nextElementSibling.textContent, key);
    // The stream replaces instrument buttons as worker snapshots arrive.
    await page.locator('.queue').click();
    await wait('#proof', 'Worker capacity');
    assert.equal(await field('Worker capacity'), '4');
    await page.click('#close');
    await page.mouse.move(2, 2);
    const recording = process.env.MONITOR_ALLOWANCE_RECORD;
    const video = recording && await page.screencast({path: recording, format: 'webm', fps: 15});
    if (video) t.after(() => video.stop());
    async function hold(label, ms) {
      await page.mouse.move(2, 2);
      assert.doesNotMatch(await text('body'), /twin-synthetic-test|source-bucket|receiver\.example|Bearer /);
      if (video) return delay(ms);
      for (const [prefix, size] of [['phone', phone], ['desktop', desktop]]) {
        await page.setViewport(size);
        await page.evaluate(() => scrollTo(0, 0));
        await shot(prefix + '-allowance-' + label);
      }
    }
    const ledger = async () => (await get(credits + '/ledger?currency=credits')).data;
    const balance = () => get(credits + '/balance?currency=credits');
    const quantities = async path => {
      const {data} = await get(path);
      assert.equal(data.length, 2);
      return prices.map(p => data.find(m => m.billable_metric.id === p.billable_metric.id).usage[0].quantity);
    };
    function lines(invoice, totals) {
      assert.equal(invoice.line_items.length, 2);
      const rows = prices.map(p => invoice.line_items.find(line => line.price.id === p.id));
      assert.deepEqual(rows.map(l => l.quantity), totals);
      assert.deepEqual(rows.map(l => Number(l.adjusted_subtotal)), [totals[0], totals[1] * 5]);
      return rows;
    }
    async function counters([messages, runs], closed = false) {
      const displays = await page.$$eval('.position .reading-line', nodes =>
        nodes.map(n => [n.firstChild.textContent.replace(/\s*–\s*/g, '–'), n.querySelector('b').textContent])
          .filter(([label]) => label !== 'Customer jobs'));
      const expected = [
        ['1–7 Mar · Chat · 1 credit each', messages + ' messages'],
        ['1–7 Mar · Coding agent · 5 credits each', runs + ' runs'],
      ];
      if (closed) expected.push(['8–14 Mar · Chat · 1 credit each', '0 messages'],
        ['8–14 Mar · Coding agent · 5 credits each', '0 runs']);
      assert.deepEqual(displays.sort(), expected.sort());
    }
    async function check(meter, left, invoiced, inAlert) {
      assert.deepEqual(await quantities(usage), meter);
      const summary = await balance();
      assert.equal(summary.balance, left);
      assert.equal(summary.next_expiry_date, left ? expiry : null);
      assert.equal(summary.next_expiry_balance, left || null);
      const rows = lines(await get(upcoming), invoiced);
      const status = (await get('/alerts/' + rule.id)).balance_alert_status;
      assert.deepEqual(status, [{threshold_value: 20, in_alert: inAlert}]);
      await wait('.rule', inAlert ? 'In alert' : 'Armed');
      assert.equal(await text('.balance'), String(left));
      assert.equal(await text('.at > b'), String(left));
      await counters(meter);
      if (invoiced[1] === 18) {
        assert.equal(await text('.money small'), 'Upcoming USD');
        assert.equal(await text('.cash b'), '$1.00');
      } else {
        assert.deepEqual(rows.map(l => l.amount), ['0.00', '0.00']);
        assert.equal(await page.$('.cash'), null);
      }
    }
    const send = async events => {
      const {headers, body} = await request('POST', '/ingest', {events});
      assert.deepEqual(body.validation_failed, []);
      assert.equal(headers.has('idempotent-replayed'), false);
    };
    await check([0, 0], 100, [0, 0], false);
    await hold('grant', 3200);
    let prior = [0, 0], left = 100;
    for (const [event, count, start, totals, after] of [
      [chat, 20, 1, [20, 0], 80],
      [agent, 12, day + 1, [20, 12], 20],
      [chat, 10, 3 * day + 1, [30, 12], 10],
      [agent, 6, 6 * day + 1, [30, 18], 0],
    ]) {
      await advance(at(start));
      const events = Array.from({length: count}, (_, i) => ({event_name: event, external_customer_id: workspace,
        timestamp: at(start), properties: {}, idempotency_key: (event === chat ? 'chat-' : 'agent-') + start + '-' + i}));
      if (event === agent) {
        await local.putReport(events, 'runs-' + count + '.jsonl');
        await wait('.position .job', 'Run-wide');
        await check(prior, left, prior, left < 20);
        assert.equal((await command('step')).count, 1);
      } else await send(events);
      await wait('.cut.waiting', 'Metering');
      await wait('.cut.waiting', count + ' ' + event);
      await wait('.position .job', event === agent ? 'S3' : 'HTTP');
      assert.equal(await page.$('.waiting .spent'), null);
      await check(prior, left, prior, left < 20);
      await hold(count + '-accepted', 1300);
      await advance(at(start + 1));
      await wait('.cut.waiting', 'Rating');
      await check(totals, left, prior, left < 20);
      await advance(at(start + 2));
      await wait('.cut.waiting', 'Ledger');
      await check(totals, left, prior, left < 20);
      if (after === 20) await hold('rated', 1600);
      await advance(at(start + 3));
      await wait('.outcome', count + ' ' + event + ' posted');
      await page.waitForSelector('.cut.waiting', {hidden: true});
      await check(totals, after, prior, left < 20);
      await advance(at(start + 4));
      await wait('.position .job', 'Alert waiting');
      await check(totals, after, totals, left < 20);
      await advance(at(start + 5));
      await wait('#clock', at(start + 5).slice(11, 19));
      await check(totals, after, totals, after < 20);
      assert.equal(received.length, left < 20 ? 1 : 0);
      if (after === 10) {
        await wait('.delivery.pending', 'Balance alert waiting');
        await hold('crossing', 1700);
        await advance(at(start + 6));
        await wait('.delivery.delivered', 'HTTP 204');
        assert.equal(received.length, 1);
        assert.equal(received[0].customer.id, customer.id);
        assert.equal(received[0].properties.balance_threshold, '20');
        assert.equal(received[0].properties.alert_configuration.id, rule.id);
        await hold('alert', 2700);
        const original = await ledger();
        await send(events);
        await wait('.cut.repeat', 'Duplicate');
        await check(totals, 10, totals, true);
        assert.deepEqual(await ledger(), original);
        assert.equal(await page.$('.cut.waiting'), null);
        assert.equal(await page.$('.repeat .spent'), null);
        await hold('retry', 2300);
        await page.locator('.cut.repeat').click();
        await wait('#proof', 'Duplicate request');
        assert.equal(await field('Accepted rows'), '0');
        assert.equal(await field('Duplicates'), '10');
        assert.equal(await field('New effect'), 'None');
        await hold('duplicate', 3400);
        await page.click('#close');
      } else {
        if (after === 20) assert.equal(await page.$('.delivery'), null);
        await hold(count + '-posted', 3100);
      }
      prior = totals;
      left = after;
    }
    async function inspectLine(bill, status) {
      const [messages, runs] = lines(bill, [30, 18]);
      assert.equal(Number(messages.adjusted_subtotal) + Number(runs.adjusted_subtotal), 120);
      assert.deepEqual([messages.credits_applied, runs.credits_applied], ['30.00', '70.00']);
      assert.deepEqual([messages.amount, runs.amount], ['0.00', '1.00']);
      assert.equal(Number(runs.adjusted_subtotal) - Number(runs.credits_applied), 20);
      assert.equal(20 * runs.price.conversion_rate, Number(runs.amount));
      await page.locator('.cash').click();
      await wait('#proof', runs.id);
      assert.equal(await field('Status'), status);
      assert.equal(await field('Invoice'), status === 'upcoming' ? undefined : bill.id);
      assert.equal(await field('Price'), agent);
      assert.equal(await field('Adjusted subtotal'), '90.00 credits');
      assert.equal(await field('Applied'), '70.00 credits');
      assert.equal(await field('Conversion'), '20 credits × 0.05 USD');
      assert.equal(await field('Uncovered'), '1.00 USD');
      await hold(status + '-line', 3700);
      await page.click('#close');
    }
    await inspectLine(await get(upcoming), 'upcoming');
    await advance(at(7 * day + 12 * 3600 + 60));
    await wait('.outcome', 'Invoice issued');
    const {data} = await get('/invoices');
    assert.equal(data.length, 1);
    const [invoice] = data;
    assert.equal(invoice.status, 'issued');
    assert.equal(invoice.amount_due, '1.00');
    assert.equal(invoice.currency, 'USD');
    const entries = await ledger();
    assert.ok(entries.every(e => e.credit_block.id === grant.credit_block.id));
    const debits = entries.filter(e => e.entry_type === 'decrement');
    assert.equal(debits.reduce((sum, e) => sum + e.amount, 0), 100);
    assert.equal((await balance()).balance, 0);
    assert.equal(await text('.balance'), '0');
    assert.equal(await text('.cash b'), '$1.00');
    assert.deepEqual(await quantities(usage), [0, 0]);
    assert.deepEqual(await quantities(usage + '?timeframe_start=' + at(0) + '&timeframe_end=' + expiry), [30, 18]);
    await counters([30, 18], true);
    assert.deepEqual(await page.$$eval('.cut > b', rows => rows.map(n => n.innerText)),
      ['100', '80', '20', '10', '10', '0']);
    assert.equal(await page.$$eval('.spent', rows => rows.length), 4);
    assert.deepEqual(await page.$$eval('.cut', rows => rows.map(n => n.ariaLabel.split(',')[0])),
      ['Grant', '20 chat messages', '12 agent runs', '10 chat messages', '10 rows again', '6 agent runs']);
    assert.equal(await page.$$eval('[data-kind="usage.accepted"]', rows => rows.length), 48);
    assert.equal(await page.$$eval('[data-kind="request.duplicate"]', rows => rows.length), 1);
    assert.equal(await page.$$eval('[data-kind="credit.consumed"]', rows => rows.length), 4);
    assert.equal(await page.$$eval('[data-kind="delivery.delivered"]', rows => rows.length), 1);
    assert.equal(received.length, 1);
    assert.equal(await text('select[name=line] option:checked'), 'agent runs · 1.00 USD');
    await hold('issued', 3400);
    await inspectLine(invoice, 'issued');
    await page.click('#live-link');
    await hold('final', 3200);
    if (video) {
      // Flush the last quiet hold with a real browser paint.
      await page.hover('.cash');
      await delay(250);
      await video.stop();
    } else {
      await page.setViewport({width: 320, height: 1100});
      await shot('320-allowance-issued');
      const covered = await page.$eval('select[name=line]', select =>
        [...select.options].find(option => option.textContent === 'chat messages · 0.00 USD').value);
      await page.select('select[name=line]', covered);
      assert.equal(await page.$('.cash'), null);
      assert.equal(await text('.balance'), '0');
      await counters([30, 18], true);
    }
    await done();
  });
