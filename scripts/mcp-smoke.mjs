// Black-box MCP smoke: two disposable TLS Nodes, the shipped `hmesh mcp`
// server and the explicit Rust fixture harness. No model or account access.
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { appendFileSync, existsSync, mkdtempSync, mkdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { once } from 'node:events';
import { createServer } from 'node:net';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { Mesh, assert, until } from './acceptance/common.mjs';

const root = mkdtempSync(join(tmpdir(), 'hmesh-mcp-'));
const suffix = process.platform === 'win32' ? '.exe' : '';
const binary = resolve('target/debug/hmesh' + suffix);
const fixture = resolve('target/debug/hmesh-fixture' + suffix);
const testEvidencePath = 'out/hmesh-test-evidence.json';
const sqlite = await import('node:sqlite').catch(error => {
  if (error.code === 'ERR_UNKNOWN_BUILTIN_MODULE') return null;
  throw error;
});
const owned = [];
let orphanedFixturePid;
const checks = [];
let stage = 'setup';
const pass = name => checks.push({ name, status: 'pass' });
function blockSeal(db, taskId) {
  db.exec('PRAGMA busy_timeout=5000');
  db.exec(`CREATE TRIGGER fixture_fail_seal BEFORE INSERT ON artifact_snapshots
    WHEN new.task_id='${taskId}' BEGIN SELECT RAISE(ABORT,'fixture snapshot write failure'); END;`);
  db.exec(`CREATE TRIGGER fixture_fail_seal_status BEFORE UPDATE ON test_delivery
    WHEN new.seal_failed_at IS NOT NULL AND EXISTS(SELECT 1 FROM task_attempts WHERE attempt_id=new.attempt_id AND task_id='${taskId}')
    BEGIN SELECT RAISE(ABORT,'fixture delivery status storage unavailable'); END;`);
}
const git = (dir, ...args) => execFileSync('git', ['-C', dir, '-c', 'user.name=HarnessMesh Fixture', '-c', 'user.email=fixture@example.invalid', '-c', 'commit.gpgsign=false', '-c', 'core.autocrlf=false', ...args], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();

async function freePort() {
  const reservation = createServer();
  reservation.listen(0, '127.0.0.1');
  await once(reservation, 'listening');
  const port = reservation.address().port;
  await new Promise(r => reservation.close(r));
  return port;
}
async function node(name) {
  const dir = join(root, name);
  mkdirSync(dir);
  const mesh = new Mesh(binary, dir);
  mesh.call(['init', '--name', name, '--port', String(await freePort())]);
  const child = await startDaemon(dir, mesh);
  return { dir, mesh, child, card: mesh.call(['node', 'show']) };
}
async function startDaemon(dir, mesh) {
  const child = spawn(binary, ['--data-dir', dir, 'daemon', 'start'], {
    env: { ...process.env, HMESH_FIXTURE_RECIPE_SECRET: 'fixture-secret-must-not-reach-checker' },
    stdio: 'ignore', windowsHide: true,
  });
  owned.push(child);
  await until(() => { try { return mesh.call(['daemon', 'status']); } catch { return null; } }, 30);
  return child;
}
const finished = (n, id) => until(() => {
  const t = n.mesh.call(['task', 'show', id]);
  return ['SUCCEEDED', 'FAILED', 'UNKNOWN', 'CANCELLED', 'REJECTED'].includes(t.status) && t;
}, 60);

async function interruptDownload(origin, args, checkpoint, destination, size) {
  const command = spawn(binary, ['--json', '--data-dir', origin.dir, ...args, '--output', destination], {
    stdio: 'ignore', windowsHide: true,
  });
  owned.push(command);
  const exited = once(command, 'exit');
  const deadline = Date.now() + 15000;
  while (command.exitCode === null && command.signalCode === null && Date.now() < deadline) {
    if (existsSync(checkpoint)) {
      const saved = JSON.parse(readFileSync(checkpoint, 'utf8'));
      if (saved.offset > 0 && saved.offset < size) {
        assert(command.kill('SIGKILL'), 'Could not interrupt the download process');
        await exited;
        assert(!existsSync(destination), 'An interrupted download published an incomplete file');
        const durable = JSON.parse(readFileSync(checkpoint, 'utf8')).offset;
        assert(durable >= saved.offset && durable < size, 'Download did not stop with a durable partial body');
        return durable;
      }
    }
    await delay(2);
  }
  throw new Error('Download did not expose an interruptible checkpoint');
}

function expectCliFailure(node, args, reason) {
  let failure;
  try { node.mesh.call(args); } catch (error) { failure = String(error); }
  assert(failure?.includes(reason), 'CLI did not report ' + reason);
}

/** Minimal MCP stdio client; asserts every stdout line is a JSON-RPC frame. */
function mcpClient(dir) {
  const child = spawn(binary, ['--data-dir', dir, 'mcp'], { stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true });
  owned.push(child);
  const waiting = new Map();
  let nextId = 1;
  createInterface({ input: child.stdout }).on('line', line => {
    const frame = JSON.parse(line);
    assert(frame.jsonrpc === '2.0', 'Non JSON-RPC output on MCP stdout');
    waiting.get(frame.id)?.(frame);
    waiting.delete(frame.id);
  });
  const send = value => child.stdin.write(JSON.stringify(value) + '\n');
  const request = (method, params) => new Promise((resolve, reject) => {
    const id = nextId++;
    const timer = setTimeout(() => reject(new Error(`MCP ${method} timed out`)), 90000);
    waiting.set(id, frame => { clearTimeout(timer); resolve(frame); });
    send({ jsonrpc: '2.0', id, method, params });
  });
  return {
    child,
    notify: method => send({ jsonrpc: '2.0', method }),
    request,
    async tool(name, args) {
      const frame = await request('tools/call', { name, arguments: args });
      assert(!frame.error, `MCP protocol error for ${name}: ${frame.error?.message}`);
      return frame.result;
    },
  };
}

try {
  const origin = await node('mcp-origin');
  const worker = await node('mcp-worker');
  const project = join(root, 'project');
  mkdirSync(project);
  mkdirSync(join(project, 'out'));
  const testBytes = Buffer.alloc(8 * 1024 * 1024);
  for (let i = 0; i < testBytes.length; i++) testBytes[i] = i % 251;
  writeFileSync(join(project, 'out', 'transfer.bin'), testBytes);
  const config = join(root, 'fixture.toml');
  writeFileSync(config, ['[agent]', 'name="mcp-fixture"', 'harness="acp"', 'project_id="mcp-demo"', '[project]', 'root=' + JSON.stringify(project), 'allowed_tools=["read","write","edit"]', 'artifact_paths=["out/health.json","out/transfer.bin","out/hmesh-test-evidence.json"]', '[adapter]', 'executable=' + JSON.stringify(fixture), 'provider="fixture"', 'model="fixture"', 'env_allowlist=[]', ''].join('\n'));
  const agent = worker.mesh.call(['agent', 'register', '--config', config]);
  // --allow-model reaches only this explicitly registered test double.
  const probe = worker.mesh.call(['agent', 'verify', agent.agent_id, '--allow-model', '--prompt', 'fixture:create']);
  assert((await finished(worker, probe.task_id)).status === 'SUCCEEDED', 'Fixture verification failed');
  const pairing = origin.mesh.call(['pair', 'request', '--peer', worker.card.endpoint, '--expect-fingerprint', worker.card.fingerprint]);
  worker.mesh.call(['pair', 'approve', pairing.request_id, '--expect-fingerprint', origin.card.fingerprint]);
  origin.mesh.call(['pair', 'approve', pairing.request_id, '--expect-fingerprint', worker.card.fingerprint]);

  stage = 'pairing-and-scoped-agent-access';
  const visible = () => origin.mesh.call(['agents', 'list', '--all']).find(n => n.name === 'mcp-worker');
  const paired = visible();
  assert(paired?.reachable && paired.agents.length === 0, 'Pairing exposed an unshared Agent');
  const permit = mode => worker.mesh.call(['peers', 'agent-access', origin.card.node_id, '--agent', agent.agent_id, '--project', 'mcp-demo', mode]);
  permit('discover');
  assert(visible().agents.some(a => a.agent_id === agent.agent_id), 'Granted worker Agent not visible');
  pass(stage);

  stage = 'mcp-handshake-and-tools';
  const mcp = mcpClient(origin.dir);
  const init = await mcp.request('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'mcp-smoke', version: '1' } });
  assert(init.result?.protocolVersion === '2025-06-18', 'Client protocol version not honored');
  mcp.notify('notifications/initialized');
  const tools = (await mcp.request('tools/list', {})).result.tools.map(t => t.name);
  assert(JSON.stringify(tools) === JSON.stringify(['mesh_list_agents', 'mesh_find_candidates', 'mesh_list_sessions', 'mesh_send', 'mesh_wait', 'mesh_get_session', 'mesh_cancel', 'mesh_close', 'mesh_report', 'mesh_list_test_recipes', 'mesh_preflight_task', 'mesh_submit_task', 'mesh_recover_task', 'mesh_list_requests', 'mesh_get_request', 'mesh_get_artifacts', 'mesh_verify_task']), 'Unexpected tool list');
  pass(stage);

  stage = 'mcp-lists-agents-by-reference';
  const discoverable = (await mcp.tool('mesh_list_agents', {})).structuredContent.agents.find(a => a.ref === 'mcp-worker/mcp-fixture');
  assert(discoverable?.ready === false && discoverable.availability === 'discover_only', 'MCP marked discovery permission as runnable');
  permit('use');
  const listed = await mcp.tool('mesh_list_agents', {});
  const target = listed.structuredContent.agents.find(a => a.ref === 'mcp-worker/mcp-fixture');
  assert(target?.ready === true && target.local === false, 'Remote agent reference missing or not ready');
  pass(stage);

  stage = 'mcp-task-preflight-and-receipt';
  const draft = {
    request_id: randomUUID(), node_id: target.node_id, agent_id: target.agent_id,
    project: 'mcp-demo', goal: 'fixture:create', requires_approval: true,
    expected_artifacts: ['out/health.json', 'out/transfer.bin'],
    acceptance: { artifact: 'out/health.json', expected: { status: 'ok', harness: 'fixture' } },
  };
  const blocked = (await mcp.tool('mesh_submit_task', { ...draft, expected_artifacts: ['out/health.json', 'out/undeclared.json'] })).structuredContent;
  assert(blocked.observation === 'preflight_blocked', 'An undeclared artifact passed task preflight');
  const preflight = (await mcp.tool('mesh_preflight_task', draft)).structuredContent;
  assert(preflight.ready === true && preflight.requires_approval === true, 'Expected a read-only ready report');
  assert(JSON.stringify(preflight.exportable_artifacts) === '[]', 'Preflight treated a declaration as export permission');
  const missing = await mcp.tool('mesh_get_request', { request_id: draft.request_id });
  assert(missing.isError, 'Preflight unexpectedly reserved the task');
  const submitted = (await mcp.tool('mesh_submit_task', draft)).structuredContent;
  assert(submitted.task_id === draft.request_id && submitted.status === 'PENDING_APPROVAL', 'Approval receipt missing');
  const repeated = (await mcp.tool('mesh_submit_task', draft)).structuredContent;
  assert(repeated.task_id === submitted.task_id && repeated.status === 'PENDING_APPROVAL', 'Retry did not reuse the task');
  const changed = await mcp.tool('mesh_submit_task', { ...draft, goal: 'fixture:reply' });
  assert(changed.isError && changed.structuredContent.error.code === 'TASK_CONFLICT', 'Reusing an ID with different input was allowed');
  assert(worker.mesh.call(['inbox']).items.some(row=>row.id==='task:'+submitted.task_id),'No local task approval');
  assert(!origin.mesh.call(['inbox']).items.some(row=>row.id==='task:'+submitted.task_id),'Task approval leaked to sender');
  worker.mesh.call(['inbox', 'approve', 'task:'+submitted.task_id]);
  const executed = await finished(worker, submitted.task_id);
  const check=worker.mesh.call(['inbox','show','artifact:'+submitted.task_id]);
  assert(check.item.acceptance==='pending','Artifact check should be pending');
  worker.mesh.call(['inbox','verify',check.item.id,'--artifact',draft.acceptance.artifact,'--expect-json',JSON.stringify(draft.acceptance.expected)]);
  assert(!worker.mesh.call(['inbox']).items.some(row=>row.id===check.item.id),'Verified task remained pending');
  const receipt = (await mcp.tool('mesh_get_request', { request_id: draft.request_id })).structuredContent;
  const taskReceipt = origin.mesh.call(['request', 'show', draft.request_id, '--kind', 'task']);
  assert(taskReceipt.attempt_id === receipt.attempt_id && taskReceipt.task_id === receipt.task_id, 'CLI task receipt mismatch');
  assert(receipt.observation === 'confirmed' && receipt.status === 'SUCCEEDED' && receipt.attempt_id === executed.last_attempt_id, 'Original attempt receipt missing');
  pass(stage);

  {
    stage = 'invalidated-approval-requires-linked-resubmission';
    const blocker = { ...draft, request_id: randomUUID(), goal: 'fixture:wait', expected_artifacts: undefined, acceptance: undefined };
    const stale = { ...draft, request_id: randomUUID() };
    await mcp.tool('mesh_submit_task', blocker);
    worker.mesh.call(['task', 'approve', blocker.request_id]);
    await until(() => worker.mesh.call(['workspace', 'leases']).some(lease => lease.task_id === blocker.request_id && lease.runtime_pid));
    const staleTask = (await mcp.tool('mesh_submit_task', stale)).structuredContent;
    assert(staleTask.status === 'PENDING_APPROVAL', 'Expected review before queueing the task');
    const queued = worker.mesh.call(['task', 'approve', stale.request_id]);
    assert(queued.status === 'QUEUED' && !queued.last_attempt_id, 'Approval unexpectedly bypassed the occupied workspace');
    const artifacts = ['out/health.json', 'out/transfer.bin', testEvidencePath];
    const declare = paths => worker.mesh.call(['agent', 'artifacts', agent.agent_id, ...paths.flatMap(path => ['--path', path])]);
    declare(artifacts.slice(1));
    worker.mesh.call(['task', 'cancel', blocker.request_id]);
    assert((await finished(worker, blocker.request_id)).status === 'CANCELLED', 'The blocking fixture did not stop');
    const stopped = await finished(worker, stale.request_id);
    const original = (await mcp.tool('mesh_get_request', { request_id: stale.request_id, kind: 'task' })).structuredContent;
    const events = worker.mesh.call(['task', 'events', stale.request_id]);
    assert(stopped.status === 'FAILED' && original.approval_stop?.reason === 'execution_configuration_changed' &&
      original.approval_stop.attempt_id === stopped.last_attempt_id && !events.some(event => event.event_type === 'run'), 'Expected durable pre-launch evidence without an Agent run');
    const redelivery = (await mcp.tool('mesh_submit_task', stale)).structuredContent;
    assert(redelivery.status === 'FAILED' && redelivery.attempt_id === stopped.last_attempt_id, 'Old request retry did not return the original attempt');
    declare([...artifacts, 'out/additional.json']);
    const updated = { ...stale, request_id: randomUUID(), requires_approval: false, replaces_request_id: stale.request_id };
    const falseLink = await mcp.tool('mesh_preflight_task', { ...updated, replaces_request_id: submitted.task_id });
    assert(falseLink.structuredContent.ready === false && falseLink.structuredContent.checks.some(check => check.code === 'ORIGINAL_APPROVAL_STOP_UNCONFIRMED' && !check.passed), 'A completed task qualified as an approval replacement');
    const weaker = await mcp.tool('mesh_preflight_task', { ...updated, expected_artifacts: ['out/health.json'] });
    assert(weaker.structuredContent.ready === false && weaker.structuredContent.checks.some(check => check.code === 'REPLACEMENT_CONSTRAINTS_CHANGED' && !check.passed), 'Replacement stripped a required artifact');
    const newPreflight = (await mcp.tool('mesh_preflight_task', updated)).structuredContent;
    assert(newPreflight.ready && newPreflight.requires_approval, 'Linked task did not pass a new approval-bound preflight');
    const linked = (await mcp.tool('mesh_submit_task', updated)).structuredContent;
    assert(linked.status === 'PENDING_APPROVAL' && linked.attempt_id === null && linked.replaces_request_id === stale.request_id, 'Linked task did not wait for a new owner approval');
    worker.mesh.call(['task', 'approve', linked.task_id]);
    const done = await finished(worker, linked.task_id);
    assert(done.status === 'SUCCEEDED' && done.last_attempt_id !== stopped.last_attempt_id, 'Linked task did not execute as a new attempt');
    declare(artifacts);
    pass(stage);
  }

  stage = 'mcp-artifact-grant-and-manifest';
  const noGrant = await mcp.tool('mesh_get_artifacts', { request_id: draft.request_id });
  assert(noGrant.isError && noGrant.structuredContent.error.code === 'PERMISSION_DENIED', 'Pairing alone granted snapshot delivery');
  const policy = join(root, 'exports.toml');
  writeFileSync(policy, `[[artifact_exports]]\npeer="${origin.card.node_id}"\nagent="${agent.agent_id}"\nproject="mcp-demo"\npaths=["out/transfer.bin"]\n`);
  worker.mesh.call(['policy', '--file', policy]);
  const exportPreflight = (await mcp.tool('mesh_preflight_task', draft)).structuredContent;
  assert(JSON.stringify(exportPreflight.exportable_artifacts) === '["out/transfer.bin"]', 'Preflight export authorization differed from delivery');
  // A resulting download must use the completion snapshot, not the live file.
  writeFileSync(join(project, 'out', 'transfer.bin'), 'changed after completion');
  const manifest = (await mcp.tool('mesh_get_artifacts', { request_id: draft.request_id })).structuredContent;
  assert(manifest.attempt_id === receipt.attempt_id && manifest.artifacts?.length === 1, 'Manifest leaked an undeclared export or mismatched the attempt');
  const [artifact] = manifest.artifacts;
  assert(artifact.path === 'out/transfer.bin' && artifact.size_bytes === testBytes.length, 'Manifest did not describe the sealed output');
  const download = { request_id: draft.request_id, artifact_id: artifact.artifact_id };
  const firstPage = (await mcp.tool('mesh_get_artifacts', download)).structuredContent;
  assert(firstPage.offset === 0 && firstPage.next_offset === 65536, 'Unexpected first snapshot chunk');
  pass(stage);

  stage = 'mcp-send-opens-a-session-and-returns-reply';
  const reply = await mcp.tool('mesh_send', { agent: 'mcp-worker/mcp-fixture', message: 'fixture:reply', wait_seconds: 60 });
  const body = reply.structuredContent;
  assert(!reply.isError && body.done === true && body.status === 'idle', 'Remote session turn did not finish automatically');
  assert(body.final_text === 'Final answer: the build is green.', 'Final reply missing or wrong');
  pass(stage);

  stage = 'mcp-send-continues-the-session';
  const follow = (await mcp.tool('mesh_send', { session_id: body.session_id, message: 'fixture:echo again', wait_seconds: 60 })).structuredContent;
  assert(follow.final_text === 'Echo #2: again' && follow.turns === 2, 'Follow-up did not continue the conversation');
  const progress = (await mcp.tool('mesh_get_session', { session_id: body.session_id })).structuredContent;
  assert(progress.events.some(e => e.kind === 'turn_end'), 'Session events missing');
  const closed = (await mcp.tool('mesh_close', { session_id: body.session_id })).structuredContent;
  assert(closed.status === 'closed', 'Session did not close');
  pass(stage);

  stage = 'peer-access-confirm-parks-sessions';
  const switched = worker.mesh.call(['peers', 'access', 'mcp-origin', 'confirm']);
  assert(switched.access === 'confirm', 'Access switch not applied');
  const parked = (await mcp.tool('mesh_send', { agent: 'mcp-worker/mcp-fixture', message: 'fixture:reply' })).structuredContent;
  assert(parked.status === 'pending_approval', 'Confirm mode did not park the session');
  const still = (await mcp.tool('mesh_wait', { session_id: parked.session_id, wait_seconds: 1 })).structuredContent;
  assert(still.done === false && still.status === 'pending_approval', 'Parked session advanced without approval');
  assert(worker.mesh.call(['inbox','show',parked.session_id]).item.kind==='session','Expected local session approval');
  worker.mesh.call(['inbox', 'approve', 'session:'+parked.session_id]);
  const approved = (await mcp.tool('mesh_wait', { session_id: parked.session_id, wait_seconds: 60 })).structuredContent;
  assert(approved.status === 'idle' && approved.final_text === 'Final answer: the build is green.', 'Approved session did not return its reply');
  worker.mesh.call(['peers', 'access', 'mcp-origin', 'auto']);
  pass(stage);

  stage = 'unknown-agent-is-a-tool-error';
  const unknown = await mcp.tool('mesh_send', { agent: 'mcp-worker/missing', message: 'fixture:reply' });
  assert(unknown.isError && /known agents/.test(unknown.structuredContent.error.message), 'Unknown agent not explained');
  pass(stage);

  stage = 'mcp-request-offline-preserves-last-confirmed-receipt';
  worker.mesh.call(['peers', 'access', 'mcp-origin', 'confirm']);
  const beforeDisconnect = (await mcp.tool('mesh_send', { agent: target.ref, message: 'fixture:reply' })).structuredContent;
  assert(beforeDisconnect.status === 'pending_approval', 'Expected a session waiting for approval before disconnecting');
  const lastConfirmed = (await mcp.tool('mesh_get_request', { request_id: draft.request_id })).structuredContent;
  assert(lastConfirmed.observation === 'confirmed' && lastConfirmed.attempt_id === receipt.attempt_id, 'Pre-disconnect lookup did not confirm the original attempt');
  const workerExit = once(worker.child, 'exit');
  worker.mesh.call(['daemon', 'stop']);
  await workerExit;
  const offline = (await mcp.tool('mesh_get_request', { request_id: draft.request_id })).structuredContent;
  assert(offline.observation === 'executor_unreachable' && offline.last_observed_at === lastConfirmed.last_observed_at && offline.attempt_id === lastConfirmed.attempt_id, 'Last confirmed result not retained when the worker went offline');
  pass(stage);

  stage = 'mcp-recovers-session-and-receipt-on-reconnect';
  const offlineSession = await mcp.tool('mesh_wait', { session_id: beforeDisconnect.session_id, wait_seconds: 0 });
  assert(offlineSession.isError && offlineSession.structuredContent.error.code === 'PEER_UNREACHABLE', 'Offline session must report the interrupted connection');
  worker.child = await startDaemon(worker.dir, worker.mesh);
  const afterReconnect = (await mcp.tool('mesh_wait', { session_id: beforeDisconnect.session_id, wait_seconds: 0 })).structuredContent;
  assert(afterReconnect.status === 'pending_approval', 'The original session did not survive the disconnect');
  worker.mesh.call(['session', 'approve', beforeDisconnect.session_id]);
  const recovered = (await mcp.tool('mesh_wait', { session_id: beforeDisconnect.session_id, wait_seconds: 60 })).structuredContent;
  assert(recovered.final_text === 'Final answer: the build is green.' && recovered.turns === 1, 'The original session did not return the expected result exactly once');
  const refreshed = (await mcp.tool('mesh_get_request', { request_id: draft.request_id, include_result: true })).structuredContent;
  assert(refreshed.observation === 'confirmed' && refreshed.attempt_id === receipt.attempt_id, 'The original task attempt did not survive reconnect');
  assert(refreshed.result?.final_text === 'Created out/health.json.' && refreshed.result?.source_text_is_untrusted, 'The original task reply was not recovered');
  pass(stage);

  stage = 'mcp-download-resumes-and-revocation-stops-delivery';
  const bytes = [Buffer.from(firstPage.data_base64, 'base64')];
  for (let offset = firstPage.next_offset; offset !== null;) {
    const page = (await mcp.tool('mesh_get_artifacts', { ...download, offset })).structuredContent;
    assert(page.attempt_id === manifest.attempt_id && page.artifact_id === artifact.artifact_id && page.offset === offset, 'Chunk did not match the sealed snapshot');
    assert(page.next_offset === null || page.next_offset > offset, 'Chunk did not advance');
    bytes.push(Buffer.from(page.data_base64, 'base64'));
    offset = page.next_offset;
  }
  const recoveredBytes = Buffer.concat(bytes);
  assert(recoveredBytes.equals(testBytes) && createHash('sha256').update(recoveredBytes).digest('hex') === artifact.sha256, 'Snapshot data or digest changed across reconnection');
  writeFileSync(join(project, 'out', 'health.json'), '{"status":"changed after completion"}');
  const hiddenVerdict = await mcp.tool('mesh_verify_task', { request_id: draft.request_id });
  assert(hiddenVerdict.isError && hiddenVerdict.structuredContent.error.code === 'PERMISSION_DENIED', 'The frozen predicate was disclosed without an export');
  writeFileSync(policy, readFileSync(policy, 'utf8') +
    `\n[[acceptance_exports]]\npeer="${origin.card.node_id}"\ntask="${receipt.task_id}"\n`);
  worker.mesh.call(['policy', '--file', policy]);
  const evidence = (await mcp.tool('mesh_verify_task', { request_id: draft.request_id })).structuredContent;
  assert(evidence.passed && evidence.disclosure === 'summary' && evidence.source === 'frozen-contract' && !evidence.artifact && evidence.attempt_id === manifest.attempt_id, 'Frozen contract leaked details or failed to verify the original snapshot');
  pass('mcp-download-resumes-after-reconnect');

  stage = 'native-download-resumes-after-exit-and-disconnect';
  const listing = origin.mesh.call(['task', 'artifacts', draft.request_id]);
  assert(listing.attempt_id === manifest.attempt_id && listing.artifacts[0].artifact_id === artifact.artifact_id,
    'Native artifact listing differs from the MCP manifest');
  const downloadArgs = ['task', 'download', draft.request_id, '--artifact-id', artifact.artifact_id];
  const cacheKey = join(origin.dir, 'artifact-downloads', draft.request_id + '-' + artifact.artifact_id);
  const checkpoint = cacheKey + '.json', partial = cacheKey + '.part';
  const destination = join(root, 'verified artifact.bin');
  const offset = await interruptDownload(origin, downloadArgs, checkpoint, destination, testBytes.length);
  // Simulate bytes written just before the process stopped and never acknowledged in its checkpoint.
  appendFileSync(partial, 'uncommitted tail');
  const offlineExit = once(worker.child, 'exit');
  worker.mesh.call(['daemon', 'stop']);
  await offlineExit;
  expectCliFailure(origin, [...downloadArgs, '--output', destination], 'PEER_UNREACHABLE');
  assert(!existsSync(destination) && JSON.parse(readFileSync(checkpoint, 'utf8')).offset === offset,
    'A transport failure published the file or discarded progress');
  worker.child = await startDaemon(worker.dir, worker.mesh);
  writeFileSync(destination, 'already present');
  expectCliFailure(origin, [...downloadArgs, '--output', destination], 'INTERNAL');
  assert(readFileSync(destination, 'utf8') === 'already present' && existsSync(checkpoint), 'An existing file or private download progress was replaced');
  const delivered = join(root, 'delivered.bin');
  const saved = origin.mesh.call([...downloadArgs, '--output', delivered]);
  assert(saved.verified && saved.resumed_from === offset && saved.attempt_id === receipt.attempt_id && saved.sha256 === artifact.sha256,
    'Native download did not resume from its original checkpoint');
  assert(readFileSync(delivered).equals(testBytes) && !existsSync(checkpoint) && !existsSync(partial), 'Verified delivery was incorrect or retained staging data');
  pass(stage);

  stage = 'native-download-digest-mismatch-cleans-staging';
  await interruptDownload(origin, downloadArgs, checkpoint, destination + '.bad', testBytes.length);
  const invalidBytes = readFileSync(partial);
  invalidBytes[0] ^= 1;
  writeFileSync(partial, invalidBytes);
  expectCliFailure(origin, [...downloadArgs, '--output', destination + '.bad'], 'TASK_CONFLICT');
  assert(!existsSync(destination + '.bad') && !existsSync(checkpoint) && !existsSync(partial), 'Digest failure left a published file or private body');
  pass(stage);

  stage = 'native-and-mcp-download-revocation-cleans-staging';
  await interruptDownload(origin, downloadArgs, checkpoint, destination + '.revoked', testBytes.length);
  writeFileSync(policy, '[default]\naction="deny"\n');
  worker.mesh.call(['policy', '--file', policy]);
  const afterRevoke = await mcp.tool('mesh_get_artifacts', { ...download, offset: firstPage.next_offset });
  assert(afterRevoke.isError && afterRevoke.structuredContent.error.code === 'PERMISSION_DENIED', 'A previous grant still allowed further snapshot reads');
  expectCliFailure(origin, [...downloadArgs, '--output', destination + '.revoked'], 'PERMISSION_DENIED');
  assert(!existsSync(destination + '.revoked') && !existsSync(checkpoint) && !existsSync(partial), 'Revoked download kept private bytes or published a file');
  pass(stage);

  stage = 'mcp-freezes-and-preflights-selected-git-input';
  git(project, 'init', '-b', 'main');
  writeFileSync(join(project, '.gitignore'), 'out/\n');
  writeFileSync(join(project, 'spec-input.txt'), 'old B\n');
  git(project, 'add', '.gitignore', 'spec-input.txt');
  git(project, 'commit', '-m', 'base B');
  const oldCommit = git(project, 'rev-parse', 'HEAD');
  const source = join(root, 'patch-source');
  git(root, 'clone', project, source);
  writeFileSync(join(source, 'spec-input.txt'), 'base A\n');
  git(source, 'commit', '-am', 'base A');
  const pinned = git(source, 'rev-parse', 'HEAD');
  writeFileSync(join(source, 'spec-input.txt'), 'staged\n');
  git(source, 'add', 'spec-input.txt');
  writeFileSync(join(source, 'spec-input.txt'), `staged\nfinal ${'é'.repeat(40_000)}\n`);
  writeFileSync(join(source, 'private.txt'), 'never share this untracked file\n');
  const initialSourceStatus = git(source, 'status', '--porcelain');
  const initialSourceIndex = git(source, 'show', ':spec-input.txt');
  const sourceConfig = join(root, 'source.toml');
  writeFileSync(sourceConfig, ['[agent]', 'name="source-fixture"', 'harness="acp"', 'project_id="draft-project"', '[project]', 'root=' + JSON.stringify(source), 'allowed_tools=["read"]', '[adapter]', 'executable=' + JSON.stringify(fixture), 'provider="fixture"', 'model="fixture"', ''].join('\n'));
  const sourceAgent = origin.mesh.call(['agent', 'register', '--config', sourceConfig]);
  const patchId = randomUUID();
  const previewArgs = ['workspace', 'input', patchId, '--agent', sourceAgent.agent_id, '--peer', target.node_id, '--target-agent', target.agent_id, '--project', 'mcp-demo', '--path', 'spec-input.txt'];
  const preview = origin.mesh.call(previewArgs);
  assert(preview.state === 'preview' && preview.input_patch.size_bytes > 65536 && !preview.diff.includes('private.txt'), 'Preview did not isolate the selected multi-chunk Git input');
  const patchDraft = {
    request_id: patchId, node_id: target.node_id, agent_id: target.agent_id, project: 'mcp-demo',
    goal: 'fixture:test-version-input', git_version: { mode: 'pinned', commit: pinned }, input_patch: preview.input_patch,
    expected_artifacts: ['out/health.json'],
    acceptance: { artifact: 'out/health.json', expected: { status: 'ok', tests: { total: 1, failed: 0 } } },
  };
  const absent = (await mcp.tool('mesh_preflight_task', patchDraft)).structuredContent;
  assert(!absent.ready && absent.checks.some(c => c.code === 'GIT_INPUT_NOT_AUTHORIZED' && !c.passed), 'Pairing granted permission to send source code');
  const scopedPolicy = `[[patch_imports]]\npeer="${origin.card.node_id}"\nagent="${agent.agent_id}"\nproject="mcp-demo"\n\n[[artifact_exports]]\npeer="${origin.card.node_id}"\nagent="${agent.agent_id}"\nproject="mcp-demo"\npaths=["out/health.json"]\n`;
  writeFileSync(policy, scopedPolicy);
  worker.mesh.call(['policy', '--file', policy]);
  const noBase = (await mcp.tool('mesh_preflight_task', patchDraft)).structuredContent;
  assert(!noBase.ready && noBase.git_version.current.commit === oldCommit && noBase.git_version.pinned_available === false, 'Missing pinned commit was silently substituted');
  const notAdmitted = await mcp.tool('mesh_get_request', { request_id: patchId });
  assert(notAdmitted.isError, 'Preflight created a task');
  git(project, 'fetch', source, 'main');
  pass(stage);

  stage = 'git-input-requires-the-matching-local-owner-review';
  const unconfirmed = (await mcp.tool('mesh_submit_task', patchDraft)).structuredContent;
  assert(unconfirmed.observation === 'preflight_blocked' && unconfirmed.preflight.checks.some(c =>
    c.code === 'GIT_INPUT_SOURCE_REVIEW_REQUIRED' && !c.passed), 'Unconfirmed source review did not block submission');
  assert((await mcp.tool('mesh_get_request', {request_id:patchId})).isError, 'Rejected input left a request reservation');
  if (sqlite) {
    const db = new sqlite.DatabaseSync(join(worker.dir, 'state.sqlite3'), {readOnly:true});
    const staged = db.prepare('SELECT COUNT(*) AS n FROM input_patches WHERE task_id=?').get(patchId).n;
    db.close();
    assert(staged === 0, 'Executor received bytes before source confirmation');
  }
  const digest = ['--confirm-sha256', preview.input_patch.sha256];
  const confirm = ['--confirm-review', preview.review_id, ...digest];
  const runConfirmation = args => spawnSync(binary, ['--json', '--data-dir', origin.dir, ...previewArgs, ...args], {encoding:'utf8', windowsHide:true});
  const digestOnly = runConfirmation(digest);
  assert(digestOnly.status === 2 && digestOnly.stderr.includes('--confirm-review'), 'Digest alone did not require a review ID');
  const otherPreviewArgs = [...previewArgs];
  otherPreviewArgs[2] = randomUUID();
  origin.mesh.call(otherPreviewArgs);
  expectCliFailure(origin, [...otherPreviewArgs, ...confirm], 'TASK_CONFLICT');
  const selected = join(source, 'spec-input.txt');
  const originalBytes = readFileSync(selected);
  writeFileSync(selected, 'changed since preview\n');
  const changedInput = runConfirmation(confirm);
  assert(changedInput.status === 5 && JSON.parse(changedInput.stderr).error.message.includes('differ from the reviewed'),
    'Changing the selected content did not invalidate confirmation');
  writeFileSync(selected, originalBytes);
  const frozen = origin.mesh.call([...previewArgs, ...confirm]);
  assert(frozen.state === 'frozen' && frozen.review_id === preview.review_id && frozen.confirmed_at,
    'Git input was not frozen for the exact request and target');
  pass(stage);

  stage = 'mcp-transfers-and-applies-only-approved-git-input';
  const patchReady = (await mcp.tool('mesh_preflight_task', patchDraft)).structuredContent;
  assert(patchReady.ready && patchReady.requires_approval, 'The now available pinned patch did not pass preflight');
  const patchReceipt = (await mcp.tool('mesh_submit_task', patchDraft)).structuredContent;
  assert(patchReceipt.status === 'PENDING_APPROVAL' && patchReceipt.attempt_id === null, 'Git input ran before local approval');
  const samePatch = (await mcp.tool('mesh_submit_task', patchDraft)).structuredContent;
  assert(samePatch.task_id === patchReceipt.task_id && samePatch.attempt_id === null, 'Patch retry created a new attempt');
  worker.mesh.call(['task', 'approve', patchReceipt.task_id]);
  const patchFinished = await finished(worker, patchId);
  assert(patchFinished.status === 'SUCCEEDED', `Pinned patch run failed: ${patchFinished.error?.message ?? patchFinished.status}`);
  const patchEvidence = (await mcp.tool('mesh_verify_task', { request_id: patchId })).structuredContent;
  assert(patchEvidence.passed && patchEvidence.attempt_id === patchFinished.last_attempt_id, 'Fixture did not report an actual passing test on the patched worktree');
  const patchManifest = (await mcp.tool('mesh_get_artifacts', { request_id: patchId })).structuredContent;
  assert(patchManifest.actual_git?.commit === pinned && patchManifest.input_patch_sha256 === frozen.input_patch.sha256, 'Artifact provenance differs from the approved Git version and input');
  const version = (await mcp.tool('mesh_get_request', {request_id:patchId,kind:'task'})).structuredContent.execution_version;
  assert(version?.workspace_mode==='git-worktree'&&version.requested.commit===pinned&&version.actual_commit===pinned&&
    version.requested_input_sha256===frozen.input_patch.sha256&&version.applied_input_sha256===frozen.input_patch.sha256,
    'The original receipt lost its requested or executed Git evidence');
  assert(git(project, 'rev-parse', 'HEAD') === oldCommit && git(project, 'status', '--porcelain') === '', 'Execution changed the receiver repository');
  assert(git(source, 'rev-parse', 'HEAD') === pinned && git(source, 'status', '--porcelain') === initialSourceStatus && git(source, 'show', ':spec-input.txt') === initialSourceIndex, 'The source index or worktree changed');
  pass(stage);

  stage = 'test-recipes-are-discoverable-only-with-a-revision-grant';
  const checker = join(root, 'reviewed-check.mjs');
  const checkerBytes = [
    "import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';",
    "import { spawn } from 'node:child_process';",
    "if (process.env.HMESH_FIXTURE_RECIPE_SECRET) process.exit(5);",
    "const mode = process.argv[2];",
    "if (mode === 'timeout') await new Promise(() => setInterval(() => {}, 1000));",
    "mkdirSync('out', { recursive:true });",
    "writeFileSync('out/hmesh-test-evidence.json', '{\"verdict\":\"passed\",\"tests\":{\"total\":1,\"failed\":0}}');",
    "const pass = readFileSync('spec-input.txt', 'utf8').startsWith('staged\\nfinal ');",
    "const tests = mode === 'zero' ? {total:0,failed:0} : {total:1,failed:pass?0:1};",
    "console.log(JSON.stringify({tests,failures:tests.failed?['selected-input-check']:[]}));",
    "if (mode === 'hold-stdout') spawn(process.execPath, ['-e', 'setTimeout(()=>{}, 8000)'], {stdio:['ignore','inherit','ignore']}).unref();",
    "process.exitCode = tests.failed;",
  ].join('\n');
  writeFileSync(checker, checkerBytes);
  const runner = process.execPath;
  const recipeFile = join(root, 'reviewed-check.json');
  const recipe = (recipe_id, revision) => ({recipe_id, revision});
  function register(reference, mode) {
    const card = { reference, agent_id: target.agent_id, project_id: 'mcp-demo', checker_sha256: createHash('sha256').update(checkerBytes).digest('hex') };
    writeFileSync(recipeFile, JSON.stringify({ card, runner, checker, checker_args: [mode] }));
    return worker.mesh.call(['test-recipe', 'register', '--file', recipeFile]);
  }
  const fixed = recipe('selected-input', 1);
  const zero = recipe('zero-tests', 1);
  const timeout = recipe('timeout-test', 1);
  const heldReport = recipe('held-test-report', 1);
  register(fixed, 'check');
  register(zero, 'zero');
  register(timeout, 'timeout');
  register(heldReport, sqlite ? 'check' : 'hold-stdout');
  const recipeArgs = { node_id: target.node_id, agent_id: target.agent_id, project: 'mcp-demo',
    goal: 'fixture:reply', git_version: { mode: 'pinned', commit: pinned } };
  async function submitRecipe(test_recipe, overrides = {}) {
    const request_id = overrides.request_id ?? randomUUID();
    const response = await mcp.tool('mesh_submit_task', { ...recipeArgs, test_recipe, request_id, ...overrides });
    assert(!response.isError, `Test recipe submit error: ${JSON.stringify(response.structuredContent)}`);
    assert(response.structuredContent.request_id === request_id, 'Test recipe lost its request ID');
    return response.structuredContent;
  }
  async function approveRecipe(id) {
    try {
      worker.mesh.call(['task', 'approve', id]);
    } catch (error) {
      if (!String(error).includes('task approve: PEER_UNREACHABLE')) throw error;
      // A delayed approval response is ambiguous. Check the original receipt
      // before continuing, without issuing the approval again.
      await until(() => {
        try {
          const task = worker.mesh.call(['task', 'show', id]);
          return ['QUEUED', 'RUNNING', 'SUCCEEDED', 'FAILED'].includes(task.status);
        } catch (observationError) {
          if (!String(observationError).includes('task show: PEER_UNREACHABLE')) throw observationError;
          return false;
        }
      }, 20, 'Timed-out recipe approval was not confirmed in its original receipt');
    }
  }
  const listBefore = (await mcp.tool('mesh_list_test_recipes', {node_id: target.node_id})).structuredContent.test_recipes;
  assert(listBefore.length === 0, 'Pairing exposed recipes with no grant');
  const withoutRecipeGrant = await submitRecipe(fixed);
  assert(withoutRecipeGrant.observation === 'preflight_blocked' && withoutRecipeGrant.preflight.checks.some(c => c.code === 'TEST_RECIPE_NOT_AUTHORIZED'), 'Pairing allowed an ungranted recipe');
  const forged = await mcp.request('tools/call', {name:'mesh_submit_task',arguments:{ ...recipeArgs, request_id: randomUUID(), expected_artifacts: [testEvidencePath] }});
  assert(forged.error?.code === -32602, 'Ordinary ACP task was allowed to claim the reserved test evidence path');
  const evidencePolicy = scopedPolicy.replace('paths=["out/health.json"]', `paths=["out/health.json","${testEvidencePath}"]`);
  const recipePolicy = evidencePolicy + [fixed, zero, timeout, heldReport].map(r =>
    `\n[[test_recipe_grants]]\npeer="${origin.card.node_id}"\nrecipe={recipe_id="${r.recipe_id}",revision=${r.revision}}\n`).join('');
  writeFileSync(policy, recipePolicy);
  worker.mesh.call(['policy', '--file', policy]);
  const visibleRecipes = (await mcp.tool('mesh_list_test_recipes', {node_id: target.node_id})).structuredContent.test_recipes;
  assert(visibleRecipes.length === 4 && visibleRecipes.every(r => r.reference.revision === 1 && r.checker_sha256 && !r.runner && !r.checker_args), 'Recipe discovery exposed owner paths or omitted authorized revisions');
  const testPreflight = (await mcp.tool('mesh_preflight_task', { ...recipeArgs, request_id: randomUUID(), test_recipe: fixed })).structuredContent;
  assert(testPreflight.ready && testPreflight.requires_approval && testPreflight.test_recipe.reference.revision === fixed.revision &&
    testPreflight.test_recipe.checker_sha256 === createHash('sha256').update(checkerBytes).digest('hex'),
    'Read-only preflight did not report the reviewed test recipe revision and script digest');
  pass(stage);

  stage = 'test-recipe-red-and-zero-snapshots';
  const red = await submitRecipe(fixed);
  assert(red.status === 'PENDING_APPROVAL' && red.attempt_id === null, 'Test recipe skipped local approval');
  const disconnectedOrigin = once(origin.child, 'exit');
  origin.mesh.call(['daemon', 'stop']);
  await disconnectedOrigin;
  await approveRecipe(red.request_id);
  const sealedWhileOffline = await finished(worker, red.request_id);
  assert(sealedWhileOffline.status === 'FAILED', 'Checker did not complete while the origin was offline');
  const executorRestart = once(worker.child, 'exit');
  worker.child.kill('SIGKILL');
  await executorRestart;
  worker.child = await startDaemon(worker.dir, worker.mesh);
  origin.child = await startDaemon(origin.dir, origin.mesh);
  async function testReceipt(id, verdict) {
    const terminal = await finished(worker, id);
    assert(terminal.status === (verdict === 'passed' ? 'SUCCEEDED' : 'FAILED'), `Test recipe terminal state: ${terminal.status} ${terminal.error?.message ?? ''}`);
    const verified = (await mcp.tool('mesh_verify_task', {request_id: id})).structuredContent;
    assert(verified.passed === (verdict === 'passed') && verified.source === 'test-recipe' && verified.test_evidence.verdict === verdict, `Wrong verified test evidence: ${JSON.stringify(verified)}`);
    assert(verified.attempt_id === terminal.last_attempt_id && verified.test_evidence.executed_commit === pinned, 'Test evidence lacks the attempt and pinned Git provenance');
    const {artifacts} = (await mcp.tool('mesh_get_artifacts', {request_id: id})).structuredContent;
    const file = artifacts.find(a => a.path === testEvidencePath);
    assert(file?.source === 'test_recipe' && file.state === 'available', 'Sealed test evidence was not deliverable');
    const chunk = (await mcp.tool('mesh_get_artifacts', {request_id: id, artifact_id: file.artifact_id})).structuredContent;
    const bytes = Buffer.from(chunk.data_base64, 'base64');
    assert(createHash('sha256').update(bytes).digest('hex') === file.sha256 && JSON.parse(bytes).verdict === verdict, 'Workspace output replaced the sealed test evidence');
    return verified.test_evidence;
  }
  const failed = await testReceipt(red.request_id, 'failed');
  assert(failed.exit_code === 1 && failed.tests.total === 1 && failed.tests.failed === 1, 'Failure did not preserve actual exit and case counts');
  const redReceipt = (await mcp.tool('mesh_get_request', {request_id:red.request_id,kind:'task'})).structuredContent;
  assert(redReceipt.test_delivery?.state === 'sealed' && redReceipt.test_delivery.process_exit?.exit_code === 1 &&
    redReceipt.attempt_id === sealedWhileOffline.last_attempt_id, 'A committed seal was lost on executor restart before the origin observed it');
  const noEvidencePolicy = recipePolicy.replace(`,"${testEvidencePath}"`, '');
  writeFileSync(policy,noEvidencePolicy);
  worker.mesh.call(['policy','--file',policy]);
  const restricted = (await mcp.tool('mesh_verify_task',{request_id:red.request_id})).structuredContent;
  assert(restricted.disclosure==='summary' && restricted.passed===false && !restricted.test_evidence && !restricted.artifact, 'Revoked recipe verification exposed its evidence');
  const restrictedHistory = origin.mesh.call(['task','verification',red.task_id]);
  assert(restrictedHistory.length>0 && restrictedHistory.every(row=>row.disclosure==='summary' && !row.test_evidence), 'Revoked recipe history retained private evidence');
  const restrictedReceipt=(await mcp.tool('mesh_get_request',{request_id:red.request_id,kind:'task'})).structuredContent;
  assert(restrictedReceipt.test_delivery===null && restrictedReceipt.acceptance.state==='failed', 'Revocation lost the frozen conclusion or leaked the exit observation');
  writeFileSync(policy,recipePolicy);
  worker.mesh.call(['policy','--file',policy]);
  const noTests = await submitRecipe(zero);
  await approveRecipe(noTests.request_id);
  const empty = await testReceipt(noTests.request_id, 'no_tests');
  assert(empty.exit_code === 0 && empty.tests.total === 0, 'A zero-case exit was misreported');
  const stalled = await submitRecipe(timeout, {limits:{timeout_seconds:1,max_output_bytes:4096}});
  await approveRecipe(stalled.request_id);
  assert((await testReceipt(stalled.request_id, 'timed_out')).exit_code === null, 'Timeout had an invented natural exit code');
  pass(stage);

  stage = 'seal-write-failure-and-retention-are-visible-from-original-receipts';
  if (sqlite) {
    const db = new sqlite.DatabaseSync(join(worker.dir, 'state.sqlite3'));
    const fault = await submitRecipe(fixed);
    blockSeal(db, fault.request_id);
    worker.mesh.call(['task', 'approve', fault.request_id]);
    const unavailableStorage = await until(async () => {
      const view = (await mcp.tool('mesh_get_request', {request_id:fault.request_id,kind:'task'})).structuredContent;
      return view.test_delivery?.state === 'storage_unavailable' && view;
    }, 20, 'Persistent write failure did not expose live storage status');
    assert(unavailableStorage.test_delivery.process_exit?.exit_code === 1, 'Storage outage lost the last observed test exit');
    db.exec('DROP TRIGGER fixture_fail_seal_status');
    const ended = await finished(worker, fault.request_id);
    db.exec('DROP TRIGGER fixture_fail_seal');
    const delivery = (await mcp.tool('mesh_get_request', {request_id:fault.request_id,kind:'task'})).structuredContent;
    assert(ended.status === 'FAILED' && delivery.attempt_id === ended.last_attempt_id &&
      delivery.test_delivery?.state === 'seal_failed' && delivery.test_delivery.process_exit?.exit_code === 1, 'Seal failure lost the same attempt and observed exit code');
    const unavailable = (await mcp.tool('mesh_get_artifacts', {request_id:fault.request_id})).structuredContent;
    assert(unavailable.state === 'not_captured' && unavailable.artifacts.length === 0 && unavailable.test_delivery?.state === 'seal_failed', 'A partial or live worktree artifact was published');
    const noPass = (await mcp.tool('mesh_verify_task', {request_id:fault.request_id})).structuredContent;
    assert(noPass.passed === false && noPass.test_delivery?.state === 'seal_failed', 'Seal failure was classified as verified');
    const duplicate = await submitRecipe(fixed, {request_id:fault.request_id});
    assert(duplicate.attempt_id === ended.last_attempt_id && db.prepare('SELECT COUNT(*) AS n FROM task_attempts WHERE task_id=?').get(fault.request_id).n === 1, 'Retry created a second execution after the seal failure');

    const redManifest = (await mcp.tool('mesh_get_artifacts', {request_id:red.request_id})).structuredContent;
    const file = redManifest.artifacts.find(item => item.path === testEvidencePath);
    const bytesSql = 'UPDATE artifact_snapshots SET bytes=? WHERE task_id=? AND name=?';
    const original = Buffer.from(db.prepare('SELECT bytes FROM artifact_snapshots WHERE task_id=? AND name=?').get(red.request_id,testEvidencePath).bytes);
    const corrupted = Buffer.from(original);
    corrupted[0] ^= 1;
    db.prepare(bytesSql).run(corrupted, red.request_id, testEvidencePath);
    const corruptView = (await mcp.tool('mesh_get_artifacts', {request_id:red.request_id})).structuredContent.artifacts[0];
    assert(corruptView.state === 'snapshot_corrupt' && corruptView.sha256 === file.sha256 && corruptView.size_bytes === file.size_bytes,
      'Same-length corruption replaced the original manifest');
    const corruptVerify = await mcp.tool('mesh_verify_task', {request_id:red.request_id});
    assert(corruptVerify.isError && /sealed manifest/.test(corruptVerify.structuredContent.error.message), 'Verification accepted corrupted evidence');
    db.prepare(bytesSql).run(original, red.request_id, testEvidencePath);
    const age = db.prepare("SELECT CAST(created_at AS TEXT) AS created,json_extract(record_json,'$.updated_at') AS updated FROM tasks WHERE task_id=?").get(red.request_id);
    const twoDaysAgo = BigInt(Math.floor(Date.now()/1000) - 172800);
    db.prepare("UPDATE tasks SET created_at=?1,record_json=json_set(record_json,'$.created_at',?1,'$.updated_at',?1) WHERE task_id=?2").run(twoDaysAgo,red.request_id);
    db.close();
    const purgeWindow = once(worker.child, 'exit');
    worker.mesh.call(['daemon', 'stop']);
    await purgeWindow;
    const purgePlan = join(root, 'retention-plan.json');
    const plan = worker.mesh.call(['storage','plan','--older-than-days','1','--keep-latest','0','--out',purgePlan]);
    assert(plan.tasks === 1 && plan.snapshot_bytes === file.size_bytes, 'Fixture retention plan selected other requests');
    worker.mesh.call(['storage','apply','--plan',purgePlan,'--sha256',plan.sha256]);
    // Simulate age only during the offline retention operation. Keep the original receipt timestamps.
    const restoreAge = new sqlite.DatabaseSync(join(worker.dir, 'state.sqlite3'));
    restoreAge.prepare("UPDATE tasks SET created_at=?1,record_json=json_set(record_json,'$.created_at',?1,'$.updated_at',?2) WHERE task_id=?3")
      .run(BigInt(age.created),BigInt(age.updated),red.request_id);
    restoreAge.close();
    worker.child = await startDaemon(worker.dir, worker.mesh);
    const retained = (await mcp.tool('mesh_get_artifacts', {request_id:red.request_id})).structuredContent;
    const tombstone = retained.artifacts.find(item => item.artifact_id === file.artifact_id);
    assert(retained.attempt_id === redManifest.attempt_id && retained.acceptance.state === 'failed' &&
      tombstone?.state === 'purged_by_owner' && tombstone.sha256 === file.sha256 && tombstone.size_bytes === file.size_bytes,
      'Retention dropped original manifest metadata or historical acceptance');
    const historyDb = new sqlite.DatabaseSync(join(worker.dir, 'state.sqlite3'), {readOnly:true});
    const historical = historyDb.prepare("SELECT COUNT(*) AS n FROM verifications WHERE task_id=? AND json_extract(evidence_json,'$.attempt_id')=?").get(red.request_id, retained.attempt_id).n;
    historyDb.close();
    assert(historical > 0, 'Retention removed the historical verification record');
    const old = await submitRecipe(fixed, {request_id:red.request_id});
    assert(old.status === 'FAILED' && old.attempt_id === retained.attempt_id, 'A purged snapshot caused re-execution');
    pass(stage);
  } else {
    checks.push({name:stage,status:'skip',reason:'This Node build does not provide node:sqlite for test fault injection'});
  }

  stage = 'test-recipe-pinned-patch-and-current-checker';
  const testId = randomUUID();
  const testPreviewArgs = [...previewArgs];
  testPreviewArgs[2] = testId;
  const testPreview = origin.mesh.call(testPreviewArgs);
  const testInput = origin.mesh.call([...testPreviewArgs, '--confirm-review', testPreview.review_id, '--confirm-sha256', testPreview.input_patch.sha256]);
  const passing = await submitRecipe(fixed, {request_id: testId, input_patch: testInput.input_patch});
  worker.mesh.call(['task', 'approve', passing.request_id]);
  const green = await testReceipt(passing.request_id, 'passed');
  assert(green.exit_code === 0 && green.tests.total === 1 && green.input_patch_sha256 === testInput.input_patch.sha256, 'Passing evidence did not identify the approved input');
  const pending = await submitRecipe(fixed);
  writeFileSync(checker, checkerBytes + '\n// changed outside review');
  let mismatch;
  try { worker.mesh.call(['task', 'approve', pending.request_id]); } catch { mismatch = true; }
  assert(mismatch && worker.mesh.call(['task', 'show', pending.request_id]).last_attempt_id === null, 'Changed checker started before review');
  writeFileSync(checker, checkerBytes);
  register(recipe(fixed.recipe_id, 2), 'check');
  let superseded;
  try { worker.mesh.call(['task', 'approve', pending.request_id]); } catch { superseded = true; }
  assert(superseded, 'An obsolete recipe revision could still be approved');
  assert(git(project, 'rev-parse', 'HEAD') === oldCommit && git(project, 'status', '--porcelain') === '', 'Fixed checker changed the original executor repository');
  assert(git(source, 'status', '--porcelain') === initialSourceStatus && git(source, 'show', ':spec-input.txt') === initialSourceIndex, 'Fixed checker handoff changed the original source worktree');
  writeFileSync(policy, scopedPolicy);
  worker.mesh.call(['policy', '--file', policy]);
  const revokedTestEvidence = await mcp.tool('mesh_get_artifacts', { request_id: red.request_id });
  assert(revokedTestEvidence.isError && revokedTestEvidence.structuredContent.error.code === 'PERMISSION_DENIED', 'Revoked test evidence was still readable');
  const revokedDelivery = (await mcp.tool('mesh_get_request', { request_id: red.request_id, kind: 'task' })).structuredContent;
  assert(revokedDelivery.observation === 'confirmed' && revokedDelivery.test_delivery === null, 'Receipt disclosed test delivery metadata after revocation');
  pass(stage);

  stage = 'discard-imported-worktree-keeps-task-evidence';
  const restartedWorkerExit = once(worker.child, 'exit');
  worker.mesh.call(['daemon', 'stop']);
  await restartedWorkerExit;
  const reviewed = worker.mesh.call(['workspace', 'show', patchId]);
  assert(reviewed.state === 'review' && reviewed.patch_includes_input && reviewed.patch_sha256, 'Output diff lacked provenance');
  const discarded = worker.mesh.call(['workspace', 'discard-input', patchId, '--sha256', reviewed.patch_sha256]);
  assert(discarded.state === 'pruned' && discarded.patch_preserved, 'Owner could not discard the reviewed worktree');
  const leaseWorker = await startDaemon(worker.dir, worker.mesh);
  const afterDiscard = (await mcp.tool('mesh_get_artifacts', { request_id: patchId })).structuredContent;
  assert(afterDiscard.artifacts?.[0]?.sha256 === patchManifest.artifacts[0].sha256, 'Cleanup dropped the original snapshot');
  pass(stage);

  stage = 'workspace-recovery-holds-directory-after-hard-restart';
  const abandonedId = randomUUID();
  const waitingId = randomUUID();
  const sharedDraft = { node_id: target.node_id, agent_id: target.agent_id, project: 'mcp-demo', requires_approval: true };
  const first = (await mcp.tool('mesh_submit_task', { ...sharedDraft, request_id: abandonedId, goal: 'fixture:child' })).structuredContent;
  assert(first.status === 'PENDING_APPROVAL', 'Fixture workspace task did not wait for approval');
  worker.mesh.call(['task', 'approve', abandonedId]);
  const liveLease = await until(() => {
    try {
      const pid = Number(readFileSync(join(project, 'owned-child.pid'), 'utf8'));
      const live = worker.mesh.call(['workspace', 'leases']).find(lease => lease.task_id === abandonedId && lease.runtime_pid);
      if (live && Number.isSafeInteger(pid) && pid > 1) { orphanedFixturePid = pid; return live; }
    } catch {}
    return null;
  }, 15);
  const next = (await mcp.tool('mesh_submit_task', { ...sharedDraft, request_id: waitingId, goal: 'fixture:reply' })).structuredContent;
  assert(next.status === 'PENDING_APPROVAL', 'Second workspace task did not wait for approval');
  worker.mesh.call(['task', 'approve', waitingId]);
  const crashed = once(leaseWorker, 'exit');
  leaseWorker.kill('SIGKILL');
  await crashed;
  worker.child = await startDaemon(worker.dir, worker.mesh);
  const held = worker.mesh.call(['workspace', 'leases']).find(lease => lease.task_id === abandonedId);
  assert(held?.needs_review && held.attempt_id === liveLease.attempt_id, 'Interrupted attempt lost its workspace lease');
  assert(worker.mesh.call(['task', 'show', abandonedId]).status === 'UNKNOWN', 'Interrupted attempt appears definitive');
  assert(worker.mesh.call(['task', 'show', waitingId]).status === 'QUEUED', 'A queued task used the occupied workspace after restart');
  const release = ['workspace', 'release', abandonedId, '--attempt', liveLease.attempt_id, '--confirm-stopped'];
  if (process.platform !== 'win32') {
    // The fixture child survives closure of the dialogue pipe, in the original managed group.
    let refused = false;
    try { worker.mesh.call(release); } catch { refused = true; }
    assert(refused, 'A live fixture group was released');
    process.kill(orphanedFixturePid, 'SIGKILL');
  }
  orphanedFixturePid = undefined;
  const released = await until(() => {
    try { return worker.mesh.call(release); } catch { return null; }
  }, 15);
  assert(released.released === true, 'Reviewed workspace was not released after the fixture process tree stopped');
  assert((await finished(worker, waitingId)).status === 'SUCCEEDED', 'The waiting task did not run after workspace release');
  const prior = worker.mesh.call(['task', 'show', abandonedId]);
  assert(prior.last_attempt_id === liveLease.attempt_id && prior.status === 'UNKNOWN', 'Releasing the workspace altered or replayed the interrupted task');
  pass(stage);

  stage = 'running-session-blocks-shared-task-across-project-alias';
  worker.mesh.call(['peers', 'access', 'mcp-origin', 'auto']);
  const alias = join(root, 'project-alias');
  symlinkSync(project, alias, process.platform === 'win32' ? 'junction' : 'dir');
  const aliasConfig = join(root, 'alias.toml');
  writeFileSync(aliasConfig, readFileSync(config, 'utf8').replace('name="mcp-fixture"', 'name="workspace-alias"').replace(JSON.stringify(project), JSON.stringify(alias)));
  const aliasAgent = worker.mesh.call(['agent', 'register', '--config', aliasConfig]);
  const aliasProbe = worker.mesh.call(['agent', 'verify', aliasAgent.agent_id, '--allow-model', '--prompt', 'fixture:reply']);
  assert((await finished(worker, aliasProbe.task_id)).status === 'SUCCEEDED', 'Alias fixture verification failed');
  worker.mesh.call(['peers', 'agent-access', origin.card.node_id, '--agent', aliasAgent.agent_id, '--project', 'mcp-demo', 'use']);
  const holdSession = { request_id: randomUUID(), agent: target.ref, message: 'fixture:wait-after-output' };
  const sessionStarted = (await mcp.tool('mesh_send', holdSession)).structuredContent;
  const sessionLease = await until(() => worker.mesh.call(['workspace', 'leases']).find(lease => lease.session_id === sessionStarted.session_id && lease.runtime_pid), 15);
  const sharedViaAlias = { ...sharedDraft, agent_id: aliasAgent.agent_id, request_id: randomUUID(), goal: 'fixture:reply' };
  await mcp.tool('mesh_submit_task', sharedViaAlias);
  worker.mesh.call(['task', 'approve', sharedViaAlias.request_id]);
  const blockedTask = await until(async () => {
    const receipt = (await mcp.tool('mesh_get_request', { request_id: sharedViaAlias.request_id })).structuredContent;
    return receipt.status === 'QUEUED' && receipt.workspace_wait && receipt;
  }, 15);
  assert(!blockedTask.attempt_id && blockedTask.workspace_wait.occupied_since === sessionLease.started_at && !('session_id' in blockedTask.workspace_wait), 'Task wait did not conceal unrelated session identity or matched the wrong holder');
  const isolated = { ...sharedDraft, request_id: randomUUID(), goal: 'fixture:reply', git_version: { mode: 'pinned', commit: oldCommit } };
  await mcp.tool('mesh_submit_task', isolated);
  worker.mesh.call(['task', 'approve', isolated.request_id]);
  assert((await finished(worker, isolated.request_id)).status === 'SUCCEEDED', 'Independent worktree could not run while the source directory was occupied');
  assert(worker.mesh.call(['task', 'show', sharedViaAlias.request_id]).status === 'QUEUED', 'Shared task bypassed the active session lease');
  await mcp.tool('mesh_cancel', { request_id: holdSession.request_id });
  assert((await finished(worker, sharedViaAlias.request_id)).status === 'SUCCEEDED', 'Shared task did not begin after the session stopped');
  pass(stage);

  stage = 'running-task-blocks-session-and-cancelled-wait-does-not-start';
  const childPidFile = join(project, 'owned-child.pid');
  rmSync(childPidFile, { force: true });
  const taskHolding = { ...sharedDraft, request_id: randomUUID(), goal: 'fixture:child' };
  await mcp.tool('mesh_submit_task', taskHolding);
  worker.mesh.call(['task', 'approve', taskHolding.request_id]);
  await until(() => existsSync(childPidFile) && worker.mesh.call(['workspace', 'leases']).some(lease => lease.task_id === taskHolding.request_id && lease.runtime_pid), 15);
  orphanedFixturePid = Number(readFileSync(childPidFile, 'utf8'));
  const waitForDirectory = async request => {
    const accepted = (await mcp.tool('mesh_send', request)).structuredContent;
    const receipted = await until(async () => {
      const view = (await mcp.tool('mesh_get_request', { request_id: request.request_id, kind: 'session' })).structuredContent;
      return view.workspace_wait && view;
    }, 15);
    assert(receipted.turn_id === accepted.turn_id && receipted.session_id === accepted.session_id, 'Workspace wait replaced the accepted turn');
    assert(!worker.mesh.call(['workspace', 'leases']).some(lease => lease.session_id === accepted.session_id), 'Waiting session already started ACP');
    return receipted;
  };
  const toCancel = { request_id: randomUUID(), agent: target.ref, message: 'fixture:reply' };
  await waitForDirectory(toCancel);
  await mcp.tool('mesh_cancel', { request_id: toCancel.request_id });
  const cancelledWait = (await mcp.tool('mesh_wait', { request_id: toCancel.request_id, wait_seconds: 10 })).structuredContent;
  assert(cancelledWait.status === 'cancelled' && !cancelledWait.final_text, 'Cancellation started the blocked session');
  const toFinish = { ...toCancel, request_id: randomUUID() };
  const deferredTurn = await waitForDirectory(toFinish);
  worker.mesh.call(['task', 'cancel', taskHolding.request_id]);
  const stoppedTask = await finished(worker, taskHolding.request_id);
  if (stoppedTask.status === 'UNKNOWN' && process.platform !== 'win32') {
    const lease = worker.mesh.call(['workspace', 'leases']).find(value => value.task_id === stoppedTask.task_id);
    assert(lease?.needs_review && lease.attempt_id === stoppedTask.last_attempt_id, 'Unconfirmed teardown did not hold the original workspace for review');
    // The daemon still checks the process group before accepting owner review.
    const release = ['workspace', 'release', stoppedTask.task_id, '--attempt', lease.attempt_id, '--confirm-stopped'];
    await until(() => {
      try { return worker.mesh.call(release).released; } catch { return false; }
    }, 15, 'The cancelled fixture process group did not stop');
  } else {
    assert(stoppedTask.status === 'CANCELLED', `The fixture task did not stop (${stoppedTask.status})`);
  }
  orphanedFixturePid = undefined;
  const settledTurn = (await mcp.tool('mesh_wait', { request_id: toFinish.request_id, wait_seconds: 20 })).structuredContent;
  assert(settledTurn.status === 'completed' && settledTurn.turn_id === deferredTurn.turn_id && settledTurn.final_text, 'Queued session did not complete on the original turn');
  pass(stage);

  stage = 'shutdown-does-not-report-a-waiting-turn-as-completed';
  const gracefulHolder = { ...holdSession, request_id: randomUUID() };
  const heldForStop = (await mcp.tool('mesh_send', gracefulHolder)).structuredContent;
  await until(async () => {
    const page = (await mcp.tool('mesh_get_session', { node_id: target.node_id, session_id: heldForStop.session_id })).structuredContent;
    return page.events?.some(event => event.payload?.text === 'partial reply before interruption');
  }, 15, 'The ACP holder did not enter its prompt');
  const stoppedWhileWaiting = { ...toCancel, request_id: randomUUID() };
  const stoppedWaitingTurn = await waitForDirectory(stoppedWhileWaiting);
  const workerStopped = once(worker.child, 'exit');
  worker.mesh.call(['daemon', 'stop']);
  await workerStopped;
  worker.child = await startDaemon(worker.dir, worker.mesh);
  const stoppedWaitingReceipt = (await mcp.tool('mesh_get_request', { request_id: stoppedWhileWaiting.request_id, kind: 'session' })).structuredContent;
  assert(stoppedWaitingReceipt.status === 'interrupted' && stoppedWaitingReceipt.turn_id === stoppedWaitingTurn.turn_id && !stoppedWaitingReceipt.final_text, 'Shutdown recorded an unstarted turn as completed or replayed it');
  assert(!worker.mesh.call(['workspace', 'leases']).some(lease => lease.session_id === heldForStop.session_id || lease.session_id === stoppedWaitingTurn.session_id), 'Graceful shutdown retained a confirmed exit or an unstarted process');
  pass(stage);

  stage = 'interrupted-acp-lease-blocks-shared-task-until-owner-release';
  rmSync(childPidFile, { force: true });
  const toInterrupt = { request_id: randomUUID(), agent: target.ref, message: 'fixture:child' };
  const interrupting = (await mcp.tool('mesh_send', toInterrupt)).structuredContent;
  const interruptedLease = await until(() => existsSync(childPidFile) && worker.mesh.call(['workspace', 'leases']).find(lease => lease.session_id === interrupting.session_id && lease.runtime_pid), 15);
  orphanedFixturePid = Number(readFileSync(childPidFile, 'utf8'));
  const recoveryWaiter = { ...sharedDraft, request_id: randomUUID(), goal: 'fixture:reply' };
  await mcp.tool('mesh_submit_task', recoveryWaiter);
  worker.mesh.call(['task', 'approve', recoveryWaiter.request_id]);
  const sessionCrash = once(worker.child, 'exit');
  worker.child.kill('SIGKILL');
  await sessionCrash;
  worker.child = await startDaemon(worker.dir, worker.mesh);
  const recoveredLease = worker.mesh.call(['workspace', 'leases']).find(lease => lease.session_id === interrupting.session_id);
  assert(recoveredLease?.needs_review && recoveredLease.lease_id === interruptedLease.lease_id && recoveredLease.turn_id === interrupting.turn_id, 'Hard restart lost the ACP process lease');
  const duringReview = (await mcp.tool('mesh_get_request', { request_id: recoveryWaiter.request_id })).structuredContent;
  assert(duringReview.status === 'QUEUED' && duringReview.workspace_wait?.needs_review, 'Task could start while old ACP exit was unconfirmed');
  const releaseSession = ['workspace', 'release', interrupting.session_id, '--attempt', interruptedLease.lease_id, '--confirm-stopped'];
  if (process.platform !== 'win32') {
    let refused = false;
    try { worker.mesh.call(releaseSession); } catch { refused = true; }
    assert(refused, 'A live ACP process group was released');
    process.kill(orphanedFixturePid, 'SIGKILL');
  }
  orphanedFixturePid = undefined;
  await until(() => { try { return worker.mesh.call(releaseSession).released; } catch { return false; } }, 15);
  assert((await finished(worker, recoveryWaiter.request_id)).status === 'SUCCEEDED', 'Reviewed ACP lease release did not wake the shared task');
  const interruptedSession = (await mcp.tool('mesh_get_request', { request_id: toInterrupt.request_id, kind: 'session' })).structuredContent;
  assert(interruptedSession.status === 'interrupted' && interruptedSession.turn_id === interrupting.turn_id, 'Reviewed release replayed or replaced the interrupted turn');
  pass(stage);

  stage = 'checker-exit-survives-executor-crash-before-seal';
  writeFileSync(policy, recipePolicy);
  worker.mesh.call(['policy', '--file', policy]);
  const unsealed = await submitRecipe(heldReport);
  assert(unsealed.status === 'PENDING_APPROVAL', 'The crash fixture recipe was not admitted');
  if (sqlite) {
    // Keep the exit transaction intact and block the seal through the crash.
    // A descendant inheriting stdout does not hold the pipe open on every OS.
    const db = new sqlite.DatabaseSync(join(worker.dir, 'state.sqlite3'));
    blockSeal(db, unsealed.request_id);
    db.close();
  }
  await approveRecipe(unsealed.request_id);
  const beforeSeal = await until(async () => {
    const view = (await mcp.tool('mesh_get_request', {request_id:unsealed.request_id,kind:'task'})).structuredContent;
    const state = sqlite ? 'storage_unavailable' : 'awaiting_seal';
    return view.test_delivery?.state === state && view;
  }, 20, 'Missing durable checker exit before snapshot sealing');
  assert(beforeSeal.test_delivery.process_exit?.exit_code === 1, 'Waiting for sealing lost the checker exit');
  const crashBeforeSeal = once(worker.child, 'exit');
  worker.child.kill('SIGKILL');
  await crashBeforeSeal;
  // Process cleanup and sealing are distinct commits. Read the exact lease
  // phase after the crash, before startup recovery can remove a stopped lease.
  let phaseBeforeRecovery;
  if (sqlite) {
    const db = new sqlite.DatabaseSync(join(worker.dir, 'state.sqlite3'));
    phaseBeforeRecovery = db.prepare('SELECT phase FROM workspace_leases WHERE attempt_id=?').get(beforeSeal.attempt_id)?.phase;
    const exit = db.prepare('SELECT process_exited_at,exit_code,seal_failed_at FROM test_delivery WHERE attempt_id=?').get(beforeSeal.attempt_id);
    db.exec('DROP TRIGGER fixture_fail_seal; DROP TRIGGER fixture_fail_seal_status');
    db.close();
    assert(['may_be_running', 'stopped'].includes(phaseBeforeRecovery), 'The checker left no recorded workspace phase at the crash');
    assert(exit?.process_exited_at && exit.exit_code === 1 && exit.seal_failed_at === null, 'The exit observation was not durable at the crash');
  }
  worker.child = await startDaemon(worker.dir, worker.mesh);
  const afterCrash = (await mcp.tool('mesh_get_request', {request_id:unsealed.request_id,kind:'task'})).structuredContent;
  assert(afterCrash.status === 'UNKNOWN' && afterCrash.attempt_id === beforeSeal.attempt_id &&
    afterCrash.test_delivery?.state === 'seal_interrupted' && afterCrash.test_delivery.process_exit?.exit_code === 1, 'Crash lost the original process exit or invented a sealed result');
  const interruptedVerification = (await mcp.tool('mesh_verify_task', {request_id:unsealed.request_id})).structuredContent;
  assert(interruptedVerification.passed === false && interruptedVerification.test_delivery?.state === 'seal_interrupted', 'Interrupted snapshot produced a verification pass');
  const reviewLease = worker.mesh.call(['workspace', 'leases']).find(lease => lease.task_id === unsealed.request_id);
  if (phaseBeforeRecovery === 'stopped') {
    assert(!reviewLease, 'Recovery kept a lease after confirmed process cleanup');
  } else if (phaseBeforeRecovery === 'may_be_running' || reviewLease) {
    assert(reviewLease?.needs_review && reviewLease.attempt_id === afterCrash.attempt_id, 'Crash incorrectly released an unconfirmed process group');
  }
  writeFileSync(policy, scopedPolicy);
  worker.mesh.call(['policy', '--file', policy]);
  pass(stage);

  stage = 'durable-open-survives-discarded-response-and-origin-restart';
  worker.mesh.call(['peers', 'access', 'mcp-origin', 'confirm']);
  const opening = { request_id: randomUUID(), agent: target.ref, message: 'fixture:echo first tracked turn' };
  // Discard the response and reconnect a fresh native caller.
  await mcp.tool('mesh_send', opening);
  const disconnected = once(mcp.child, 'exit');
  mcp.child.stdin.end();
  const [code] = await disconnected;
  assert(code === 0, 'MCP server did not exit cleanly on stdin close');
  const originExit = once(origin.child, 'exit');
  origin.mesh.call(['daemon', 'stop']);
  await originExit;
  await startDaemon(origin.dir, origin.mesh);
  const restored = mcpClient(origin.dir);
  const restoredInit = await restored.request('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'mcp-recovery-smoke', version: '1' } });
  assert(restoredInit.result, 'MCP client could not restart');
  restored.notify('notifications/initialized');
  const recent = (await restored.tool('mesh_list_requests', { kind: 'session', node_id: target.node_id, limit: 1 })).structuredContent.requests[0];
  assert(recent.request_id === opening.request_id && recent.status === 'pending_approval' && recent.last_observed_at, 'The fresh client did not rediscover the original reservation');
  const original = (await restored.tool('mesh_get_request', { request_id: recent.request_id, kind: recent.kind })).structuredContent;
  assert(original.status === 'pending_approval' && original.session_id && original.turn_id, 'Original session and turn were not recovered');
  const retryOpen = (await restored.tool('mesh_send', opening)).structuredContent;
  assert(retryOpen.session_id === original.session_id && retryOpen.turn_id === original.turn_id, 'Duplicate open did not return the original reservation');
  worker.mesh.call(['session', 'approve', original.session_id]);
  const firstReply = (await restored.tool('mesh_wait', { request_id: opening.request_id, wait_seconds: 30 })).structuredContent;
  assert(firstReply.status === 'completed' && firstReply.final_text === 'Echo #1: first tracked turn', 'Approved tracked turn did not finish exactly once');
  const byCli = origin.mesh.call(['request', 'list', '--kind', 'session', '--node-id', target.node_id, '--limit', '1']);
  assert(byCli.requests[0].request_id === opening.request_id, 'CLI could not find the original reservation');
  const byId = origin.mesh.call(['request', 'show', opening.request_id, '--kind', 'session', '--include-result']);
  assert(byId.turn_id === original.turn_id && byId.final_text === firstReply.final_text, 'Wrong CLI turn receipt');
  const localReceipt = worker.mesh.call(['progress', 'receipt', original.session_id, '--request-id', opening.request_id, '--source-node-id', origin.card.node_id]);
  assert(localReceipt.turn_id === original.turn_id, 'Worker CLI returned the wrong execution receipt');
  pass(stage);

  stage = 'tracked-append-keeps-per-turn-results-and-rejects-conflict';
  const scope = { session_id: original.session_id, node_id: target.node_id };
  const following = { ...scope, request_id: randomUUID(), message: 'fixture:echo second tracked turn', wait_seconds: 30 };
  const second = (await restored.tool('mesh_send', following)).structuredContent;
  assert(second.turn_id !== firstReply.turn_id && second.final_text === 'Echo #2: second tracked turn', 'Tracked append did not reuse the original session');
  const afterSecond = (await restored.tool('mesh_get_request', { request_id: opening.request_id, include_result: true })).structuredContent;
  assert(afterSecond.final_text === firstReply.final_text && afterSecond.last_seq === firstReply.last_seq, 'Latest turn overwrote prior result');
  const changedTurn = await restored.tool('mesh_send', { ...following, message: 'fixture:echo a different input' });
  assert(changedTurn.isError && changedTurn.structuredContent.error.code === 'TASK_CONFLICT', 'Conflicting reuse of a turn request was accepted');
  pass(stage);

  stage = 'interrupted-turn-keeps-own-cursor-without-replaying';
  const long = { ...scope, request_id: randomUUID(), message: 'fixture:wait-after-output' };
  const running = (await restored.tool('mesh_send', long)).structuredContent;
  assert(running.status === 'running' && running.turn_id, 'Long tracked turn did not start');
  await until(async () => {
    const current = (await restored.tool('mesh_get_session', { ...scope, after: running.after })).structuredContent;
    return current.events?.some(event => JSON.stringify(event.payload).includes('partial reply before interruption'));
  }, 15);
  const crashedWithTurn = once(worker.child, 'exit');
  worker.child.kill('SIGKILL');
  await crashedWithTurn;
  const whileOffline = (await restored.tool('mesh_get_request', { request_id: long.request_id, include_result: true })).structuredContent;
  assert(whileOffline.observation === 'executor_unreachable' && whileOffline.last_confirmed?.turn_id === running.turn_id && whileOffline.last_confirmed?.final_text === null && whileOffline.last_confirmed.last_seq === 0, 'Offline lookup lost identity or exposed cached content');
  worker.child = await startDaemon(worker.dir, worker.mesh);
  const interrupted = (await restored.tool('mesh_wait', { request_id: long.request_id, wait_seconds: 15 })).structuredContent;
  assert(interrupted.done && interrupted.status === 'interrupted' && interrupted.turn_id === running.turn_id && interrupted.final_text === null, 'Restart did not preserve the interrupted turn separately from the last successful reply');
  const replay = (await restored.tool('mesh_send', long)).structuredContent;
  assert(replay.turn_id === interrupted.turn_id && replay.status === 'interrupted' && replay.last_seq === interrupted.last_seq, 'Retry replayed the interrupted turn');
  const history = (await restored.tool('mesh_get_session', scope)).structuredContent;
  assert(history.events.filter(e => e.kind === 'user_message' && e.payload.text === long.message).length === 1, 'Interrupted input was appended more than once');
  const previous = (await restored.tool('mesh_get_request', { request_id: following.request_id, include_result: true })).structuredContent;
  assert(previous.final_text === second.final_text && previous.turn_id === second.turn_id, 'Restart changed an earlier completed receipt');
  const retainedWorkspace = worker.mesh.call(['workspace', 'leases']).find(lease => lease.session_id === interrupted.session_id);
  assert(retainedWorkspace?.needs_review && retainedWorkspace.turn_id === interrupted.turn_id, 'Hard restart dropped the original turn lease');
  const reviewedWorkspace = ['workspace', 'release', interrupted.session_id, '--attempt', retainedWorkspace.lease_id, '--confirm-stopped'];
  await until(() => { try { return worker.mesh.call(reviewedWorkspace).released; } catch { return false; } }, 15, 'The interrupted fixture ACP process did not stop');
  pass(stage);

  stage = 'cancel-withdraws-pending-approval';
  const pendingRequest = randomUUID();
  const pendingReceipt = (await restored.tool('mesh_send', { request_id: pendingRequest, agent: target.ref, message: 'fixture:echo should never run' })).structuredContent;
  assert(pendingReceipt.status === 'pending_approval', 'Expected the new session to wait for owner approval');
  const withdrawn = (await restored.tool('mesh_cancel', { request_id: pendingRequest })).structuredContent;
  assert(withdrawn.status === 'cancelled' && withdrawn.turn_id === pendingReceipt.turn_id, 'A withdrawn pending turn left its reservation active');
  let approveWithdrawn = false;
  try { worker.mesh.call(['session', 'approve', pendingReceipt.session_id]); approveWithdrawn = true; } catch {}
  assert(!approveWithdrawn, 'A withdrawn turn could still be approved');
  pass(stage);

  stage = 'cancel-stops-only-the-requested-turn';
  const stoppable = { ...scope, request_id: randomUUID(), message: 'fixture:wait-after-output' };
  const activeTurn = (await restored.tool('mesh_send', stoppable)).structuredContent;
  await until(async () => {
    const current = (await restored.tool('mesh_get_session', { ...scope, after: activeTurn.after })).structuredContent;
    return current.events?.some(event => JSON.stringify(event.payload).includes('partial reply before interruption'));
  }, 15);
  const lateCancel = (await restored.tool('mesh_cancel', { request_id: following.request_id })).structuredContent;
  assert(lateCancel.turn_id === second.turn_id && lateCancel.status === 'completed', 'Stale cancellation changed a completed receipt');
  const oldReceipt = origin.mesh.call(['request', 'cancel', following.request_id, '--kind', 'session']);
  assert(oldReceipt.turn_id === second.turn_id && oldReceipt.status === 'completed', 'CLI stale cancellation changed the earlier turn');
  const stillRunning = (await restored.tool('mesh_get_request', { request_id: stoppable.request_id })).structuredContent;
  assert(stillRunning.status === 'running', 'Stale cancellation stopped the later turn');
  const stopping = (await restored.tool('mesh_cancel', { request_id: stoppable.request_id })).structuredContent;
  assert(stopping.turn_id === activeTurn.turn_id && ['cancelling','cancelled'].includes(stopping.status), 'Expected a specific turn to receive cancellation');
  const stopped = (await restored.tool('mesh_wait', { request_id: stoppable.request_id, wait_seconds: 20 })).structuredContent;
  assert(stopped.status === 'cancelled' && stopped.turn_id === activeTurn.turn_id, 'The requested turn did not stop');
  const successor = { ...scope, request_id: randomUUID(), message: 'fixture:wait-after-output' };
  const liveSuccessor = (await restored.tool('mesh_send', successor)).structuredContent;
  assert(liveSuccessor.status === 'running', 'The next turn did not start');
  // The cancelled turn's fallback shutdown deadline must not kill this prompt.
  await new Promise(resolve => setTimeout(resolve, 11000));
  const stillSuccessor = (await restored.tool('mesh_get_request', { request_id: successor.request_id })).structuredContent;
  assert(stillSuccessor.status === 'running' && stillSuccessor.turn_id === liveSuccessor.turn_id, 'A stale cancellation timer stopped the next turn');
  await restored.tool('mesh_cancel', { request_id: successor.request_id });
  const stoppedSuccessor = (await restored.tool('mesh_wait', { request_id: successor.request_id, wait_seconds: 20 })).structuredContent;
  assert(stoppedSuccessor.status === 'cancelled', 'The next turn could not be cancelled explicitly');
  const resumed = (await restored.tool('mesh_send', { ...scope, request_id: randomUUID(), message: 'fixture:echo still usable', wait_seconds: 20 })).structuredContent;
  assert(resumed.status === 'completed' && resumed.final_text?.includes('still usable'), 'The session could not continue after cancellation');
  pass(stage);

  restored.child.stdin.end();
  const [restoredCode] = await once(restored.child, 'exit');
  assert(restoredCode === 0, 'Restarted MCP server did not exit cleanly');
  stage = 'unsupported-resume-never-starts-a-new-native-session';
  const strict = await node('resume-guard');
  const strictConfig = join(root,'resume-guard.toml');
  writeFileSync(strictConfig, ['[agent]','name="resume-guard"','harness="acp"','project_id="resume-guard"','[project]',
    'root='+JSON.stringify(project),'allowed_tools=["read"]','[adapter]','executable='+JSON.stringify(fixture),'args=["--no-restore"]'].join('\n'));
  const strictAgent = strict.mesh.call(['agent','register','--config',strictConfig]);
  const strictFirst = strict.mesh.call(['session','open','--agent',strictAgent.agent_id,'--message','fixture:echo original']);
  const strictSession = await until(()=>{
    const result=strict.mesh.call(['session','show',strictFirst.session_id]);
    return result.agent_session_id&&result.status==='idle'&&result;
  },15);
  const strictExited = once(strict.child,'exit');
  strict.mesh.call(['daemon','stop']);await strictExited;await startDaemon(strict.dir,strict.mesh);
  strict.mesh.call(['session','send',strictSession.session_id,'--message','fixture:echo should not run']);
  const strictResult = await until(()=>{
    const result=strict.mesh.call(['session','show',strictSession.session_id]);
    return result.status==='idle'&&result.last_error&&result;
  },15);
  assert(strictResult.agent_session_id===strictSession.agent_session_id&&strictResult.last_error.includes('cannot restore the original conversation')&&
    !strictResult.last_final_text?.includes('should not run'),'Unsupported resume changed the native conversation or executed a prompt');
  pass(stage);
  console.log(JSON.stringify({ status: 'passed', checks, real_model_calls: 0, evidence: 'two-local-nodes-explicit-fixture' }));
} catch (e) {
  console.error(JSON.stringify({ status: 'failed', stage, error: e.message, checks }));
  process.exitCode = 1;
} finally {
  if (orphanedFixturePid && process.platform !== 'win32') {
    try { process.kill(orphanedFixturePid, 'SIGKILL'); } catch {}
  }
  for (const child of owned.reverse()) {
    if (child.exitCode === null && child.signalCode === null) {
      child.kill('SIGINT');
      await Promise.race([once(child, 'exit'), new Promise(r => setTimeout(r, 5000))]);
      if (child.exitCode === null && child.signalCode === null) child.kill();
    }
  }
}
