// Exercise the current binary against an actual earlier hmesh build, then
// upgrade that disposable peer in place and verify its historical records.
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtempSync, mkdirSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { Mesh, assert, until } from './acceptance/common.mjs';

const suffix = process.platform === 'win32' ? '.exe' : '';
const current = resolve('target/debug/hmesh' + suffix);
const fixture = resolve('target/debug/hmesh-fixture' + suffix);
const previous = process.env.HMESH_LEGACY_HMESH;
assert(previous, 'Set HMESH_LEGACY_HMESH to the previous build of hmesh');
const root = mkdtempSync(join(tmpdir(), 'hmesh-mixed-'));
const processes = [];

async function start(mesh) {
  const child = spawn(mesh.binary, ['--data-dir', mesh.nodeDir, 'daemon', 'start'], { stdio: 'ignore', windowsHide: true });
  processes.push(child);
  const status = await until(() => {
    try { return mesh.call(['daemon', 'status']); } catch { return null; }
  });
  return { child, status };
}

async function node(binary, name) {
  const dir = join(root, name);
  mkdirSync(dir);
  const mesh = new Mesh(binary, dir);
  mesh.call(['init', '--name', name, '--port', '0']);
  const running = await start(mesh);
  const project = join(root, `${name}-project`);
  mkdirSync(project);
  mkdirSync(join(project, 'out'));
  const config = join(root, `${name}.toml`);
  writeFileSync(config, ['[agent]', 'name="fixture"', 'harness="acp"', 'project_id="demo"', '[project]', 'root=' + JSON.stringify(project), 'allowed_tools=["read","write","edit"]', 'artifact_paths=["out/health.json"]', '[adapter]', 'executable=' + JSON.stringify(fixture), 'provider="fixture"', 'model="fixture"', 'env_allowlist=[]', ''].join('\n'));
  const agent = mesh.call(['agent', 'register', '--config', config]);
  const probe = mesh.call(['agent', 'verify', agent.agent_id, '--allow-model', '--prompt', 'fixture:create']);
  await finished(mesh, probe.task_id);
  return { mesh, ...running, card: mesh.call(['node', 'show']), agent, project };
}

async function finished(mesh, id) {
  return until(() => {
    const task = mesh.call(['task', 'show', id]);
    assert(!['FAILED', 'CANCELLED', 'REJECTED', 'UNKNOWN'].includes(task.status), `Fixture task ${id} became ${task.status}`);
    return task.status === 'SUCCEEDED' && task;
  }, 45);
}

async function exercise(origin, executor) {
  const submitted = origin.mesh.call(['task', 'send', executor.agent.agent_id, '--peer', executor.card.node_id, '--project', 'demo', '--prompt', 'fixture:create']);
  if (submitted.status === 'PENDING_APPROVAL') executor.mesh.call(['task', 'approve', submitted.task_id]);
  const task = await finished(origin.mesh, submitted.task_id);
  assert(task.origin_node_id === origin.card.node_id && task.target_node_id === executor.card.node_id && task.last_attempt_id, 'Plain task returned mismatched provenance');
  return task;
}

try {
  const updated = await node(current, 'updated');
  const old = await node(previous, 'old');
  assert(old.status.schema_version < updated.status.schema_version, 'Expected a previous store schema');
  const pairing = updated.mesh.call(['pair', 'request', '--peer', old.card.endpoint, '--expect-fingerprint', old.card.fingerprint]);
  old.mesh.call(['pair', 'approve', pairing.request_id, '--expect-fingerprint', updated.card.fingerprint]);
  updated.mesh.call(['pair', 'approve', pairing.request_id, '--expect-fingerprint', old.card.fingerprint]);
  const first = updated.mesh.call(['peers', 'capabilities', old.card.node_id]);
  assert(first.status === 'legacy' && first.features.length === 0, 'Old binary was treated as explicitly supporting new contracts');
  updated.mesh.call(['peers', 'agent-access', old.card.node_id, '--agent', updated.agent.agent_id, '--project', 'demo', 'use']);
  const toOld = await exercise(updated, old);
  const fromOld = await exercise(old, updated);
  const recoveredLegacy = updated.mesh.call(['task', 'recover', toOld.task_id]);
  assert(recoveredLegacy.status === 'SUCCEEDED' && recoveredLegacy.last_attempt_id === toOld.last_attempt_id, 'Legacy fallback lost the original receipt');
  const exit = once(old.child, 'exit');
  old.mesh.call(['daemon', 'stop']);
  await exit;
  const upgraded = new Mesh(current, old.mesh.nodeDir);
  const running = await start(upgraded);
  assert(running.status.schema_version === updated.status.schema_version, 'Old state did not migrate');
  const card = upgraded.call(['node', 'show']);
  assert(card.node_id === old.card.node_id && card.fingerprint === old.card.fingerprint, 'Upgrade changed pairing identity');
  const caps = await until(() => {
    try { const report = updated.mesh.call(['peers', 'capabilities', card.node_id]); return report.status === 'advertised' && report; }
    catch { return null; }
  });
  assert(['session-requests-v1', 'task-git-input-v1', 'receipt-ledger-observation-v1'].every(feature => caps.features.includes(feature)), 'Upgrade did not advertise the new contracts');
  for (const original of [toOld, fromOld]) {
    const task = upgraded.call(['task', 'show', original.task_id]);
    assert(task.last_attempt_id === original.last_attempt_id && task.status === 'SUCCEEDED', 'Upgrade lost a task or execution attempt');
  }
  const verified = upgraded.call(['task', 'verify', toOld.task_id, '--artifact', 'out/health.json', '--expect-json', '{"status":"ok"}']);
  assert(verified.passed === true && verified.source === 'completion-snapshot', 'Upgrade lost the original completion snapshot');
  const grants = upgraded.call(['peers', 'agent-grants', updated.card.node_id]);
  assert(grants.some(g => g.agent_id === old.agent.agent_id && g.project_id === 'demo' && g.mode === 'use' && g.effective && g.source === 'migration'), 'Upgrade lost the previously effective scope');
  await exercise(updated, {...old, mesh: upgraded, card});
  console.log(JSON.stringify({ passed: true, previous_schema: old.status.schema_version, current_schema: running.status.schema_version, checks: ['legacy-report', 'plain-tasks-both-directions', 'legacy-receipt-fallback', 'preserved-pairing-identity', 'negotiated-after-upgrade', 'tasks-and-completion-snapshot', 'migrated-grant-and-execution'], real_model_calls: 0 }));
} finally {
  for (const child of processes.reverse()) {
    if (child.exitCode === null && child.signalCode === null) {
      const exited = once(child, 'exit');
      child.kill('SIGINT');
      await Promise.race([exited, new Promise(resolve => setTimeout(resolve, 3000))]);
      if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
    }
  }
}
