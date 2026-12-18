// Drive the same four-worker Rust test used for manual inspection. The child
// advances only after Chrome shows the reading for its current socket cursor.
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {createRequire} from 'node:module';
import {join} from 'node:path';
import {createInterface} from 'node:readline';
import {test} from 'node:test';

const require = createRequire(import.meta.url);
const puppeteer = require(require.resolve('puppeteer-core', {
  paths: [process.env.HALLMARK_PUPPETEER, process.cwd()].filter(Boolean),
}));
const chrome = process.env.CHROME_PATH || (process.platform === 'darwin'
  ? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome' : '/usr/bin/chromium');

test('interactive billing preview agrees with the Rust observer at every boundary', async t => {
  const browser = await puppeteer.launch({executablePath: chrome, headless: true});
  t.after(() => browser.close());
  const page = await browser.newPage();
  await page.setViewport({width: 390, height: 900});
  await page.emulateMediaFeatures([{name: 'prefers-reduced-motion', value: 'reduce'}]);
  page.setDefaultTimeout(6000);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  const session = await page.createCDPSession();
  await session.send('Network.enable');
  const wire = [];
  session.on('Network.webSocketFrameReceived', ({response}) => {
    if (response.opcode === 1) wire.push(JSON.parse(response.payloadData));
  });
  const child = spawn('cargo', ['test', '--frozen', '-j', '2', '--test', 'live_billing',
    'work::queued::four_worker_billing_timeline', '--', '--exact', '--nocapture'], {
    env: {...process.env, ORB_BILLING_STEP: '1'}, stdio: ['pipe', 'pipe', 'inherit'],
  });
  const closed = once(child, 'close');
  t.after(async () => {
    child.stdin.end(); // EOF also lets Rust shut down its Twin on assertion failure.
    await closed;
  });
  let count = 0;
  let previous;
  for await (const line of createInterface({input: child.stdout})) {
    if (line.startsWith('Open ')) {
      const url = line.slice(5);
      assert.match(url, /^http:\/\/127\.0\.0\.1:\d+\/monitor\/$/);
      await page.goto(url);
    }
    if (!line.startsWith('Reading ')) continue;
    const {cursor, stage, rest, time} = JSON.parse(line.slice(8));
    try {
      await page.waitForFunction(({units, credits, usd, in_alert}, time, stage) => {
        const text = sel => document.querySelector(sel)?.innerText;
        const waiting = {accept: 'Metering', metering: 'Rating', rating: 'Ledger'}[stage];
        const expected = {retry: 'HTTP 503', duplicate: 'HTTP 503', delivered: 'HTTP 204'}[stage];
        return text('#status') === 'Live' && text('#clock').includes(time.slice(11, 19))
          && text('.balance') === String(credits) && text('.position .reading-line b') === units + ' Calls'
          && text('.rule')?.includes(in_alert ? 'In alert' : 'Armed')
          && text('.cash b') === (usd === '0.00' ? undefined : '$' + usd)
          && (waiting ? text('.cut.waiting')?.includes(waiting) : !text('.cut.waiting'))
          && (!expected || text('.delivery')?.includes(expected))
          && (stage !== 'put' || text('.position .job')?.includes('Run-wide'))
          && (stage !== 'duplicate' || (text('.outcome')?.includes('Duplicate. Balance unchanged.')
            && [...document.querySelectorAll('.cut.repeat')].some(n => n.innerText.includes('5 units again'))))
          && (stage !== 'issued' || text('.outcome')?.includes('Invoice issued'));
      }, {}, rest, time, stage);
    } catch (error) {
      throw Error(line + '\n' + await page.$eval('body', n => n.innerText), {cause: error});
    }
    // Process-local worker samples can arrive after the checkpoint. Require
    // this exact cursor and continuous progress from the initial snapshot.
    const frames = wire.splice(0, wire.findIndex(f => f.sequence === cursor.sequence) + 1);
    assert.ok(frames.length, line);
    for (const f of frames) {
      assert.equal(f.generation, cursor.generation);
      assert.equal(f.type, previous ? 'event' : 'snapshot');
      if (previous) assert.equal(f.sequence, previous.sequence + 1);
      previous = f;
    }
    assert.equal(previous.time, time);
    if (stage === 'accept') {
      const input = frames.find(f => f.kind === 'usage.accepted');
      await page.click('.cut.waiting');
      await page.waitForFunction(id => document.querySelector('#proof')?.innerText.includes(id), {}, input.trace_id);
      await page.keyboard.press('Escape');
      await page.waitForSelector('.cut.waiting:focus');
    }
    console.log(++count, stage, time, cursor.sequence, rest);
    if (process.env.MONITOR_SHOTS && ['accept', 'ledger', 'retry', 'duplicate', 'delivered', 'issued'].includes(stage)) {
      await page.screenshot({path: join(process.env.MONITOR_SHOTS, 'timeline-' + count + '-' + stage + '.png')});
    }
    child.stdin.write('\n');
  }
  assert.deepEqual(await closed, [0, null]);
  assert.deepEqual(errors, []);
  assert.equal(count, 24);
});
