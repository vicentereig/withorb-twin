import {progress, workerPhase} from './stream.js';
import {alertState, amount, delta, eventDetail, meter, name, workFields, zero} from './billing.js';
import {$, button, dateTime, el, options, pairs, params, source} from './ui.js';

const root = $('#instrument');
const dialog = $('#inspection');
const controls = $('#choices');
const reading = e => amount(e.quantity, e.unit);
const same = (e, other) => e.type === other.type && e.id === other.id;
const sameAttempt = (e, other) => same(e, other) && (e.type !== 'job' || e.sequence === other.sequence);
let returnKey;

export function closeInspection() {
  if (dialog.open) dialog.close();
  $('#proof').replaceChildren();
}
$('#close').onclick = closeInspection;
dialog.onclick = event => {
  if (event.target !== dialog) return;
  const r = dialog.getBoundingClientRect();
  if (event.clientX < r.left || event.clientX > r.right || event.clientY < r.top || event.clientY > r.bottom) {
    closeInspection();
  }
};
dialog.onclose = () => {
  $('#proof').replaceChildren();
  focusKey(returnKey);
};
function focusKey(key) {
  if (!key) return;
  const control = [...document.querySelectorAll('#live [data-focus]')].find(n => n.dataset.focus === key);
  // The job may have finished while its evidence was pinned.
  (control || root.querySelector('.cut.at, .queue, .outcome'))?.focus({preventScroll: true});
}

// Keep the evidence pinned to the clicked revision while later commits arrive.
// A restored snapshot may have current entities but no retained event.
function inspect(data, entity, frame, delivery) {
  const history = data.activity.slice();
  const {time} = data;
  const {queue, jobs} = progress(data);
  const retained = e => history.findLast(f => sameAttempt(f.entity, e));
  function show(item, current = entity) {
    const e = item?.entity || current;
    const liveJob = e.type === 'job' && jobs.find(j => sameAttempt(j, e) && j.transition === e.transition);
    const worker = liveJob && queue ? workerLabel(queue, liveJob) : null;
    $('#proof').replaceChildren(item ? eventDetail(item, history, show, worker)
      : el('div', '', el('p', 'meta', 'Snapshot at ' + dateTime(time)),
        pairs(workFields(current, worker)), source('Current ' + current.type, current)));
    if (e.type === 'queue' && jobs.length) {
      $('#proof').append(el('h3', '', 'Jobs in this run'));
      for (const j of jobs) {
        const label = [name(j.stage), jobState(time, queue, j), j.customer_id || 'Run-wide',
          'Attempt ' + j.attempt, dateTime(j.due)].join(' / ');
        $('#proof').append(button(label, () => show(retained(j), j), 'related plain'));
      }
    }
    if (delivery && (sameAttempt(e, entity) || same(e, delivery) && e.next_attempt === entity.attempt)) {
      const other = same(e, delivery) ? entity : delivery;
      $('#proof').prepend(button('Inspect ' + other.type, () => show(retained(other), other)));
    }
    if (e.type === 'delivery' && e.event_type === 'customer.credit_balance_dropped') {
      const first = history.find(f => same(f.entity, e) && f.causation_id);
      const crossing = first && history.find(f => f.causation_id === first.causation_id
        && f.entity.type === 'threshold' && f.entity.customer_id === e.customer_id
        && f.entity.in_alert && !f.previous?.in_alert);
      if (crossing) $('#proof').prepend(button('Inspect crossing #' + crossing.sequence, () => show(crossing)));
    }
    dialog.scrollTop = 0;
    $('#close').focus();
  }
  returnKey = document.activeElement.dataset.focus;
  show(frame || retained(entity));
  dialog.showModal();
}

function chooser(label, key, items, describe, change, parent) {
  const current = items.find(e => e.id === params().get(key)) || items[0];
  if (items.length > 1) {
    const select = el('select');
    options(select, new Map(items.map(e => [e.id, describe(e)])), current.id);
    select.name = key;
    select.dataset.focus = key;
    select.onchange = () => change({[key]: select.value});
    parent.append(el('label', '', label, select));
  }
  return current;
}

const utcTick = iso => (typeof iso === 'string' && Number.isFinite(Date.parse(iso)))
  ? new Date(iso).toISOString().slice(11, 19) : '';

