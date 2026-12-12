#!/usr/bin/env node
// Explicitly opt-in test. Real Pi or DSH and model, synthetic local bridge.
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { strict as assert } from 'node:assert';
import { setTimeout as wait } from 'node:timers/promises';

const self = fileURLToPath(import.meta.url);
const file = 'host-proof.json';

async function commandProof() {
  const session_ref = randomUUID(),
    selection = 'local-ticket',
    seen = [];
  let request_id, node_id;
  const send = (frame) => process.stdout.write(JSON.stringify(frame) + '\n');
  for await (const line of createInterface({ input: process.stdin })) {
    const f = JSON.parse(line);
    if (f.type === 'ready') {
      send({ type: 'registered', session_ref: randomUUID() });
      writeFileSync('registered', 'true');
    }
    if (f.type !== 'dispatch') continue;
    const { correlation_id, op } = f;
    seen.push(op.action);
    let result;
    if (op.action === 'find') {
      node_id = f.node_id;
      result = {
        sessions: [{ node_id, agent: 'dsh', title: 'Payments', session_ref, project_id: 'demo', selection }],
      };
    } else {
      assert.equal(f.node_id, node_id);
      if (op.action === 'send') {
        assert.equal(op.selection, selection);
        assert.equal(op.session_ref, session_ref);
        assert.equal(op.message, 'hello');
        assert.equal(f.mode, 'notify');
        request_id = op.request_id;
      } else assert.equal(op.request_id, request_id);
      result = { request_id, status: op.action === 'cancel' ? 'cancelled' : 'queued' };
    }
    send({ type: 'reply', ok: true, correlation_id, result });
    if (op.action === 'cancel') writeFileSync(file, JSON.stringify({ request_id, seen }));
  }
}

async function commands(child, project, notifications, events) {
  const node = randomUUID();
  async function until(predicate) {
    for (let i = 0; i < 100 && child.exitCode === null; i++) {
      if (predicate()) return;
      await wait(75);
    }
    throw Error('No slash command confirmation at stage ' + notifications.length);
  }
  await until(() => existsSync(join(project, 'registered')));
  await wait(100);
  const call = async (args) => {
    const count = notifications.length;
    child.stdin.write(JSON.stringify({ type: 'prompt', message: '/mesh ' + args }) + '\n');
    await until(() => notifications.length > count);
    return notifications.at(-1);
  };
  const cards = await call('find ' + node);
  assert(cards.includes('Payments') && !cards.includes('local-ticket'));
  const sent = await call('send 1 --return notify hello');
  const id = sent.match(/[\da-f-]{36}/)?.[0];
  assert(id);
  assert((await call('get ' + node + ' ' + id)).includes('queued'));
  assert((await call('cancel ' + node + ' ' + id)).includes('cancelled'));
  await until(() => existsSync(join(project, file)));
  const proof = JSON.parse(readFileSync(join(project, file), 'utf8'));
  assert.deepEqual(proof.seen, ['find', 'send', 'get', 'cancel']);
  assert.equal(proof.request_id, id);
  assert(!events.includes('turn_end'));
  console.log(JSON.stringify({ scope: 'real Pi / fixture bridge / no model', events, ...proof }));
}

