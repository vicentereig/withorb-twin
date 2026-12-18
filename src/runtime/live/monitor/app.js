import {observe} from './stream.js';
import {activityRow, customerState, eventDetail, meter, name, usageRequest} from './billing.js';
import {savedRuns} from './saved.js';
import {instrument, closeInspection} from './instrument.js';
import {$, button, dateTime, el, narrow, navigate, options, params, reveal, rows} from './ui.js';

const feed = $('#feed');
const filters = [...document.querySelectorAll('#filters select')];
const saved = () => params().get('view') === 'saved';
let latest, pinned, generation, paint, announcement;
let liveURL = '?', savedURL = '?view=saved';

function change(values) {
  const q = params();
  const opening = narrow() && values.detail && !q.has('detail');
  for (const [k, v] of Object.entries(values)) {
    if (v) q.set(k, v);
    else q.delete(k);
  }
  history[opening ? 'pushState' : 'replaceState']({}, '', '?' + q);
  render();
  if (narrow() && q.has('detail')) {
    const pane = $(saved() ? '#saved .detail' : '#live .detail');
    pane.scrollTop = 0;
    pane.querySelector('.back').focus();
  }
}

function back() {
  change({detail: null});
  reveal(saved() ? $('#requests') : feed);
}
document.querySelectorAll('.back').forEach(b => b.onclick = back);
window.addEventListener('keydown', e => {
  if (e.key === 'Escape' && !$('#inspection').open && narrow() && params().has('detail')) back();
});
window.addEventListener('popstate', () => {
  render();
  if (!narrow()) return;
  if (params().has('detail')) $(saved() ? '#saved .back' : '#live .back').focus();
  else reveal(saved() ? $('#requests') : feed);
});
for (const mode of ['live', 'saved']) {
  $('#' + mode + '-link').onclick = event => {
    if (event.ctrlKey || event.metaKey || event.shiftKey) return;
    event.preventDefault();
    if (saved() !== (mode === 'saved')) {
      history.pushState({}, '', saved() ? liveURL : savedURL);
      render();
    }
    if (!saved() && params().has('detail')) change({detail: null});
    window.scrollTo(0, 0);
  };
}

const renderSaved = savedRuns(change);
function render() {
  const q = params(), file = saved();
  $('#saved').hidden = !file;
  $('#live').hidden = file;
  $('#live-link').setAttribute('aria-current', String(!file));
  $('#saved-link').setAttribute('aria-current', String(file));
  $('#scope').hidden = $('.signal').hidden = file;
  $('#log-link').hidden = file;
  document.title = (file ? 'Saved runs' : 'Billing activity') + ' | Orb Twin';
  document.body.classList.toggle('inspecting', q.has('detail'));
  if (file) {
    closeInspection();
    savedURL = '?' + q;
    renderSaved();
  } else {
    liveURL = '?' + q;
    renderLive();
  }
}

function select(frame) {
  if (!frame) return;
  pinned = frame;
  change({event: frame.sequence, generation: frame.generation, detail: 1});
  if (!narrow()) {
    $('#event').scrollTop = 0;
    const b = feed.querySelector('[aria-current=true]');
    if (b) reveal(feed);
    else $('#event').focus();
  }
}
navigate(feed, id => select(latest.data?.activity.find(f => f.sequence === Number(id))));
for (const filter of filters) filter.onchange = () => {
  change({[filter.name]: filter.value, detail: null, event: null, generation: null});
  feed.scrollTop = 0;
};
$('#clear').onclick = () => change({customer: null, subscription: null, meter: null, kind: null,
  detail: null, event: null, generation: null});
$('#more').onclick = () => {
  const open = $('#filters').classList.toggle('expanded');
  $('#more').setAttribute('aria-expanded', open);
};
$('#log-link').onclick = () => {
  if (narrow() && params().has('detail')) change({detail: null});
};

