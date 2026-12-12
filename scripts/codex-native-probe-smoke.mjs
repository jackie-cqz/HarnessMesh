// Start an isolated test app-server. No model turns, user threads or account.
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createServer } from 'node:net';
import { connectLocal } from '../integrations/codex/probe.mjs';
import { setTimeout as wait } from 'node:timers/promises';

const server = createServer();
await new Promise((ok, fail) => server.once('error', fail).listen(0, '127.0.0.1', ok));
const endpoint = 'ws://127.0.0.1:' + server.address().port;
await new Promise((ok) => server.close(ok));
const home = mkdtempSync(join(process.platform === 'darwin' ? '/tmp' : tmpdir(), 'hmesh-codex-'));
const cwd = join(home, 'project');
const env = { PATH: process.env.PATH, HOME: home, CODEX_HOME: join(home, '.codex') };
mkdirSync(cwd);
mkdirSync(env.CODEX_HOME, { mode: 0o700 });
const probePath = resolve('integrations/codex/probe.mjs');
function probe(id, path) {
  const result = spawnSync(process.execPath, [probePath, endpoint, id, path], {
    cwd,
    env,
    timeout: 10000,
    encoding: 'utf8',
  });
  return JSON.parse(result.stdout);
}
const children = [];
function start(args) {
  const p = spawn('codex', ['app-server', ...args], {
    cwd,
    env,
    stdio: ['pipe', 'pipe', 'ignore'],
    timeout: 30000,
  });
  children.push(p);
  return p;
}
try {
  const daemon = start(['--listen', endpoint]);
  let owner;
  for (let i = 0; i < 80 && daemon.exitCode === null; i++) {
    try {
      owner = await connectLocal(endpoint);
      break;
    } catch {
      await wait(75);
    }
  }
  assert(owner, 'Could not open isolated app-server');
  const { thread } = await owner.call('thread/start', {
    cwd,
    ephemeral: true,
    approvalPolicy: 'never',
    sandbox: 'read-only',
  });
  const live = probe(thread.id, cwd),
    wrong = probe(thread.id, home),
    missing = probe(randomUUID(), cwd);
  owner.close();
  console.log(JSON.stringify({ scope: 'isolated Codex app-server / no model', live, wrong, missing }));
  assert.deepEqual(live, { host: 'idle', deliver_result: false, wake_origin: false, receive: 'poll' });
  assert.equal(wrong.host, 'unavailable');
  assert.equal(missing.host, 'unavailable');
} finally {
  for (const child of children.reverse()) if (child.exitCode === null) child.kill();
  await wait(250);
  for (const child of children) if (child.exitCode === null && !child.signalCode) child.kill('SIGKILL');
  rmSync(home, { recursive: true, force: true });
}
