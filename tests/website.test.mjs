// From the repository root, with local Chrome or CHROME_PATH set:
// npm install --prefix target/site-tools --no-save puppeteer-core
// node --test tests/website.test.mjs
// Set WEBSITE_SHOTS to an existing directory to retain screenshots.
import assert from 'node:assert/strict';
import {once} from 'node:events';
import {readFile} from 'node:fs/promises';
import {createServer} from 'node:http';
import {createRequire} from 'node:module';
import {extname, join} from 'node:path';
import test from 'node:test';

const require = createRequire(import.meta.url);
const puppeteer = require(require.resolve('puppeteer-core', {
  paths: [process.env.HALLMARK_PUPPETEER, 'target/site-tools', process.cwd()].filter(Boolean),
}));
const chrome = process.env.CHROME_PATH || (process.platform === 'darwin'
  ? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome' : '/usr/bin/chromium');
const prefix = '/withorb-twin/';
const types = {'.png':'image/png', '.css':'text/css', '.js':'text/javascript', '.html':'text/html', '.woff2':'font/woff2'};

test('Orb Twin manual at the GitHub Pages project path', async t => {
  const server = createServer(async (req, res) => {
    const file = req.url.slice(prefix.length) || 'index.html';
    if (req.url.startsWith(prefix) && /^(fonts\/)?[\w.-]+$/.test(file) && types[extname(file)]) {
      const data = await readFile(join('website', file)).catch(() => null);
      if (data) return res.writeHead(200, {'Content-Type': types[extname(file)]}).end(data);
    }
    res.writeHead(404).end();
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  t.after(() => server.close());
  const url = 'http://127.0.0.1:' + server.address().port + prefix;
  const browser = await puppeteer.launch({executablePath: chrome, headless: true});
  t.after(() => browser.close());
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  page.on('request', r => { if (!r.url().startsWith(url)) errors.push(r.url()); });
  page.on('response', r => { if (!r.ok()) errors.push(r.status() + ' ' + r.url()); });
  page.setDefaultTimeout(7500);
  const text = sel => page.$eval(sel, node => node.textContent);
  const click = sel => page.click(sel);
  const step = n => click('#steps button:nth-child(' + n + ')');
  const fit = async () => assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  const shot = async name => {
    if (process.env.WEBSITE_SHOTS) {
      await page.evaluate(() => scrollTo(0,0));
      await page.screenshot({path:join(process.env.WEBSITE_SHOTS, name + '.png'), fullPage:true});
    }
  };

  await page.setViewport({width:1440, height:900});
  await page.goto(url);
  await page.evaluate(() => document.fonts.ready);
  await fit();
  await shot('desktop');
  assert.equal(await page.$eval('figure img', img => img.naturalWidth), 887);
  assert.equal(await page.$eval('[rel=canonical]', link => link.href), 'https://oss.vicente.services/withorb-twin/');
  const readme = await readFile('README.md', 'utf8');
  const commands = await page.$$eval('td code', nodes => nodes.map(n => n.textContent).filter(c => c.startsWith('cargo test')));
  assert.equal(commands.length, 6);
  for (const command of commands) assert.ok(readme.includes(command), command);
  // Capture the browser write without changing the developer's clipboard.
  await page.evaluate(() => { navigator.clipboard.writeText = async value => { window.copied = value; }; });
  await click('.start .copy');
  await page.waitForFunction(() => document.querySelector('#notice').textContent === 'Copied');
  assert.equal(await page.evaluate(() => window.copied), 'cargo fetch --locked && ./orb-twin --port 18765');
  await click('summary');
  assert.match(await text('details .command code'), /twin_orb ping/);
  await click('summary');
  await click('figcaption a');
  assert.equal(await text('#value'), '80');
  await click('#next');
  assert.equal(await text('#value'), '20');
  assert.match(await text('#lines'), /Armed/);
  await step(3);
  assert.equal(await text('#value'), '10');
  assert.equal(await text('#outcome'), 'HTTP 204');
  await step(4);
  assert.match(await text('#lines'), /Duplicates10Accepted0/);
  await step(5);
  assert.match(await text('#counts'), /120 cr/);
  assert.match(await text('#lines'), /20 × \$0.05/);
  assert.equal(await text('#outcome'), '$1.00 due');
  await page.waitForFunction(() => document.querySelector('#notice').textContent === '');
  await shot('issued');
  await click('#play');
  await page.waitForFunction(() => document.querySelector('#value').textContent === '20');
  await click('#play');
  assert.match(await text('#play'), /Play/);

  await page.focus('#shared');
  await page.keyboard.press('ArrowRight');
  assert.equal(await page.$eval('[aria-selected=true]', n => n.id), 'upload');
  const {interactions} = JSON.parse(await readFile('tests/vcr/usage.json', 'utf8'));
  const payload = await text('#payload code');
  assert.deepEqual(JSON.parse(payload.match(/-d '([^']+)'/)[1]), interactions[1].request.body);
  await step(2);
  assert.equal(await text('#payload code'), payload);
  assert.match(await text('#lines'), /idempotent-replayed: true/);
  await step(3);
  assert.match(await text('#payload code'), /twin_orb events search --id row/);
  assert.equal(await text('#outcome'), '1 row');
  assert.equal(await text('#value'), '7');

  await click('#backfill');
  assert.equal(await text('#value'), '$3');
  await step(2);
  assert.equal(await text('#value'), '$1');
  assert.equal(await text('#outcome'), '9 units');
  await click('#lock input');
  assert.equal(await text('#outcome'), 'Locked at 7 units');
  assert.equal(await text('#value'), '$1');
  await step(3);
  assert.equal(await text('#value'), '$3');
  await step(4);
  assert.equal(await text('#result'), 'HTTP 200');
  assert.match(await text('#lines'), /issued.*succeeded: false/);
  await step(5);
  assert.equal(await text('#result'), 'HTTP 408');
  assert.equal(await text('#value'), '0');

  await page.emulateMediaFeatures([{name:'prefers-reduced-motion', value:'reduce'}]);
  for (const width of [1024, 768, 390, 320]) {
    await page.setViewport({width, height:844});
    for (const tab of ['#shared','#upload','#backfill']) {
      await click(tab);
      if (width === 390 && tab === '#shared') await shot('phone');
      const count = await page.$$eval('#steps button', nodes => nodes.length);
      for (let n = 1; n <= count; n++) {
        await step(n);
        await fit();
      }
    }
    await click('summary');
    await fit();
    await click('summary');
  }
  assert.deepEqual(errors, []);
});
