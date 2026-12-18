import {button, dateTime, el, pairs, row, source} from './ui.js';

const labels = {
  'request.replayed': 'Request replayed', 'request.dry_run': 'Dry run',
  'request.duplicate': 'Duplicate request', 'meter.rollover': 'Period opened',
  'subscription.scheduled': 'Plan change scheduled', 'subscription.applied': 'Plan changed',
  'subscription.canceled': 'Change canceled', 'credit.consumed': 'Credits used',
  'credit.granted': 'Credits granted', 'credit.reversed': 'Credits reversed',
  'clock.advanced': 'Clock advanced', 'invoice.void': 'Invoice voided',
};
const pretty = text => text.replace(/[._]/g, ' ').replace(/^./, c => c.toUpperCase());
export const name = kind => labels[kind] ?? pretty(kind);
const plan = e => e?.plan_name ?? e?.plan_id;
const proposed = e => e?.proposed_plan_name ?? e?.proposed_plan_id;
export function amount(n, unit) {
  if (n == null) return null;
  // Only inflect the monitor's built-in labels. Preserve custom meter names,
  // currency codes and the exact quantity supplied by the stream.
  if (['units', 'credits'].includes(unit) && /^[+−-]?1(\.0+)?$/.test(n)) unit = unit.slice(0, -1);
  return unit == null ? String(n) : n + ' ' + unit;
}
export const zero = n => /^[+-]?0+(\.0+)?$/.test(n);
export const delta = (n, unit) => n == null ? null : amount(
  String(n).replace(/^-/, '−').replace(/^(?=\d)/, zero(n) ? '' : '+'), unit);
const pending = e => e.confirmed === false;
export const usageRequest = e => e.type === 'request' && ['/ingest', '/events/search'].includes(e.path);
const search = e => e.path === '/events/search' && Number.isSafeInteger(e.matches);
const matches = e => e.matches + (e.matches === 1 ? ' event' : ' events');
const period = e => [e?.period_start, e?.period_end].filter(Boolean).map(dateTime).join(' to ');
// The twin retains the historical amount_due after payment (spec/invoices.md).
const closed = e => e.status === 'paid' || e.status === 'void';
const invoice = e => e.type === 'invoice' ? e.id : e.invoice_id;
const raw = e => e.metric_id === 'reported.units';
export const meter = e => raw(e) ? 'Reported usage' : e.name || e.metric_id || e.id;

function effect({kind, entity: e, delta: change}) {
  if (e.type === 'job') return [e.outcome || e.transition, 'Attempt ' + e.attempt];
  if (e.deleted) return ['Removed'];
  switch (e.type) {
    case 'queue': return [e.pending + ' pending', e.active + ' active'];
    case 'delivery': return [e.http_status ? 'HTTP ' + e.http_status : e.outcome || e.status,
      e.attempt ? 'Attempt ' + e.attempt : null];
    case 'threshold': return [amount(e.threshold, e.currency), alertState(e)];
    case 'overage': return [amount(e.amount, e.currency), e.status];
    case 'request':
      if (search(e)) return [matches(e), e.deprecated ? 'Deprecated' : amount(e.quantity, e.unit) ?? 'Returned'];
      return ['HTTP ' + e.status, ['request.replayed', 'request.duplicate'].includes(kind)
        ? 'No change' : e.source === 'http' ? 'Response' : e.source];
    case 'meter':
      return pending(e) ? ['Recalculating'] : [
        kind === 'meter.rollover' ? amount(e.quantity, e.unit) : delta(change, e.unit) ?? amount(e.quantity, e.unit),
        kind === 'meter.rollover' ? 'New period' : change == null ? 'Total' : 'Meter change',
      ];
    case 'usage': return [amount(e.quantity, e.unit), e.deprecated ? 'Deprecated' : 'Reported'];
    case 'credit': return [delta(change, e.currency) ?? amount(e.balance, e.currency),
      zero(e.balance) ? 'Exhausted' : change == null ? 'Balance' : 'Ledger'];
    case 'invoice': return [amount(e.amount_due, e.currency), closed(e) ? 'Historical due' : 'Due'];
    case 'payment': return [amount(e.amount, e.currency), 'Attempt'];
    case 'subscription': return [proposed(e) ?? plan(e), proposed(e) ? 'Pending' : e.status];
    case 'clock': return [e.time?.slice(11, 19), 'UTC'];
    default: return [e.status];
  }
}

