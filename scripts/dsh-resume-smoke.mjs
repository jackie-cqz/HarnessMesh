// Probe the installed DSH's local session API across a process restart.
// Only the test owner may reopen a session. The online receiver must never
// call resume, replace an absent target or transfer an old sharing grant.
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { until } from './acceptance/common.mjs';
import { binary, node, connect, grant, mcp, verify, cleanup } from './live-sessions-smoke.mjs';
import { dshWeb } from './pi-native-host-smoke.mjs';

const owner = String.raw`
import { writeFileSync } from 'node:fs';
export const name = 'fixture-local-resume';
export const inject = ['agents'];
export function apply(ctx) {
  setTimeout(async () => {
    const id = process.env.HMESH_SESSION_ID;
    try {
      await ctx.agents.resume({resumeSessionId:id});
      const n = ctx.agents.get(id);
      writeFileSync('resume-status', n?.session.id === id && n.session.header.cwd === process.cwd()
        ? 'matched' : 'changed');
    } catch {
      writeFileSync('resume-status', ctx.agents.get(id) ? 'changed' : 'unavailable');
    }
  }, 500);
}
`;

let host;
async function closeHost() {
  if (!host || host.exitCode !== null || host.signalCode !== null) return;
  const closed = once(host, 'exit');
  const timer = setTimeout(() => host.kill('SIGKILL'), 6000);
  host.kill();
  try { await closed; } finally { clearTimeout(timer); }
}

async function check() {
  const a = await node('Sender', 'pi');
  const b = await node('Receiver', 'dsh');
  connect(a, b);
  a.call('native', 'scope', a.profile, 'cross-computer', '--discoverable');
  const env = {
    PATH: process.env.PATH, HOME: b.home, USERPROFILE: b.home,
    HMESH_PROJECT_DIR: b.cwd, HMESH_PROJECT: b.project, HMESH_PROFILE: b.profile,
    HMESH_BINARY: binary, HMESH_DATA_DIR: b.dir, HMESH_RETURN_TEXT: '1',
  };
  const [program, args] = dshWeb(env, b.home,
    process.env.PI_CODING_AGENT_DIR || join(homedir(), '.pi', 'agent'));
  const id = env.HMESH_SESSION_ID;
  const status = join(b.cwd, 'resume-status');
  async function start(session, expect) {
    if (expect) writeFileSync(status, 'waiting');
    host = spawn(program, args, { env: { ...env, HMESH_SESSION_ID: session }, cwd: b.cwd, stdio: 'ignore' });
    if (expect) {
      const result = await until(() => {
        const text = readFileSync(status, 'utf8');
        return text !== 'waiting' && text;
      }, 25, 'No session API result');
      assert.equal(result, expect);
    }
  }
  const listed = () => b.live('list').sessions.filter(h => h.online);
  const find = () => mcp(a, b, 'find').sessions;
  const share = async () => {
    const { session_ref } = await until(() => listed()[0], 25, 'DSH never registered');
    assert.deepEqual(find(), []);
    await verify(b, session_ref);
    grant(a, b, session_ref);
    const [selected] = find();
    assert.equal(selected.session_ref, session_ref);
    return selected;
  };
  const send = (card, message) => mcp(a, b, 'send', {
    session_ref: card.session_ref, selection: card.selection, request_id: randomUUID(), message,
  });
  const dispatch = async (card, message, expected) => {
    const { request_id, status } = send(card, message);
    assert.equal(status, 'queued');
    const receipt = await until(() => {
      const r = mcp(a, b, 'get', {request_id});
      assert(!['failed','checking','cancelled','revoked'].includes(r.status));
      return r.status === 'completed' && r;
    }, 100, 'No final DSH response');
    assert.equal(receipt.session_ref, card.session_ref);
    assert(receipt.preview?.trim() === expected, 'DSH did not return the expected value');
    return {request_id, session_ref: receipt.session_ref, turn_ref: receipt.turn_ref};
  };
  await start(id);
  const first = await share();
  const marker = randomUUID().replaceAll('-', '').slice(0, 12);
  const before = await dispatch(first, 'Remember the verification code ' + marker +
    '. Only reply HMESH_FIRST.', 'HMESH_FIRST');
  const [old] = find();
  await closeHost();
  await until(() => !listed().length, 25, 'Stale host remained online');
  assert.deepEqual(find(), []);
  b.live('release', first.session_ref);
  writeFileSync(join(b.home, 'test-session.mjs'), owner);
  await start('session-' + randomUUID(), 'unavailable');
  assert(!listed().length);
  await closeHost();
  await start(id, 'matched');
  const next = await share();
  assert.notEqual(next.session_ref, first.session_ref);
  assert(send(old, 'must not run').error);
  const after = await dispatch(next,
    'Return only the verification code I asked you to remember before the local session check.', marker);
  assert.notEqual(before.turn_ref, after.turn_ref);
  assert(!existsSync(join(b.cwd, 'diagnostic')));
  console.log(JSON.stringify({client:'dsh',mode:'owner_reopen',same_native_id:true, context_matches:true,
    cwd_matches:true, new_window_grant:true, missing_id_rejected:true, old_selection_rejected:true,
    automatic_remote_resume:false, before, after}));
}

try {
  if (!process.argv.includes('--allow-model')) throw Error('This test requires --allow-model');
  await check();
} finally {
  await closeHost();
  await cleanup();
}
