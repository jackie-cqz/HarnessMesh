import { spawnSync } from 'node:child_process';
import { lstatSync, readFileSync, writeFileSync } from 'node:fs';
import { isAbsolute, join, resolve } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';
import { assert, fileHash, hash, Mesh, readJson, UUID } from '../acceptance/common.mjs';
import { snapshot } from './fixture.mjs';

export const EVIDENCE_PATH = 'out/hmesh-test-evidence.json';
export const TOOLS = new Set([
  'mesh_find_candidates', 'mesh_preflight_task', 'mesh_submit_task',
  'mesh_get_request', 'mesh_get_artifacts', 'mesh_verify_task', 'mesh_recover_task',
  'mesh_list_agents', 'mesh_send', 'mesh_wait', 'mesh_live_session', 'mesh_route', 'mesh_events', 'mesh_watch',
]);

export function mcpCall(binary, nodeDir, profile, name, args) {
  assert(UUID.test(profile) && TOOLS.has(name), 'Expected an acceptance profile and allowed MCP tool');
  const mesh = new Mesh(binary, nodeDir);
  const frames = [
    { id: 1, method: 'initialize', params: { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'architecture-acceptance-driver', version: '1' } } },
    { method: 'notifications/initialized' },
    { id: 2, method: 'tools/call', params: { name, arguments: args } },
  ].map(frame => JSON.stringify({ jsonrpc: '2.0', ...frame })).join('\n') + '\n';
  const child = spawnSync(mesh.binary, ['--data-dir', mesh.nodeDir, 'mcp', '--profile', profile], {
    input: frames, encoding: 'utf8', windowsHide: true, timeout: 100_000, maxBuffer: 2 * 1024 * 1024,
  });
  assert(child.status === 0, 'Local MCP process failed or timed out');
  const replies = child.stdout.trim().split('\n').map(line => JSON.parse(line));
  assert(replies.find(reply => reply.id === 1)?.result?.serverInfo?.name === 'harnessmesh', 'MCP initialization failed');
  const reply = replies.find(reply => reply.id === 2);
  assert(reply, 'MCP tool request did not return a frame');
  if (reply.error?.code === -32602) return { error: { code: 'MCP_INVALID_PARAMS' } };
  assert(!reply.error, `MCP tool request rejected: ${reply.error?.code ?? 'UNRECOGNIZED_ERROR'}`);
  const value = reply.result.structuredContent;
  assert(value && typeof value === 'object', `MCP tool supplied no structured result: ${name}`);
  return value;
}

export function downloadEvidence(getArtifacts, requestId) {
  assert(UUID.test(requestId), 'Invalid original request ID');
  const manifest = getArtifacts({ request_id: requestId });
  assert(manifest.state === 'completion_snapshot' && UUID.test(manifest.attempt_id), 'No sealed snapshot for original request');
  const entry = manifest.artifacts.find(a => a.path === EVIDENCE_PATH);
  assert(entry?.state === 'available' && /^[0-9a-f]{64}$/.test(entry.artifact_id) && /^[0-9a-f]{64}$/.test(entry.sha256)
    && Number.isInteger(entry.size_bytes) && entry.size_bytes > 0 && entry.size_bytes <= 1024 * 1024, 'Expected bounded test evidence');
  let offset = 0;
  const chunks = [];
  do {
    const chunk = getArtifacts({ request_id: requestId, artifact_id: entry.artifact_id, offset });
    assert(chunk.state === 'available' && chunk.offset === offset && chunk.attempt_id === manifest.attempt_id
      && chunk.task_id === manifest.task_id && chunk.artifact_id === entry.artifact_id && chunk.size_bytes === entry.size_bytes, 'Artifact changed while reading');
    const bytes = Buffer.from(chunk.data_base64, 'base64');
    assert(bytes.length > 0 && bytes.toString('base64') === chunk.data_base64, 'Artifact body is invalid');
    chunks.push(bytes);
    offset += bytes.length;
    assert(offset <= entry.size_bytes && (offset === entry.size_bytes ? chunk.next_offset == null : chunk.next_offset === offset), 'Artifact chunk sequence is invalid');
  } while (offset < entry.size_bytes);
  const body = Buffer.concat(chunks);
  assert(hash(body) === entry.sha256, 'Artifact SHA-256 does not match the manifest');
  const evidence = JSON.parse(body);
  assert(evidence.task_id === manifest.task_id && evidence.attempt_id === manifest.attempt_id, 'Evidence identity does not match its manifest');
  return { manifest, evidence, body };
}

