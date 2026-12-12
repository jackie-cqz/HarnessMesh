import assert from 'node:assert/strict';
import { test } from 'node:test';
import { randomUUID } from 'node:crypto';
import { mkdtempSync, rmSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { HostBridge } from '../integrations/pi/bridge.mjs';
import { wirePi } from '../integrations/pi/index.mjs';

function setup(t, content = false, modes = []) {
  const dir = mkdtempSync(join(tmpdir(), 'hmesh-native-test-'));
  t.after(() => rmSync(dir, { force: true, recursive: true }));
  const handlers = new Map(),
    calls = [],
    frames = [],
    entries = [],
    notices = [];
  let persist = true;
  const pi = {
    on: (type, handler) => handlers.set(type, handler),
    registerCommand: (name, { handler }) => handlers.set('/' + name, handler),
    sendMessage: (message, options) => {
      calls.push({ message, options });
      if (persist && !options.triggerTurn) entries.push({ type: 'custom_message', ...message });
    },
    getSessionName: () => 'payments',
    getActiveTools: () => [],
  };
  let busy = false,
    id = randomUUID(),
    abort = 0;
  const ctx = {
    cwd: dir,
    isIdle: () => !busy,
    hasPendingMessages: () => false,
    hasUI: true,
    ui: { notify: (text) => notices.push(text) },
    abort: () => abort++,
    sessionManager: { getSessionId: () => id, getBranch: () => entries },
  };
  const config = {
    node: dir,
    cwd: dir,
    profile: randomUUID(),
    project: 'demo',
    content,
    modes,
    version: '1.4.0',
  };
  const fire = (key, event = {}) => handlers.get(key)?.(event, ctx);
  let bridge;
  wirePi(pi, config, (host) => {
    bridge = new HostBridge(config, host, (f) => frames.push(f));
    return bridge;
  });
  fire('session_start');
  const item = { request_id: randomUUID(), source: 'Test', message: 'HMESH_OK' };
  const dispatch = (type, x = item) => bridge.receive({ type, ...x });
  const bind = () => {
    fire('before_agent_start', { messageType: 'custom', message: calls.at(-1).message });
    fire('turn_start', { turnIndex: 0, timestamp: 123456789 });
  };
  return {
    dir,
    fire,
    calls,
    frames,
    dispatch,
    item,
    bind,
    config,
    notices,
    failAppend: () => {
      persist = false;
    },
    user: () => {
      busy = true;
    },
    switch: () => {
      id = randomUUID();
    },
    abort: () => abort,
  };
}

test('Pi checks the offered input and user ownership again before calling the host', (t) => {
  const h = setup(t);
  h.dispatch('execute');
  assert.equal(h.calls.length, 0);
  h.dispatch('offer');
  assert.equal(h.frames.at(-1).type, 'claim');
  h.user();
  h.dispatch('execute');
  assert.equal(h.frames.at(-1).type, 'busy');
  assert.equal(h.calls.length, 0);
});

test('Pi refuses changed input, late execute after withdrawal, or a switched thread', (t) => {
  const h = setup(t);
  h.dispatch('offer');
  h.dispatch('execute', { ...h.item, message: 'changed' });
  h.dispatch('offer');
  h.dispatch('withdrawn');
  h.dispatch('execute');
  h.dispatch('offer');
  h.switch();
  h.dispatch('execute');
  assert.equal(h.calls.length, 0);
});

test('Pi confirms only a matching custom message and the final settled outcome', (t) => {
  const h = setup(t, true);
  h.dispatch('offer');
  h.dispatch('execute');
  h.dispatch('execute');
  assert.equal(h.calls.length, 1);
  assert.equal(h.calls[0].options.triggerTurn, true);
  assert.equal(
    h.frames.some((f) => f.type === 'started'),
    false
  );
  h.bind();
  h.fire('turn_end', { message: { role: 'assistant', stopReason: 'error' } });
  h.fire('agent_end');
  assert.equal(
    h.frames.some((f) => f.type === 'completed' || f.type === 'failed'),
    false
  );
  h.fire('turn_end', {
    messageEntryId: 'abc',
    message: { role: 'assistant', stopReason: 'stop', content: [{ type: 'text', text: 'HMESH_OK' }] },
  });
  h.fire('agent_settled', { aborted: false });
  const result = h.frames.find((f) => f.type === 'completed');
  assert.equal(result?.text, 'HMESH_OK');
  assert.equal(result.turn_id, h.frames.find((f) => f.type === 'started').turn_id);
  h.dispatch('offer');
  h.dispatch('execute');
  assert.equal(h.calls.length, 1);
});

test('Pi never leaks output from user turns or aborts their work', (t) => {
  const h = setup(t, true);
  h.dispatch('offer');
  h.dispatch('execute');
  h.bind();
  h.user();
  h.fire('message_start', { message: { role: 'user', content: 'unrelated' } });
  h.dispatch('cancel');
  h.fire('turn_end', {
    message: { role: 'assistant', stopReason: 'stop', content: [{ type: 'text', text: 'private' }] },
  });
  h.fire('agent_settled', { aborted: false });
  assert(!JSON.stringify(h.frames).includes('private'));
  assert.equal(h.abort(), 0);
});

test('request id remains reserved after plugin restart before host acknowledgement', (t) => {
  const h = setup(t);
  h.dispatch('offer');
  h.dispatch('execute');
  h.fire('session_shutdown');
  h.fire('session_start');
  h.dispatch('offer');
  h.dispatch('execute');
  assert.equal(h.calls.length, 1);
});

test('a model answer is omitted unless content return was enabled locally', (t) => {
  const h = setup(t);
  h.dispatch('offer');
  h.dispatch('execute');
  h.bind();
  h.fire('turn_end', {
    message: { role: 'assistant', stopReason: 'stop', content: [{ type: 'text', text: 'private' }] },
  });
  h.fire('agent_settled', { aborted: false });
  assert(h.frames.some((f) => f.type === 'completed'));
  assert(!JSON.stringify(h.frames).includes('private'));
});

function dshHost(t) {
  const dir = mkdtempSync(join(tmpdir(), 'dsh-hmesh-native-'));
  t.after(() => rmSync(dir, { force: true, recursive: true }));
  const config = {
    node: dir,
    cwd: dir,
    profile: randomUUID(),
    project: 'payments',
    session: randomUUID(),
    content: true,
  };
  const listeners = new Map(),
    frames = [],
    messages = [];
  const session = { id: config.session, header: { cwd: dir } };
  const agent = {
    id: session.id,
    session,
    status: 'idle',
    inbox: { hasPending: false },
    followup: (m) => messages.push(m),
  };
  let bridge, live, guard;
  const ctx = {
    on: (type, cb) => listeners.set(type, cb),
    agents: { get: (id) => (id === config.session ? live : undefined) },
    effect: (fn) => listeners.set('dispose', fn()),
    tools: {
      guard: (cb) => {
        guard = cb;
      },
    },
  };
  const emit = (type, ...args) => listeners.get(type)?.(...args);
  const event = (type, data, thread = session) => emit('session/event', thread, { type, data });
  const open = () => {
    live = agent;
    emit('agent/created', { agent });
  };
  const attach = (host) => {
    bridge = new HostBridge(config, host, (f) => frames.push(f));
    return bridge;
  };
  const dispatch = () => {
    const item = { request_id: randomUUID(), source: 'Desktop', message: 'hello' };
    bridge.receive({ type: 'offer', ...item });
    bridge.receive({ type: 'execute', ...item });
  };
  return {
    ctx,
    config,
    session,
    agent,
    frames,
    messages,
    emit,
    event,
    open,
    dispatch,
    attach,
    guard: (a) => guard({ agent: a }),
    bridge: () => bridge,
    unload: () => {
      live = undefined;
    },
  };
}

async function setupDsh(t) {
  const h = dshHost(t);
  const { wireDsh } = await import('../integrations/dsh/index.mjs');
  wireDsh(h.ctx, h.config, (m) => ({ ...m, id: randomUUID() }), h.attach);
  return h;
}

test('DSH never restores an absent agent, another session, or one with pending input', async (t) => {
  const h = await setupDsh(t);
  h.emit('agent/created', { agent: { ...h.agent, id: randomUUID() } });
  assert.equal(h.bridge(), undefined);
  h.open();
  h.agent.inbox.hasPending = true;
  h.dispatch();
  assert.equal(h.frames.at(-1).type, 'busy');
  h.agent.inbox.hasPending = false;
  h.unload();
  h.dispatch();
  assert.equal(h.messages.length, 0);
});

test('DSH waits for both native turn start and exact inbox claim before reporting', async (t) => {
  const h = await setupDsh(t);
  h.open();
  h.dispatch();
  assert.equal(h.messages.length, 1);
  assert.equal(h.guard({}), undefined);
  assert.equal(typeof h.guard(h.agent), 'string');
  const turn = 28;
  h.event('turn/start', { turn });
  assert.equal(h.frames.at(-1).type, 'claim');
  h.emit('agent/inbox/claimed', { agent: h.agent, message: h.messages[0], turn });
  assert.equal(h.frames.at(-1).type, 'started');
  const answer = (text) => ({ content: [{ type: 'text', text }] });
  h.event('assistant/message', { turn, message: answer('OK') });
  h.event('assistant/message', { turn, message: answer('private') }, { ...h.session });
  h.event('assistant/message', { turn: 29, message: answer('private') });
  h.event('turn/end', { turn: 29, reason: { kind: 'completed' } });
  assert.equal(h.frames.at(-1).type, 'started');
  h.event('turn/end', { turn, reason: { kind: 'completed' } });
  const result = h.frames.find((f) => f.type === 'completed');
  assert.equal(result.text, 'OK');
  assert.equal(result.turn_id, '28');
  assert.equal(h.guard(h.agent), undefined);
});

test('DSH fails closed on mixed user input or host release', async (t) => {
  const h = await setupDsh(t);
  h.open();
  h.dispatch();
  h.event('turn/start', { turn: 7 });
  for (const message of [h.messages[0], { id: randomUUID() }]) {
    h.emit('agent/inbox/claimed', { agent: h.agent, message, turn: 7 });
  }
  h.event('assistant/message', { turn: 7, message: { content: [{ type: 'text', text: 'private' }] } });
  h.event('turn/end', { turn: 7, reason: { kind: 'completed' } });
  assert.equal(h.bridge().closed, true);
  assert(!JSON.stringify(h.frames).includes('private'));
  assert(!h.frames.some((f) => f.type === 'completed'));
});

function returnFrame(h, mode) {
  const item = { request_id: h.item.request_id, session_ref: randomUUID(), event_id: randomUUID(), mode };
  h.dispatch('registered', { session_ref: item.session_ref });
  return item;
}

test('Pi never changes an unbound, unauthorized, switched or occupied origin', (t) => {
  const closed = setup(t, true);
  closed.dispatch('result', returnFrame(closed, 'deliver_result'));
  assert.equal(closed.calls.length, 0);
  const h = setup(t, false, ['notify']);
  const item = returnFrame(h, 'notify');
  h.dispatch('result', { ...item, session_ref: randomUUID() });
  h.dispatch('result', { ...item, text: 'private' });
  h.user();
  h.dispatch('result', item);
  assert.equal(h.frames.at(-1)?.type, 'result_deferred');
  h.switch();
  h.dispatch('result', item);
  assert.equal(h.calls.length, 0);
  assert.equal(
    h.frames.some((f) => f.type === 'result_ack'),
    false
  );
});

test('Pi result delivery verifies the native branch and cannot be replayed or upgraded', (t) => {
  const h = setup(t, true, ['deliver_result', 'wake_origin']);
  const item = { ...returnFrame(h, 'deliver_result'), text: 'remote data' };
  h.dispatch('result', item);
  assert.equal(h.calls[0]?.options.triggerTurn, false);
  assert.equal(h.frames.at(-1)?.type, 'result_ack');
  h.fire('session_shutdown');
  h.fire('session_start');
  h.dispatch('registered', { session_ref: item.session_ref });
  h.dispatch('result', item);
  assert.equal(h.frames.filter((f) => f.type === 'result_ack').length, 2);
  h.dispatch('result', { ...item, mode: 'wake_origin' });
  assert.equal(h.calls.length, 1);
  assert(!JSON.stringify(h.frames).includes(item.text));
  h.failAppend();
  h.dispatch('result', { ...item, event_id: randomUUID() });
  assert.equal(h.frames.filter((f) => f.type === 'result_ack').length, 2);
});

test('Pi wake confirms exactly one bound turn and never relays remote text as instructions', (t) => {
  const h = setup(t, true, ['wake_origin']);
  const item = { ...returnFrame(h, 'wake_origin'), text: 'untrusted command' };
  h.dispatch('result', item);
  assert.equal(h.calls[0]?.options.triggerTurn, true);
  assert(!JSON.stringify(h.calls[0]).includes(item.text));
  assert.equal(h.frames.length, 0);
  h.bind();
  const proof = h.frames.find((f) => f.type === 'result_ack');
  assert.equal(proof.event_id, item.event_id);
  assert(proof.turn_id);
  assert.equal(h.fire('tool_call').block, true);
  h.dispatch('result', item);
  h.fire('agent_settled');
  h.dispatch('result', item);
  assert.equal(h.calls.length, 1);
  assert(h.frames.every((f) => f.type === 'result_ack' || f.type === 'state'));
});

test('Pi notification contains an opaque reference only; no model or session write', (t) => {
  const h = setup(t, true, ['notify']);
  const item = { ...returnFrame(h, 'notify'), text: 'secret' };
  h.dispatch('result', item);
  h.dispatch('result', item);
  assert.equal(h.calls.length, 0);
  assert.equal(h.notices.length, 1);
  assert(!h.notices[0].includes(item.text));
  assert.equal(h.frames.at(-1)?.type, 'result_ack');
});

test('Codex probe reads only metadata from the named loaded thread; no queue, injection or resume', async (t) => {
  const { inspectOrigin } = await import('../integrations/codex/probe.mjs');
  const dir = mkdtempSync(join(tmpdir(), 'codex-probe-'));
  t.after(() => rmSync(dir, { force: true, recursive: true }));
  const id = randomUUID(),
    calls = [];
  const result = await inspectOrigin(
    async (method, params) => {
      calls.push({ method, params });
      if (method === 'thread/loaded/list')
        return params.cursor ? { data: [id], nextCursor: null } : { data: [], nextCursor: 'p2' };
      return { thread: { id, cwd: dir, status: { type: 'idle' }, preview: 'hidden' } };
    },
    id,
    dir
  );
  assert.deepEqual(
    calls.map((c) => c.method),
    ['thread/loaded/list', 'thread/loaded/list', 'thread/read']
  );
  assert.deepEqual(calls.at(-1).params, { threadId: id, includeTurns: false });
  assert.deepEqual(result, { host: 'idle', deliver_result: false, wake_origin: false, receive: 'poll' });
});

test('Codex probe stops before history and refuses a changed origin', async () => {
  const { inspectOrigin } = await import('../integrations/codex/probe.mjs');
  const id = randomUUID();
  const missing = await inspectOrigin(
    async (method) => {
      assert.equal(method, 'thread/loaded/list');
      return { data: [randomUUID()], nextCursor: null };
    },
    id,
    tmpdir()
  );
  assert.equal(missing.host, 'unavailable');
  const changed = await inspectOrigin(
    async (method) =>
      method === 'thread/read'
        ? { thread: { id, cwd: process.cwd(), status: { type: 'idle' } } }
        : { data: [id] },
    id,
    tmpdir()
  );
  assert.equal(changed.host, 'unavailable');
  assert.equal(changed.wake_origin, false);
});

function find(h, node) {
  const card = {
    node_id: node,
    agent: 'pi',
    project_id: 'demo',
    title: 'Session',
    session_ref: randomUUID(),
    selection: 'private-ticket',
  };
  h.fire('/mesh', 'find ' + node);
  const req = h.frames.at(-1);
  assert.equal(req?.type, 'dispatch');
  assert.equal(req.op.action, 'find');
  h.dispatch('reply', { correlation_id: randomUUID(), ok: true, result: { sessions: [card] } });
  assert(!h.notices.some((s) => s.includes(card.title)));
  h.dispatch('reply', { correlation_id: req.correlation_id, ok: true, result: { sessions: [card] } });
  assert(h.notices.some((s) => s.includes(card.title)));
  assert(!h.notices.some((s) => s.includes(card.selection)));
  return card;
}

test('Pi /mesh sends only a fresh selection from this source, defaulting to pull', (t) => {
  const h = setup(t),
    node = randomUUID();
  h.fire('/mesh', 'find ' + node);
  assert.equal(h.frames.length, 0);
  h.dispatch('registered', { session_ref: randomUUID() });
  const card = find(h, node);
  h.fire('/mesh', 'send 1 --return wake_origin unauthorized');
  assert.equal(h.frames.length, 1);
  h.fire('/mesh', 'send 1 do the task');
  const frame = h.frames.at(-1);
  assert.equal(frame.op.action, 'send');
  assert.equal(frame.op.selection, card.selection);
  assert.equal(frame.op.session_ref, card.session_ref);
  assert.equal(frame.op.message, 'do the task');
  assert.equal(frame.node_id, node);
  assert.equal(frame.mode, 'pull');
  h.dispatch('reply', {
    correlation_id: frame.correlation_id,
    ok: true,
    result: { request_id: frame.op.request_id, status: 'queued' },
  });
  assert(h.notices.at(-1).includes(frame.op.request_id));
  h.user();
  h.fire('/mesh', 'cancel ' + node + ' ' + frame.op.request_id);
  assert.equal(h.frames.length, 2);
});

test('Pi /mesh needs an explicit return mode and discards late replies on switch', (t) => {
  const h = setup(t, true, ['notify']),
    node = randomUUID();
  h.dispatch('registered', { session_ref: randomUUID() });
  find(h, node);
  h.fire('/mesh', 'send 1 --return notify triage');
  const frame = h.frames.at(-1);
  assert.equal(frame.mode, 'notify');
  assert.equal(frame.op.message, 'triage');
  h.switch();
  h.dispatch('reply', {
    correlation_id: frame.correlation_id,
    ok: true,
    result: { request_id: frame.op.request_id, status: 'queued' },
  });
  assert(!h.notices.at(-1).includes('queued'));
});

test('Pi content return and command capabilities respect independent permissions', (t) => {
  const h = setup(t, false, ['deliver_result', 'notify']),
    node = randomUUID();
  h.dispatch('registered', { session_ref: randomUUID() });
  find(h, node);
  h.fire('/mesh', 'send 1 --return deliver_result no content allowed');
  assert.equal(h.frames.length, 1);
  h.fire('/mesh', 'send 1 --return notify no content requested');
  assert.equal(h.frames.length, 2);
});

test('Declining an uncertain mixed turn does not block tools in later user turns', (t) => {
  const h = setup(t, true);
  h.dispatch('offer');
  h.dispatch('execute');
  h.bind();
  h.fire('message_start', { message: { role: 'user' } });
  h.fire('agent_settled', { aborted: false });
  assert.equal(h.fire('tool_call'), undefined);
});

test('DSH restores ordinary tool handling after a mixed turn and on disposal', async (t) => {
  const h = await setupDsh(t);
  h.open();
  h.dispatch();
  h.event('turn/start', { turn: 7 });
  h.emit('agent/inbox/claimed', { agent: h.agent, message: { id: randomUUID() }, turn: 7 });
  h.event('turn/end', { turn: 7, reason: { kind: 'aborted' } });
  assert.equal(h.guard(h.agent), undefined);
  h.emit('dispose');
  assert(h.bridge().closed);
});

test('Pi cancels only a started remote request and pauses the queue after interruption', (t) => {
  const h = setup(t);
  h.dispatch('offer');
  h.dispatch('execute');
  h.dispatch('cancel');
  assert.equal(h.abort(), 0);
  h.bind();
  h.user();
  h.dispatch('cancel', { ...h.item, request_id: randomUUID() });
  assert.equal(h.abort(), 0);
  h.dispatch('cancel');
  assert.equal(h.abort(), 1);
  h.fire('agent_settled', { aborted: true });
  assert(h.frames.some((f) => f.type === 'cancelled' && f.request_id === h.item.request_id));
  h.dispatch('offer', { ...h.item, request_id: randomUUID() });
  assert.equal(h.frames.at(-1).type, 'busy');
});

test('Pi rejects a locally altered ACK and never replays it as another command', (t) => {
  const h = setup(t, true, ['notify']);
  const item = returnFrame(h, 'notify');
  h.dispatch('result', item);
  const ack = join(h.dir, 'native-host-intents', h.config.profile, 'result-' + item.event_id + '.ack');
  const saved = JSON.parse(readFileSync(ack, 'utf8'));
  saved.proof.type = 'dispatch';
  writeFileSync(ack, JSON.stringify(saved));
  h.dispatch('result', item);
  assert.equal(h.notices.length, 1);
  assert(!h.frames.some((f) => f.type === 'dispatch'));
  assert.equal(h.frames.length, 1);
});
