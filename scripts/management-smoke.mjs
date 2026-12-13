// Owner CLI-only lifecycle in isolated homes. All installed hosts are fixtures.
import {
  mkdtempSync,
  realpathSync,
  mkdirSync,
  rmSync,
  readFileSync,
  existsSync,
  copyFileSync,
  chmodSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve, join, relative, isAbsolute, sep } from 'node:path';
import { randomUUID } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import assert from 'node:assert/strict';
import { node, grant, fixture, verify, cleanup, binary } from './live-sessions-smoke.mjs';
import { until } from './acceptance/common.mjs';
const base = realpathSync(mkdtempSync(join(tmpdir(), 'hmesh-audit-user-')));
const ext = process.platform === 'win32' ? '.exe' : '';
const bin = join(base, 'bin');
mkdirSync(bin);
for (const name of ['codex', 'pi', 'pi-acp', 'opencode']) {
  const dest = join(bin, name + ext);
  copyFileSync(resolve('target/debug/hmesh-fixture' + ext), dest);
  chmodSync(dest, 0o755);
}
process.env.PATH = bin;
process.env.OPENCODE_CONFIG = '';
process.env.OPENCODE_CONFIG_CONTENT = '';
const isolate = (kind) => {
  const home = join(base, kind);
  const vars = {
    HOME: home,
    USERPROFILE: home,
    PI_CODING_AGENT_DIR: join(home, 'pi'),
    CODEX_HOME: join(home, 'codex'),
    XDG_CONFIG_HOME: join(home, 'config'),
    DSH_HOME: join(home, 'dsh'),
    CLAUDE_CONFIG_DIR: join(home, 'claude'),
  };
  for (const d of Object.values(vars)) mkdirSync(d, { recursive: true, mode: 0o700 });
  Object.assign(process.env, vars);
};
let step = 'init';
function install(n) {
  step = 'install ' + n.kind;
  const plan = n.call('integrations', 'install', n.kind);
  const path = relative(base, plan.config);
  assert(path && !isAbsolute(path) && path.split(sep)[0] !== '..');
  assert(plan.confirm && realpathSync(plan.executable) === realpathSync(binary));
  const applied = n.call('integrations', 'install', n.kind, '--confirm', plan.confirm);
  assert(applied.installed && applied.args.includes(n.profile) && existsSync(plan.config));
  n.installed = applied;
}
function mcpTool(n, name, args = {}) {
  const lines = [
    {
      id: 1,
      method: 'initialize',
      params: {
        protocolVersion: '2025-06-18',
        capabilities: {},
        clientInfo: { name: 'local-cli-audit', version: '1' },
      },
    },
    { method: 'notifications/initialized' },
    { id: 2, method: 'tools/call', params: { name, arguments: args } },
  ];
  const result = spawnSync(binary, n.installed.args, {
    input: lines.map((l) => JSON.stringify({ jsonrpc: '2.0', ...l })).join('\n') + '\n',
    encoding: 'utf8',
    timeout: 12000,
  });
  assert.equal(result.status, 0);
  const rep = result.stdout
    .trim()
    .split('\n')
    .map((x) => JSON.parse(x));
  assert.equal(rep.find((x) => x.id === 1)?.result?.serverInfo?.name, 'harnessmesh');
  const v = rep.find((x) => x.id === 2)?.result?.structuredContent;
  assert(v);
  return v;
}
try {
  isolate('initiator');
  const a = await node('Initiator', 'codex');
  install(a);
  mcpTool(a, 'mesh_list_agents');
  step = 'ACP-only registration and failed cleanup retry';
  const receiver = a.call('agent', 'prepare', 'pi', '--project', a.project);
  assert(receiver.agent_id);
  const mcpFile = join(process.env.PI_CODING_AGENT_DIR, 'mcp.json');
  writeFileSync(mcpFile, '{broken');
  const detach = ['agent', 'detach', receiver.agent_id];
  const first = a.call(...detach);
  assert(first.standalone && first.mcp_problem);
  const partial = a.call(...detach, '--confirm', first.confirm);
  assert.equal(partial.detached, false);
  assert.equal(readFileSync(mcpFile, 'utf8'), '{broken');
  writeFileSync(mcpFile, '{}');
  const retry = a.call(...detach);
  assert(retry.cleanup.legacy_mcp);
  assert.throws(() => a.call(...detach, '--confirm', first.confirm));
  assert(a.call(...detach, '--confirm', retry.confirm).detached);
  assert(existsSync(join(bin, 'pi-acp' + ext)));
  console.log('PASS ACP-only registration and partial detach retry');
  isolate('executor');
  const b = await node('Executor', 'pi');
  install(b);
  mcpTool(b, 'mesh_list_agents');
  step = 'handshake + receiver status';
  b.call('agent', 'verify-mcp', b.profile);
  assert(b.call('agent', 'status', 'pi').profiles.some((p) => p.profile_id === b.profile));
  const work = join(base, 'folder-a'),
    other = join(base, 'folder-b');
  for (const path of [work, other]) mkdirSync(path);
  if (!ext) {
    // Replace the native dialog in headless CI. Cancelling must not register a project.
    const picker = join(bin, 'pick-folder');
    const before = b.call('project', 'list');
    writeFileSync(picker, '#!/bin/sh\nexit 0\n', { mode: 0o700 });
    process.env.HMESH_FOLDER_PICKER = picker;
    assert.deepEqual(b.call('project', 'add', '--pick').projects, []);
    assert.deepEqual(b.call('project', 'list'), before);
    writeFileSync(picker, '#!/bin/sh\nprintf "%s" "$PICK_THIS_FOLDER"\n');
    process.env.PICK_THIS_FOLDER = work;
    const chosen = b.call('project', 'add', '--pick').projects;
    assert.equal(chosen.length, 1);
    b.call('project', 'remove', chosen[0].project_id);
    delete process.env.PICK_THIS_FOLDER;
    delete process.env.HMESH_FOLDER_PICKER;
  }
  const projects = b.call('project', 'add', work, other, other).projects;
  assert.equal(projects.length, 2);
  const project = projects[0].project_id;
  b.call('project', 'update', project, '--pinned', 'true', '--shared', 'true');
  const updated = b.call('project', 'list').find((p) => p.project_id === project);
  assert(updated.pinned && updated.shared);
  b.call('project', 'rename', project, 'Sample');
  b.call('project', 'hide', project);
  assert(b.call('project', 'list').find((p) => p.project_id === project).hidden);
  b.call('project', 'restore', project);
  assert.equal(b.call('project', 'list').find((p) => p.project_id === project).name, 'Sample');
  b.call('project', 'remove', project);
  assert(existsSync(work));
  assert.throws(() => b.call('project', 'remove', '../invalid'));
  const codex = join(process.env.CODEX_HOME, 'config.toml');
  const keep = '[mcp_servers.other]\ncommand = "keep-me"\n';
  writeFileSync(
    codex,
    '[mcp_servers.harnessmesh]\ncommand = ' +
      JSON.stringify(binary) +
      '\nargs = ["--data-dir", ' +
      JSON.stringify(b.dir) +
      ', "mcp"]\nenabled = false\n\n' +
      keep,
  );
  assert(b.call('agent', 'status').legacy_mcp.includes('codex'));
  const legacy = b.call('integrations', 'detach', 'codex');
  assert.equal(legacy.legacy_mcp.paths.length, 1);
  assert(readFileSync(codex, 'utf8').includes('mcp_servers.harnessmesh'));
  assert.throws(() => b.call('integrations', 'detach', 'codex', '--confirm', 'invalid'));
  assert(b.call('integrations', 'detach', 'codex', '--confirm', legacy.confirm).detached);
  const after = readFileSync(codex, 'utf8');
  assert(!after.includes('mcp_servers.harnessmesh') && after.includes(keep));
  assert(!b.call('agent', 'status').legacy_mcp.includes('codex'));
  console.log('PASS receiver inspection, project registration and removal, disabled legacy MCP cleanup');
  console.log('PASS installed MCP and initialized both profiles in temporary homes');
  step = 'pairing';
  const pair = a.call(
    'pair',
    'request',
    '--peer',
    b.card.endpoint,
    '--expect-fingerprint',
    b.card.fingerprint,
  );
  assert(b.call('inbox').items.some((row) => row.id === 'pair:' + pair.request_id));
  assert.throws(() => b.call('inbox', 'approve', pair.request_id));
  assert.throws(() => b.call('inbox', 'approve', pair.request_id, '--expect-fingerprint', 'bad'));
  b.call('inbox', 'approve', 'pair:' + pair.request_id, '--expect-fingerprint', a.card.fingerprint);
  a.call('pair', 'approve', pair.request_id, '--expect-fingerprint', b.card.fingerprint);
  for (const [x, y] of [
    [a, b],
    [b, a],
  ])
    x.call('native', 'discovery', y.id, 'enable');
  b.live('device', a.id, 'enable');
  b.call('peers', 'access', a.id, 'confirm');
  a.call('native', 'scope', a.profile, 'cross-computer', '--discoverable');
  console.log('PASS pair+discover+device grant');
  if (process.platform !== 'win32') {
    step = 'verify fixture and share';
    const f = fixture(b),
      ref = (await f.next('registered')).session_ref;
    await verify(b, ref, f);
    grant(a, b, ref);
    const op = (action, args = {}) => mcpTool(a, 'mesh_live_session', { node_id: b.id, action, ...args });
    for (const end of ['completed', 'cancelled', 'rejected']) {
      step = end + ' find';
      const card = op('find').sessions.find((c) => c.session_ref === ref);
      assert(card);
      const request_id = randomUUID();
      step = end + ' submit';
      assert.equal(
        op('send', { request_id, selection: card.selection, session_ref: ref, message: 'Fixture test' })
          .status,
        'pending_approval',
      );
      assert.equal(
        b.live('monitor').requests.find((r) => r.request_id === request_id).status,
        'pending_approval',
      );
      step = end + ' approve & dispatch';
      assert(b.call('inbox', 'watch', '--once').items.some((r) => r.id === 'live:' + request_id));
      assert.equal(b.call('inbox', 'show', request_id).detail.message, 'Fixture test');
      assert(!a.call('inbox').items.some((r) => r.id === 'live:' + request_id));
      if (end === 'rejected') {
        b.call('inbox', 'reject', request_id);
        assert.equal(op('get', { request_id }).status, 'cancelled');
        assert.throws(() => b.call('inbox', 'approve', request_id));
        continue;
      }
      b.call('inbox', 'approve', request_id);
      await f.next('offer', request_id);
      f.send('claim', { request_id });
      await f.next('execute', request_id);
      const turn_id = randomUUID();
      f.send('started', { request_id, turn_id });
      await until(() => op('get', { request_id }).status === 'running', 6);
      if (end === 'cancelled') {
        assert.equal(op('cancel', { request_id }).status, 'stopping');
        await f.next('cancel', request_id);
      }
      f.send(end, { request_id, turn_id, ...(end === 'completed' ? { text: 'HMESH_OK' } : {}) });
      await f.next('ack', request_id);
      const receipt = op('get', { request_id });
      assert.equal(receipt.status, end);
      if (end === 'completed') assert.equal(receipt.preview, 'HMESH_OK');
      console.log('PASS confirm + track + ' + end + ' + receipt', request_id);
    }
    step = 'revoke and release';
    grant(a, b, ref, 'unshare');
    assert.equal(op('find').sessions.length, 0);
    f.disconnect();
    await until(() => f.proc.exitCode !== null, 8);
    b.live('release', ref);
    b.live('device', a.id, 'disable');
    console.log('PASS share revoked and device disabled');
  }
  step = 'managed session adoption and handback';
  const saved = join(base, 'history'),
    prefs = join(base, 'history-agent.toml');
  mkdirSync(saved);
  const original = 'prior-conversation';
  // The fixture filters session/list by the exact ACP cwd. Use the path the
  // daemon passes to ACP, including the extended-length prefix on Windows.
  const { project_id: known, path: registeredFolder } = projects[1];
  assert.equal(realpathSync.native(registeredFolder), realpathSync.native(other));
  writeFileSync(
    join(saved, original + '.json'),
    JSON.stringify({
      cwd: registeredFolder,
      history: [
        ['user', 'recover prior context'],
        ['agent', 'prior reply'],
      ],
    }),
  );
  const historyAgent = join(base, 'history-project');
  mkdirSync(historyAgent);
  writeFileSync(
    prefs,
    [
      '[agent]',
      'name="historian"',
      'harness="acp"',
      'project_id="prior"',
      '[project]',
      'root=' + JSON.stringify(historyAgent),
      'allowed_tools=["read"]',
      '[adapter]',
      'executable=' + JSON.stringify(join(bin, 'pi-acp' + ext)),
      'args=' + JSON.stringify(['--state-dir', saved]),
      'env_allowlist=[]',
      '',
    ].join('\n'),
  );
  const helper = b.call('agent', 'register', '--config', prefs);
  const sessionIds = (result) => {
    const agent = result.agents.find((row) => row.agent_id === helper.agent_id);
    assert.equal(agent?.state, 'listed', agent?.message);
    return agent.sessions.map((session) => session.agent_session_id);
  };
  assert.deepEqual(sessionIds(b.call('project', 'folders', other, '--refresh')), [original]);
  assert.deepEqual(sessionIds(b.call('project', 'folders', work, '--refresh')), []);
  assert(b.call('project', 'folders').folders.length);
  assert(b.call('agent', 'git', helper.agent_id));
  const history = b.call('project', 'history', known, '--refresh');
  assert.deepEqual(sessionIds(history), [original]);
  const command = [
    'session',
    'adopt',
    '--project',
    known,
    '--agent',
    helper.agent_id,
    '--native-id',
    original,
  ];
  assert.throws(() => b.call(...command));
  const adopted = b.call(...command, '--released-by-owner');
  await until(() => b.call('session', 'show', adopted.session_id).status === 'idle', 20);
  assert.equal(b.call(...command, '--released-by-owner').session_id, adopted.session_id);
  const mark = b.call('session', 'mark', adopted.session_id, '--title', 'Recovered', '--pinned', 'true');
  assert(mark.title === 'Recovered' && mark.pinned);
  assert(b.call('progress'));
  const released = b.call('session', 'handback', adopted.session_id);
  assert(released.released && released.agent_session_id === original);
  console.log('PASS exact project history, repeat adoption and handback');
  step = 'ACP registration';
  const prepared = b.call('agent', 'prepare', 'pi', '--project', b.project, '--profile', b.profile);
  assert(prepared.agent_id);
  step = 'workspace write';
  b.call('agent', 'workspace', prepared.agent_id, '--mode', 'shared');
  step = 'workspace read';
  assert.equal(b.call('agent', 'workspace', prepared.agent_id).workspace_mode, 'shared');
  step = 'receiver run verification';
  // The only pi-acp in PATH is a copy of hmesh-fixture.
  assert.equal(realpathSync.native(prepared.adapter_path), realpathSync.native(join(bin, 'pi-acp' + ext)));
  const verification = b.call(
    'agent',
    'verify',
    prepared.agent_id,
    '--allow-model',
    '--prompt',
    'fixture:reply',
  );
  await until(
    () => b.call('task', 'show', verification.task_id).status === 'SUCCEEDED',
    20,
    'fixture verification failed',
  );
  b.call('native', 'receive', prepared.agent_id, 'enable');
  assert(b.call('agent', 'status', 'pi').receivers.some((r) => r.enabled));
  step = 'tool permission';
  const session = b.call(
    'session',
    'open',
    '--agent',
    prepared.agent_id,
    '--message',
    'fixture:permission',
  );
  const permission = await until(
    () => b.call('inbox').items.find((r) => r.kind === 'permission'),
    12,
    'missing tool approval',
  );
  assert.equal(permission.id, 'permission:' + session.session_id);
  assert.throws(() => b.call('inbox', 'approve', permission.id));
  assert.throws(() => b.call('inbox', 'approve', permission.id, '--key', 'stale'));
  b.call('inbox', 'reject', permission.id, '--key', permission.key);
  await until(() => !b.call('inbox').items.some((r) => r.kind === 'permission'), 8, 'stale tool approval');
  step = 'managed session sharing';
  b.live('device', a.id, 'enable');
  b.call('session', 'share', session.session_id, '--peer', a.id, '--read-history');
  assert(JSON.stringify(b.call('session', 'shares', a.id)).includes(session.session_id));
  b.call('session', 'unshare', session.session_id, '--peer', a.id);
  assert(!JSON.stringify(b.call('session', 'shares', a.id)).includes(session.session_id));
  b.call('session', 'close', session.session_id);
  b.call('native', 'receive', prepared.agent_id, 'disable');
  console.log('PASS ACP verify, enable, tool approval, managed session share and unshare');
  for (const n of [a, b]) {
    step = 'detach ' + n.kind;
    const plan = n.call('integrations', 'detach', n.kind);
    const done = n.call('integrations', 'detach', n.kind, '--confirm', plan.confirm);
    assert(done.detached);
    assert(
      !existsSync(n.installed.config) || !readFileSync(n.installed.config, 'utf8').includes(n.profile),
    );
    console.log('PASS detach ' + n.kind);
  }
} catch (e) {
  console.log(
    'FAILED',
    step,
    e.name,
    e.message.slice(0, 155),
    e.stack
      .split('\n')
      .filter((s) => s.includes('management-smoke.mjs'))
      .slice(-2),
  );
  process.exitCode = 1;
} finally {
  await cleanup();
  rmSync(base, { force: true, recursive: true });
}