function hostHash() {
  let command, args;
  switch (process.platform) {
    case 'darwin':
      command = '/usr/sbin/ioreg'; args = ['-rd1', '-c', 'IOPlatformExpertDevice']; break;
    case 'win32':
      command = 'powershell.exe';
      args = ['-NoProfile', '-NonInteractive', '-Command', '(Get-CimInstance Win32_ComputerSystemProduct).UUID']; break;
    default:
      return hash(readFileSync('/etc/machine-id', 'utf8').trim());
  }
  const host = spawnSync(command, args, { encoding: 'utf8', timeout: 15_000, windowsHide: true });
  const value = process.platform === 'darwin'
    ? host.stdout?.match(/"IOPlatformUUID"\s*=\s*"([^"]+)"/)?.[1]
    : host.stdout?.trim();
  assert(host.status === 0 && /^[0-9a-f-]{36}$/i.test(value ?? '') && !/^0{8}-0{4}-0{4}-0{4}-0{12}$/.test(value), 'Cannot identify independent host');
  return hash(value.toLowerCase());
}

export function identity(mesh, role, sourceRevision, profile, agentId) {
  assert(['A', 'B', 'C'].includes(role) && /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(sourceRevision), 'Expected role and build source revision');
  assert(UUID.test(profile) && UUID.test(agentId), 'Expected explicit acceptance profile and Agent IDs');
  const card = mesh.call(['node', 'show']);
  const profiles = mesh.call(['native', 'profiles']);
  const registered = profiles.find(p => p.profile_id === profile);
  assert(registered && UUID.test(card.node_id), 'Profile or isolated node identity is missing');
  assert(role === 'A' || registered.receiver_agent_id === agentId || registered.profile_id === agentId,
    'Executor profile is not linked to the recorded receiving Agent');
  return {
    role, node_id: card.node_id, agent_id: agentId, profile_id: profile,
    harness: registered.harness, os: process.platform, host_sha256: hostHash(),
    source_revision: sourceRevision, binary_sha256: fileHash(mesh.binary),
    build: mesh.call(['version']),
    captured_at_ms: Date.now(),
  };
}

function sanitizeTask(task) {
  return {
    task_id: task.task_id,
    origin_node_id: task.origin_node_id,
    target_node_id: task.target_node_id,
    agent_id: task.agent_id,
    project_id: task.project_id,
    status: task.status,
    last_attempt_id: task.last_attempt_id ?? null,
    requested_commit: task.request?.git_version?.commit ?? null,
    recipe: task.request?.test_recipe ?? null,
    input_sha256: task.request?.input_patch?.sha256 ?? null,
  };
}

