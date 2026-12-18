// The sole consumer of the local /monitor/live protocol. The cursor always
// describes the materialized state, even while the screen is paused.
const historyLimit = 500;
const idOf = e => JSON.stringify([e.type, e.id]);
const validEntity = e => typeof e?.id === 'string' && typeof e.type === 'string';
const sameScope = (a, b) => ['run', 'account', 'mode'].every(k => a[k] === b[k]);

export function applyFrame(current, frame) {
  const {generation, sequence, scope, time, type} = frame;
  if (typeof generation !== 'string' || !generation || !Number.isSafeInteger(sequence) || sequence < 0
      || !['run', 'account', 'mode'].every(k => typeof scope?.[k] === 'string') || !Number.isFinite(Date.parse(time))) {
    throw Error('Invalid cursor');
  }
  if (current && !sameScope(current.scope, scope)) throw Error('Scope changed');
  if (type === 'snapshot') {
    // Activity is history, never an instruction to reapply a delta.
    if (!frame.entities.every(validEntity) || !frame.activity.every((f, index) =>
      validEntity(f.entity) && f.generation === generation && sameScope(f.scope, scope)
      && f.sequence === sequence - frame.activity.length + index + 1)) {
      throw Error('Invalid snapshot');
    }
    return {
      generation, sequence, scope, time,
      entities: new Map(frame.entities.map(e => [idOf(e), e])),
      activity: frame.activity.slice(-historyLimit),
    };
  }
  if (generation !== current?.generation) throw Error('Generation changed');
  if (type === 'resumed' && sequence === current.sequence) return current;
  if (type !== 'event' || !validEntity(frame.entity)) throw Error('Invalid event');
  if (sequence <= current.sequence) return current;
  if (sequence !== current.sequence + 1) throw Error('Missing event');

  const e = frame.entity;
  if (e.deleted) current.entities.delete(idOf(e));
  else if (e.type !== 'request') current.entities.set(idOf(e), e);
  current.activity.push(frame);
  if (current.activity.length > historyLimit) current.activity.shift();
  current.sequence = sequence;
  current.time = time;
  return current;
}

export function observe(update) {
  let socket, retry, deadline, current, frozen, scope, reason;
  let delay = 500, phase = 'Connecting', key = 'twin-synthetic-test';
  const notify = () => update({
    phase, reason, data: frozen || current, paused: !!frozen,
    unseen: frozen ? current.sequence - frozen.sequence : 0,
  });

  function stop() {
    clearTimeout(deadline);
    clearTimeout(retry);
    if (socket) {
      socket.onclose = socket.onmessage = socket.onopen = null;
      socket.close();
      socket = null;
    }
  }

  function disconnected(error) {
    stop();
    if (error === 'unauthorized' || error === 'scope') current = frozen = null;
    phase = 'Disconnected';
    reason = error;
    if (!['unauthorized', 'scope', 'invalid', 'offline'].includes(error)) {
      retry = setTimeout(connect, delay);
      delay = Math.min(delay * 2, 10000);
    }
    notify();
  }

  function reset(error) {
    current = frozen = null;
    disconnected(error);
  }

  function connect() {
    stop();
    phase = current ? 'Catching up' : 'Connecting';
    notify();
    const url = new URL('/monitor/live', location.origin);
    url.protocol = location.protocol === 'https:' ? 'wss:' : 'ws:';
    socket = new WebSocket(url);
    deadline = setTimeout(() => disconnected('timeout'), 8000);
    socket.onopen = () => {
      const cursor = current && {generation: current.generation, sequence: current.sequence};
      socket.send(JSON.stringify({type: 'subscribe', key, scope, cursor: cursor || undefined}));
    };
    socket.onclose = () => disconnected('closed');
    socket.onmessage = message => {
      let frame;
      try {
        frame = JSON.parse(message.data);
        if (frame.type === 'resnapshot_required') return reset(frame.reason);
        if (frame.type === 'error') return disconnected(frame.reason);
        current = applyFrame(current, frame);
      } catch {
        return reset('gap');
      }
      if (frame.type === 'snapshot' || frame.type === 'resumed') {
        clearTimeout(deadline);
        scope = current.scope;
        phase = 'Live';
        delay = 500;
      }
      notify();
    };
  }

  window.addEventListener('offline', () => disconnected('offline'));
  window.addEventListener('online', connect);
  window.addEventListener('pagehide', stop);
  window.addEventListener('pageshow', event => { if (event.persisted) connect(); });
  connect();
  return {
    connect,
    authenticate(value) {
      key = value;
      scope = current = frozen = reason = undefined;
      connect();
    },
    acknowledge() {
      reason = null;
      notify();
    },
    pause() {
      if (!current) return;
      frozen = frozen ? null : {
        ...current, entities: new Map(current.entities), activity: current.activity.slice(),
      };
      notify();
    },
  };
}
