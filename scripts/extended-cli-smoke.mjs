// Opt-in real CLI checks. No global installation, user account or model key.
import assert from 'node:assert/strict';
import { spawn, execFile } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { until } from './acceptance/common.mjs';
import { sse } from './acceptance/responses.mjs';

const products = process.argv.slice(2);
assert(products.length && products.every(p => ['qoder','trae'].includes(p)),
  'Specify installed clients, e.g. node scripts/extended-cli-smoke.mjs qoder trae');
assert.equal(process.platform, 'darwin', 'The disposable client homes have only been checked on macOS');

async function check(product) {
  const home = realpathSync(mkdtempSync(join(tmpdir(), 'hmesh-cli-')));
  const cwd = join(home, 'project');
  const dir = join(home, 'node');
  const binary = resolve('target/debug/hmesh');
  const env = {
    PATH: process.env.PATH, HOME: home, USERPROFILE: home,
    XDG_CONFIG_HOME: join(home, 'config'), XDG_CACHE_HOME: join(home, 'cache'),
    XDG_DATA_HOME: join(home, 'data'), TRAE_HOME: join(home, '.trae', 'cli'),
    HTTP_PROXY: 'http://127.0.0.1:1', HTTPS_PROXY: 'http://127.0.0.1:1',
    NO_PROXY: 'localhost,127.0.0.1',
  };
  const args = ['--data-dir', dir, '--json'];
  const call = (program, argv, input) => new Promise((ok, fail) => {
    const child = execFile(program, argv, { cwd, env, timeout: 60000 }, (err, stdout) => {
      if (err) return fail(new Error('CLI failed: ' + program + ' (' + err.code + ')'));
      ok(stdout);
    });
    child.stdin.on('error', () => {});
    child.stdin.end(input);
  });
  const mesh = async (operation, input) => JSON.parse(await call(binary, [...args, ...operation], input));
  const probe = async () => (await mesh(['integrations', 'probe', product])).integrations[0];
  const verified = p => p.entries.flatMap(e => e.actions.filter(a => a.verified)
    .map(a => e.kind + '/' + a.action)).sort();
  let daemon, server;
  try {
    mkdirSync(cwd);
    await call('git', ['init', '--quiet']);
    await mesh(['init', '--name', 'isolated', '--port', '0']);
    daemon = spawn(binary, [...args, 'daemon', 'start'], { cwd, env, stdio: 'ignore' });
    await until(() => mesh(['daemon', 'status']).catch(() => null), 12);
    const project = (await mesh(['native', 'live', 'project', cwd])).project_id;
    const install = ['integrations', 'install', product];
    const { confirm } = await mesh(install);
    const installed = await mesh([...install, '--confirm', confirm]);
    const fragment = readFileSync(installed.file, 'utf8');
    const initial = await probe();
    const version = initial.client?.version;
    assert(version, 'Missing ' + product + ' executable');
    assert.deepEqual(verified(initial), []);
    if (product === 'qoder') {
      const service = JSON.parse(fragment).mcpServers.harnessmesh;
      await call('qoder', ['mcp', 'add-json', 'harnessmesh', JSON.stringify(service)]);
      const actual = await call('qoder', ['mcp', 'get', 'harnessmesh', '--json']);
      assert(actual.includes(installed.profile_id));
      assert.deepEqual(verified(await probe()), []);
      console.log(JSON.stringify({ product, version, mcp_import: true, wake_verified: false }));
      return;
    }

    const marker = randomUUID();
    const question = 'What was the marker in my first request?';
    let calls = 0;
    server = createServer(async (req, res) => {
      if (req.method !== 'POST' || req.url !== '/v1/responses') return res.writeHead(404).end();
      try {
        const chunks = [];
        for await (const c of req) chunks.push(c);
        const body = JSON.parse(Buffer.concat(chunks).toString());
        const context = JSON.stringify(body.input);
        calls++;
        const text = context.includes(question) ? (context.includes(marker) ? marker : 'lost') : 'ACK';
        sse(res, { id: 'msg_' + randomUUID(), type: 'message', role: 'assistant', status: 'completed',
          content: [{ type: 'output_text', text, annotations: [] }] });
      } catch { res.writeHead(400).end(); }
    });
    server.listen(0, '127.0.0.1');
    await once(server, 'listening');
    mkdirSync(env.TRAE_HOME, { recursive: true });
    const cfg = ['model = "gpt-5.4"', 'model_provider = "fixture"', '[model_providers.fixture]',
      'name = "fixture"', 'wire_api = "responses"',
      'base_url = "http://127.0.0.1:' + server.address().port + '/v1"', fragment].join('\n');
    writeFileSync(join(env.TRAE_HOME, 'traecli.toml'), cfg, { mode: 0o600 });
    const serverInfo = await call('traecli', ['mcp', 'get', 'harnessmesh', '--json']);
    assert(serverInfo.includes(installed.profile_id));
    const run = ['integrations', 'run', product, '--project', project, '--allow-model', '--request-id'];
    const receipts = [];
    let session, count;
    for (const prompt of ['Remember marker ' + marker + '. Only reply ACK.', question]) {
      const operation = [...run, randomUUID(), ...(session ? ['--resume', session] : [])];
      const reply = await mesh(operation, prompt);
      assert.equal(reply.status, 'completed');
      assert(reply.text === (session ? marker : 'ACK'), 'Missing session history');
      assert(reply.session_id && (!session || session === reply.session_id));
      session = reply.session_id;
      count = calls;
      const replay = await mesh(operation, prompt);
      assert.equal(replay.output_sha256, reply.output_sha256);
      assert.equal(calls, count);
      receipts.push(reply.request_id);
    }
    await assert.rejects(mesh([...run, randomUUID(), '--resume', randomUUID()], 'Unknown session'));
    assert.equal(calls, count);
    assert.deepEqual(verified(await probe()), ['cli/create','cli/report','cli/resume']);
    assert.deepEqual((await mesh(['native','live','list'])).sessions, []);
    console.log(JSON.stringify({ product, version, session, receipts, model: 'loopback',
      context_matches: true, no_fallback: true, no_replay: true, wake_verified: false }));
  } finally {
    if (server) { server.close(); server.closeAllConnections(); }
    if (daemon && daemon.exitCode === null && !daemon.signalCode) {
      const closed = once(daemon, 'close');
      daemon.kill();
      await closed;
    }
    rmSync(home, { recursive: true, force: true });
  }
}

for (const product of products) await check(product);