function subject(e) {
  switch (e.type) {
    case 'job': return pretty(e.stage);
    case 'queue': return 'Whole run';
    case 'delivery': return e.event_type || e.event_id;
    case 'request': return [e.method, e.path].filter(Boolean).join(' ') || e.source;
    case 'meter': return meter(e);
    case 'usage': return [e.event_name, e.id].join(' / ');
    case 'subscription': return proposed(e) ? 'From ' + (plan(e) ?? 'unknown') : e.id;
    case 'payment': return e.invoice_id;
    case 'clock': return e.time?.slice(0, 10);
    default: return e.customer_id || e.id;
  }
}

export function activityRow({frame}) {
  const {sequence, kind, entity: e, time} = frame;
  const day = new Date(time).toLocaleDateString('en-GB', {month: 'short', day: 'numeric', timeZone: 'UTC'});
  const b = row(sequence, time.slice(11, 19), day + '  #' + sequence, name(kind), subject(e), ...effect(frame));
  b.dataset.kind = kind;
  b.title = dateTime(time);
  if (['payment.declined', 'request.rejected'].includes(kind)) b.classList.add('failed');
  if (kind === 'request.replayed' || kind === 'request.duplicate') b.classList.add('replay');
  return b;
}

function related(a, b) {
  if (a.sequence === b.sequence) return false;
  const x = a.entity, y = b.entity;
  const signed = e => e.type === 'delivery' || e.type === 'job' && e.endpoint_id;
  if (signed(x) && signed(y)) return x.event_id === y.event_id && x.endpoint_id === y.endpoint_id;
  if ((signed(x) || signed(y)) && (x.type === 'usage' || y.type === 'usage' || usageRequest(x) || usageRequest(y))) {
    return false;
  }
  return (a.correlation_id && a.correlation_id === b.correlation_id
      && a.correlation_type === b.correlation_type)
    || (x.type === 'job' && (x.id === b.causation_id || y.type === 'job' && x.id === y.id))
    || (y.type === 'job' && y.id === a.causation_id)
    || (invoice(x) && invoice(x) === invoice(y))
    || (x.type === 'subscription' && y.type === 'subscription' && x.id === y.id)
    || (x.type === 'usage' && usageRequest(y) && x.id === y.event_id)
    || (y.type === 'usage' && usageRequest(x) && y.id === x.event_id);
}

export const alertState = e => !e.enabled ? 'Disabled' : e.in_alert == null ? 'Awaiting evaluation'
  : e.in_alert ? 'In alert' : 'Armed';

const identifier = id => id ? el('code', 'identifier', id) : null;
const webhookFields = e => [
  ['Event type', identifier(e.event_type)], ['Event', identifier(e.event_id)], ['Endpoint', identifier(e.endpoint_id)],
];

export function workFields(e, worker) {
  switch (e.type) {
    case 'credit': return [['Available', amount(e.balance, e.currency)], ['Ledger entry', e.ledger_entry_id]];
    case 'payment': return [['Attempt', e.status], ['Amount', amount(e.amount, e.currency)], ['Invoice', e.invoice_id]];
    case 'queue': return [['Pending', e.pending], ['Ready', e.ready], ['Active', e.active],
      ['Worker capacity', e.workers?.capacity], ['Held before commit', e.workers?.held],
      ['Shutting down', e.workers?.stopping ? 'Yes' : null],
      ['Paused stages', e.paused.join(', ') || 'None'], ['Exhausted', e.exhausted],
      ['Stage sequence', e.event_sequence],
      ...Object.entries(e.revisions || {}).map(([stage, n]) => [pretty(stage) + ' revision', n])];
    case 'job': return [['Stage', pretty(e.stage)], ['Worker', worker], ['Source', e.cause],
      ['Attempt', e.attempt], ['Transition', e.transition], ['Outcome', e.outcome],
      ['Input revision', e.input_revision], ['Usage revision', e.usage_revision], ['Observation', e.observation],
      ['Enqueued', dateTime(e.enqueued_at)], ['Stage delay', amount(e.delay_seconds, 'virtual s')],
      ['Due', dateTime(e.due)], ['Observed', dateTime(e.at)], ['Virtual wait', amount(e.wait_ms, 'ms')],
      ['Virtual lag', amount(e.lag_ms, 'ms')], ['Trace ID', identifier(e.trace_id)], ['Correlation ID', identifier(e.correlation_id)],
      ['Job', identifier(e.id)], ['Insertion sequence', e.sequence], ['Parent', identifier(e.parent)],
      ...webhookFields(e)];
    case 'delivery': return [['Status', e.status], ['Last attempt', e.attempt || null],
      ['Outcome', e.outcome], ['HTTP status', e.http_status],
      ['Observed', dateTime(e.at)], ['Next attempt', e.next_attempt], ['Due', dateTime(e.due)],
      ['Trace ID', identifier(e.trace_id)], ...webhookFields(e), ['Job', identifier(e.job_id)]];
    case 'threshold': return [['Alert', e.alert_id], ['Below', amount(e.threshold, e.currency)],
      ['State', alertState(e)]];
    case 'overage': return [['Status', e.status], ['Target date', dateTime(e.target_date)],
      ['Price', e.price_name], ['Invoice', identifier(e.invoice_id)], ['Line', identifier(e.line_id)],
      ['Adjusted subtotal', amount(e.adjusted_subtotal, e.pricing_unit)],
      ['Applied', amount(e.credits_applied, e.pricing_unit)],
      ['Conversion', e.uncovered_units != null && e.conversion_rate != null
        ? amount(e.uncovered_units, e.pricing_unit) + ' × ' + amount(e.conversion_rate, e.currency) : null],
      ['Uncovered', amount(e.amount, e.currency)]];
    default: return [];
  }
}

