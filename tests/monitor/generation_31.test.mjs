import assert from 'node:assert/strict';
import {createRequire} from 'node:module';
import {test} from 'node:test';
import {cassette, twin} from './twin.mjs';

const require = createRequire(import.meta.url);
const puppeteer = require(require.resolve('puppeteer-core', {
  paths: [process.env.HALLMARK_PUPPETEER, process.cwd()].filter(Boolean),
}));
const chrome = process.env.CHROME_PATH || (process.platform === 'darwin'
  ? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome' : '/usr/bin/chromium');

test('a paused observer misses reset and must discard a pin even when sequences and keys repeat',
  {timeout: 45000}, async t => {
    const local = await twin();
    t.after(() => local.close());
    const browser = await puppeteer.launch({executablePath: chrome, headless: true});
    t.after(() => browser.close());
    const page = await browser.newPage();
    await page.setViewport({width: 1440, height: 900});
    page.setDefaultTimeout(8000);
    const wait = (selector, text) => page.waitForFunction(
      (s, part) => document.querySelector(s)?.innerText.includes(part), {}, selector, text);
    const reading = () => page.$eval('.measure strong', n => n.innerText);
    const meter = '[data-kind="meter.updated"]';
    await page.goto(local.url);
    await wait('#status', 'Live');
    await local.step(1);
    await wait('#customer', '7 units');
    await page.click(meter);
    await wait('#event', '7 units');
    const pinned = new URL(page.url()).searchParams;
    assert.ok(pinned.get('generation') && pinned.get('event'));
    await page.click('#pause');
    await wait('#status', 'Paused');
    await page.setOfflineMode(true);
    await page.evaluate(() => window.dispatchEvent(new Event('offline')));
    await wait('#notice', 'stale');

    // Same run, account, alias, request key and row ID. Only the generation
    // tells the observer that its old sequence belongs to discarded history.
    await local.command('reset', {revision: 'synthetic-1'});
    const upload = structuredClone(cassette.interactions[1].request);
    upload.body.events[0].properties.units = 11;
    const send = () => local.request(upload.method, upload.target, upload.body, 200, upload.headers);
    assert.equal((await send()).headers.has('idempotent-replayed'), false);
    assert.equal((await send()).headers.get('idempotent-replayed'), 'true');
    const search = cassette.interactions[3].request;
    const {body} = await local.request(search.method, search.target, search.body);
    assert.deepEqual(body.data.map(row => [row.id, row.properties.units]), [['row', 11]]);
    assert.equal(await reading(), '7 units');

    await page.setOfflineMode(false);
    await page.evaluate(() => window.dispatchEvent(new Event('online')));
    await wait('#notice', 'Run reset');
    await wait('#status', 'Live');
    await wait('#customer', '11 units');
    await wait('#event', 'Choose an event');
    assert.equal(new URL(page.url()).searchParams.has('event'), false);
    assert.equal(await reading(), '11 units');
    assert.deepEqual(await page.$$eval(meter, rows => rows.map(row => row.dataset.id)),
      [pinned.get('event')]);
    await page.click(meter);
    await wait('#event', '11 units');
    assert.notEqual(new URL(page.url()).searchParams.get('generation'), pinned.get('generation'));
    await page.click('[data-kind="request.replayed"]');
    await wait('#event .readback', '1 event / 11 units');
    assert.doesNotMatch(await page.$eval('#live', n => n.innerText), /\b7 units\b/);
  });