function duration(ms) {
  if (ms < 60000) return ms + ' ms';
  const parts = [];
  if (ms >= 3600000) parts.push(Math.floor(ms / 3600000) + 'h');
  if (ms % 3600000 >= 60000) parts.push(Math.floor(ms / 60000) % 60 + 'm');
  if (ms % 60000) parts.push((ms % 60000) / 1000 + 's');
  return parts.join(' ');
}

function timingNote(e) {
  const parts = [];
  if (e.wait_ms != null) parts.push('wait ' + duration(e.wait_ms));
  if (e.lag_ms != null) parts.push('lag ' + duration(e.lag_ms));
  return parts.join(', ');
}

// The endpoint matters even when two receivers share the same event.
const webhookKey = e => e.event_id && e.endpoint_id ? JSON.stringify([e.event_id, e.endpoint_id]) : null;
const pipRank = {wait: 1, past: 1, active: 2, err: 3, done: 3};
const errOutcomes = new Set(['timeout', 'rejection', 'error', 'failed', 'exhausted', 'canceled', 'retry', 'retrying']);

function pipState(e, queue) {
  if (e.http_status >= 200 && e.http_status < 300) return 'done';
  if (e.http_status >= 400) return 'err';
  if (e.status === 'delivered' || e.transition === 'completed') return 'done';
  if (e.status === 'retrying' || e.status === 'failed' || e.transition === 'retry'
    || e.transition === 'exhausted' || e.transition === 'canceled'
    || (e.outcome && errOutcomes.has(e.outcome))) return 'err';
  if (e.type === 'job' && claimed(queue, e)) return 'active';
  if (e.transition === 'started') return 'wait';
  if (e.status === 'pending' || e.transition === 'enqueued') return 'wait';
  return null;
}

// Reconstruct per-attempt pip states strictly from retained frames and current
// entity fields. Never guess the outcome of an unretained earlier attempt.
function attemptPips(data, queue, entity, job) {
  if (!entity || (entity.type !== 'delivery' && entity.type !== 'job')) return null;
  const attempts = new Map();
  const record = (num, state) => {
    if (!Number.isSafeInteger(num) || num < 1 || !state) return;
    const prev = attempts.get(num);
    if (!prev || pipRank[state] >= pipRank[prev]) attempts.set(num, state);
  };
  const key = webhookKey(entity);
  for (const f of data.activity) {
    const other = f.entity;
    // Sibling stages may share a correlation but own independent attempts.
    if (other.type !== 'delivery' && other.type !== 'job') continue;
    if (!same(other, entity) && !(key && key === webhookKey(other))) continue;
    const state = pipState(other, queue);
    if (other.attempt >= 1) record(other.attempt, state);
    if (other.next_attempt >= 1 && (other.status === 'pending' || other.status === 'retrying')) {
      record(other.next_attempt, 'wait');
    }
  }
  if (job) record(job.attempt, pipState(job, queue));
  if (entity.attempt >= 1) {
    record(entity.attempt, pipState(entity, queue));
  }
  if (entity.next_attempt >= 1 && (entity.status === 'pending' || entity.status === 'retrying')) {
    record(entity.next_attempt, 'wait');
  }
  const max = Math.max(0, ...attempts.keys());
  if (!max || max > 10) return null;
  const strip = el('span', 'pips');
  const names = {wait: 'waiting', active: 'active', err: 'unsuccessful', done: 'succeeded', past: 'unknown'};
  const labels = [];
  for (let i = 1; i <= max; i++) {
    const state = attempts.get(i) || 'past';
    strip.append(el('i', 'pip ' + state));
    labels.push('Attempt ' + i + ' ' + names[state]);
  }
  strip.setAttribute('role', 'img');
  strip.setAttribute('aria-label', labels.join(', '));
  return strip;
}