function activityLabel(f) {
  const e = f.entity;
  if (search(e)) return 'Event search';
  if (e.type === 'job') return name(f.kind) + ' / ' + pretty(e.stage) + ' / Attempt ' + e.attempt;
  if (e.type === 'delivery' && e.attempt) {
    return name(f.kind) + ' / Attempt ' + e.attempt + ' / ' + (e.http_status ? 'HTTP ' + e.http_status : e.outcome);
  }
  return name(f.kind);
}

export function eventDetail(frame, history, select, worker) {
  const {entity: e, previous: p, kind, delta: change, time, sequence} = frame;
  const values = {
    meter: [
      ['Meter', meter(e)], ['Period', raw(e) ? 'All time' : period(e) || null],
      [kind === 'meter.rollover' ? 'Closed total' : 'Previous', amount(p?.quantity, p?.unit ?? e.unit)],
      ['Change', pending(e) ? null : delta(change, e.unit)],
      ['Total', pending(e) ? 'Recalculation pending' : amount(e.quantity, e.unit)],
      ['Closed period', kind === 'meter.rollover' ? period(p) : null],
    ],
    usage: [['Event', e.event_name], ['Input revision', e.input_revision], ['Occurred', dateTime(e.timestamp)],
      ['Previous', amount(p?.quantity, p?.unit)], ['Reported', amount(e.quantity, e.unit)]],
    credit: [['Pool', e.currency ?? e.id], ['Eligible blocks', e.eligible_blocks?.join(', ') || null],
      ['Previous', amount(p?.balance, e.currency)],
      ['Balance change', delta(change, e.currency)], ['Remaining', amount(e.balance, e.currency)],
      ['Ledger entry', e.ledger_entry_id]],
    invoice: [['Status', e.status], ['Total', amount(e.total, e.currency)], [closed(e) ? 'Historical due' : 'Due', amount(e.amount_due, e.currency)],
      ['Change in due', delta(change, e.currency)]],
    subscription: [['Previous', plan(p)], ['Current', plan(e)], ['Proposed', proposed(e)],
      ['Canceled', kind === 'subscription.canceled' ? proposed(p) : null],
      ['Effective', dateTime(kind === 'subscription.applied' ? e.active_since : e.effective_date || p?.effective_date)]],
    request: [['Request', el('code', '', subject(e))], ['Response', 'HTTP ' + e.status],
      ['Event', e.event_id], ['Invoice', e.invoice_id], ['Accepted rows', e.accepted], ['Duplicates', e.duplicates],
      ['New effect', ['request.replayed', 'request.duplicate'].includes(kind) ? 'None' : null]],
  };
  const links = history.filter(other => related(frame, other));
  if (search(e)) {
    values.request.push(['Returned', matches(e)], ['Reported', amount(e.quantity, e.unit)],
      ['Deprecated', e.deprecated == null ? null : e.deprecated ? 'Yes' : 'No'],
      ['Start', dateTime(e.timeframe_start)], ['End', dateTime(e.timeframe_end)]);
  } else if (e.path === '/ingest' && e.event_id) {
    const read = links.find(f => f.sequence > sequence && f.kind === 'request.accepted'
      && search(f.entity) && f.entity.event_id === e.event_id);
    if (read) values.request.push(['Event search', button(
      [matches(read.entity), read.entity.deprecated ? 'Deprecated' : amount(read.entity.quantity, read.entity.unit), '#' + read.sequence]
        .filter(Boolean).join(' / '), () => select(read), 'readback plain')]);
    else values.request.push(['Event search', 'No linked read observed']);
  }
  const fields = values[e.type] || workFields(e, worker);
  // A payment amount is an attempted collection, not proof of a ledger debit.
  if (e.type === 'payment' || e.type === 'invoice') {
    const effects = links.filter(f => f.entity.type === 'credit' && f.delta != null
      && frame.causation_id && f.causation_id === frame.causation_id
      && f.entity.customer_id === e.customer_id);
    for (const other of effects) {
      fields.push(['Credit change #' + other.sequence, delta(other.delta, other.entity.currency)]);
    }
    if (!effects.length) fields.push(['Credit change', 'None observed']);
  }
  // A retry can already be enqueued by the time the previous acknowledgement
  // appears. Never link its result to that new attempt of the same job.
  const cause = frame.causation_id && history.findLast(other => other.sequence < sequence
    && ['request', 'job'].includes(other.entity.type) && other.entity.id === frame.causation_id
    && (e.type !== 'delivery' || !e.attempt || other.entity.id !== e.job_id
      || other.entity.attempt === e.attempt && other.entity.endpoint_id === e.endpoint_id));
  if (cause) fields.push(['Cause', button('#' + cause.sequence + ' ' + activityLabel(cause),
    () => select(cause), 'readback plain')]);
  if (frame.trace_id && !e.trace_id) fields.push(['Trace ID', identifier(frame.trace_id)]);
  if (frame.correlation_id && !e.correlation_id) fields.push(['Correlation ID', identifier(frame.correlation_id)]);
  const content = el('div', 'selection',
    el('div', 'line', el('h2', '', name(kind)), el('span', '', '#' + sequence)),
    el('p', 'meta', dateTime(time)), pairs(fields),
    source('Stream event', frame));
  if (links.length) {
    content.append(el('h3', '', 'Related activity'));
    for (const other of links) {
      content.append(button('#' + other.sequence + '  ' + activityLabel(other), () => select(other), 'related plain'));
    }
  }
  return content;
}