function parseArgs(args) {
  const flags = {};
  for (let i = 0; i < args.length; i += 2) {
    assert(/^--[a-z-]+$/.test(args[i]) && args[i + 1] !== undefined && !Object.hasOwn(flags, args[i]), 'Invalid or repeated flag');
    flags[args[i]] = args[i + 1];
  }
  return flags;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [command, ...args] = process.argv.slice(2);
  const flags = parseArgs(args);
  const mesh = new Mesh(flags['--binary'], flags['--node']);
  let value;
  if (command === 'mcp') {
    const tool = flags['--tool'];
    value = mcpCall(mesh.binary, mesh.nodeDir, flags['--profile'], tool, readJson(flags['--arguments']));
  } else if (command === 'identity') {
    value = identity(mesh, flags['--role'], flags['--source'], flags['--profile'], flags['--agent']);
  } else if (command === 'owner-tasks') {
    const request = flags['--request'];
    assert(UUID.test(request), 'Expected fixed request UUID');
    const list = mesh.call(['task', 'list']);
    const executions = list.executions.filter(task => task.task_id === request).map(sanitizeTask);
    const db = new DatabaseSync(join(mesh.nodeDir, 'state.sqlite3'), { readOnly: true });
    let staged;
    try {
      staged = db.prepare('SELECT COUNT(*) AS n FROM input_patches WHERE task_id = ?').get(request).n;
    } finally {
      db.close();
    }
    value = {
      node_id: mesh.call(['node', 'show']).node_id,
      observed_at_ms: Date.now(),
      project: snapshot(flags['--project']),
      request_id: request,
      executions,
      staged_patch_rows: staged,
      events: !executions.length ? [] : mesh.call(['task', 'events', request])
        .filter(event => event.event_type === 'status')
        .map(event => ({ at: event.created_at, attempt_id: event.attempt_id, status: event.payload.status })),
    };
  } else if (command === 'peers') {
    value = {
      node_id: mesh.call(['node', 'show']).node_id,
      trusted: mesh.call(['peers', 'list']).filter(peer => peer.status === 'trusted').map(peer => peer.card.node_id),
    };
  } else if (command === 'sdk-files') {
    const dir = flags['--sdk-root'];
    const version = flags['--sdk-version'];
    const arch = process.arch === 'ia32' ? 'x86' : process.arch;
    assert(process.platform === 'win32' && isAbsolute(dir ?? '') && /^10[.]0[.][0-9]+[.][0-9]+$/.test(version)
      && ['x64', 'arm64', 'x86'].includes(arch), 'Expected Windows SDK root, full version, and test process architecture');
    const node = mesh.call(['node', 'show']);
    function present(file) {
      try { return lstatSync(file).isFile(); } catch (error) { if (error.code === 'ENOENT') return false; throw error; }
    }
    value = { node_id: node.node_id, version, target_arch: arch, files: {
      compiler: present(join(dir, 'bin', version, arch, 'rc.exe')),
      header: present(join(dir, 'Include', version, 'um', 'winresrc.h')),
      library: present(join(dir, 'Lib', version, 'um', arch, 'Kernel32.Lib')),
    } };
  } else if (command === 'owner-session') {
    const session = flags['--session'];
    const marker = flags['--marker'];
    assert(UUID.test(session) && /^HMESH_[A-F0-9]{24}$/.test(marker ?? ''), 'Expected session UUID and fixed marker');
    const stored = mesh.call(['session', 'show', session]);
    value = {
      node_id: mesh.call(['node', 'show']).node_id,
      session_id: stored.session_id, agent_id: stored.agent_id,
      source_node_id: stored.origin?.node_id,
      status: stored.status,
      marker_sha256: hash(marker),
      expected_marker: stored.last_final_text?.trim() === marker,
    };
  } else if (command === 'owner-session-count') {
    const request = flags['--request'];
    const sender = flags['--source'];
    assert(UUID.test(request) && UUID.test(sender), 'Expected fixed request and sender UUIDs');
    const db = new DatabaseSync(join(mesh.nodeDir, 'state.sqlite3'), { readOnly: true });
    try {
      value = db.prepare('SELECT COUNT(*) AS n FROM session_turn_requests WHERE sender_node_id = ? AND request_id = ?').get(sender, request).n;
    } finally {
      db.close();
    }
  } else if (command === 'download') {
    const get = args => mcpCall(mesh.binary, mesh.nodeDir, flags['--profile'], 'mesh_get_artifacts', args);
    const { manifest, evidence, body } = downloadEvidence(get, flags['--request']);
    assert(flags['--output'], 'Provide a new evidence output file');
    writeFileSync(flags['--output'], body, { flag: 'wx', mode: 0o600 });
    value = { manifest, evidence };
  } else {
    throw new Error('Use mcp, identity, peers, sdk-files, owner-tasks, owner-session, owner-session-count, or download');
  }
  console.log(JSON.stringify(value, null, 2));
}
