import {test} from 'node:test';
import {createRequire} from 'node:module';
import assert from 'node:assert/strict';
import {twin} from './twin.mjs';

const require = createRequire(import.meta.url);
const puppeteer = require(require.resolve('puppeteer-core', {
  paths: [process.env.HALLMARK_PUPPETEER, process.cwd()].filter(Boolean),
}));
const chrome = process.env.CHROME_PATH || (process.platform === 'darwin'
  ? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome' : '/usr/bin/chromium');

test('embedded stream distinguishes a paused view from stalled work and resumes once', {timeout: 30000}, async t => {
  const local = await twin({execution: {mode: 'queued', paused: ['webhook']}});
  t.after(() => local.close());
  const browser = await puppeteer.launch({executablePath: chrome, headless: true});
  t.after(() => browser.close());
  const page = await browser.newPage();
  page.setDefaultTimeout(5000);
  // Load just the embedded adapter from the running executable. All controls
  // stay in the test process on the private socket.
  await page.goto(new URL('stream.js', local.url).href);
  await page.evaluate(async () => {
    const {observe, progress, applyFrame} = await import('./stream.js');
    window.control = observe(state => {
      window.view = state;
      window.work = progress(state.data);
    });
    window.apply = applyFrame;
  });
  const wait = predicate => page.waitForFunction(predicate);
  await wait(() => view.phase === 'Live' && work.queue?.pending === 0);
  await local.command('checkpoint', {label: 'before'});
  const endpoint = await local.create('/webhook_endpoints', {
    url: 'https://receiver.example.invalid/hidden', enabled_event_types: ['resource_event.test'],
  });
  await local.command('webhook', {event_type: 'resource_event.test', fields: {properties: {message: 'secret-fixture'}}});
  await wait(() => work.queue.pending === 1 && work.jobs.length === 1);
  assert.deepEqual(await page.evaluate(() => [view.paused, work.queue.paused, work.queue.ready, work.jobs[0].transition]),
    [false, ['webhook'], 0, 'enqueued']);
  await page.evaluate(() => {
    control.pause();
    dispatchEvent(new Event('offline'));
  });
  await local.command('resume', {stage: 'webhook'});
  // No receiver is attached. The offline dispatch records a timeout.
  await local.command('step');
  await page.evaluate(() => dispatchEvent(new Event('online')));
  await wait(() => view.phase === 'Live' && view.unseen > 0);
  assert.deepEqual(await page.evaluate(() => [view.paused, work.jobs[0].attempt, work.queue.paused]), [true, 1, ['webhook']]);
  await page.evaluate(() => control.pause());
  await wait(() => work.jobs[0]?.attempt === 2);
  assert.deepEqual(await page.evaluate(() => [work.queue.paused, work.jobs[0].due]), [[], '2026-03-01T00:00:05Z']);
  assert.deepEqual(await page.evaluate(() => [work.deliveries[0].status, work.deliveries[0].outcome]), ['retrying', 'timeout']);
  await local.request('POST', '/webhook_endpoints/' + endpoint.id + '/disable');
  await wait(() => work.queue.pending === 0 && work.jobs.length === 0);
  assert.deepEqual(await page.evaluate(() => {
    const data = view.data;
    const jobs = data.activity.filter(f => f.entity.type === 'job');
    const end = jobs.at(-1);
    // Duplicate transport frames must be harmless and a missing scheduler
    // transition must invalidate a contiguous-looking socket sequence.
    apply(data, end);
    let rejected = false;
    try {
      apply(data, {...end, sequence: data.sequence + 1, event_sequence: end.event_sequence + 2});
    } catch { rejected = true; }
    return [rejected, data.eventSequence, data.activity.filter(f => f.entity.type === 'job').map(f => f.event_sequence)];
  }), [true, 5, [1, 2, 3, 4, 5]]);
  const old = await page.evaluate(() => view.data.generation);
  await local.command('restore', {label: 'before'});
  await page.waitForFunction(generation => view.phase === 'Live' && view.data.generation !== generation, {}, old);
  assert.deepEqual(await page.evaluate(() => [view.data.eventSequence, work.jobs, view.data.activity]), [0, [], []]);
  await local.command('revoke', {key: 'twin-synthetic-test'});
  await wait(() => view.reason === 'unauthorized');
  assert.deepEqual(await page.evaluate(() => [view.data, work.queue, work.jobs]), [null, null, []]);
});

test('queued instrument follows published usage, posting, upcoming line and signed alert without refresh',
  {timeout: 30000}, async t => {
    const local = await twin({execution: {mode: 'queued', paused: ['webhook']}});
    t.after(() => local.close());
    const {create, command, request, get} = local;
    const customer = alias => create('/customers', {name: alias, email: alias + '@example.invalid',
      external_customer_id: alias, timezone: 'UTC'});
    const {id} = await customer('payer');
    const other = await customer('other');
    const credits = '/customers/' + id + '/credits';
    await create(credits + '/ledger_entry', {entry_type: 'increment', currency: 'credits', amount: 100});
    const item = await create('/items', {name: 'calls'});
    const metric = await create('/metrics', {name: 'calls', item_id: item.id, description: null, status: 'active',
      sql: "SELECT SUM(units) FROM events WHERE event_name = 'calls'"});
    const price = {name: 'Calls', currency: 'credits', cadence: 'monthly', item_id: item.id,
      billable_metric_id: metric.id, model_type: 'unit', unit_config: {unit_amount: '2'}, conversion_rate: 0.25};
    const plan = await create('/plans', {name: 'Metered', currency: 'USD', prices: [{price}]});
    const sub = await create('/subscriptions', {external_customer_id: 'payer', plan_id: plan.id, auto_issuance: true});
    await create('/alerts/external_customer_id/payer', {type: 'credit_balance_dropped', currency: 'credits',
      thresholds: [{value: 20}]});
    await create('/webhook_endpoints', {url: 'https://receiver.example.invalid/hidden',
      enabled_event_types: ['customer.credit_balance_dropped']});
    const at = n => '2026-03-01T00:00:0' + n + 'Z';
    await local.advance(at(1));
    for (const stage of ['metering', 'rating', 'ledger', 'invoice', 'alert']) {
      await command('delay', {stage, seconds: stage === 'alert' ? 2 : 1});
    }
    const browser = await puppeteer.launch({executablePath: chrome, headless: true});
    t.after(() => browser.close());
    const page = await browser.newPage();
    page.setDefaultTimeout(6000);
    await page.goto(local.url + '?customer=' + id);
    await page.evaluate(async (id, otherId) => {
      const {observe, progress, workerPhase} = await import('./stream.js');
      window.phaseOf = workerPhase;
      observe(({data}) => {
        window.work = progress(data, id);
        window.other = progress(data, otherId);
        window.generation = data?.generation;
      });
    }, id, other.id);
    await page.waitForFunction(() => work.credits.length === 1 && document.querySelector('.balance'));
    const generation = await page.evaluate(() => window.generation);
    const upload = (key, alias) => request('POST', '/ingest', {events: [{event_name: 'calls',
      external_customer_id: alias, timestamp: at(0), properties: {units: 60}, idempotency_key: key}]});
    const compare = async (stage, revision, waiting) => {
      const qty = (await get('/subscriptions/' + sub.id + '/usage')).data[0].usage[0].quantity;
      const balance = (await get(credits + '/balance?currency=credits')).balance;
      const line = (await get('/invoices/upcoming?subscription_id=' + sub.id)).line_items[0];
      await page.waitForFunction((stage, revision, waiting, qty, balance, amount) => {
        const panel = document.querySelector('#instrument');
        const pending = panel.querySelector('.cut.waiting');
        return (work.queue.revisions[stage] ?? 0) === revision && work.inputs.length === 1
          && work.meters[0].quantity === qty && work.credits[0].balance === balance
          && panel.querySelector('.balance').textContent === balance
          && panel.innerText.includes(qty + ' calls')
          && (waiting ? pending?.innerText.toLowerCase().includes(waiting) : !pending)
          && (amount === '0.00' ? !panel.querySelector('.cash') : panel.querySelector('.cash')?.textContent === '$' + amount);
      }, {}, stage, revision, waiting, String(qty), String(balance), line.amount);
      assert.deepEqual(await page.evaluate(() => [other.inputs.length, other.jobs.filter(j => j.customer_id).length,
        other.deliveries.length, other.overages.length, window.generation]), [0, 0, 0, 0, generation]);
    };
    await upload('incoming', 'payer');
    await compare('metering', 0, 'metering');
    for (const [time, stage, waiting] of [[2, 'metering', 'rating'], [3, 'rating', 'ledger'],
      [4, 'ledger'], [5, 'invoice'], [6, 'alert']]) {
      if (stage === 'ledger') {
        await command('hold', {stage});
        await page.waitForFunction(() => work.queue.workers.held === 'ledger');
        const advancing = local.advance(at(time));
        try {
          await page.waitForFunction(() => work.jobs.some(j => j.stage === 'ledger' && phaseOf(work.queue, j) === 'calculated'));
          assert.deepEqual(await page.evaluate(() => {
            const j = work.jobs.find(j => phaseOf(work.queue, j) === 'calculated');
            const q = work.queue;
            return [q.workers.capacity, q.active, q.workers.active.ledger, q.workers.claims[0].sequence === j.sequence,
              j.transition, work.credits[0].balance, document.querySelector('.balance').textContent];
          }), [1, 1, 1, true, 'enqueued', '100', '100']);
          assert.equal((await get(credits + '/balance?currency=credits')).balance, 100);
        } finally {
          await command('release');
          await advancing;
        }
        await page.waitForFunction(() => work.queue.active === 0 && !work.queue.workers.held);
      } else {
        await local.advance(at(time));
      }
      await compare(stage, 1, waiting);
    }
    await page.waitForFunction(() => document.querySelector('.delivery')?.innerText.includes('Balance alert paused'));
    assert.deepEqual(await page.evaluate(() => [work.overages[0].status, work.deliveries[0].status,
      work.deliveries[0].customer_id, work.deliveries[0].trace_id]), ['upcoming', 'pending', id, null]);
    await upload('unmatched', 'newcomer');
    await page.waitForFunction(() => work.jobs.some(j => j.stage === 'metering' && !j.customer_id));
    const later = await customer('newcomer');
    await page.waitForFunction(() => !work.jobs.some(j => j.stage === 'metering'));
    assert.notEqual(later.id, id);
    assert.equal(await page.evaluate(() => window.generation), generation);
  });
