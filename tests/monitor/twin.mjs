import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {mkdtemp, readFile, rm} from 'node:fs/promises';
import {connect} from 'node:net';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import {createInterface} from 'node:readline';

export const cassette = JSON.parse(await readFile('tests/vcr/usage.json', 'utf8'));
export const scope = {run: 'usage', account: 'synthetic', mode: 'test'};

// All API writes come from this second client. The browser only observes.
export async function twin({controlled = true, outcomes = ['declined', 'succeeded'], execution, s3, telemetry} = {}) {
  const temp = await mkdtemp(join(tmpdir(), 'orb-monitor-'));
  const args = ['--port', '0'];
  if (controlled) args.push('--control', join(temp, 'ctl'));
  const traceFile = join(temp, 'telemetry.jsonl');
  if (telemetry) args.push('--telemetry', traceFile);
  const child = spawn(resolve('target/debug/orb-twin'), args,
    {stdio: ['ignore', 'pipe', 'inherit']});
  const ready = createInterface({input: child.stdout});
  async function close() {
    if (child.exitCode == null && child.signalCode == null) {
      child.kill();
      await once(child, 'close');
    }
    await rm(temp, {recursive: true, force: true});
  }
  try {
    const [line] = await Promise.race([once(ready, 'line', {signal: AbortSignal.timeout(10000)}),
      once(child, 'exit').then(() => { throw Error('Twin exited before readiness'); })]);
    const {baseUrl, control, fingerprint} = JSON.parse(line);
    assert.equal(fingerprint, cassette.fixture);
    assert.match(baseUrl, /^http:\/\/127\.0\.0\.1:\d+\/v1$/);
    async function command(op, fields = {}) {
      const conn = connect(control);
      conn.setTimeout(5000, () => conn.destroy(Error('Control timed out')));
      try {
        conn.write(JSON.stringify({scope, command: {op, ...fields}}) + '\n');
        const [response] = await once(createInterface({input: conn}), 'line', {signal: AbortSignal.timeout(6000)});
        const result = JSON.parse(response);
        assert.equal(result.error, undefined, response);
        return result;
      } finally {
        conn.destroy();
      }
    }
    const initialized = controlled && await command('initialize', {revision: 'synthetic-1', settings: {
      execution,
      providers: {s3, payments: {outcomes: {pm1: outcomes}},
        stripe: {methods: {legacy: {cus: [
          {external_payment_method_id: 'pm1', payment_method_type: 'card', default: true},
        ]}}}},
    }});
    async function request(method, path, body, status = 200, headers = {}) {
      const response = await fetch(baseUrl + path, {method, signal: AbortSignal.timeout(8000), redirect: 'error',
        headers: {authorization: 'Bearer twin-synthetic-test', 'content-type': 'application/json', ...headers},
        body: JSON.stringify(body)});
      const text = await response.text();
      assert.equal(response.status, status, method + ' ' + path + ' ' + text);
      return {headers: response.headers, body: text && JSON.parse(text)};
    }
    return {
      close, command, request, control, url: new URL('/monitor/', baseUrl).href,
      async putReport(events, file = 'calls.jsonl') {
        const endpoint = initialized.s3.endpoint;
        assert.match(endpoint, /^http:\/\/127\.0\.0\.1:\d+\//);
        const body = Array.isArray(events) ? events.map(e => JSON.stringify(e)).join('\n') + '\n' : JSON.stringify(events);
        const reply = await fetch(endpoint + '/' + s3.bucket + '/' + file, {
          method: 'PUT', body, redirect: 'error', signal: AbortSignal.timeout(8000),
        });
        assert.equal(reply.status, 200);
        await reply.arrayBuffer();
      },
      async spans() {
        assert.equal((await command('telemetry_flush')).flushed, true);
        return (await readFile(traceFile, 'utf8')).trim().split('\n').map(line => JSON.parse(line))
          .filter(row => row.type === 'span');
      },
      get: async path => (await request('GET', path)).body,
      create: async (path, body) => (await request('POST', path, body, 201)).body,
      advance: to => command('advance', {to}),
      async step(index) {
        const {request: req, reply, offset_seconds} = cassette.interactions[index];
        await command('advance', {to: new Date(Date.parse(cassette.anchor) + offset_seconds * 1000).toISOString()});
        const result = await request(req.method, req.target, req.body, reply.status, req.headers);
        assert.deepEqual(result.body, reply.body);
        for (const [k, v] of Object.entries(reply.headers)) assert.equal(result.headers.get(k), v);
        return result.body;
      },
    };
  } catch (error) {
    await close();
    throw error;
  }
}
