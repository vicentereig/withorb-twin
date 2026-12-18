import assert from 'node:assert/strict';
import {createHmac} from 'node:crypto';
import {once} from 'node:events';
import {createServer} from 'node:http';
import {createRequire} from 'node:module';
import {connect} from 'node:net';
import {join} from 'node:path';
import {cassette, scope, twin} from './twin.mjs';

const require = createRequire(import.meta.url);
const puppeteer = require(require.resolve('puppeteer-core', {
  paths: [process.env.HALLMARK_PUPPETEER, process.cwd()].filter(Boolean),
}));
const chrome = process.env.CHROME_PATH || (process.platform === 'darwin'
  ? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome' : '/usr/bin/chromium');
export const phone = {width: 390, height: 844};
export const desktop = {width: 1440, height: 900};
export const at = seconds => new Date(Date.parse(cassette.anchor) + seconds * 1000).toISOString().replace('.000Z', 'Z');

export const s3 = {
  bucket: 'source-bucket', dead_letter_bucket: 'fail-bucket', region: 'eu-west-1',
  queue_arn: 'arn:aws:sqs:eu-west-1:000000000000:orb-events',
  source_access: ['s3:ListBucket', 's3:GetObject', 's3:GetObjectAcl'],
  dead_letter_access: ['s3:ListBucket', 's3:GetObject', 's3:GetObjectAcl', 's3:PutObject', 's3:PutObjectAcl'],
};

export async function open(t, execution, options) {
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
export async function receiver(t, local, eventType, reply) {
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
