import {$, button, el, navigate, options, pairs, params, reveal, row, rows, source} from './ui.js';

const replay = step => step.reply?.headers?.['idempotent-replayed'] === 'true';
const searched = step => step.request?.target === '/events/search';
const title = step => step.operation || (searched(step) ? 'Event search'
  : step.request.target === '/ingest' ? (replay(step) ? 'Upload replay' : 'Usage upload')
  : step.request.target);
const isRead = step => step.request?.method === 'GET' || searched(step);
const origin = run => run.meta.source === 'synthetic' ? 'Twin fixture' : run.meta.source || 'Unknown source';
const show = v => v === undefined ? 'Missing' : JSON.stringify(v);
const route = req => req.method + ' /v1' + req.target;

export function parseRun(text, file) {
  // Retain numeric tokens that would otherwise be rounded by JS (especially
  // 64-bit event properties). Never replay imported URLs or credentials.
  const data = JSON.parse(text, (key, value, context) => {
    if (/^(authorization|proxy-authorization|cookie|set-cookie|api[_-]?key|token|secret)$/i.test(key)) {
      throw Error('Remove credentials before inspecting this file.');
    }
    if (typeof value === 'number' && context?.source && JSON.stringify(value) !== context.source) {
      if (!JSON.rawJSON) throw Error('This browser cannot display every number exactly.');
      return JSON.rawJSON(context.source);
    }
    return value;
  });
  const {interactions, steps, ...meta} = data;
  if (meta.source != null && typeof meta.source !== 'string') throw Error('The run needs a text source label.');
  const entries = interactions ?? steps;
  if (!Array.isArray(entries) || !entries.length || entries.some(s => !s || (interactions
    ? typeof s.request?.target !== 'string' || typeof s.request.method !== 'string'
      || !Number.isInteger(s.reply?.status) || !Number.isFinite(s.offset_seconds)
    : typeof s.operation !== 'string' || typeof s.at !== 'string' || !/^[a-f0-9]{64}$/i.test(s.digest)))) {
    throw Error('Choose a VCR cassette or release trace with recorded steps.');
  }
  return {file, meta, entries};
}

function comparison(expected, actual, index) {
  const block = el('div', 'comparison', el('h3', '', 'Compare step ' + (index + 1)));
  const label = run => origin(run) + ' / ' + run.file;
  if (!actual) {
    block.append(el('p', 'meta', 'Awaiting hosted observation.'),
      el('p', 'hint', 'Use Compare to align a local file by step and field.'));
    return block;
  }
  const a = 'Expected / ' + label(expected);
  const b = 'Observed / ' + label(actual);
  if ([expected, actual].every(run => run.meta.source === 'synthetic')) {
    block.append(el('p', 'meta', 'Both runs are synthetic. Hosted behavior remains unobserved.'));
  }
  block.append(el('div', 'diff head', el('span', '', a), el('span', '', b)));
  if (actual.entries.length !== expected.entries.length) block.append(el('p', 'warning',
    expected.entries.length + ' expected steps, ' + actual.entries.length + ' observed.'));
  const changedRows = [], matchedRows = [];
  function walk(path, x, y) {
    const object = v => v != null && typeof v === 'object' && !JSON.isRawJSON?.(v);
    if ((object(x) || x === undefined) && (object(y) || y === undefined)
        && (x === undefined || y === undefined || Array.isArray(x) === Array.isArray(y))) {
      const keys = new Set([...Object.keys(x ?? {}), ...Object.keys(y ?? {})]);
      if (keys.size) {
        for (const key of keys) {
          walk(path + (Array.isArray(x ?? y) ? '[' + key + ']' : (path ? '.' : '') + key),
            x && Object.hasOwn(x, key) ? x[key] : undefined, y && Object.hasOwn(y, key) ? y[key] : undefined);
        }
        return;
      }
    }
    const changed = show(x) !== show(y);
    (changed ? changedRows : matchedRows).push(el('div', changed ? 'different' : '',
      el('code', '', path), changed ? el('strong', '', ' Changed') : null,
      el('div', 'diff', el('span', '', el('small', 'mobile', a), show(x)),
        el('span', '', el('small', 'mobile', b), show(y)))));
  }
  walk('', expected.entries[index], actual.entries[index]);
  for (const cell of [...changedRows, ...matchedRows]) block.append(cell);
  return block;
}

