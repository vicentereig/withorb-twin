'use strict';

const $ = selector => document.querySelector(selector);
const tabs = [...document.querySelectorAll('[role=tab]')];
const play = $('#play');
const lock = $('#lock input');
const scenarios = {
  shared: {
    premise: 'Juniper Studio shares 100 credits for a week. Each message costs 1 credit and each agent run costs 5.',
    steps: ['20 messages', '12 runs', '10 messages', 'Retry', '6 runs & bill'],
    short: ['20 chats', '12 runs', '10 chats', 'Retry', 'Bill'],
    render: allowance,
  },
  upload: {
    premise: 'Send seven units twice with the same request key. Search the fixture window to see how many events survived.',
    steps: ['Upload', 'Replay', 'Search'],
    render: upload,
  },
  backfill: {
    premise: 'Correct usage against a $10 prepaid balance. Then try two independent failure cases on an issued invoice.',
    steps: ['Original', 'Backfill', 'Revert', 'Decline', 'Timeout'],
    short: ['Start', 'Edit', 'Undo', 'Decline', 'Timeout'],
    render: backfill,
  },
};

function allowance(i) {
  const [day, messages, runs, note] = [
    [1, 20, 0, 'Twenty messages use 20 credits. The remaining 80 can pay for either meter.'],
    [2, 20, 12, 'Twelve runs cost 60 credits. At exactly 20 left, the alert stays armed.'],
    [4, 30, 12, 'Ten more messages take the balance from 20 to 10. The local receiver accepts one signed webhook.'],
    [4, 30, 12, 'The same ten event keys add nothing. A request replay uses a separate key, as shown in Upload & search.'],
    [8, 30, 18, 'Six more runs cost 30 credits. The last 10 credits cover two runs. Advance the clock past week’s end to invoice the other four.'],
  ][i];
  const used = messages + 5 * runs;
  const left = Math.max(100 - used, 0);
  const retry = i === 3;
  const issued = i === 4;
  const file = issued || i === 1;
  const count = issued ? 6 : file ? 12 : i === 0 ? 20 : 10;
  const date = '2026-03-0' + (issued ? 7 : day);
  const key = file ? 'agent' : 'chat';
  const event = file ? 'agent runs' : 'chat messages';
  const start = ((issued ? 7 : day) - 1) * 86400 + 1;
  const row = `{
  "event_name": "${event}",
  "external_customer_id": "Juniper Studio",
  "timestamp": "${date}T00:00:01Z",
  "properties": {},
  "idempotency_key": "${key}-${start}-0"
}`;
  return {
    source: file ? 'Local S3 · runs-' + count + '.jsonl' : 'REST · POST /v1/ingest',
    payload: row,
    detail: issued ? 'Row 1 of 6 · then advance\n{"op":"advance",\n "to":"2026-03-08T12:01:00Z"}'
      : 'Row 1 of ' + count + (retry ? ' · same keys' : ' · unique event keys'),
    meter: 'Credit ledger · ' + day + ' Mar UTC',
    value: left, unit: 'of 100 left', fill: left,
    counts: [['Chat · ' + messages + ' × 1', messages + ' cr'], ['Agent · ' + runs + ' × 5', runs * 5 + ' cr'], ['Total used', used + ' cr']],
    result: ['Upcoming invoice', 'Upcoming invoice', 'Signed webhook', 'Duplicate batch', 'Issued invoice'][i],
    lines: issued ? [['Usage', '30 + 90 cr'], ['Grant applied', '100 cr'], ['Overage', '20 × $0.05']]
      : retry ? [['Duplicates', 10], ['Accepted', 0], ['Extra credits used', 0]]
      : i === 2 ? [['customer.credit_balance_dropped', ''], ['Threshold', '< 20 cr'], ['Deliveries', 1]]
      : [['Grant', '100 cr'], ['Covered', used + ' cr'], ['Alert < 20 cr', 'Armed']],
    outcome: issued ? '$1.00 due' : retry ? '10 credits left' : i === 2 ? 'HTTP 204' : '$0.00 due',
    note,
  };
}