export function customerState(customer, entities, history, filter) {
  const section = el('div', 'state');
  if (!customer) {
    section.append(el('h2', '', 'Customer state'), el('p', 'hint', 'Select a customer to follow their billing activity.'));
    return section;
  }
  const own = entities.filter(e => e.customer_id === customer);
  const alias = own.find(e => e.type === 'customer')?.external_customer_id;
  section.append(el('div', 'line', el('h2', '', alias || customer),
    el('span', 'meta', filter.customer ? 'Pinned customer' : 'Customer')));
  if (alias && alias !== customer) section.append(el('small', '', customer));
  const meters = own.filter(e => e.type === 'meter'
    && (!filter.meter || filter.meter === e.metric_id)
    && (!filter.subscription || filter.subscription === e.subscription_id));
  for (const e of meters) {
    const f = history.findLast(item => item.entity.type === 'meter' && item.entity.id === e.id);
    const roll = f?.kind === 'meter.rollover';
    const value = pending(e) ? 'Recalculation pending' : amount(e.quantity, e.unit);
    if (raw(e) && meters.length > 1) {
      section.append(el('div', 'line aggregate', el('span', '', 'Reported, all time'), el('span', '', value)));
      continue;
    }
    section.append(el('div', 'measure',
      el('div', 'line', el('span', '', raw(e) ? 'Reported usage, all time' : meter(e)), el('span', 'meta', pending(e) ? 'Pending' : 'Confirmed')),
      el('div', 'line', el('strong', '', value ?? 'Unavailable'),
        !pending(e) && f?.delta != null ? el('span', 'change',
          el('small', '', 'Last change'), delta(f.delta, e.unit)) : null),
      f?.previous ? el('small', '', roll ? 'Closed at ' : 'Previous ',
        amount(f.previous.quantity, e.unit)) : null,
      period(e) ? el('small', '', period(e)) : null));
  }
  const fields = [];
  if (!meters.length) fields.push(['Meter', 'No reading']);
  for (const type of ['credit', 'invoice', 'subscription']) {
    const group = own.filter(e => e.type === type);
    if (!group.length) fields.push([{credit:'Credits', invoice:'Invoice', subscription:'Plan'}[type], 'Not reported']);
    for (const e of group) {
      if (type === 'credit') fields.push(['Available', amount(e.balance, e.currency ?? 'credits')
        + (zero(e.balance) ? ' (exhausted)' : '')]);
      if (type === 'invoice') fields.push(['Invoice', el('span', '', pretty(e.status), ' / ',
        amount(e.amount_due, e.currency), closed(e) ? ' historical' : ' due', el('small', '', e.id))]);
      if (type === 'subscription') {
        fields.push(['Plan', plan(e) ?? e.status]);
        if (proposed(e)) fields.push(['Pending', el('span', '', proposed(e), el('small', '', dateTime(e.effective_date)))]);
      }
    }
  }
  section.append(pairs(fields), source('Current entities', own.filter(e => e.type !== 'usage')));
  return section;
}