function readback(run, index, select) {
  const step = run.entries[index], {request: req, reply} = step;
  const events = Array.isArray(req.body?.events) ? req.body.events : [];
  const event = events.length === 1 ? events[0] : null;
  const info = el('div');
  if (reply.status >= 400) {
    const read = run.entries.findIndex((s, i) => i > index && isRead(s));
    info.append(pairs([['Error', show(reply.body?.error ?? reply.body?.message ?? reply.body)]]));
    if (read >= 0) info.append(button('Inspect next read', () => select(read)));
  } else if (searched(step)) {
    const found = reply.body?.data;
    info.append(pairs([['Start, UTC', req.body?.timeframe_start], ['End, UTC', req.body?.timeframe_end]]));
    if (Array.isArray(found)) {
      info.append(el('h3', '', found.length + (found.length === 1 ? ' event' : ' events')));
      found.forEach((v, i) => info.append(pairs([
        [el('code', '', 'data[' + i + '].id'), v.id],
        [el('code', '', 'data[' + i + '].properties.units'), show(v.properties?.units)],
      ])));
    }
    const upload = run.entries.findLastIndex((s, i) => i < index && replay(s)
      && s.request.body?.events?.some(e => req.body?.event_ids?.includes(e.idempotency_key)));
    if (upload >= 0) info.append(button('Show step ' + (upload + 1), () => select(upload)));
  } else {
    info.append(pairs([['Request key', req.headers?.['idempotency-key']], ['Event key', event?.idempotency_key],
      ['Reported usage', event?.properties?.units != null ? show(event.properties.units) + ' units' : null],
      ['Response header', replay(step) ? el('code', '', 'idempotent-replayed: true') : null]]));
    if (events.length > 1) info.append(pairs([['Reported events', events.length]]));
    if (event) {
      const read = run.entries.findIndex((s, i) => i > index && searched(s)
        && s.request.account === req.account && s.reply.status < 400
        && s.request.body?.event_ids?.includes(event.idempotency_key) && Array.isArray(s.reply.body?.data));
      if (read >= 0) {
        const count = run.entries[read].reply.body.data.filter(v => v.id === event.idempotency_key).length;
        info.append(el('h3', '', 'What happened to usage?'),
          el('p', '', 'The search in step ' + (read + 1) + ' returned ' + count
            + (count === 1 ? ' matching event.' : ' matching events.')),
          button('Inspect that read', () => select(read)));
      }
    }
  }
  return info;
}

export function savedRuns(change) {
  const runs = new Map(), list = $('#requests'), selector = $('[name=run]');
  let comparisonRun, active, purpose;
  const select = i => change({step: Number(i) + 1, detail: 1});
  navigate(list, select);
  $('#open').onclick = () => { purpose = 'open'; $('#file').click(); };
  $('#compare').onclick = () => {
    if (comparisonRun) {
      comparisonRun = null;
      render();
    } else {
      purpose = 'compare';
      $('#file').click();
    }
  };
  function error(message) {
    $('#file-error').hidden = !message;
    $('#file-error').textContent = message;
  }
  selector.onchange = () => {
    comparisonRun = null;
    change({run: selector.value, step: 1, detail: null});
  };
  $('#file').onchange = async event => {
    const file = event.target.files[0];
    if (!file) return;
    event.target.value = '';
    try {
      if (file.size > 8388608) throw Error('Choose a file smaller than 8 MiB.');
      const run = parseRun(await file.text(), file.name);
      error('');
      if (purpose === 'compare') {
        comparisonRun = run;
        render();
        $('.comparison').scrollIntoView({block: 'nearest'});
      } else {
        const key = String(runs.size + 1);
        runs.set(key, run);
        comparisonRun = null;
        change({run: key, step: 1, detail: null});
      }
    } catch (e) {
      error(e instanceof SyntaxError ? 'Invalid JSON. Choose a cassette or release trace.' : e.message);
    }
  };

  function render() {
    const q = params(), key = q.get('run') || 'usage';
    const run = runs.get(key);
    $('#compare').disabled = !run;
    if (!run) {
      $('#provenance').textContent = key === 'usage' ? 'Loading the usage cassette…' : 'Reopen this local file to see its steps.';
      list.replaceChildren();
      $('#step').textContent = $('#position').textContent = '';
      $('#evidence').replaceChildren();
      return;
    }
    if (active !== run) {
      active = run;
      list.replaceChildren();
    }
    const name = (r, k) => k === 'usage' ? 'Usage replay' : r.meta.scenario || r.file;
    options(selector, Array.from(runs, ([k, r]) => [k, name(r, k)]), key);
    $('#provenance').textContent = [origin(run), run.meta.run || run.file].join(' / ');
    $('#compare').textContent = comparisonRun ? 'End comparison' : 'Compare';
    const {entries, meta} = run;
    const index = Math.max(0, Math.min(entries.length - 1, (parseInt(q.get('step'), 10) || 1) - 1));
    const s = entries[index];
    $('#step').textContent = 'Step ' + (index + 1) + ' of ' + entries.length;
    $('#position').textContent = $('#step').textContent;
    rows(list, entries.map((s, id) => ({s, id})), index, ({s, id}) => {
      const b = row(id, s.at?.slice(11, 19) ?? '+' + s.offset_seconds + 's', '#' + (id + 1),
        s.request?.target || s.operation, s.request?.method || s.claim, replay(s) ? 'Replay' : s.reply?.status ?? 'Digest');
      if (replay(s)) b.classList.add('replay');
      if (s.reply?.status >= 400) b.classList.add('failed');
      return b;
    });
    const pane = $('#evidence');
    pane.parentElement.scrollTop = 0;
    pane.replaceChildren(el('div', 'line', el('h2', '', title(s)),
      el('span', '', s.reply ? 'HTTP ' + s.reply.status : 'Digest only')));
    if (s.request) pane.append(el('code', '', route(s.request)), readback(run, index, select),
      source('Request and time window', s.request), source('Response JSON', s.reply));
    else pane.append(el('p', 'hint', 'The release trace retains a SHA-256 digest. The original payload cannot be recovered.'),
      pairs([['Time', s.at], ['Claim', s.claim], ['SHA-256', el('code', '', s.digest)]]));
    pane.append(source('Evidence source', meta), comparison(run, comparisonRun, index));
    if (q.has('detail') && !$('#saved').hidden) reveal(list);
  }
  async function seed() {
    try {
      const response = await fetch('/monitor/usage.json');
      if (!response.ok) throw Error();
      runs.set('usage', parseRun(await response.text(), 'usage.json'));
      render();
    } catch {
      error('Usage cassette unavailable. Open a local run.');
    }
  }
  seed();
  return render;
}
