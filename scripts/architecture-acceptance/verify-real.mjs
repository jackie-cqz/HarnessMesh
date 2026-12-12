import { existsSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { assert, fileHash, readJson, UUID } from '../acceptance/common.mjs';
import { EVIDENCE_PATH } from './capture.mjs';

const CASES = ['T01', 'T02', 'T03', 'T04', 'T05', 'T06', 'T07', 'T08', 'T09'];
const HASH = /^[0-9a-f]{64}$/;
const SHA = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;
const ready = candidate => ['ready', 'queued'].includes(candidate?.state);
const denied = response => ['TASK_UNKNOWN', 'PERMISSION_DENIED'].includes(response?.error?.code);
const blocked = response => !!response?.error || response?.observation === 'preflight_blocked' || response?.ready === false;
const same = (left, right) => JSON.stringify(left) === JSON.stringify(right);

function node(reply, id) { return reply.nodes.find(n => n.node_id === id); }
function candidate(reply, expected) { return node(reply, expected.node_id)?.candidates.find(c => c.agent_id === expected.agent_id); }
function missing(reply, expected) { return !ready(candidate(reply, expected)); }
function failed(reply, expected, code) {
  const value = candidate(reply, expected);
  return value?.state === 'blocked' && value.checks.some(check => check.code === code && check.passed === false);
}
function absent(snapshot, nodeIdentity, request) {
  return snapshot.node_id === nodeIdentity.node_id && snapshot.request_id === request
    && snapshot.executions.length === 0 && snapshot.staged_patch_rows === 0;
}
function execution(snapshot, nodeIdentity, request) {
  assert(snapshot.node_id === nodeIdentity.node_id && snapshot.request_id === request && snapshot.executions.length === 1,
    'Owner snapshot does not uniquely identify request and executor');
  return snapshot.executions[0];
}
function pending(snapshot, nodeIdentity, request, source) {
  const task = execution(snapshot, nodeIdentity, request);
  return task.task_id === request && task.target_node_id === nodeIdentity.node_id && task.origin_node_id === source.node_id
    && task.agent_id === nodeIdentity.agent_id && task.status === 'PENDING_APPROVAL' && task.last_attempt_id === null;
}
function terminal(snapshot, nodeIdentity, request, source) {
  const task = execution(snapshot, nodeIdentity, request);
  assert(task.task_id === request && task.target_node_id === nodeIdentity.node_id && task.agent_id === nodeIdentity.agent_id
    && task.origin_node_id === source.node_id && task.status === 'SUCCEEDED' && UUID.test(task.last_attempt_id),
  'Unconfirmed original successful executor attempt');
  return task;
}
function receipt(value, task) {
  return value.observation === 'confirmed' && value.node_id === task.target_node_id && value.request_id === task.task_id
    && value.attempt_id === task.last_attempt_id && value.status === task.status;
}
function piCall(trace, mode, name, predicate) {
  return trace.harness === 'pi' && trace.mode === mode && trace.ok && trace.exit_code === 0
    && trace.calls.some(call => call.name === name && call.ended_at_ms >= call.started_at_ms && !call.error && predicate(call));
}

function sealed(entry, source, executor, task, sha, expectedHash, file) {
  const { manifest, verify } = entry;
  const artifact = manifest.artifacts.find(file => file.path === EVIDENCE_PATH);
  assert(manifest.state === 'completion_snapshot' && manifest.task_id === task.task_id && manifest.attempt_id === task.last_attempt_id
    && artifact?.state === 'available' && HASH.test(artifact.sha256), 'No sealed artifact for this attempt');
  const raw = readFileSync(file);
  assert(raw.length === artifact.size_bytes && fileHash(file) === artifact.sha256, 'Downloaded evidence digest or byte count differs');
  const evidence = JSON.parse(raw);
  assert(evidence.task_id === task.task_id && evidence.attempt_id === task.last_attempt_id
    && evidence.recipe.agent_id === executor.agent_id && evidence.recipe.project_id === task.project_id
    && same(evidence.recipe.reference, task.recipe)
    && evidence.executed_commit === sha && task.requested_commit === sha
    && evidence.input_patch_sha256 === expectedHash && task.input_sha256 === expectedHash
    && evidence.verdict === 'passed' && evidence.exit_code === 0 && evidence.tests?.total === 3 && evidence.tests.failed === 0
    && !evidence.failures.length, 'Sealed test evidence disagrees with the requested execution');
  assert(evidence.toolchain?.key === 'windows-sdk' && /^10[.]0[.][0-9]+[.][0-9]+$/.test(evidence.toolchain.version)
    && HASH.test(evidence.toolchain.fingerprint_sha256)
    && verify.passed === true && task.origin_node_id === source.node_id, 'No real Windows SDK evidence or independent verifier result');
  return artifact.sha256;
}

function topology(bundle) {
  const all = ['A', 'B', 'C'].map(role => {
    const info = readJson(join(bundle, `${role}.identity.json`));
    const peers = readJson(join(bundle, `${role}.peers.json`));
    const os = role === 'A' ? 'darwin' : 'win32';
    const harness = role === 'A' ? 'pi' : 'dsh';
    assert(info.role === role && UUID.test(info.node_id) && UUID.test(info.profile_id) && UUID.test(info.agent_id)
      && info.harness === harness && info.os === os && HASH.test(info.host_sha256) && HASH.test(info.binary_sha256)
      && SHA.test(info.source_revision) && info.build && peers.node_id === info.node_id && Array.isArray(peers.trusted),
    `Invalid identity and pairing evidence for ${role}`);
    return { ...info, peers: peers.trusted };
  });
  const [a, b, c] = all;
  assert(new Set(all.map(info => info.node_id)).size === 3 && new Set(all.map(info => info.host_sha256)).size === 3
    && all.every(info => info.source_revision === a.source_revision), 'Require three independent environments built from the same source');
  assert(same(a.peers.sort(), [b.node_id, c.node_id].sort()) && same(b.peers, [a.node_id]) && same(c.peers, [a.node_id]),
    'Only A–B and A–C may be paired in the fixture topology');
  return { a, b, c };
}

export function verifyReal(bundle) {
  let identities;
  const result = { schema: 1, mode: 'three_independent_hosts', complete: false, topology: null, scenarios: {} };
  try {
    identities = topology(bundle);
    result.topology = Object.fromEntries(Object.entries(identities).map(([role, info]) => [role, info.node_id]));
  } catch (error) {
    result.topology = { state: 'unverified', error: error.message };
  }
  for (const key of CASES) {
    const path = join(bundle, `${key}.json`);
    if (!identities || !existsSync(path)) {
      result.scenarios[key] = { state: 'pending', reason: identities ? 'Evidence file is missing' : 'Require proven topology first' };
      continue;
    }
    try {
      const { a, b, c } = identities;
      const x = readJson(path);
      const request = x.request_id;
      const file = join(bundle, `${key}.artifact.json`);
      let artifact_sha256;
      switch (key) {
        case 'T01':
          assert(piCall(x.pi_discovery, 'discover', 'mesh_find_candidates', call => call.requested_operation === 'test'
            && call.response.candidates.some(c => c.node_id === b.node_id && c.agent_id === b.agent_id)),
          'Native Pi did not discover B through its MCP tool');
          assert(ready(candidate(x.before, b)) && !candidate(x.before, c) && candidate(x.joined, c)
            && x.first_seen_ms >= x.join_started_ms && x.first_seen_ms - x.join_started_ms <= 10_000,
          'No bounded live candidate publication');
          assert(['unreachable', 'stale'].includes(node(x.expired, c)?.status) && node(x.expired, c).candidates.length === 0
            && x.expired_seen_ms - x.last_success_ms >= 15_000, 'Stale directory did not expire');
          break;
        case 'T02':
          for (const [field, code] of [['missing_sdk', 'TOOLCHAIN_UNAVAILABLE'], ['missing_git', 'GIT_COMMIT_UNAVAILABLE'], ['discover_only', 'USE_NOT_AUTHORIZED']]) {
            assert(ready(candidate(x[field], b)) && failed(x[field], c, code), `A hard constraint was not independently isolated: ${field}`);
          }
          assert(x.c_sdk_files.node_id === c.node_id && x.c_sdk_files.version === candidate(x.missing_sdk, b).selection?.query.requirements.toolchain?.version
            && ['compiler', 'header', 'library'].some(file => x.c_sdk_files.files[file] === false),
          'No independent proof that the requested SDK was actually unavailable on C');
          assert(!candidate(x.private, c) && !JSON.stringify(node(x.private, c) ?? {}).includes(c.agent_id), 'Private project leaked');
          break;
        case 'T03': {
          assert(UUID.test(request) && SHA.test(x.commit) && HASH.test(x.input_sha256)
            && blocked(x.before_review) && absent(x.b_before_review, b, request)
            && blocked(x.changed_target) && absent(x.c_after, c, request) && pending(x.b_pending, b, request, a),
          'Input review, target binding, or execution-end approval was bypassed');
          const bound = call => call.request_id === request && call.requested_node === b.node_id
            && call.requested_commit === x.commit && call.requested_input_sha256 === x.input_sha256;
          assert(piCall(x.pi_submission, 'submit', 'mesh_preflight_task', call => bound(call) && call.response.ready)
            && piCall(x.pi_submission, 'submit', 'mesh_submit_task', call => bound(call) && call.response?.status === 'PENDING_APPROVAL'
              && call.response.request_id === request && call.response.node_id === b.node_id),
          'Reviewed request was not submitted by native Pi');
          const task = terminal(x.b_final, b, request, a);
          assert(receipt(x.a_final, task) && x.a_final.execution_version.workspace_mode === 'git-worktree', 'Original worktree receipt missing');
          artifact_sha256 = sealed(x, a, b, task, x.commit, x.input_sha256, file);
          break;
        }
        case 'T04':
          assert(x.preflight.ready === true && blocked(x.revoked_before_submit)
            && ['stale', 'unreachable'].includes(node(x.expired, b)?.status) && missing(x.expired, b), 'Stale capability or revoked preflight yielded dispatch');
          for (const phase of ['before_approval', 'after_approval']) {
            const change = x[phase];
            const task = execution(change.after, b, change.request_id);
            assert(change.changed === 'toolchain' || change.changed === 'recipe' || change.changed === 'authorization', 'Expected a deliberate condition change');
            const stopped = phase === 'before_approval'
              ? task.last_attempt_id === null
              : Boolean(change.original_receipt.approval_stop && change.runner_starts_after === change.runner_starts_before
                && Number.isInteger(change.runner_starts_before) && !change.original_receipt.execution_version?.workspace_mode);
            assert(change.before_status === (phase === 'before_approval' ? 'PENDING_APPROVAL' : 'QUEUED')
              && stopped
              && change.original_receipt.request_id === change.request_id && !['RUNNING', 'SUCCEEDED'].includes(change.original_receipt.status),
            'Original receipt does not prove a changed operation was prevented from starting');
          }
          break;
        case 'T05': {
          assert(UUID.test(request) && x.fault_hit === request && x.first_response.error?.code === 'PEER_UNREACHABLE'
            && pending(x.b_pending, b, request, a) && missing(x.c_before, c) && ready(candidate(x.c_now_ready, c)) && absent(x.c_after, c, request),
          'No verified admitted request with a lost wire response and untouched C');
          const task = terminal(x.b_final, b, request, a);
          const attempts = new Set(x.b_final.events.map(event => event.attempt_id).filter(Boolean));
          assert(receipt(x.a_recovered, task) && attempts.size === 1 && attempts.has(task.last_attempt_id),
            'Ambiguous original request did not recover its one execution');
          break;
        }
        case 'T06': {
          const task = terminal(x.b_finished_offline, b, request, a);
          assert(x.a_disconnected.observation === 'executor_unreachable' && x.a_disconnected.request_id === request
            && x.a_disconnected.node_id === b.node_id && ready(candidate(x.directory_during_fault, c))
            && x.fault_started_ms < x.b_finished_offline.observed_at_ms
            && x.b_finished_offline.observed_at_ms < x.fault_ended_ms && receipt(x.a_recovered, task),
          'Link isolation and offline completion were not proven');
          assert(same(x.a_project_before, x.a_project_after) && same(x.b_project_before, x.b_finished_offline.project)
            && x.a_recovered.execution_version.workspace_mode === 'git-worktree'
            && x.a_recovered.test_delivery?.process_exit?.exit_code === 0 && x.a_recovered.test_delivery?.state === 'sealed',
          'Project state or fixed runner evidence changed unexpectedly');
          artifact_sha256 = sealed(x, a, b, task, x.commit, x.input_sha256, file);
          break;
        }
        case 'T07':
          assert(UUID.test(x.other_profile_id) && x.other_profile_id !== a.profile_id && denied(x.other_receipt)
            && denied(x.other_artifact) && !x.other_artifact.artifacts, 'An unrelated profile accessed protected content');
          assert(UUID.test(x.legacy_node_id) && ![a.node_id, b.node_id, c.node_id].includes(x.legacy_node_id)
            && node(x.mixed_directory, x.legacy_node_id)?.status === 'unknown'
            && !node(x.mixed_directory, x.legacy_node_id).candidates.length
            && x.legacy_operation.observation === 'confirmed' && x.legacy_operation.node_id === x.legacy_node_id
            && ['SUCCEEDED', 'succeeded', 'idle'].includes(x.legacy_operation.status),
          'Mixed-version downgrade or unchanged legacy operation was not proven');
          break;
        case 'T08': {
          assert(['unreachable', 'stale'].includes(node(x.offline_directory, c)?.status)
            && missing(x.offline_directory, c) && ready(candidate(x.offline_directory, b))
            && pending(x.b_pending, b, request, a), 'C failure interrupted the remaining direct mesh');
          const task = terminal(x.b_final, b, request, a);
          assert(receipt(x.a_final, task), 'B did not complete an independent request');
          break;
        }
        case 'T09': {
          const bSession = x.b_session;
          assert(bSession.node_id === b.node_id && bSession.agent_id === b.agent_id
            && bSession.source_node_id === a.node_id && bSession.expected_marker === true
            && bSession.marker_sha256 === x.pi_session.marker_sha256 && x.c_observed_count === 0,
          'Actual DSH session or non-selected execution evidence missing');
          assert(piCall(x.pi_session, 'session', 'mesh_find_candidates', call => call.requested_operation === 'session'
            && call.response.candidates.some(c => c.node_id === b.node_id && c.agent_id === b.agent_id))
            && piCall(x.pi_session, 'session', 'mesh_send', call => call.requested_agent === `${b.node_id}/${b.agent_id}`
              && call.response.request_id === request)
            && ['mesh_send', 'mesh_wait'].some(name => piCall(x.pi_session, 'session', name, call => call.response.expected_marker
              && call.response.done && call.response.request_id === request && call.response.session_id === bSession.session_id
              && UUID.test(call.response.turn_id))),
          'Native Pi did not select B, send, and read back the actual marked reply');
          break;
        }
      }
      result.scenarios[key] = { state: 'passed', evidence_sha256: fileHash(path), ...(artifact_sha256 ? { artifact_sha256 } : {}) };
    } catch (error) {
      result.scenarios[key] = { state: 'unverified', reason: error.message };
    }
  }
  result.complete = CASES.every(key => result.scenarios[key].state === 'passed');
  return result;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [bundle, unexpected] = process.argv.slice(2);
  assert(bundle && !unexpected, 'Use a single evidence directory argument');
  const report = verifyReal(resolve(bundle));
  console.log(JSON.stringify(report, null, 2));
  if (!report.complete) process.exitCode = 2;
}
