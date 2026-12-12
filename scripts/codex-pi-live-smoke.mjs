// Codex and Pi are real processes. Only Codex's model is scripted on loopback,
// so every dispatch, tool reply and final get traverses the actual MCP transport.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { createServer } from 'node:http';
import { createInterface } from 'node:readline';
import { join } from 'node:path';
import { mkdirSync, writeFileSync } from 'node:fs';
import { setTimeout as wait } from 'node:timers/promises';
import { until } from './acceptance/common.mjs';
import { node, connect, grant, verify, realHost, binary, cleanup } from './live-sessions-smoke.mjs';
import { sse } from './acceptance/responses.mjs';

function resultOf(modelInput, callId) {
  const output = modelInput.findLast(
    (f) => f.type === 'function_call_output' && f.call_id === callId
  )?.output;
  if (!output) return;
  const parts = Array.isArray(output) ? output.map((x) => x.text) : [output];
  for (const raw of parts) {
    if (typeof raw !== 'string') continue;
    try {
      const parsed = JSON.parse(raw.slice(raw.indexOf('{'), raw.lastIndexOf('}') + 1));
      if (parsed?.sessions || parsed?.request_id) return parsed;
    } catch {}
  }
  return undefined;
}

function plan(target, session_ref, replies) {
  const nonce = 'MESH_' + randomUUID().slice(0, 12);
  const messages = [
    'Remember this code for my next message: ' + nonce + '. Only reply with HMESH_FIRST.',
    'Reply only with the exact code I asked you to remember in my previous message.',
  ];
  let last,
    tool,
    issued = 0,
    gets = 0;
  const completed = [];
  function finish() {
    return {
      type: 'message',
      id: 'msg_' + randomUUID(),
      role: 'assistant',
      status: 'completed',
      content: [{ type: 'output_text', text: 'DONE', annotations: [] }],
    };
  }
  function call(action, params = {}) {
    const args = { node_id: target, action, ...params };
    const call_id = 'call_' + randomUUID();
    last = { call_id, args };
    return {
      type: 'function_call',
      id: 'fc_' + randomUUID(),
      call_id,
      ...tool,
      arguments: JSON.stringify(args),
    };
  }
  return {
    completed,
    async respond(body) {
      assert(++issued < 64, 'MCP round limit');
      if (!tool) {
        const match = body.tools?.find((t) => t.name?.endsWith('mesh_live_session'));
        const group = body.tools?.find((t) => t.tools?.some((inner) => inner.name === 'mesh_live_session'));
        if (match) tool = { name: match.name };
        else if (group) tool = { name: 'mesh_live_session', namespace: group.name };
        else throw Error('Codex did not advertise mesh_live_session');
        return call('find');
      }
      const result = resultOf(body.input, last.call_id);
      if (!result) throw Error('Missing MCP output for ' + last.args.action);
      if (last.args.action === 'find') {
        const selected = result.sessions?.find((s) => s.session_ref === session_ref);
        assert(selected?.selection, 'No shared Pi session');
        return call('send', {
          session_ref,
          selection: selected.selection,
          request_id: randomUUID(),
          message: messages[completed.length],
        });
      }
      const { request_id } = last.args;
      assert.equal(result.request_id, request_id);
      assert.equal(result.session_ref, session_ref);
      if (last.args.action === 'get' && result.status === 'completed') {
        const expected = completed.length ? nonce : 'HMESH_FIRST';
        const round = completed.length + 1;
        const answer = replies[round - 1];
        assert(answer, 'Pi RPC did not report an answer for turn ' + round);
        assert(result.preview?.trim() === answer, 'Receipt differs from Pi RPC on turn ' + round);
        assert(answer === expected, 'Pi answer mismatch on turn ' + round +
          ' (contains expected text: ' + answer.includes(expected) + ')');
        completed.push({ request_id, session_ref, turn_ref: result.turn_ref, status: result.status, gets });
        gets = 0;
        return completed.length === 2 ? finish() : call('find');
      }
      assert(['running', 'queued', 'claimed'].includes(result.status), 'Unexpected target state');
      await wait(850);
      gets++;
      return call('get', { request_id });
    },
  };
}