function upload(i) {
  const search = i === 2;
  const replay = i === 1;
  return {
    source: search ? 'Orb CLI · search' : 'curl · POST /v1/ingest',
    payload: search ? `twin_orb events search --id row \\
  --from 2026-02-28T23:59:00Z \\
  --to 2026-03-01T00:00:00Z` :
      `curl -isS -H "$auth" \\
  -H 'Content-Type: application/json' \\
  -H 'Idempotency-Key: upload' \\
  -d '{"events":[{
    "event_name":"calls",
    "external_customer_id":"sample",
    "timestamp":"2026-02-28T23:59:59Z",
    "properties":{"units":7},
    "idempotency_key":"row"
  }]}' "$base/ingest"`,
    copy: true,
    detail: '',
    meter: 'Usage · 1 Mar UTC', value: 7, unit: 'units recorded', fill: 100,
    counts: [['Uploads', i === 0 ? 1 : 2], ['Events', 1], ['Clock', '00:00:0' + (i ? 5 : 0)]],
    result: search ? 'CLI · data.data' : 'HTTP 200',
    lines: search ? [['id', 'row'], ['event_name', 'calls'], ['properties.units', '7']]
      : [['{"validation_failed":[]}', ''], ['idempotency-key', 'upload'], ...(replay ? [['idempotent-replayed: true', '']] : [])],
    outcome: search ? '1 row' : replay ? '0 new events' : '1 new event',
    note: [
      'The request key is upload. The event key is row. The event timestamp falls one second before the fixture clock.',
      'The request key matches, so the twin returns the saved response without processing the batch again.',
      'The explicit time window finds the seven-unit event even when it falls outside the CLI’s default week.',
    ][i],
  };
}

function backfill(i) {
  if (i >= 3) {
    const timeout = i === 4;
    return {
      source: timeout ? 'Control · command' : 'Fixture · providers.payments',
      payload: timeout ? `{
  "op": "arrange",
  "operation": "http",
  "outcomes": ["timeout"]
}` : `{
  "outcomes": {
    "pm1": ["declined"]
  }
}`,
      detail: 'POST /v1/invoices/{id}/pay\nIdempotency-Key: once',
      meter: 'Payment ledger', value: timeout ? 0 : 1, unit: 'payment attempts', fill: timeout ? 0 : 100,
      counts: [['Invoice', '$10.00'], ['Collected', '$0.00'], ['Balance due', '$10.00']],
      result: timeout ? 'HTTP 408' : 'HTTP 200',
      lines: [['Invoice status', 'issued'], ...(timeout ? [['Dispatch', 'Skipped']] : [['payment_attempts[0].succeeded: false', '']])],
      outcome: timeout ? 'Timed out' : 'Card declined',
      note: timeout ? 'On an initialized control socket, arrange a timeout for the next HTTP request. The twin stops it before payment dispatch.'
        : 'Set the payment provider outcome at initialization. The request succeeds, but the card declines and the invoice stays issued.',
    };
  }
  const units = i === 1 ? 9 : 7;
  const billed = lock.checked ? 7 : units;
  return {
    source: 'REST · ' + ['Original event', 'Replace usage', 'Revert usage'][i],
    payload: [
      'POST /v1/ingest\n\n"idempotency_key": "original",\n"properties": {"units": 7}',
      'POST /v1/events/backfills\nPOST /v1/ingest?backfill_id={id}\n\n"properties": {"units": 9}\n\nPOST /v1/events/backfills/{id}/close',
      'POST /v1/events/backfills/{id}/revert',
    ][i],
    detail: i ? 'Control · {"op":"drain","limit":1000}' : 'Usage window · 1 Mar UTC',
    meter: 'Prepaid balance · USD', value: '$' + (10 - units), unit: 'of $10 left', fill: (10 - units) * 10,
    counts: [['Active usage', units + ' units'], ['Ledger debit', '$' + units + '.00'], ['Rate', '$1 / unit']],
    result: lock.checked ? 'Issued invoice' : 'Upcoming invoice',
    lines: [['Quantity', billed], ['Credits applied', '$' + billed + '.00']],
    outcome: lock.checked ? 'Locked at 7 units' : billed + ' units',
    note: i === 0 ? 'Seven units draw $7 from the prepaid balance. Toggle the invoice state to compare the two runs.'
      : i === 2 ? 'Reverting restores the original seven units and $3 balance. Both event versions remain in the history.'
      : lock.checked ? 'The ledger now records nine units, but the issued invoice keeps its original seven.'
      : 'Closing the backfill replaces seven units with nine. Both the ledger and the upcoming invoice change.',
  };
}