function disclosure(data, e, label, note, cls, frame, opts = {}) {
  const tickNode = opts.tick ? el('span', 'tick', opts.tick) : null;
  if (tickNode && cls !== 'input') tickNode.setAttribute('aria-hidden', 'true');
  const markDot = opts.mark ? el('i', 'pip ' + (opts.mark === 'replay' ? 'wait' : 'done')) : null;
  if (markDot) markDot.setAttribute('aria-hidden', 'true');
  const markNode = opts.mark ? el('span', 'mark ' + opts.mark,
    opts.mark === 'replay' ? el('span', 'mark-label', 'No change') : null, markDot) : null;
  const inner = el('span', 'disclose-inner',
    tickNode,
    el('span', 'disclose-body', el('b', '', label), note ? el('small', '', note) : null),
    opts.pips || markNode || null);
  const b = button(inner, () => inspect(data, e, frame, opts.delivery), 'disclose ' + cls + (tickNode ? ' ticked' : ''));
  b.dataset.focus = cls.split(' ')[0] + '/' + (frame?.sequence ?? e.id);
  b.setAttribute('aria-haspopup', 'dialog');
  return b;
}

function repeats(f) {
  return ['request.duplicate', 'request.replayed'].includes(f.kind)
    && (f.entity.path === '/ingest' || f.entity.source === 'file');
}

// An intake revision is a batch, not a row number or a publication order.
// Follow only completed parents in this customer's retained history. Calendar
// wakes can inherit the input number without publishing that usage revision.
function usageLabels(work, history) {
  const batches = new Map(), completed = new Map();
  for (const e of work.inputs) {
    if (e.input_revision == null) continue;
    const batch = batches.get(e.input_revision) || [];
    batch.push(e);
    batches.set(e.input_revision, batch);
  }
  for (const f of history) {
    if (f.kind === 'job.completed') completed.set(f.entity.id, f.entity);
  }
  function label(job) {
    if (!job?.customer_id || !['http', 's3'].includes(job.cause)) return null;
    let node = job;
    while (node.stage !== 'metering') {
      const previous = {ledger: 'rating', rating: 'metering'}[node.stage];
      const parent = completed.get(node.parent);
      if (!previous || parent?.stage !== previous || node.usage_revision == null
        || parent.customer_id !== job.customer_id || parent.input_revision !== job.input_revision
        || parent.cause !== job.cause || node.usage_revision !== job.usage_revision) return null;
      node = parent;
    }
    const batch = batches.get(node.input_revision);
    if (!batch?.length || batch.some(e => e.customer_id !== node.customer_id)) return null;
    const [input] = batch;
    if (batch.length > 1) {
      // Row counts for like events are useful even without properties.units.
      // A mixed batch or custom quantity has no single unit of its own.
      const uniform = input.event_name && batch.every(e => e.event_name === input.event_name
        && e.quantity == null && !e.amended && !e.deprecated);
      return batch.length + ' ' + (uniform ? input.event_name : 'reports');
    }
    return input.amended || input.deprecated ? null : reading(input);
  }
  return {label, posted: id => {
    const job = completed.get(id);
    return job?.stage === 'ledger' ? label(job) : null;
  }};
}

// Inline credits share a request with usage. A queued debit instead names its
// producing ledger job. A replay can never receive a second debit.
function creditRows(history, pool, usageLabels) {
  const rows = [], inputs = new Map(), originals = new Map();
  let balance;
  for (const f of history) {
    const e = f.entity;
    if (e.type === 'usage') {
      if (f.kind === 'usage.accepted') originals.set(e.id, e);
      if (f.causation_id) {
        const batch = inputs.get(f.causation_id) || [];
        batch.push(e);
        inputs.set(f.causation_id, batch);
      }
    }
    if (repeats(f) && balance != null) {
      const original = originals.get(e.event_id);
      const label = f.kind === 'request.duplicate' ? 'Duplicate' : 'HTTP replay';
      const repeated = (original && reading(original)) || (e.duplicates > 1 && e.duplicates + ' rows');
      rows.push({f, balance, label: repeated ? repeated + ' again' : label,
        note: label, summary: label + '. Balance unchanged.', repeat: true});
    }
    if (!same(e, pool)) continue;
    if (e.deleted) {
      rows.length = 0;
      balance = null;
      continue;
    }
    if (balance == null && f.previous?.balance != null) {
      rows.push({balance: f.previous.balance, label: 'Previous', note: 'Retained', f, summary: 'Previous balance'});
    }
    balance = e.balance;
    if (zero(f.delta) && f.previous) continue;
    const batch = inputs.get(f.causation_id);
    const usage = batch?.length === 1 ? reading(batch[0]) : usageLabels.posted(f.causation_id);
    const debit = f.previous?.balance != null && f.delta?.startsWith('-') ? f.previous.balance : null;
    const label = usage || (f.kind === 'credit.granted' ? 'Grant' : name(f.kind));
    const note = delta(f.delta, pool.currency) || 'Balance';
    rows.push({f, label, note, debit, balance, summary: usage ? usage + ' posted' : name(f.kind)});
  }
  if (!rows.length) rows.push({balance: pool.balance, label: 'Balance', note: 'Snapshot', summary: 'Current balance'});
  return rows;
}

