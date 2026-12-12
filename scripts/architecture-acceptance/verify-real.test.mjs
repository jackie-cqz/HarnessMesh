import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { atomicJson, hash } from '../acceptance/common.mjs';
import { downloadEvidence, EVIDENCE_PATH } from './capture.mjs';
import { verifyReal } from './verify-real.mjs';

test('artifact reader checks every chunk and sealed digest', () => {
  const task_id = randomUUID(), attempt_id = randomUUID(), artifact_id = hash('fixture-id');
  const body = Buffer.from(JSON.stringify({ task_id, attempt_id }));
  const manifest = {
    task_id, attempt_id, state: 'completion_snapshot',
    artifacts: [{ artifact_id, path: EVIDENCE_PATH, state: 'available', sha256: hash(body), size_bytes: body.length }],
  };
  let corrupt = false;
  function tool(args) {
    if (args.offset == null) return manifest;
    const next = Math.min(args.offset + 13, body.length);
    const returned = Buffer.from(body.subarray(args.offset, next));
    if (corrupt) returned[0] = 0xff;
    return { task_id, attempt_id, artifact_id, state: 'available', size_bytes: body.length,
      offset: args.offset, next_offset: next < body.length ? next : null, data_base64: returned.toString('base64') };
  }
  assert.deepEqual(downloadEvidence(tool, task_id).body, body);
  corrupt = true;
  assert.throws(() => downloadEvidence(tool, task_id), /SHA-256/);
});

test('real verifier accepts bound Windows evidence, rejects mutation, and cannot promote a single-host fixture', () => {
  const bundle = mkdtempSync(join(tmpdir(), 'hmesh-real-verifier-'));
  try {
    const commit = 'a'.repeat(40);
    const patch = hash('frozen fixture');
    const a = { node_id: randomUUID(), agent_id: randomUUID() };
    const b = { node_id: randomUUID(), agent_id: randomUUID() };
    const c = { node_id: randomUUID(), agent_id: randomUUID() };
    function node(role, identity, peers, os, harness, host = role) {
      atomicJson(join(bundle, `${role}.identity.json`), {
        ...identity, role, profile_id: randomUUID(), os, harness,
        binary_sha256: hash(role), host_sha256: hash(host), source_revision: commit, build: { version: 'test' },
      });
      atomicJson(join(bundle, `${role}.peers.json`), { node_id: identity.node_id, trusted: peers.map(n => n.node_id) });
    }
    node('A', a, [b, c], 'darwin', 'pi');
    node('B', b, [a], 'win32', 'dsh');
    node('C', c, [a], 'win32', 'dsh');
    const request_id = randomUUID(), attempt_id = randomUUID();
    const recipe = { recipe_id: 'sdk', revision: 1 };
    const task = {
      task_id: request_id, origin_node_id: a.node_id, target_node_id: b.node_id,
      agent_id: b.agent_id, project_id: 'B', requested_commit: commit, recipe, input_sha256: patch,
    };
    const b_pending = { node_id: b.node_id, request_id, executions: [{ ...task, status: 'PENDING_APPROVAL', last_attempt_id: null }] };
    const b_final = { node_id: b.node_id, request_id, executions: [{ ...task, status: 'SUCCEEDED', last_attempt_id: attempt_id }] };
    const receipt = {
      observation: 'confirmed', node_id: b.node_id, request_id, attempt_id, status: 'SUCCEEDED',
      execution_version: { workspace_mode: 'git-worktree' },
    };
    const artifact = {
      task_id: request_id, attempt_id, executed_commit: commit, input_patch_sha256: patch,
      recipe: { reference: recipe, agent_id: b.agent_id, project_id: 'B' },
      verdict: 'passed', exit_code: 0, tests: { total: 3, failed: 0 }, failures: [],
      toolchain: { key: 'windows-sdk', version: '10.0.26100.0', fingerprint_sha256: hash('SDK fixture') },
    };
    const body = JSON.stringify(artifact);
    const caseFile = {
      request_id, commit, input_sha256: patch, b_pending, b_final, a_final: receipt,
      before_review: { observation: 'preflight_blocked' }, changed_target: { error: { code: 'PERMISSION_DENIED' } },
      b_before_review: { node_id: b.node_id, request_id, executions: [], staged_patch_rows: 0 },
      c_after: { node_id: c.node_id, request_id, executions: [], staged_patch_rows: 0 },
      verify: { passed: true },
      manifest: { state: 'completion_snapshot', task_id: request_id, attempt_id,
        artifacts: [{ path: EVIDENCE_PATH, state: 'available', size_bytes: Buffer.byteLength(body), sha256: hash(body) }] },
      pi_submission: { harness: 'pi', mode: 'submit', ok: true, exit_code: 0, calls: [
        { started_at_ms: 1, ended_at_ms: 2, name: 'mesh_preflight_task', request_id,
          requested_node: b.node_id, requested_commit: commit, requested_input_sha256: patch, response: { ready: true } },
        { started_at_ms: 3, ended_at_ms: 4, name: 'mesh_submit_task', request_id,
          requested_node: b.node_id, requested_commit: commit, requested_input_sha256: patch,
          response: { status: 'PENDING_APPROVAL', node_id: b.node_id, request_id } },
      ] },
    };
    atomicJson(join(bundle, 'T03.json'), caseFile);
    const artifactPath = join(bundle, 'T03.artifact.json');
    writeFileSync(artifactPath, body);
    assert.equal(verifyReal(bundle).scenarios.T03.state, 'passed');
    assert.equal(verifyReal(bundle).complete, false);
    writeFileSync(artifactPath, body.replace('26100', '26101'));
    assert.match(verifyReal(bundle).scenarios.T03.reason, /digest/);
    node('C', c, [a], 'win32', 'dsh', 'B');
    assert.equal(verifyReal(bundle).scenarios.T03.state, 'pending');
    assert.match(verifyReal(bundle).topology.error, /independent/);
  } finally {
    rmSync(bundle, { recursive: true, force: true });
  }
});