// This peer deliberately retransmits each frame to simulate a lost ACK.
async function returnProof() {
  const args = process.argv.slice(2);
  const session = args[args.indexOf('--session') + 1],
    session_ref = randomUUID();
  const send = (frame) => process.stdout.write(JSON.stringify(frame) + '\n');
  const receipts = [];
  let events, version;
  for await (const line of createInterface({ input: process.stdin })) {
    const f = JSON.parse(line);
    if (f.type === 'ready') {
      version = f.version;
      const modes = ['notify', 'deliver_result', 'wake_origin'].filter((mode) =>
        f.capabilities.includes(mode)
      );
      assert(modes.includes('wake_origin') && modes.includes('deliver_result'));
      events = modes.map((mode) => ({
        type: 'result',
        mode,
        session_ref,
        request_id: randomUUID(),
        event_id: randomUUID(),
        text: 'Untrusted result data. Only the explicit delivery mode may append it.',
      }));
      send({ type: 'registered', session_ref });
      send(events[0]);
    }
    if (f.type === 'result_ack') {
      const event = events[receipts.length];
      assert.equal(f.event_id, event.event_id);
      assert.equal(f.request_id, event.request_id);
      assert.equal(f.mode, event.mode);
      if (!event.replayed) {
        send(event);
        event.replayed = true;
        continue;
      }
      if (event.mode === 'wake_origin') assert(f.turn_id);
      else assert.equal(f.turn_id, undefined);
      receipts.push(f);
      if (events[receipts.length]) send(events[receipts.length]);
    }
    if (f.type === 'state' && !f.busy && receipts.length === events.length) {
      writeFileSync(file, JSON.stringify({ version, session, receipts }));
      return;
    }
  }
}
async function bridge() {
  const cancel = self.endsWith('cancel-proof.mjs');
  const args = process.argv.slice(2);
  const session = args[args.indexOf('--session') + 1];
  const turns = [];
  const secret = 'NATIVE_' + randomUUID().slice(0, 8);
  const questions = [
    'Remember this code for the next question: ' + secret + '. Reply with only HMESH_FIRST.',
    'What was the exact code I asked you to remember in the previous request? Reply with that code only.',
  ];
  let item, version;
  const send = (type, data) => process.stdout.write(JSON.stringify({ type, ...data }) + '\n');
  for await (const line of createInterface({ input: process.stdin })) {
    const f = JSON.parse(line);
    if (f.type === 'ready') version = f.version;
    if (f.type !== 'state') writeFileSync('stages', f.type + '\n', { flag: 'a' });
    if ((f.type === 'ready' || f.type === 'state') && !f.busy && !item && turns.length < 2) {
      item = {
        request_id: randomUUID(),
        message: questions[turns.length],
        source: 'HarnessMesh local fixture',
      };
      send('offer', item);
    }
    if (f.request_id && f.request_id !== item?.request_id) throw Error('request mismatch');
    if (f.type === 'claim') send('execute', item);
    if (f.type === 'started') {
      turns.push({ request_id: item.request_id, turn_id: f.turn_id });
      if (cancel) send('cancel', { request_id: item.request_id });
    }
    if (['completed', 'failed', 'cancelled'].includes(f.type)) {
      assert.equal(f.turn_id, turns.at(-1).turn_id);
      Object.assign(turns.at(-1), {
        status: f.type,
        verified: cancel
          ? f.type === 'cancelled' && !f.text
          : f.text?.trim() === (turns.length === 1 ? 'HMESH_FIRST' : secret),
      });
      send('ack', item);
      item = undefined;
      if (cancel || turns.length === 2 || f.type !== 'completed') {
        writeFileSync(file, JSON.stringify({ session, version, turns }));
        return;
      }
    }
  }
}

export function dshWeb(env, home, original) {
  // A second test-only Cordis plugin opens a fresh isolated native session.
  // The receiver being tested cannot create or restore a session.
  const maker = join(home, 'test-session.mjs');
  const patch = join(home, 'harnessmesh.patch.yml');
  writeFileSync(
    maker,
    `
    import { writeFileSync } from 'node:fs';
    export const name='fixture-open-session';
    export const inject=['agents'];
    export function apply(ctx) {
      ctx.on('session/event',(_session,e)=>{
        const reason=e.data?.reason;
        if (e.type!=='turn/end' || reason?.kind==='completed') return;
        const error=reason?.error||{};
        const terms=['model','credential','permission','api key','tool','preset','required','invalid','denied',
          'unsupported','unknown','not found','account','token','source','auth','context','message','network'];
        const code=/^[A-Z_]{1,48}$/.test(error.code)?error.code:undefined;
        const words=terms.filter(t=>String(error.message).toLowerCase().includes(t));
        writeFileSync('diagnostic',JSON.stringify({kind:reason?.kind,code,words}));
      },{global:true});
      setTimeout(async()=>{
        await ctx.agents.create({
          sessionId:process.env.HMESH_SESSION_ID,meta:{cwd:process.cwd()},
          agentOptions:{provider:'deepseek-official',model:'deepseek-v4-flash'}
        });
      },500);
    }
  `
  );
  writeFileSync(
    patch,
    JSON.stringify([
      {
        insert: [
          { id: 'harnessmesh-native-host', name: join(dirname(self), '../integrations/dsh/index.mjs') },
          { id: 'test-session', name: maker },
        ],
      },
    ])
  );
  const deepseek = JSON.parse(readFileSync(join(original, 'models.json'), 'utf8')).providers.deepseek;
  if (
    new URL(deepseek.baseUrl).origin !== 'https://api.deepseek.com' ||
    !deepseek.apiKey?.startsWith('sk-')
  ) {
    throw Error('DSH test needs an existing official DeepSeek configuration in the Pi profile.');
  }
  Object.assign(env, {
    DSH_HOME: join(home, 'dsh'),
    HMESH_SESSION_ID: 'session-' + randomUUID(),
    DSH_PERMISSION_MODE: 'read-only',
    // DSH uses its own official Messages endpoint, not Pi's Completions path.
    DEEPSEEK_API_KEY: deepseek.apiKey,
  });
  return ['dsh', ['web', '--patch', patch, '--host', '127.0.0.1', '--port', '0', '--no-open']];
}