function chart(data, pool, rule, rows, marker, line) {
  const panel = el('section', 'history');
  const top = el('div', 'spread', el('h2', '', 'Credit history'));
  if (rows.some(r => r.debit != null)) top.append(el('span', 'key', el('i'), 'Used this step'));
  // Fractions are geometry only. All printed amounts retain the wire decimals.
  const ceiling = [pool.balance, rule?.threshold, ...rows.flatMap(r => [r.balance, r.debit])]
    .reduce((max, value) => Number(value) > Number(max) ? value : max, '0');
  const pct = value => Math.max(0, Math.min(1, Number(value) / (Number(ceiling) || 1))) * 100;
  const fraction = value => pct(value) + '%';
  const ruler = el('span', 'ruler', el('span', '', '0'));
  if (rule) {
    const level = pct(rule.threshold);
    panel.classList.add('ruled');
    panel.style.setProperty('--level', level + '%');
    const tag = el('b', 'threshold-label', rule.threshold + ' threshold');
    tag.dataset.anchor = level <= 22 ? 'start' : level >= 78 ? 'end' : 'center';
    ruler.prepend(tag);
  }
  ruler.append(el('span', '', ceiling));
  const list = el('div', 'cut-list');
  for (const r of rows.slice(-6)) {
    const current = r === rows.at(-1);
    const overrun = !!(current && line && Number(line.amount) > 0 && zero(r.balance) && !r.repeat && !r.waiting);
    const track = el('span', 'track', el('span', 'solid'));
    track.style.setProperty('--balance', fraction(r.balance));
    if (r.debit != null) {
      const spent = el('span', 'spent');
      spent.style.setProperty('--before', fraction(r.debit));
      track.append(spent);
    }
    if (overrun) {
      const pin = el('span', 'overrun-pin');
      pin.setAttribute('aria-hidden', 'true');
      track.append(pin);
    }
    const cashText = overrun ? (line.currency === 'USD' ? '$' + line.amount : amount(line.amount, line.currency)) : null;
    const sub = current ? [marker, r.waiting || r.repeat ? r.note : cashText].filter(Boolean).join(' / ')
      : r.repeat ? 'No change' : r.note;
    const cut = button(el('span', 'cut-label', r.label, el('small', '', sub)),
      () => inspect(data, r.f?.entity || r.job || pool, r.f), 'cut');
    cut.append(el('span', 'plot', track), el('b', '', r.balance));
    cut.classList.toggle('at', current);
    cut.classList.toggle('repeat', !!r.repeat);
    cut.classList.toggle('overrun', overrun);
    cut.classList.toggle('waiting', !!r.waiting);
    cut.dataset.focus = 'cut/' + (r.f?.sequence ?? pool.id) + '/' + r.label;
    cut.setAttribute('aria-haspopup', 'dialog');
    cut.setAttribute('aria-label', [r.label, r.note, r.repeat && 'no balance change',
      amount(r.balance, pool.currency) + ' left', cashText && cashText + ' uncovered',
      current && marker].filter(Boolean).join(', '));
    list.append(cut);
  }
  panel.append(top, el('div', 'scale', el('span', '', 'Input'), ruler, el('span', '', 'Left')), list);
  return panel;
}

function periodLabel(row) {
  if (!row.period_start) return '';
  const day = 86400000;
  const start = new Date(row.period_start), end = Date.parse(row.period_end);
  // Two short billing windows can close in the same month. Use inclusive
  // dates for UTC day boundaries and keep the normal monthly label otherwise.
  if (end > start && end - start < 28 * day && start % day === 0 && end % day === 0) {
    const dates = new Intl.DateTimeFormat('en-GB', {month: 'short', day: 'numeric', timeZone: 'UTC'});
    return dates.formatRange(start, new Date(end - 1)) + ' · ';
  }
  return start.toLocaleString('en-GB', {month: 'long', timeZone: 'UTC'}) + ' ';
}

