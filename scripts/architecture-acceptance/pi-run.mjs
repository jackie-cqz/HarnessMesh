import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { readFileSync } from 'node:fs';
import { isAbsolute } from 'node:path';
import { createInterface } from 'node:readline';
import { assert, hash, UUID } from '../acceptance/common.mjs';

// Run only the configured isolated Pi instance. Keep JSON telemetry limited to
// HarnessMesh tool identity, IDs, typed state, and equality against a marker.
const [mode, home, promptFile, marker, modelConsent, ...extra] = process.argv.slice(2);
assert(
  ['discover', 'submit', 'session'].includes(mode) && isAbsolute(home ?? '') && isAbsolute(promptFile ?? '')
    && /^HMESH_[A-F0-9]{24}$/.test(marker ?? '') && modelConsent === '--allow-model' && !extra.length,
  'Use discover|submit|session PI_HOME PROMPT_FILE HMESH_MARKER --allow-model',
);
const prefix = 'mcp__harnessmesh__';
const prompt = readFileSync(promptFile, 'utf8');
assert(prompt.length > 0 && prompt.length <= 8192, 'Expected a bounded acceptance prompt');
const names = {
  discover: ['mesh_find_candidates'],
  submit: ['mesh_preflight_task', 'mesh_submit_task'],
  session: ['mesh_find_candidates', 'mesh_send', 'mesh_wait'],
}[mode];
const allowed = new Set(names.map(name => prefix + name));
const child = spawn('pi', [
  '-p', '--mode', 'json', '--no-session', '--no-builtin-tools', '--no-extensions', '--extension', 'builtin:mcp',
  '--no-skills', '--no-prompt-templates', '--no-context-files', '--no-approve',
  '--tools', [...allowed].join(','), '--', prompt,
], {
  env: { ...process.env, PI_CODING_AGENT_DIR: home, PI_OFFLINE: '1' },
  stdio: ['ignore', 'pipe', 'ignore'],
  windowsHide: true,
});
const completed = once(child, 'exit');
const calls = new Map();
const timeout = setTimeout(() => child.kill(), 180_000);
const uuid = value => UUID.test(value) ? value : undefined;
try {
  for await (const line of createInterface({ input: child.stdout })) {
    if (line.length > 1024 * 1024) continue;
    let event;
    try {
      event = JSON.parse(line);
    } catch {
      continue;
    }
    if (!allowed.has(event.toolName) || typeof event.toolCallId !== 'string') continue;
    if (event.type === 'tool_execution_start') {
      const args = event.args ?? {};
      calls.set(event.toolCallId, {
        name: event.toolName.slice(prefix.length),
        started_at_ms: Date.now(),
        requested_operation: ['session', 'test'].includes(args.operation) ? args.operation : undefined,
        requested_agent: typeof args.agent === 'string' && args.agent.split('/').length === 2
          && args.agent.split('/').every(part => UUID.test(part)) ? args.agent : undefined,
        requested_node: uuid(args.node_id),
        requested_commit: /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(args.git_version?.commit ?? '') ? args.git_version.commit : undefined,
        requested_input_sha256: /^[0-9a-f]{64}$/.test(args.input_patch?.sha256 ?? '') ? args.input_patch.sha256 : undefined,
        request_id: uuid(args.request_id),
      });
    } else if (event.type === 'tool_execution_end') {
      const recorded = calls.get(event.toolCallId);
      if (!recorded) continue;
      const result = event.result ?? {};
      let value = result.structuredContent;
      if (Array.isArray(value?.content) && value.structuredContent && typeof value.structuredContent === 'object') {
        value = value.structuredContent;
      }
      if (!value) {
        const text = result.content?.find(s => s.type === 'text')?.text;
        try { value = JSON.parse(text); } catch { /* A nonstructured response cannot prove completion. */ }
      }
      if (!value || typeof value !== 'object') continue;
      const response = {
        node_id: uuid(value.node_id),
        agent_id: uuid(value.agent_id),
        request_id: uuid(value.request_id),
        session_id: uuid(value.session_id),
        turn_id: uuid(value.turn_id),
        ready: value.ready === true,
        status: ['PENDING_APPROVAL', 'QUEUED', 'RUNNING', 'SUCCEEDED', 'FAILED'].includes(value.status) ? value.status : undefined,
        done: value.done === true,
        expected_marker: typeof value.final_text === 'string' && value.final_text.trim() === marker,
      };
      if (recorded.name === 'mesh_find_candidates' && Array.isArray(value.nodes)) {
        response.candidates = value.nodes.flatMap(node => node.candidates ?? [])
          .filter(candidate => UUID.test(candidate.node_id) && UUID.test(candidate.agent_id))
          .map(candidate => ({ node_id: candidate.node_id, agent_id: candidate.agent_id, state: candidate.state }));
      }
      recorded.ended_at_ms = Date.now();
      recorded.error = event.isError === true || !!value.error;
      recorded.response = response;
    }
  }
  const [exit_code, signal] = await completed;
  const traces = [...calls.values()];
  const ready = traces.some(call => call.name === 'mesh_find_candidates' && !call.error && call.ended_at_ms);
  const submitted = traces.some(call => call.name === 'mesh_submit_task' && call.response?.status === 'PENDING_APPROVAL'
    && call.request_id === call.response.request_id && call.requested_node === call.response.node_id && !call.error);
  const done = traces.some(call => ['mesh_send', 'mesh_wait'].includes(call.name) && call.response?.done && call.response?.expected_marker && !call.error);
  const ok = exit_code === 0 && (mode === 'submit' ? submitted : ready && (mode === 'discover' || done));
  console.log(JSON.stringify({
    harness: 'pi', mode, ok, exit_code, signal, marker_sha256: hash(marker),
    prompt_sha256: hash(prompt), calls: traces,
  }, null, 2));
  if (!ok) process.exitCode = 2;
} finally {
  clearTimeout(timeout);
}
