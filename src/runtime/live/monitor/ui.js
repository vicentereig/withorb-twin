export const $ = selector => document.querySelector(selector);
export const params = () => new URLSearchParams(location.search);
export const narrow = () => matchMedia('(max-width: 60rem)').matches;

// Imported evidence and stream fields always enter the document as text.
export function el(tag, cls, ...children) {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  node.append(...children.filter(child => child != null));
  return node;
}

export function button(text, fn, cls = 'plain') {
  const b = el('button', cls, text);
  b.type = 'button';
  b.onclick = fn;
  return b;
}

export function pairs(list) {
  const dl = el('dl');
  for (const [label, value] of list) {
    if (value != null) dl.append(el('dt', '', label), el('dd', '', value));
  }
  return dl;
}

export function source(label, data) {
  const details = el('details', '', el('summary', '', label));
  details.append(el('pre', '', JSON.stringify(data, null, 2)));
  return details;
}

export function options(select, choices, current) {
  const entries = Array.from(choices);
  if (select.dataset.list !== JSON.stringify(entries)) {
    select.replaceChildren(...entries.map(([value, name]) => new Option(name, value)));
    select.dataset.list = JSON.stringify(entries);
  }
  select.value = current;
}

export function dateTime(iso) {
  if (!iso || !Number.isFinite(Date.parse(iso))) return iso;
  const date = new Date(iso);
  return date.toLocaleDateString('en-GB', {
    day: 'numeric', month: 'short', year: 'numeric', timeZone: 'UTC',
  }) + '  ' + date.toISOString().slice(11, 19) + ' UTC';
}

export function row(id, time, subTime, label, subLabel, amount, note) {
  const b = el('button', 'row',
    el('span', 'when', time, el('small', '', subTime)),
    el('span', 'what', label, el('small', '', subLabel)),
    el('span', 'amount', amount, el('small', '', note)));
  b.type = 'button';
  b.dataset.id = id;
  b.setAttribute('aria-label', [time, subTime, label, subLabel, amount, note]
    .filter(v => v != null && v !== '').join(', '));
  return b;
}

// Keep focus and the reader's scroll anchor intact when rows arrive.
export function rows(list, items, selected, render, empty) {
  if (!items.length) {
    list.replaceChildren(empty);
    return;
  }
  const old = new Map(Array.from(list.children, n => [n.dataset.id, n]));
  const anchor = list.scrollTop > 0 && list.firstElementChild;
  const start = anchor && anchor.offsetTop;
  let before = list.firstElementChild;
  for (const item of items) {
    const id = String(item.id);
    const node = old.get(id) || render(item);
    old.delete(id);
    node.setAttribute('aria-current', String(id === String(selected)));
    if (node !== before) list.insertBefore(node, before);
    before = node.nextElementSibling;
  }
  for (const node of old.values()) node.remove();
  // One stop per list. A stream burst must not move keyboard focus to a
  // newer event or strand the inspector behind hundreds of Tab presses.
  const entry = list.querySelector('.row:focus') || list.querySelector('[aria-current=true]')
    || list.firstElementChild;
  for (const node of list.children) node.tabIndex = node === entry ? 0 : -1;
  if (anchor?.isConnected) list.scrollTop += anchor.offsetTop - start;
}

export function navigate(list, select) {
  list.addEventListener('focusin', event => {
    if (!event.target.matches('.row')) return;
    const previous = list.querySelector('.row[tabindex="0"]');
    if (previous) previous.tabIndex = -1;
    event.target.tabIndex = 0;
  });
  list.onclick = event => {
    const b = event.target.closest('.row');
    if (b) select(b.dataset.id);
  };
  list.onkeydown = event => {
    const b = event.target.closest('.row');
    if (!b) return;
    const target = {
      ArrowUp: b.previousElementSibling, ArrowDown: b.nextElementSibling,
      Home: list.firstElementChild, End: list.lastElementChild,
    };
    if (!Object.hasOwn(target, event.key)) return;
    event.preventDefault();
    target[event.key]?.focus();
    if (target[event.key] && !narrow()) select(target[event.key].dataset.id);
  };
}

export function reveal(list) {
  const row = list.querySelector('[aria-current=true]') || list.querySelector('button');
  row?.focus({preventScroll: true});
  row?.scrollIntoView({block: 'nearest'});
}