function meters(data, customer, work, filter, summary) {
  const matches = e => (!filter.meter || filter.meter === e.metric_id)
    && (!filter.subscription || filter.subscription === e.subscription_id);
  const configured = work.meters.filter(matches);
  const line = (label, value) => summary.append(el('div', 'reading-line', label, el('b', '', value)));
  for (const e of configured) {
    const roll = data.activity.findLast(f => f.kind === 'meter.rollover' && same(e, f.entity));
    const label = row => periodLabel(row) + (configured.length > 1 ? meter(row) : 'usage');
    if (roll?.previous?.confirmed) line(label(roll.previous), reading(roll.previous));
    line(label(e), reading(e));
  }
  if (!configured.length) {
    const all = [...data.entities.values()].filter(e => e.type === 'meter' && e.customer_id === customer && matches(e));
    const reported = all.find(e => e.metric_id === 'reported.units');
    if (reported?.confirmed) line('Reported, all time', reading(reported));
    if (all.some(e => !e.confirmed)) line('Meter', 'Recalculation pending');
  }
}

function claimed(q, e) {
  return q?.workers ? workerPhase(q, e) : e.transition === 'started' ? 'started' : null;
}

function workerLabel(q, e) {
  const phase = claimed(q, e);
  if (phase === 'calculated' && q.workers?.held === e.stage) return 'Calculated, held before commit';
  return phase ? name(phase) : q.paused.includes(e.stage) ? 'Stage paused' : 'Unclaimed';
}

function jobState(time, q, e) {
  const phase = claimed(q, e);
  if (phase === 'calculated' && q.workers?.held === e.stage) return 'held before commit';
  if (phase) return 'active';
  if (q.paused.includes(e.stage)) return 'paused';
  if (Date.parse(e.due) > Date.parse(time)) return 'waiting';
  // A due attempt can be blocked on an earlier publication or file capacity.
  return q.ready > 0 && q.ready === q.pending ? 'ready' : 'queued';
}

function queueView(data, customer, work, summary, signed, usage) {
  const q = work.queue;
  if (!q) return;
  const counts = [q.pending + ' pending', q.ready + ' ready', q.active + ' active'];
  if (q.exhausted) counts.push(q.exhausted + ' exhausted');
  if (q.workers?.stopping) counts.push('workers stopping');
  summary.append(disclosure(data, q, 'Run queue', counts.join(', ')
    + (q.paused.length ? '. Paused stages: ' + q.paused.map(name).join(', ') : ''), 'queue'));
  // Future calendar wakes belong in Run queue detail. Do not let them crowd
  // a customer's work out of the overview, especially at phone widths.
  const jobs = work.jobs.filter(e => !signed.has(webhookKey(e)) && !(customer && !e.customer_id
    && (e.cause === 'scheduler' || e.stage === 'ledger' && e.usage_revision == null)
    && jobState(data.time, q, e) === 'waiting'));
  const own = work.jobs.filter(e => e.customer_id && e.customer_id === customer);
  if (own.length) summary.append(el('div', 'reading-line', 'Customer jobs', el('b', '', String(own.length))));
  for (const e of jobs.slice(0, 4)) {
    const state = jobState(data.time, q, e);
    const source = e.stage !== e.cause && {s3: 'S3', http: 'HTTP'}[e.cause];
    const due = e.due.slice(0, 10) === data.time.slice(0, 10) ? utcTick(e.due) + ' UTC' : dateTime(e.due);
    const note = [e.customer_id ? usage.label(e) : 'Run-wide', source,
      'Attempt ' + e.attempt + ' due ' + due, timingNote(e)]
      .filter(Boolean).join(' / ');
    summary.append(disclosure(data, e, name(e.stage) + ' ' + state, note, 'job', null,
      {tick: utcTick(e.at || e.due), pips: attemptPips(data, q, e)}));
  }
  if (jobs.length > 4) summary.append(el('p', 'hint', (jobs.length - 4) + ' more jobs in Run queue'));
  return own.find(e => ['metering', 'rating', 'ledger'].includes(e.stage));
}