function filterValues(entities, q) {
  const choices = {
    customer: new Map([['', 'All customers']]), subscription: new Map([['', 'All']]),
    meter: new Map([['', 'All']]), kind: new Map([['', 'All']]),
  };
  for (const e of entities) {
    if (e.customer_id && !choices.customer.has(e.customer_id)) choices.customer.set(e.customer_id, e.customer_id);
    if (e.type === 'customer' && e.external_customer_id) choices.customer.set(e.customer_id, e.external_customer_id);
    const sub = e.type === 'subscription' ? e.id : e.subscription_id;
    if (sub) choices.subscription.set(sub, sub);
    if (e.metric_id) choices.meter.set(e.metric_id, meter(e));
  }
  for (const f of latest.data?.activity || []) choices.kind.set(f.kind, name(f.kind));
  const values = {};
  for (const select of filters) {
    const key = select.name, value = q.get(key) || '';
    if (!choices[key].has(value)) choices[key].set(value, value);
    options(select, choices[key], value);
    values[key] = value;
  }
  const count = Object.values(values).filter(Boolean).length;
  $('#clear').disabled = count === 0;
  $('#more').textContent = count ? 'Filters (' + count + ')' : 'Filters';
  return values;
}

function dated(target, text) {
  if (target.textContent === text) return;
  const [prefix, tick, suffix] = text.split(/(\d{2}:\d{2}:\d{2} UTC)/);
  if (tick) target.replaceChildren(prefix, el('span', 'utc', tick), suffix);
  else target.textContent = text;
}

function status() {
  const {phase, paused, reason, data, unseen} = latest;
  const live = phase === 'Live';
  const reset = ['generation', 'gap', 'expired'].includes(reason);
  const auth = reason === 'unauthorized' || reason === 'scope';
  const connection = live && paused ? 'Paused' : phase;
  if ($('#status').textContent !== connection) $('#status').textContent = connection;
  $('#status').classList.toggle('warning', !live);
  $('#status').classList.toggle('held', live && paused);
  const freshness = !data ? '' : !live ? 'stale' : paused ? 'held' : '';
  if (freshness) $('#live').dataset.freshness = freshness;
  else delete $('#live').dataset.freshness;
  $('#notice').hidden = live && !reset || phase === 'Connecting' && !reason;
  $('#auth').hidden = !auth;
  $('#retry').hidden = auth || phase === 'Catching up';
  $('#retry').textContent = live ? 'Dismiss' : 'Reconnect';
  const message = $('#notice').hidden ? '' : live ? (reason === 'generation' ? 'Run reset. Showing the new snapshot.'
    : 'History expired or incomplete. Showing a fresh snapshot.')
    : auth ? 'Check the run and enter its local key.'
    : reason === 'uninitialized' ? 'Initialize the run to start streaming.'
    : reason === 'unavailable' ? 'Live data unavailable. Any displayed figures are stale. Retrying…'
    : data ? 'Figures are stale. Last seen ' + dateTime(data.time) + '.'
    : reset ? 'Previous state cleared. Waiting for a fresh snapshot.' : 'Waiting for the local twin.';
  dated($('#message'), message);
  $('#scope').textContent = data ? 'Local run ' + [data.scope.run, data.scope.account, data.scope.mode].join(' / ') : '';
  dated($('#clock'), data ? (live ? 'Virtual time  ' : 'Last virtual time  ') + dateTime(data.time)
    : 'Waiting for the virtual clock');
  $('#pause').disabled = !data;
  $('#pause svg').toggleAttribute('hidden', paused);
  $('#pause span').textContent = paused ? (unseen ? 'Catch up (' + unseen + ')' : 'Resume view') : 'Pause view';
  $('#pause').classList.toggle('primary', paused);
}

// Preserve an open source disclosure while subsequent frames update totals.
function replace(target, child) {
  const open = target.querySelector('details[open]');
  const focused = target.contains(document.activeElement) && document.activeElement.textContent;
  const scroll = target.scrollTop;
  target.replaceChildren(child);
  if (open && target.querySelector('details')) target.querySelector('details').open = true;
  if (scroll) target.scrollTop = scroll;
  if (focused) [...target.querySelectorAll('summary, button')].find(n => n.textContent === focused)
    ?.focus({preventScroll: true});
}