async function run() {
  const a = await node('Codex', 'codex'),
    b = await node('Pi', 'pi');
  connect(a, b);
  a.call('native', 'scope', a.profile, 'cross-computer', '--discoverable');
  const pi = realHost(b);
  const replies = [];
  createInterface({ input: pi.stdout }).on('line', (line) => {
    let frame;
    try { frame = JSON.parse(line); } catch { return; }
    if (frame.type === 'turn_end' && frame.message?.role === 'assistant') {
      replies.push(frame.message.content.filter((part) => part.type === 'text')
        .map((part) => part.text).join('\n').trim());
    }
  });
  const { session_ref, version } = await until(
    () => b.live('list').sessions.find((s) => s.online),
    25,
    'Pi did not register'
  );
  await verify(b,session_ref);
  const baseline = b.turns;
  assert.equal(replies.length, 1, 'Pi verification must account for one completed turn');
  replies.length = 0;
  grant(a, b, session_ref);
  const fixture = plan(b.id, session_ref, replies);
  let failure, thread;
  const actions = [];
  const server = createServer(async (req, res) => {
    if (req.method !== 'POST' || req.url !== '/v1/responses') {
      res.writeHead(404);
      res.end();
      return;
    }
    try {
      const chunks = [];
      for await (const chunk of req) chunks.push(chunk);
      const body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
      sse(res, await fixture.respond(body));
    } catch (error) {
      failure = error;
      res.writeHead(400);
      res.end('Unable to continue');
    }
  });
  await new Promise((ok, fail) => server.once('error', fail).listen(0, '127.0.0.1', ok));
  const codex = join(a.home, '.codex');
  mkdirSync(codex, { mode: 0o700 });
  const base = 'http://127.0.0.1:' + server.address().port + '/v1';
  const args = ['--data-dir', a.dir, 'mcp', '--profile', a.profile];
  const config = [
    'model = "gpt-5.4"',
    'model_provider = "fixture"',
    '[model_providers.fixture]',
    'name = "fixture"',
    'wire_api = "responses"',
    'base_url = ' + JSON.stringify(base),
    '[mcp_servers.harnessmesh]',
    'command = ' + JSON.stringify(binary),
    'args = ' + JSON.stringify(args),
    'enabled_tools = ["mesh_live_session"]',
    'required = true',
    '[mcp_servers.harnessmesh.tools.mesh_live_session]',
    'approval_mode = "approve"',
    '[projects.' + JSON.stringify(a.cwd) + ']',
    'trust_level = "trusted"',
  ];
  writeFileSync(join(codex, 'config.toml'), config.join('\n') + '\n', { mode: 0o600 });
  const child = spawn('codex', ['exec', '--json', '--sandbox', 'read-only', '--skip-git-repo-check', '-'], {
    cwd: a.cwd,
    env: { PATH: process.env.PATH, HOME: a.home, CODEX_HOME: codex },
    timeout: 100000,
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  child.stdin.end('Use HarnessMesh to send two messages to our shared Pi session and get their receipts.');
  child.stderr.on('data', () => {});
  createInterface({ input: child.stdout }).on('line', (line) => {
    try {
      const frame = JSON.parse(line);
      if (frame.type === 'thread.started') thread = frame.thread_id;
      if (
        frame.type === 'item.completed' &&
        frame.item?.type === 'mcp_tool_call' &&
        frame.item?.tool === 'mesh_live_session' &&
        frame.item?.status === 'completed'
      )
        actions.push(frame.item.arguments?.action);
    } catch {}
  });
  try {
    const code = await new Promise((ok, fail) => child.once('error', fail).once('exit', ok));
    if (failure) throw failure;
    assert.equal(code, 0, 'Isolated Codex exec failed');
    assert(thread);
    const proof = {
      scope: 'real Codex CLI / scripted local Codex model / MCP / real Pi + Flash',
      codex_thread: thread,
      pi_version: version,
      actions,
      pi_turns: b.turns-baseline,
      receipts: fixture.completed,
    };
    console.log(JSON.stringify(proof));
    assert.equal(fixture.completed.length, 2);
    assert.equal(actions.filter((a) => a === 'send').length, 2);
    assert.equal(actions.filter((a) => a === 'find').length, 2);
    assert(actions.filter((a) => a === 'get').length >= 2);
    assert.equal(b.turns-baseline, 2);
    assert.notEqual(fixture.completed[0].turn_ref, fixture.completed[1].turn_ref);
    assert.notEqual(fixture.completed[0].request_id, fixture.completed[1].request_id);
  } finally {
    server.close();
    server.closeAllConnections();
    if (child.exitCode === null && !child.signalCode) child.kill();
  }
}

try {
  if (!process.argv.includes('--allow-model'))
    throw Error('This test calls the configured Pi model. Pass --allow-model.');
  await run();
} finally {
  await cleanup();
}