function deliveries(data, work, items, panel) {
  const jobs = new Map(work.jobs.filter(webhookKey).map(e => [webhookKey(e), e]));
  const latest = items.slice().sort((a, b) => Number(!!b.due) - Number(!!a.due)
    || Date.parse(b.at || b.due) - Date.parse(a.at || a.due));
  for (const e of latest.slice(0, 4)) {
    const key = webhookKey(e);
    const scheduled = jobs.get(key);
    const job = scheduled && scheduled.attempt === e.next_attempt ? scheduled : null;
    const status = {pending: 'pending', retrying: 'retry scheduled', failed: 'failed', delivered: 'delivered'}[e.status];
    const label = e.event_type === 'customer.credit_balance_dropped' ? 'Balance alert' : 'Webhook';
    const note = [];
    if (!e.customer_id && !job?.customer_id) note.push('Run-wide');
    if (e.attempt) {
      note.push('Attempt ' + e.attempt + ' / ' + (e.http_status ? 'HTTP ' + e.http_status : e.outcome));
      const last = key && data.activity.findLast(f => f.entity.type === 'job'
        && webhookKey(f.entity) === key && f.entity.attempt === e.attempt);
      if (last) note.push(timingNote(last.entity));
    }
    const state = job && jobState(data.time, work.queue, job);
    const retry = state === 'waiting' && e.status === 'retrying';
    const title = label + ' ' + (retry ? status : state || status);
    if (job && !e.attempt && state !== 'active') note.push(status);
    const detail = el('span', '', note.filter(Boolean).join(' / '));
    if (job || e.due) {
      const next = 'Attempt ' + (job?.attempt ?? e.next_attempt) + ' due ' + dateTime(job?.due || e.due);
      if (e.attempt) detail.append(el('br'));
      else if (detail.textContent) detail.append(' / ');
      detail.append(next);
      if (job && timingNote(job)) detail.append(' / ' + timingNote(job));
    }
    const row = disclosure(data, job || e, title, detail, 'delivery ' + e.status + (job ? ' job' : ''),
      null, {tick: utcTick(job?.at || e.at || e.due), pips: attemptPips(data, work.queue, e, job), delivery: job && e});
    row.dataset.focus = 'delivery/' + e.id;
    panel.append(row);
  }
  if (latest.length > 4) panel.append(el('p', 'hint', (latest.length - 4) + ' more deliveries in the run'));
}

// A pending collection is independent of the selected credit pool or overage.
function pendingPayments(data, customer, filter, summary) {
  for (const e of data.entities.values()) {
    if (e.type !== 'payment' || e.customer_id !== customer || e.status !== 'pending'
      || filter.subscription && filter.subscription !== e.subscription_id) continue;
    const pip = el('i', 'pip wait');
    pip.setAttribute('aria-hidden', 'true');
    summary.append(disclosure(data, e, 'Payment pending', amount(e.amount, e.currency),
      'payment', null, {pips: pip}));
  }
}