function renderLive() {
  if (!latest) return;
  status();
  const {data, phase} = latest;
  if (!data && ['unauthorized', 'scope'].includes(latest.reason) && location.search) {
    window.history.replaceState({}, '', location.pathname);
    liveURL = '?';
    document.body.classList.remove('inspecting');
  }
  if (generation !== data?.generation) {
    closeInspection();
    generation = data?.generation;
    pinned = null;
    feed.replaceChildren();
    $('#event').replaceChildren();
    $('#customer').replaceChildren();
    if (params().has('event') && params().get('generation') !== generation) {
      change({detail: null, event: null, generation: null});
      return;
    }
  }
  const q = params();
  const entities = data ? [...data.entities.values()].filter(e => e.type !== 'usage') : [];
  const history = data?.activity || [];
  const f = filterValues([...history.map(item => item.entity), ...entities], q);
  // Some request frames carry only a resource ID. Resolve ownership through
  // that exact entity, never through timestamp proximity or plan name.
  const owner = e => {
    if (e.customer_id) return e.customer_id;
    // Signed webhook IDs and user-supplied report IDs occupy different namespaces.
    const report = usageRequest(e) && e.event_id;
    for (const [type, id] of [['invoice', e.invoice_id], ['usage', report], ['subscription', e.subscription_id]]) {
      if (!id) continue;
      const entity = data.entities.get(JSON.stringify([type, id]));
      if (entity?.customer_id) return entity.customer_id;
    }
  };
  const filtered = history.filter(({kind, entity: e}) =>
    (!f.customer || owner(e) === f.customer)
    && (!f.subscription || (e.type === 'subscription' ? e.id : e.subscription_id) === f.subscription)
    && (!f.meter || f.meter === e.metric_id)
    && (!f.kind || f.kind === kind));
  if ((pinned?.sequence ?? 0) !== Number(q.get('event'))) {
    pinned = history.find(item => item.sequence === Number(q.get('event')));
    if (pinned) $('#event').replaceChildren();
  }
  const empty = el('div', 'empty');
  if (!data) empty.append(el('p', phase === 'Connecting' ? 'skeleton' : 'hint',
    phase === 'Connecting' ? 'Loading activity…' : 'No snapshot available.'));
  else if (!$('#clear').disabled) empty.append(el('h2', '', 'No matching activity'),
    button('Clear filters', () => $('#clear').click()));
  else empty.append(el('p', 'hint', 'Waiting for activity'));
  rows(feed, filtered.slice().reverse().map(frame => ({id: frame.sequence, frame})),
    pinned?.sequence, activityRow, empty);
  const customer = f.customer || (pinned && owner(pinned.entity))
    || filtered.findLast(item => item.entity.customer_id)?.entity.customer_id
    || entities.find(e => e.customer_id)?.customer_id;
  const alias = entities.find(e => e.type === 'customer' && e.customer_id === customer)?.external_customer_id;
  const idle = !!data && !history.length && !customer && $('#clear').disabled;
  $('#activity').classList.toggle('idle', idle);
  $('#filters').hidden = idle;
  $('#subject').textContent = data && customer ? alias || customer : 'Billing activity';
  if (data && customer) $('#subject').prepend(el('span', 'customer-label', 'Customer '));
  instrument(latest, customer, f, change, owner);
  if (customer && !filtered.length) {
    empty.append(button('View customer', () => change({detail: 1}), 'mobile plain'));
  }
  replace($('#customer'), customerState(customer, entities, history, f));
  const detail = pinned ? eventDetail(pinned, history, select)
    : el('p', 'hint', q.has('event') ? 'Event outside retained history.' : 'Choose an event to inspect its source.');
  replace($('#event'), detail);
}

const stream = observe(state => {
  const stillPaused = latest?.paused && state.paused && state.phase === latest.phase;
  latest = state;
  if (!state.data) {
    $('#announce').textContent = '';
    if (['unauthorized', 'scope'].includes(state.reason)) liveURL = '?';
  }
  if (saved()) return;
  status();
  // Batch bursts of causally related events and use a slower screen reader cadence.
  if (!stillPaused && !paint) paint = requestAnimationFrame(() => {
    paint = null;
    if (!saved()) renderLive();
  });
  if (!announcement) announcement = setTimeout(() => {
    announcement = null;
    if (!latest.data || saved()) return;
    $('#announce').textContent = latest.paused ? latest.unseen + ' unseen updates'
      : 'Activity through sequence ' + latest.data.sequence;
  }, 2000);
});
$('#retry').onclick = () => latest.phase === 'Live' ? stream.acknowledge() : stream.connect();
$('#pause').onclick = () => stream.pause();
$('#auth').onsubmit = event => {
  event.preventDefault();
  stream.authenticate($('#key').value);
  $('#key').value = '';
};
render();
