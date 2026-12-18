// TypeScript client side of the offline Rust compatibility test.
import Orb from 'orb-billing';
import { readFileSync } from 'node:fs';

const baseURL = process.argv[2];
if (!/^http:\/\/127\.0\.0\.1:[1-9][0-9]{0,4}\/v1$/.test(baseURL)) {
  throw new Error('Expected the loopback twin');
}
const manifest = new URL('./node_modules/orb-billing/package.json', import.meta.url);
if (JSON.parse(readFileSync(manifest, 'utf8')).version !== '6.49.0') {
  throw new Error('Unexpected SDK version');
}

const bodies: unknown[] = [];
const trace: [string, number][] = [];
const client = new Orb({
  baseURL,
  apiKey: 'twin-synthetic-test',
  timeout: 3000,
  maxRetries: 1,
  fetch: async (input, init) => {
    const request = new Request(input, { ...init, redirect: 'error' });
    const target = new URL(request.url);
    if (request.method !== 'GET' || target.origin + target.pathname !== baseURL + '/customers' || trace.length >= 3) {
      throw new Error('Unexpected SDK request');
    }
    const response = await fetch(request);
    bodies.push(await response.clone().json());
    trace.push([target.pathname + target.search, response.status]);
    return response;
  },
});

const pages = [];
for await (const page of (await client.customers.list()).iterPages()) {
  pages.push({
    ids: page.data.map(customer => customer.id),
    more: page.pagination_metadata.has_more,
    cursor: page.pagination_metadata.next_cursor,
  });
}
console.log(JSON.stringify({ pages, trace, bodies }));