let scenario;
let index;
let timer;

function rows(selector, entries) {
  const nodes = entries.map(([label, amount]) => {
    const row = document.createElement('div');
    const term = document.createElement('dt');
    term.textContent = label;
    const value = document.createElement('dd');
    value.textContent = amount;
    row.append(term, value);
    return row;
  });
  $(selector).replaceChildren(...nodes);
}

function stop() {
  clearInterval(timer);
  timer = null;
  play.textContent = '▶ Play';
}

function show(i) {
  index = i;
  const last = index === scenario.steps.length - 1;
  if (last) stop();
  const state = scenario.render(i);
  $('#next').textContent = last ? '↺ Restart' : 'Next →';
  $('#lock').hidden = scenario !== scenarios.backfill || i >= 3;
  [...$('#steps').children].forEach((button, n) => button.setAttribute('aria-pressed', n === i));
  for (const id of ['source', 'detail', 'meter', 'value', 'unit', 'result', 'outcome']) {
    $('#' + id).textContent = state[id];
  }
  if (state.copy) {
    const setup = document.createElement('a');
    setup.href = '#setup';
    setup.textContent = 'Open shell setup ↑';
    setup.onclick = () => { stop(); $('#setup').open = true; };
    $('#detail').append(setup);
  }
  $('#payload code').textContent = state.payload;
  $('#payload button').hidden = !state.copy;
  $('.bar').style.setProperty('--fill', state.fill + '%');
  rows('#counts', state.counts);
  rows('#lines', state.lines);
  $('#narration').textContent = state.note;
}

function select(tab) {
  stop();
  for (const item of tabs) {
    item.setAttribute('aria-selected', item === tab);
    item.tabIndex = item === tab ? 0 : -1;
  }
  $('#panel').setAttribute('aria-labelledby', tab.id);
  scenario = scenarios[tab.id];
  $('#premise').textContent = scenario.premise;
  $('#steps').replaceChildren(...scenario.steps.map((name, i) => {
    const button = document.createElement('button');
    button.dataset.number = '0' + (i + 1);
    button.dataset.short = scenario.short?.[i] || name;
    button.textContent = name;
    button.setAttribute('aria-label', 'Step ' + (i + 1) + ', ' + name);
    button.onclick = () => { stop(); show(i); };
    return button;
  }));
  show(0);
}

tabs.forEach((tab, i) => {
  tab.onclick = () => select(tab);
  tab.onkeydown = event => {
    const keys = {ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: tabs.length - 1};
    if (!(event.key in keys)) return;
    event.preventDefault();
    const next = tabs[(keys[event.key] + tabs.length) % tabs.length];
    select(next);
    next.focus();
  };
});
lock.onchange = () => { stop(); show(index); };
$('#next').onclick = () => { stop(); show((index + 1) % scenario.steps.length); };
play.onclick = () => {
  if (timer) return stop();
  if (index === scenario.steps.length - 1) show(0);
  play.textContent = 'Ⅱ Pause';
  timer = setInterval(() => show(index + 1), 4500);
};
document.addEventListener('visibilitychange', () => { if (document.hidden) stop(); });
$('figcaption a').onclick = () => select($('#shared'));

let noticeTimer;
for (const block of document.querySelectorAll('.command')) {
  const code = block.querySelector('code');
  const copy = document.createElement('button');
  copy.className = 'copy';
  const context = block.closest('tr')?.querySelector('th').textContent
    || (block.id === 'payload' ? 'demo command' : block.closest('details') ? 'ping setup' : 'quickstart');
  copy.title = 'Copy ' + context;
  copy.setAttribute('aria-label', copy.title);
  copy.onclick = async () => {
    const notice = $('#notice');
    clearTimeout(noticeTimer);
    try {
      await navigator.clipboard.writeText(code.textContent);
      notice.textContent = 'Copied';
    } catch {
      const selection = window.getSelection();
      selection.selectAllChildren(code);
      notice.textContent = 'Command selected. Copy it manually.';
    }
    noticeTimer = setTimeout(() => { notice.textContent = ''; }, 2400);
  };
  block.append(copy);
}
select($('#shared'));
$('#workbench').hidden = false;
