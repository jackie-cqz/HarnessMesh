// Three actual mTLS daemons on one host. Fixture ACP and no model calls.
import { spawn, spawnSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { closeSync, existsSync, mkdirSync, mkdtempSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { DatabaseSync } from 'node:sqlite';
import { setTimeout as delay } from 'node:timers/promises';
import { assert, atomicJson, Mesh, until, UUID } from '../acceptance/common.mjs';
import { mcpCall, downloadEvidence, EVIDENCE_PATH } from './capture.mjs';
import { watchDirectory } from './dynamic-watch.mjs';
import { git, prepare, snapshot } from './fixture.mjs';

const repo = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const suffix = process.platform === 'win32' ? '.exe' : '';
const binary = resolve(process.env.HMESH_ACCEPTANCE_BIN ?? join(repo, 'target/debug', `hmesh${suffix}`));
const adapter = resolve(process.env.HMESH_ACCEPTANCE_ADAPTER ?? join(repo, 'target/debug', `hmesh-fixture${suffix}`));
const legacyBinary = process.env.HMESH_ACCEPTANCE_LEGACY_BIN;
const root = mkdtempSync(join(tmpdir(), 'hmesh-network-acceptance-'));
const logical = 'network-baseline';
const recipe = { recipe_id: 'network-fixed-check', revision: 1 };
const faultRequest = randomUUID();
const nodes = [];
const report = { schema: 1, mode: 'single_host_fixture', model_calls: 0, scenarios: {} };
let stage;

function initialized(role, executable = binary) {
  const dir = join(root, `${role}-node`);
  const files = prepare(join(root, `${role}-fixture`), role === 'L' ? 'C' : role, role === 'C');
  const init = spawnSync(executable, ['--data-dir', dir, '--json', 'init', '--port', '0', '--name', `mesh-fixture-${role.toLowerCase()}`], {
    encoding: 'utf8', windowsHide: true, timeout: 20_000,
  });
  assert(init.status === 0, 'Build hmesh-cli with acceptance-faults and hmesh-fixture first');
  const card = JSON.parse(init.stdout);
  assert(UUID.test(card.node_id), 'Fixture node initialization did not return identity');
  const node = { role, dir, files, mesh: new Mesh(executable, dir), card, child: null };
  mkdirSync(join(dir, 'acceptance-faults'));
  nodes.push(node);
  return node;
}

async function start(node, faultEnv = {}) {
  const log = openSync(join(root, `${node.role}-daemon.stderr`), 'a', 0o600);
  try {
    node.child = spawn(node.mesh.binary, ['--data-dir', node.dir, 'daemon', 'start'], {
      env: { ...process.env, ...faultEnv }, stdio: ['ignore', 'ignore', log], windowsHide: true,
    });
  } finally {
    closeSync(log);
  }
  node.card = await until(() => {
    try {
      const status = node.mesh.call(['daemon', 'status'], 2000);
      assert(status, 'No daemon status');
      return node.mesh.call(['node', 'show']);
    } catch {
      if (node.child.exitCode !== null) throw new Error(`Fixture daemon ${node.role} exited`);
      return null;
    }
  }, 15, `Daemon ${node.role} did not start`);
}

async function stop(node) {
  if (!node.child || node.child.exitCode !== null || node.child.signalCode !== null) return;
  try { node.mesh.call(['daemon', 'stop'], 5000); } catch { node.child.kill(); }
  await until(() => node.child.exitCode !== null || node.child.signalCode !== null, 5, `Daemon ${node.role} did not stop`).catch(() => node.child.kill());
}

function register(node) {
  const project = node.role === 'A' ? 'source-fixture' : `executor-${node.role.toLowerCase()}`;
  const config = join(node.files.owner, 'agent.toml');
  writeFileSync(config, [
    '[agent]', `name="fixture-${node.role.toLowerCase()}"`, 'harness="acp"', `project_id="${project}"`,
    '[project]', `root=${JSON.stringify(node.files.project)}`, 'allowed_tools=["read"]',
    ...(['A', 'L'].includes(node.role) ? [] : [`logical_ref="${logical}"`, `artifact_paths=["${EVIDENCE_PATH}"]`, 'required_checkout_paths=["src/answer.txt","src/local-note.txt","src/branch-marker.txt"]']),
    '[adapter]', `executable=${JSON.stringify(adapter)}`, 'provider="fixture"', 'model="fixture"', 'env_allowlist=[]', '',
  ].join('\n'));
  node.agentId = node.mesh.call(['agent', 'register', '--config', config]).agent_id;
  node.projectId = project;
  if (['A', 'L'].includes(node.role)) return;
  node.receiveProfile = node.mesh.call(['native', 'create', 'acp', `Fixture ${node.role}`, '--agent-id', node.agentId]).profile_id;
  const registration = join(node.files.owner, 'recipe.json');
  atomicJson(registration, {
    card: { reference: recipe, agent_id: node.agentId, project_id: project, checker_sha256: node.files.checker_sha256 },
    runner: process.execPath, checker: node.files.checker, runner_args: [], checker_args: [node.files.journal, node.files.gate],
  });
  node.mesh.call(['test-recipe', 'register', '--file', registration]);
}

async function finished(node, task_id, expected = ['SUCCEEDED']) {
  return until(() => {
    const task = node.mesh.call(['task', 'show', task_id]);
    if (!['PENDING_APPROVAL', 'QUEUED', 'RUNNING'].includes(task.status)) {
      assert(expected.includes(task.status), `Unexpected task completion ${task.status}/${task.error?.code ?? 'NO_ERROR'}`);
      return task;
    }
  }, 30, `Task on ${node.role} did not reach a terminal state`);
}

function pair(a, b) {
  const pairRequest = a.mesh.call(['pair', 'request', '--peer', b.card.endpoint, '--expect-fingerprint', b.card.fingerprint]);
  b.mesh.call(['pair', 'approve', pairRequest.request_id, '--expect-fingerprint', a.card.fingerprint]);
  a.mesh.call(['pair', 'approve', pairRequest.request_id, '--expect-fingerprint', b.card.fingerprint]);
  for (const [n, peer] of [[a, b], [b, a]]) {
    n.mesh.call(['native', 'discovery', peer.card.node_id, 'enable']);
  }
}

function authorize(executor, a, mode = 'use') {
  executor.mesh.call(['peers', 'agent-access', a.card.node_id, '--agent', executor.agentId, '--project', executor.projectId, mode]);
}

function setReceive(executor, a, operation, enabled) {
  executor.mesh.call(['native', 'receive', executor.agentId, enabled ? 'enable' : 'disable',
    '--source-node', a.card.node_id, '--source-profile', a.profile, '--project', executor.projectId,
    '--operation', operation]);
}

function policy(executor, a, diff = false) {
  const path = join(executor.files.owner, 'policy.toml');
  const target = `peer="${a.card.node_id}"\nagent="${executor.agentId}"\nproject="${executor.projectId}"\n`;
  writeFileSync(path, `[peers]\ndefault="confirm"\n\n[[patch_imports]]\n${target}\n[[artifact_exports]]\n${target}paths=["${EVIDENCE_PATH}"]\n\n[[test_recipe_grants]]\npeer="${a.card.node_id}"\nrecipe={recipe_id="${recipe.recipe_id}",revision=${recipe.revision}}\n`);
  if (diff) writeFileSync(path, `\n[[grant]]\n${target}actions=["task.diff"]\nrequire_approval=false\n`, {flag:'a'});
  executor.mesh.call(['policy', '--file', path]);
}

function mark(node, name, enabled) {
  const file = join(node.dir, 'acceptance-faults', `${name}.armed`);
  if (enabled) writeFileSync(file, 'isolated acceptance node\n', { flag: 'wx', mode: 0o600 });
  else rmSync(file, { force: true });
}

// Fault markers are enforced on incoming mTLS, so partition both directions.
function partition(a, b, enabled) {
  mark(a, `isolate-${b.card.node_id}`, enabled);
  mark(b, `isolate-${a.card.node_id}`, enabled);
}

function staged(node, request) {
  const db = new DatabaseSync(join(node.dir, 'state.sqlite3'), { readOnly: true });
  try {
    return db.prepare('SELECT COUNT(*) AS n FROM input_patches WHERE task_id=?').get(request).n;
  } finally {
    db.close();
  }
}

function part(reply, target) {
  assert(Array.isArray(reply.nodes), `Candidate query failed: ${reply.error?.code ?? 'NO_NODES'}`);
  return reply.nodes.find(node => node.node_id === target.card.node_id);
}

function candidate(reply, target) {
  return part(reply, target)?.candidates.find(candidate => candidate.agent_id === target.agentId);
}

function ready(c) { return ['ready', 'queued'].includes(c?.state); }

function blocked(c, code) {
  return c?.state === 'blocked' && c.checks.some(check => check.code === code && check.passed === false);
}

function state(c) {
  return { state: c?.state ?? null, checks: c?.checks ?? [] };
}

function begin(name) { stage = name; process.stdout.write(`${name} running\n`); }
function pass(details) {
  report.scenarios[stage] = { state: 'passed_fixture', ...details };
  atomicJson(join(root, 'report.json'), report);
}

function calls(node, profile = node.profile) {
  return (name, args) => mcpCall(binary, node.dir, profile, name, args);
}

function inputReview(a, b, request) {
  const args = ['workspace', 'input', request, '--agent', a.profile, '--source-project', a.projectId,
    '--peer', b.card.node_id, '--target-agent', b.agentId, '--project', b.projectId, '--path', 'src/answer.txt'];
  const preview = a.mesh.call(args);
  assert(preview.state === 'preview' && preview.input_patch.paths.join() === 'src/answer.txt'
    && !preview.diff.includes('do-not-transfer-this-local-note'), 'Unexpected source review');
  return {
    patch: preview.input_patch,
    confirm() {
      const frozen = a.mesh.call([...args, '--confirm-review', preview.review_id, '--confirm-sha256', preview.input_patch.sha256]);
      assert(frozen.state === 'frozen', 'Source review did not freeze');
    },
  };
}

function selection(expected) {
  assert(ready(expected) && expected.selection && expected.requires_approval, 'Expected a selectable fixed test candidate that requires approval');
  return expected.selection;
}

function taskDraft(a, expected, request_id = randomUUID(), patch) {
  return {
    request_id, node_id: expected.node_id, agent_id: expected.agent_id, project: expected.project_id,
    goal: 'Run the owner-reviewed fixed test fixture.',
    git_version: { mode: 'pinned', commit: a.files.base }, test_recipe: recipe,
    network: { selection: selection(expected) }, ...(patch ? { input_patch: patch } : {}),
  };
}

function approvePending(executor, request) {
  const pending = executor.mesh.call(['task', 'show', request]);
  assert(pending.status === 'PENDING_APPROVAL' && pending.last_attempt_id == null && pending.agent_id === executor.agentId, 'Approval is restricted to the fixed pending task');
  return executor.mesh.call(['task', 'approve', request]);
}

function assertionForEvidence(rpc, terminal, base, patch, verdict = 'passed') {
  const request_id = terminal.task_id;
  const retrieved = downloadEvidence(args => rpc('mesh_get_artifacts', args), request_id);
  const { manifest, evidence } = retrieved;
  const outcome = rpc('mesh_verify_task', { request_id });
  assert(manifest.attempt_id === terminal.last_attempt_id && evidence.executed_commit === base && evidence.verdict === verdict
    && evidence.input_patch_sha256 === patch && evidence.tests?.total === 3
    && evidence.tests?.failed === (verdict === 'passed' ? 0 : 1)
    && evidence.exit_code === (verdict === 'passed' ? 0 : 1)
    && outcome.passed === (verdict === 'passed'), 'Task evidence does not prove this fixed test and original attempt');
  return { attempt_id: evidence.attempt_id, sha256: manifest.artifacts.find(a => a.path === EVIDENCE_PATH).sha256, exit_code: evidence.exit_code, counts: evidence.tests };
}

try {
  assert(existsSync(adapter), 'Build hmesh-fixture first');
  const a = initialized('A'), b = initialized('B'), c = initialized('C');
  await start(a, { HMESH_ACCEPTANCE_ISOLATE_PEER: b.card.node_id });
  await start(b, { HMESH_ACCEPTANCE_ISOLATE_PEER: a.card.node_id, HMESH_ACCEPTANCE_DROP_TASK_RESPONSE: faultRequest });
  await start(c);
  register(a); register(b); register(c);
  for (const n of [b, c]) {
    const probe = n.mesh.call(['agent', 'verify', n.agentId, '--allow-model', '--prompt', 'fixture:reply']);
    await finished(n, probe.task_id);
    n.mesh.call(['native', 'receive', n.agentId, 'enable']);
  }
  a.profile = a.mesh.call(['native', 'create', 'pi', 'Isolated Pi MCP']).profile_id;
  const rpc = calls(a);
  const directory = rpc('mesh_list_agents', {});
  assert(!directory.error && directory.delegation_scope==='denied' && directory.hint.includes('doctor --as pi'),
    'Native Pi MCP did not explain disabled delegation');
  const denied = a.mesh.call(['doctor','--as','pi']);
  assert(denied.scope === 'denied' && denied.checks.some(c => c.code === 'scope' && c.state === 'blocked')
    && !JSON.stringify(denied).includes(a.dir), 'Caller diagnostics missed a denied profile or leaked paths');
  a.mesh.call(['native', 'scope', a.profile, 'cross-computer', '--discoverable']);

  const testQuery = { operation: 'test', project_ref: logical,
    requirements: { git_commit: a.files.base, recipe: { key: recipe.recipe_id, revision: recipe.revision }, artifact_kind: 'test-evidence' } };
  const query = (q = testQuery) => rpc('mesh_find_candidates', q);
  const setUpPeer = executor => {
    pair(a, executor);
    policy(executor, a);
    executor.mesh.call(['peers', 'access', a.card.node_id, 'confirm']);
    authorize(executor, a);
    setReceive(executor, a, 'task', true);
  };

  begin('T01');
  setUpPeer(b);
  const beforeJoin = query();
  assert(ready(candidate(beforeJoin, b)) && !part(beforeJoin, c), 'Baseline discovery is wrong');
  setUpPeer(c);
  const grantAt = Date.now();
  const afterJoin = await until(() => {
    const found = query();
    return candidate(found, c) && found;
  }, 10, 'New peer did not publish a candidate');
  assert(!b.mesh.call(['peers', 'list']).some(p => p.card.node_id === c.card.node_id), 'B and C must not pair');
  assert(!c.mesh.call(['peers', 'list']).some(p => p.card.node_id === b.card.node_id), 'C and B must not pair');
  pass({ source_node: a.card.node_id, ready: state(candidate(afterJoin, b)), joined_c: state(candidate(afterJoin, c)), joined_ms: Date.now() - grantAt, ttl_exercised_in: 'T08' });

  begin('T02');
  assert(blocked(candidate(afterJoin, c), 'GIT_COMMIT_UNAVAILABLE'), 'Missing commit passed the hard requirement');
  const route = { query: testQuery, message: 'Run the owner-reviewed fixed test fixture.' };
  const chosen = rpc('mesh_route', route);
  assert(chosen.decision === 'selected' && chosen.target === candidate(beforeJoin,b).agent_ref && !chosen.sent
    && chosen.arguments.network.selection.node_id === b.card.node_id && chosen.blocked.GIT_COMMIT_UNAVAILABLE === 1,
    'Routing did not choose the only executor with the pinned commit');
  const routeFile = join(root, 'preview.json');
  atomicJson(routeFile, route);
  assert(a.mesh.call(['agent-network','route','--as','pi','--file',routeFile]).target === chosen.target, 'CLI and MCP selected different targets');
  git(c.files.project, 'fetch', join(a.files.owner, 'base.bundle'), 'HEAD');
  assert(ready(candidate(query(), c)), 'Fetching the exact missing base did not restore selection');
  const tied = rpc('mesh_route', {...route,dispatch:true,request_id:randomUUID()});
  assert(tied.decision === 'choose_target' && !tied.sent && tied.choices.length === 2, 'Equally eligible remote targets must require selection');
  authorize(c, a, 'discover');
  assert(blocked(candidate(query(), c), 'USE_NOT_AUTHORIZED'), 'Discovery granted write use');
  authorize(c, a, 'private');
  const priv = query();
  assert(!candidate(priv, c) && !JSON.stringify(part(priv, c)).includes(c.projectId), 'Private project leaked in a diagnostic');
  authorize(c, a);
  const sdkQuery = { ...testQuery, requirements: { ...testQuery.requirements, toolchain: { key: 'windows-sdk', version: '10.0.26100.0' } } };
  const unsupported = query(sdkQuery);
  assert([b, c].every(n => blocked(candidate(unsupported, n), 'TOOLCHAIN_UNAVAILABLE')), 'Missing real SDK was not rejected');
  pass({ missing_git: true, discover_only: true, private_omitted: true, sdk_unavailable: true, positive_windows_sdk: 'requires_windows' });

  begin('T03');
  const reviewRequest = randomUUID();
  const review = inputReview(a, b, reviewRequest);
  const proposed = taskDraft(a, candidate(query(), b), reviewRequest, review.patch);
  const unreviewed = rpc('mesh_submit_task', proposed);
  assert(unreviewed.observation === 'preflight_blocked' && staged(b, reviewRequest) === 0, 'Unreviewed input was accepted');
  review.confirm();
  const altered = rpc('mesh_submit_task', { ...proposed, node_id: c.card.node_id, agent_id: c.agentId, project: c.projectId });
  assert(altered.error || altered.observation === 'preflight_blocked', 'Changing the target reused B selection');
  const submitted = rpc('mesh_submit_task', proposed);
  assert(submitted.status === 'PENDING_APPROVAL' && submitted.attempt_id == null && staged(c, reviewRequest) === 0, 'Fixed input bypassed executor approval or was staged elsewhere');
  approvePending(b, reviewRequest);
  const finishedPatch = await finished(b, reviewRequest);
  pass({ request_id: reviewRequest, unreviewed: unreviewed.observation, c_staging_rows: staged(c, reviewRequest),
    b_pending: submitted.status, evidence: assertionForEvidence(rpc, finishedPatch, a.files.base, review.patch.sha256) });

  begin('T04');
  const staleDraft = taskDraft(a, candidate(query(), b));
  const beforeChange = rpc('mesh_preflight_task', staleDraft);
  assert(beforeChange.ready, 'Preflight did not pass before the simulated change');
  setReceive(b, a, 'task', false);
  const revokedBeforeSubmit = rpc('mesh_submit_task', staleDraft);
  assert(revokedBeforeSubmit.error || revokedBeforeSubmit.observation === 'preflight_blocked', 'Old preflight beat revocation');
  setReceive(b, a, 'task', true);
  const changedRecipe = taskDraft(a, candidate(query(), b));
  assert(rpc('mesh_submit_task', changedRecipe).status === 'PENDING_APPROVAL', 'No pending task before recipe change');
  const originalChecker = readFileSync(b.files.checker);
  writeFileSync(b.files.checker, '\n// Changed after admission.\n', { flag: 'a' });
  let changed;
  try { approvePending(b, changedRecipe.request_id); }
  catch {
    changed = b.mesh.call(['task', 'show', changedRecipe.request_id]);
  }
  finally { writeFileSync(b.files.checker, originalChecker); }
  assert(changed && changed.last_attempt_id == null, 'Changed recipe reached an attempt');
  b.mesh.call(['task', 'reject', changedRecipe.request_id]);
  partition(a, b, true);
  const unavailable = query();
  partition(a, b, false);
  assert(['stale', 'unreachable'].includes(part(unavailable, b)?.status) && !ready(candidate(unavailable, b)), 'Partitioned observation still selected B');
  pass({ preflight_then_revoked: true, changed_checker_before_approval: changed.status, isolated_candidate: part(unavailable, b).status, windows_toolchain_and_queued: 'requires_extended_run' });

  begin('T05');
  setReceive(c, a, 'task', false);
  const faultReview = inputReview(a, b, faultRequest); faultReview.confirm();
  const faultDirectory = query();
  assert(blocked(candidate(faultDirectory, c), 'NATIVE_RECEIVER_NOT_AUTHORIZED'), 'C must become capable only after the response loss');
  const lostDraft = taskDraft(a, candidate(faultDirectory, b), faultRequest, faultReview.patch);
  mark(b, `drop-${faultRequest}`, true);
  const lost = rpc('mesh_submit_task', lostDraft);
  const hit = existsSync(join(b.dir, 'acceptance-faults', `drop-${faultRequest}.hit`));
  assert(hit && lost.error?.code === 'PEER_UNREACHABLE', 'Fixture did not lose the real post-admission response');
  const accepted = b.mesh.call(['task', 'show', faultRequest]);
  setReceive(c, a, 'task', true);
  assert(accepted.status === 'PENDING_APPROVAL' && ready(candidate(query(), c)) && staged(c, faultRequest) === 0, 'Original binding disappeared or wrong target received input');
  const recovered = rpc('mesh_get_request', { request_id: faultRequest, kind: 'task' });
  assert(recovered.node_id === b.card.node_id && recovered.status === 'PENDING_APPROVAL', 'Recovery selected another target');
  approvePending(b, faultRequest);
  const finishedLost = await finished(b, faultRequest);
  const again = rpc('mesh_submit_task', lostDraft);
  assert(again.attempt_id === finishedLost.last_attempt_id && again.node_id === b.card.node_id, 'Repeat request did not observe the original attempt');
  const attempts = new Set(b.mesh.call(['task', 'events', faultRequest]).map(event => event.attempt_id).filter(Boolean));
  assert(attempts.size === 1 && attempts.has(finishedLost.last_attempt_id), 'Recovery executed the fixed test twice');
  pass({ request_id: faultRequest, first_response: lost.error.code, executor: recovered.node_id, executor_confirmed: recovered.status,
    c_staging_rows: staged(c, faultRequest), evidence: assertionForEvidence(rpc, finishedLost, a.files.base, faultReview.patch.sha256) });

  begin('T06');
  const gatedId = randomUUID();
  const gatedReview = inputReview(a, b, gatedId); gatedReview.confirm();
  const gated = taskDraft(a, candidate(query(), b), gatedId, gatedReview.patch);
  const routed = rpc('mesh_route', {...route, target: chosen.target, request_id: gatedId, input_patch: gated.input_patch, dispatch:true});
  assert(routed.receipt?.status === 'PENDING_APPROVAL', 'Routed fixture bypassed or failed admission');
  const watchTask = {action:'subscribe',kind:'task',request_id:gatedId};
  assert(rpc('mesh_events', watchTask).subscribed && rpc('mesh_events',watchTask).subscribed, 'Could not subscribe twice');
  const taskEvents = () => a.mesh.call(['events','--as','pi','list']).events.filter(e=>e.request_id===gatedId);
  await until(()=>taskEvents().some(e=>e.status==='pending_approval'),10,'No pending approval event');
  const previousStarts = readFileSync(b.files.journal, 'utf8').split('\n').filter(line => line && JSON.parse(line).phase === 'started').length;
  rmSync(b.files.gate);
  approvePending(b, gatedId);
  await until(() => readFileSync(b.files.journal, 'utf8').split('\n').filter(line => line && JSON.parse(line).phase === 'started').length > previousStarts,
    15, 'No runner at the controlled synchronization point');
  partition(a, b, true);
  const whileOffline = rpc('mesh_get_request', { request_id: gatedId, kind: 'task' });
  assert(whileOffline.observation === 'executor_unreachable' && ready(candidate(query(), c)), 'T06 did not isolate exactly A and B');
  const retry = rpc('mesh_route',{...route,request_id:gatedId,dispatch:true});
  assert(retry.decision==='original_request' && !retry.sent && staged(c,gatedId)===0,'A retry rerouted an uncertain request');
  await until(()=>taskEvents().some(e=>e.status==='checking'),16,'Disconnected executor not reported');
  // Simulate a multi-page text edit on the detached executor only.
  const returned = 'output-测试\n'.repeat(6000);
  const runningAttempt = b.mesh.call(['task','show',gatedId]).last_attempt_id;
  assert(UUID.test(runningAttempt), 'No running attempt');
  writeFileSync(join(b.dir,'runs',runningAttempt,'workspace','src','returned.txt'),returned,{flag:'wx'});
  writeFileSync(b.files.gate, '', { flag: 'wx' });
  const offlineDone = await finished(b, gatedId);
  partition(a, b, false);
  const terminal = await until(()=>taskEvents().find(e=>e.terminal && e.status==='succeeded'),22,'No confirmed completion after reconnect');
  assert(taskEvents().filter(e=>e.terminal).length===1 && !JSON.stringify(taskEvents()).includes('answer.txt'), 'Duplicate completion or leaked content');
  const onlineDone = rpc('mesh_get_request', { request_id: gatedId, kind: 'task' });
  assert(onlineDone.attempt_id === offlineDone.last_attempt_id && onlineDone.execution_version.workspace_mode === 'git-worktree',
    'The original isolated attempt did not survive the partition');
  assert(JSON.stringify(snapshot(a.files.project)) === JSON.stringify(a.files.initial)
    && JSON.stringify(snapshot(b.files.project)) === JSON.stringify(b.files.initial), 'An ordinary checkout changed');
  pass({ request_id: gatedId, offline_observation: whileOffline.observation, c_still_available: true,
    worktree: onlineDone.execution_version.workspace_mode, evidence: assertionForEvidence(rpc, offlineDone, a.files.base, gatedReview.patch.sha256) });

  begin('W10');
  const pull = ['workspace','pull',gatedId,'--project',a.projectId];
  const refused = args => {
    const result = spawnSync(binary,['--data-dir',a.dir,'--json',...args],{encoding:'utf8',timeout:20000});
    assert(result.status !== 0 && result.status !== null, 'Unsafe workspace pull succeeded or timed out');
  };
  refused(pull);
  policy(b,a,true);
  const authorized = rpc('mesh_get_request',{request_id:gatedId,kind:'task'}).execution_version.workspace_output;
  const preview = a.mesh.call(pull);
  assert(authorized?.sha256===preview.output_sha256 && authorized.size_bytes===preview.size_bytes
    && !JSON.stringify(authorized).includes('returned.txt'),'Receipt metadata is missing or discloses diff content');
  assert(preview.state==='preview' && preview.attempt_id===runningAttempt && preview.size_bytes>65536
    && preview.paths.join()==='src/returned.txt' && !preview.diff.includes('src/answer.txt')
    && !preview.diff.includes(EVIDENCE_PATH) && preview.input_sha256===gatedReview.patch.sha256,
    'Return diff was not bound to the output-only multi-page delta');
  const apply = [...pull,'--confirm',preview.review_sha256];
  refused([...pull,'--confirm','0'.repeat(64)]);
  policy(b,a);
  assert(!rpc('mesh_get_request',{request_id:gatedId,kind:'task'}).execution_version.workspace_output,
    'Receipt exposed delta after grant withdrawal');
  refused(apply);
  policy(b,a,true);
  const target = join(a.files.project,'src','returned.txt');
  const answer = join(a.files.project,'src','answer.txt');
  assert(!existsSync(target),'Unapproved delta was written');
  writeFileSync(answer,'new local change\n');
  refused(apply);
  writeFileSync(answer,'42\n');
  writeFileSync(target,'local collision\n',{flag:'wx'});
  refused(apply);
  assert(readFileSync(target,'utf8')==='local collision\n','Local output was overwritten');
  rmSync(target);
  const applied = a.mesh.call(apply);
  assert(applied.state==='applied' && readFileSync(target,'utf8')===returned &&
    git(a.files.project,'diff','--cached').length===0,'Delta was not applied unstaged');
  rmSync(target);
  refused(apply);
  assert(JSON.stringify(snapshot(a.files.project))===JSON.stringify(a.files.initial),'Input or unrelated edits changed');
  policy(b,a);
  pass({request_id:gatedId,attempt_id:runningAttempt,bytes:preview.size_bytes,sha256:preview.output_sha256,
    revoked:true,changed_input:true,collision:true,replay_blocked:true,unstaged:true});

  begin('T07');
  const other = a.mesh.call(['native', 'create', 'codex', 'Unrelated fixture caller']).profile_id;
  const otherRpc = calls(a, other);
  otherRpc('mesh_list_agents', {});
  a.mesh.call(['native', 'scope', other, 'cross-computer', '--discoverable']);
  assert(otherRpc('mesh_events',watchTask).error && otherRpc('mesh_events',{action:'list'}).events.length===0,
    'Another profile could access the event stream');
  const ack = {action:'ack',event_id:terminal.event_id};
  assert(!otherRpc('mesh_events',ack).acknowledged && rpc('mesh_events',ack).acknowledged && !rpc('mesh_events',ack).acknowledged,'Event acknowledgement was not isolated or idempotent');
  const otherReceipt = otherRpc('mesh_get_request', { request_id: gatedId, kind: 'task' });
  const otherArtifact = otherRpc('mesh_get_artifacts', { request_id: gatedId });
  assert(otherReceipt.error && otherArtifact.error && !otherArtifact.artifacts, 'An unrelated profile accessed the original request');
  let mixed_version = 'requires_old_binary';
  if (legacyBinary) {
    const legacy = initialized('L', resolve(legacyBinary));
    await start(legacy);
    register(legacy);
    const probe = legacy.mesh.call(['agent', 'verify', legacy.agentId, '--allow-model', '--prompt', 'fixture:reply']);
    await finished(legacy, probe.task_id);
    pair(a, legacy);
    authorize(legacy, a);
    legacy.mesh.call(['peers', 'access', a.card.node_id, 'auto']);
    const legacyStatus = part(query(), legacy);
    assert(legacyStatus?.status === 'unknown' && !legacyStatus.candidates.length, 'The old node satisfied the new capability query');
    const legacyTask = a.mesh.call(['task', 'send', legacy.agentId, '--peer', legacy.card.node_id, '--project', legacy.projectId, '--prompt', 'fixture:reply']);
    const legacyDone = await finished(legacy, legacyTask.task_id);
    assert(legacyDone.target_node_id === legacy.card.node_id, 'A legacy task became unusable with the new caller');
    mixed_version = { legacy_node: legacy.card.node_id, candidate_status: legacyStatus.status, legacy_task_id: legacyDone.task_id, legacy_task_status: legacyDone.status };
    a.mesh.call(['pair', 'revoke', legacy.card.node_id]);
    await stop(legacy);
  }
  pass({ receipt_error: otherReceipt.error.code, artifact_error: otherArtifact.error.code, mixed_version });

  begin('D11');
  const watchFile = join(root,'watch.json');
  atomicJson(watchFile,testQuery);
  const once = a.mesh.call(['agent-network','watch','--as','pi','--once','--file',watchFile]);
  assert(ready(candidate(once,b)) && !JSON.stringify(once).includes('selection'),'CLI leaked a selection');
  const watch = await watchDirectory(a,testQuery);
  try {
    assert(ready(candidate(watch.initial,c)) && !JSON.stringify(watch.initial).includes('selection'),'Invalid initial subscription');
    authorize(c,a,'private');
    const hidden = await watch.change('withdraw private project', n=>!candidate(n,c) && ready(candidate(n,b)));
    assert(!JSON.stringify(hidden).includes(c.projectId),'Withdrawal repeated a hidden project');
    authorize(c,a);
    await watch.change('restore project', n=>ready(candidate(n,c)));
    partition(a, b, true);
    await watch.change('lose B', n=>!candidate(n,b) && ready(candidate(n,c)));
    partition(a, b, false);
    await watch.change('reconnect B', n=>ready(candidate(n,b)) && ready(candidate(n,c)));
    await stop(c);
    const lost = await watch.change('stop C', n=>['unreachable','stale'].includes(part(n,c)?.status));
    assert(!candidate(lost,c) && ready(candidate(lost,b)), 'Offline node was still routable');
    await watch.unsubscribe();
    pass({private_omitted:true,restored:true,offline:true,reconnected:true,unsubscribed:true});
  } finally { watch.stop(); }

  begin('T08');
  const withCOffline = query();
  assert(['stale', 'unreachable'].includes(part(withCOffline, c)?.status) && ready(candidate(withCOffline, b)), 'C offline interrupted the remaining mesh');
  await delay(15_100);
  const expired = query();
  assert(['unreachable', 'stale'].includes(part(expired, c)?.status) && !part(expired, c)?.candidates.length && ready(candidate(expired, b)),
    'Expired C stayed visible as a usable candidate');
  const independentId = randomUUID();
  const independentReview = inputReview(a, b, independentId); independentReview.confirm();
  const independent = taskDraft(a, candidate(expired, b), independentId, independentReview.patch);
  assert(rpc('mesh_submit_task', independent).status === 'PENDING_APPROVAL', 'B stopped admitting work after C failed');
  approvePending(b, independent.request_id);
  const independentDone = await finished(b, independent.request_id);
  pass({ c_status: part(expired, c).status, request_id: independent.request_id, evidence: assertionForEvidence(rpc, independentDone, a.files.base, independentReview.patch.sha256) });

  begin('T09');
  setReceive(b, a, 'session', true);
  const sessions = query({ operation: 'session', project_ref: logical, requirements: {} });
  const session = candidate(sessions, b);
  assert(ready(session), 'Session candidate did not share the new directory');
  const sessionRoute=rpc('mesh_route',{query:{operation:'session',project_ref:logical},message:'fixture:reply',request_id:randomUUID(),dispatch:true});
  assert(sessionRoute.target===session.agent_ref,'Session routing failed');
  const send = sessionRoute.receipt;
  assert(rpc('mesh_events',{action:'subscribe',kind:'session',request_id:send.request_id}).subscribed,'Cannot watch a session');
  await stop(a);
  await start(a);
  assert(!send.error && UUID.test(send.request_id) && UUID.test(send.session_id),
    `Native session did not issue a request (${send.error?.code ?? send.observation ?? 'no_receipt'}, ${send.status ?? 'no_status'}, keys ${Object.keys(send).join(',')})`);
  const pending = b.mesh.call(['session', 'show', send.session_id]);
  assert(pending.status === 'pending_approval' && pending.agent_id === b.agentId,
    `Fixture session is not pending for the selected agent (${pending.status})`);
  b.mesh.call(['session', 'approve', send.session_id]);
  const reply = await until(() => {
    const result = rpc('mesh_wait', { request_id: send.request_id, wait_seconds: 1 });
    return result.done && result.final_text && result;
  }, 30, 'Fixture ACP did not answer');
  assert(reply.node_id === b.card.node_id && reply.request_id === send.request_id, 'Fixture session readback did not match the selected target');
  await until(()=>rpc('mesh_events',{action:'list'}).events.some(e=>e.request_id===send.request_id && e.status==='completed' && e.terminal),20,'Session watch did not survive Daemon restart');
  a.mesh.call(['native','scope',a.profile,'denied']);
  assert(rpc('mesh_events',{action:'list'}).events.length===0,'Revoked watches remain visible');
  pass({ routing:true, persisted_events:true, request_id: send.request_id, turn_id: reply.turn_id, executor: reply.node_id, actual_model: false, reply_characters: reply.final_text.length });
} catch (error) {
  report.scenarios[stage ?? 'setup'] = { state: 'failed', error: error.message };
  process.exitCode = 1;
  console.error(`Acceptance at ${stage ?? 'setup'}: ${error.message}`);
} finally {
  await Promise.all(nodes.map(stop));
  atomicJson(join(root, 'report.json'), report);
  process.stdout.write(`Local fixture report: ${join(root, 'report.json')}\n`);
}