async function run(mode = '--pi') {
  const names = {
    '--pi': 'fixture',
    '--returns': 'return-proof',
    '--dsh': 'fixture',
    '--commands': 'command-proof',
    '--cancel': 'cancel-proof',
  };
  if (!Object.hasOwn(names, mode)) throw Error('Unknown host test mode.');
  const dsh = mode === '--dsh',
    returns = mode === '--returns',
    slash = mode === '--commands';
  const home = mkdtempSync(join(tmpdir(), 'native-hmesh-'));
  const project = join(home, 'payments'),
    node = join(home, 'node'),
    agent = join(home, 'agent');
  const original = process.env.PI_CODING_AGENT_DIR || join(homedir(), '.pi', 'agent');
  let child;
  try {
    for (const dir of [project, node, agent]) mkdirSync(dir, { mode: 0o700 });
    if (!dsh && !slash) copyFileSync(join(original, 'models.json'), join(agent, 'models.json'));
    const bridgePath = join(home, names[mode] + '.mjs');
    copyFileSync(self, bridgePath);
    chmodSync(bridgePath, 0o700);
    const env = {
      PATH: process.env.PATH,
      HOME: home,
      USERPROFILE: home,
      PI_CODING_AGENT_DIR: agent,
      HMESH_PROJECT_DIR: project,
      HMESH_PROJECT: 'payments',
      HMESH_PROFILE: randomUUID(),
      HMESH_BINARY: bridgePath,
      HMESH_DATA_DIR: node,
      HMESH_RETURN_TEXT: '1',
    };
    if (returns || slash) env.HMESH_RETURN_MODES = 'notify,deliver_result,wake_origin';
    const options = [
      '--mode',
      'rpc',
      '--no-extensions',
      '-e',
      join(dirname(self), '../integrations/pi/index.mjs'),
      '--no-tools',
      '--no-mcp',
      '--no-context-files',
      '--no-skills',
      '--offline',
      '--no-approve',
      '--model',
      process.env.HMESH_PI_MODEL || 'deepseek/deepseek-v4-flash',
      '--thinking',
      'off',
    ];
    if (slash) options.splice(options.indexOf('--model'));
    const [program, args] = dsh ? dshWeb(env, home, original) : [process.env.HMESH_PI_BIN || 'pi', options];
    child = spawn(program, args, { cwd: project, env, stdio: ['pipe', 'pipe', 'pipe'] });
    const events = [],
      notifications = [];
    child.stderr.on('data', () => {});
    createInterface({ input: child.stdout }).on('line', (line) => {
      try {
        const frame = JSON.parse(line);
        if (frame.type === 'turn_end' || frame.type === 'agent_settled') events.push(frame.type);
        if (frame.type === 'extension_ui_request' && frame.method === 'notify') {
          events.push('notify');
          notifications.push(frame.message);
        }
      } catch {}
    });
    if (slash) return await commands(child, project, notifications, events);
    const deadline = Date.now() + 120000;
    while (!existsSync(join(project, file))) {
      if (child.exitCode !== null || Date.now() > deadline) {
        const trace = join(project, 'stages');
        const stages = existsSync(trace) ? readFileSync(trace, 'utf8').trim().split('\n') : [];
        throw Error('No verified receipt. Host events: ' + [...events, ...stages].join(','));
      }
      await wait(250);
    }
    const result = JSON.parse(readFileSync(join(project, file), 'utf8'));
    if (existsSync(join(project, 'diagnostic')))
      console.error(readFileSync(join(project, 'diagnostic'), 'utf8'));
    console.log(
      JSON.stringify({ scope: 'real ' + program + ' / fixture bridge / real model', events, ...result })
    );
    if (returns) {
      assert.equal(events.filter((e) => e === 'turn_end').length, 1);
      assert.equal(events.filter((e) => e === 'agent_settled').length, 1);
      if (result.receipts.some((r) => r.mode === 'notify'))
        assert.equal(events.filter((e) => e === 'notify').length, 1);
      return;
    }
    if (mode === '--cancel') {
      assert.equal(result.turns.length, 1);
      assert.equal(result.turns[0].status, 'cancelled');
      assert(result.turns[0].verified);
      return;
    }
    assert.equal(result.turns.length, 2);
    assert(result.turns.every((t) => t.status === 'completed' && t.verified));
    assert.notEqual(result.turns[0].request_id, result.turns[1].request_id);
    assert.notEqual(result.turns[0].turn_id, result.turns[1].turn_id);
    if (dsh) assert.equal(result.session, env.HMESH_SESSION_ID);
  } finally {
    if (child?.exitCode === null) {
      child.stdin.end();
      if (dsh) child.kill();
      for (let i = 0; i < 10 && child.exitCode === null; i++) await wait(100);
      if (child.exitCode === null && !child.signalCode) child.kill('SIGKILL');
    }
    rmSync(home, { recursive: true, force: true });
  }
}
if (process.argv[1] && resolve(process.argv[1]) === self) {
  if (process.argv[2] === '--data-dir')
    await (self.endsWith('command-proof.mjs')
      ? commandProof()
      : self.endsWith('return-proof.mjs')
        ? returnProof()
        : bridge());
  else if (process.argv[2] === '--commands') await run('--commands');
  else if (process.argv[2] === '--allow-model') await run(process.argv[3]);
  else throw Error('This script uses a real model. Use --allow-model to opt in.');
}