export function instrument(state, customer, filter, change, owner) {
  const {data, phase, paused} = state;
  const work = progress(data, customer);
  const key = document.activeElement.dataset.focus;
  root.replaceChildren();
  controls.replaceChildren();
  root.hidden = !data;
  if (!data) return;
  if (!customer && !work.queue && !work.deliveries.length && !data.activity.length) {
    root.append(el('section', 'idle-sheet',
      el('div', '', el('h2', '', 'Local endpoint'), el('code', '', location.origin + '/v1')),
      el('p', 'hint', 'Send a request to this twin from another terminal.'),
      button('Inspect saved usage', () => $('#saved-link').click(), 'saved-usage')));
    return;
  }
  const history = data.activity.filter(f => customer && owner(f.entity) === customer);
  const usage = usageLabels(work, history);
  const summary = el('section', 'position');
  const pool = chooser('Credit pool', 'pool', customer ? work.credits : [], e => e.currency, change, controls);
  const rules = work.thresholds.filter(e => e.enabled && e.currency === pool?.currency);
  const rule = chooser('Threshold', 'rule', rules, e => e.threshold + ' / ' + e.alert_id, change, controls);
  const lines = work.overages.filter(e => customer && (!pool || pool.currency === e.pricing_unit)
    && (!filter.subscription || filter.subscription === e.subscription_id));
  // A fully covered sibling can sort ahead of the actual overage by ID.
  lines.sort((a, b) => Number(zero(a.amount)) - Number(zero(b.amount)));
  const priceNames = new Set(lines.map(e => e.price_name));
  const line = chooser('Invoice line', 'line', lines, e => e.price_name && priceNames.size === lines.length
    ? e.price_name + ' · ' + amount(e.amount, e.currency) : e.line_id, change, controls);
  const uncovered = line && !zero(line.amount);
  if (pool || uncovered) {
    const values = el('div', 'balances');
    if (pool) values.append(el('div', '', el('span', 'balance', pool.balance),
      el('small', '', pool.currency === 'credits' ? 'Credits left' : pool.currency + ' left')));
    if (uncovered) {
      const cash = (line.currency === 'USD' ? '$' : '') + line.amount;
      const label = (line.status === 'upcoming' ? 'Upcoming' : 'Uncovered') + ' ' + line.currency;
      const value = disclosure(data, line, cash, null, 'cash');
      value.setAttribute('aria-label', label + ' ' + cash + ', inspect invoice line');
      values.append(el('div', 'money', value, el('small', '', label)));
    }
    summary.append(values);
  }
  if (customer) {
    meters(data, customer, work, filter, summary);
    pendingPayments(data, customer, filter, summary);
  }
  const visible = customer ? work.deliveries.concat([...data.entities.values()].filter(
    e => e.type === 'delivery' && !e.customer_id)) : work.deliveries;
  const signed = new Set(visible.map(webhookKey).filter(Boolean));
  const waiting = queueView(data, customer, work, summary, signed, usage);
  let panel;
  if (pool) {
    const rows = creditRows(history, pool, usage);
    const last = rows.at(-1);
    if (waiting) {
      const label = usage.label(waiting);
      rows.push({f: history.findLast(f => sameAttempt(waiting, f.entity)), job: waiting,
        label: label || name(waiting.stage), note: label ? name(waiting.stage) : name(jobState(data.time, work.queue, waiting)),
        balance: pool.balance, waiting: true});
    }
    panel = chart(data, pool, rule, rows, phase !== 'Live' ? 'Last seen' : paused ? 'Held' : 'Now', line);
    summary.append(disclosure(data, last.f?.entity || pool, last.summary,
      [last.repeat ? last.label : last.note, line?.status && 'Invoice ' + line.status].filter(Boolean).join('. '),
      'outcome', last.f));
    if (rule) panel.append(disclosure(data, rule, 'Low balance alert',
      alertState(rule) + ' / Below ' + amount(rule.threshold, rule.currency), 'rule'));
  } else {
    panel = el('section', 'history sparse', el('h2', '', customer ? 'Recent inputs' : 'Run activity'));
    // Show one latest transition per finished job. Pending work and signed
    // notifications already have their own rows. The log retains every frame.
    const jobs = new Map();
    if (!customer) {
      for (const f of data.activity) {
        if (f.entity.type === 'job' && !signed.has(webhookKey(f.entity))) jobs.set(f.entity.id, f);
      }
      for (const job of work.jobs) jobs.delete(job.id);
    }
    const inputs = (customer ? history : data.activity).filter(f => f.entity.type === 'usage' || repeats(f)
      || f.entity.type === 'job' && jobs.get(f.entity.id) === f);
    for (const f of inputs.slice(-4)) {
      const e = f.entity;
      const label = e.type === 'job' ? name(e.stage) + ' / ' + e.transition : name(f.kind);
      const identity = e.type === 'job' ? 'Attempt ' + e.attempt : e.event_id || e.id;
      const timing = e.type === 'job' ? timingNote(e) : '';
      const observed = e.at || f.time;
      const opts = {tick: utcTick(observed)};
      const day = new Date(observed).toLocaleDateString('en-GB', {
        day: 'numeric', month: 'short', year: 'numeric', timeZone: 'UTC',
      });
      if (e.type === 'job') opts.pips = attemptPips(data, work.queue, e);
      else opts.mark = repeats(f) ? 'replay' : 'done';
      panel.append(disclosure(data, e, label, [reading(e), identity, timing, day + ' UTC']
        .filter(Boolean).join(' / '), 'input', f, opts));
    }
    if (!inputs.length && !visible.length) panel.append(el('p', 'hint', 'Waiting for activity'));
  }
  deliveries(data, work, visible, panel);
  if (!summary.childElementCount) summary.append(el('p', 'hint', customer
    ? 'No meter or credit reading for this customer.' : 'No customer selected.'));
  root.append(el('div', 'canvas', summary, panel));
  focusKey(key);
}
