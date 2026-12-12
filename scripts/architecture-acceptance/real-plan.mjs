import { randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { isAbsolute, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { assert, atomicJson, Mesh, readJson, UUID } from '../acceptance/common.mjs';
import { EVIDENCE_PATH } from './capture.mjs';

const RECIPE = 'windows-sdk-tests';
const PROJECT = 'architecture-sdk-test';
const SHA = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;
const HASH = /^[a-f0-9]{64}$/;

function uuid(value) {
  assert(UUID.test(value), 'Expected an explicit UUID');
  return value;
}
function flags(argv) {
  const output = {};
  for (let i = 0; i < argv.length; i += 2) {
    assert(/^--[a-z-]+$/.test(argv[i]) && argv[i + 1] && !Object.hasOwn(output, argv[i]), 'Invalid plan flags');
    output[argv[i]] = argv[i + 1];
  }
  return output;
}
function selected(directory, target) {
  const node = directory.nodes.find(n => n.node_id === uuid(target));
  const candidates = node?.candidates.filter(candidate => candidate.selection && ['ready', 'queued'].includes(candidate.state));
  assert(candidates?.length === 1 && candidates[0].requires_approval, 'Expected one owner-selected candidate with executor approval');
  return candidates[0];
}
function query(commit, sdk, revision) {
  assert(SHA.test(commit) && /^10\.0\.\d+\.\d+$/.test(sdk) && Number.isInteger(revision) && revision >= 1, 'Expected Git commit, complete Windows SDK version, and recipe revision');
  return {
    operation: 'test', project_ref: PROJECT, requirements: {
      os: 'windows', toolchain: { key: 'windows-sdk', version: sdk }, git_commit: commit,
      recipe: { key: RECIPE, revision }, artifact_kind: 'test-evidence',
    },
  };
}

function configure({ fixture, source, agent, project, sdkRoot, version, revision }) {
  assert(['B', 'C'].includes(fixture.role) && /^[a-zA-Z0-9._-]+$/.test(project)
    && Number.isInteger(revision) && revision >= 1 && revision <= 10_000, 'Expected a dedicated fixture, project and supported recipe revision');
  assert(realpathSync(fixture.owner) === fixture.owner && ['checker', 'journal', 'gate'].every(k => resolve(fixture[k]) === join(fixture.owner,
    { checker: 'checker.mjs', journal: 'runner.ndjson', gate: 'allow-run' }[k])), 'Runner paths must stay under the fixture owner directory');
  const recipe = { recipe_id: RECIPE, revision };
  const config = {
    card: { reference: recipe, agent_id: uuid(agent), project_id: project, checker_sha256: fixture.checker_sha256 },
    runner: process.execPath, checker: fixture.checker, runner_args: [], checker_args: [fixture.journal, fixture.gate],
  };
  if (sdkRoot) {
    assert(isAbsolute(sdkRoot) && /^10\.0\.\d+\.\d+$/.test(version), 'Expected a reviewed local SDK root and exact version');
    config.toolchain_probe = { key: 'windows-sdk', version, sdk_root: sdkRoot };
  }
  const peer = `peer="${uuid(source)}"\n`;
  const grant = `${peer}agent="${agent}"\nproject="${project}"\n`;
  const policy = `[[patch_imports]]\n${grant}\n[[artifact_exports]]\n${grant}paths=["${EVIDENCE_PATH}"]\n\n[[test_recipe_grants]]\n${peer}recipe={recipe_id="${RECIPE}",revision=${revision}}\n`;
  const recipeFile = join(fixture.owner, `recipe-${revision}.json`);
  const policyFile = join(fixture.owner, `policy-${revision}.toml`);
  assert(!existsSync(recipeFile) && !existsSync(policyFile), 'Refusing to overwrite the approved fixture files');
  atomicJson(recipeFile, config);
  writeFileSync(policyFile, policy, { flag: 'wx', mode: 0o600 });
  return { recipe_file: recipeFile, policy_file: policyFile, required_logical_ref: PROJECT, required_artifact: EVIDENCE_PATH };
}

function draft(f) {
  const candidate = selected(readJson(f['--directory']), f['--target']);
  const selection = candidate.selection;
  const requested = selection.query.requirements;
  const validated = query(requested.git_commit, requested.toolchain?.version, requested.recipe?.revision);
  assert(selection.query.operation === validated.operation && selection.query.project_ref === validated.project_ref
    && requested.os === validated.requirements.os && requested.toolchain?.key === validated.requirements.toolchain.key
    && requested.recipe?.key === validated.requirements.recipe.key && requested.artifact_kind === validated.requirements.artifact_kind,
  'Selected candidate does not satisfy the fixed acceptance query');
  const request_id = f['--request'] ? uuid(f['--request']) : randomUUID();
  const value = {
    request_id, node_id: candidate.node_id, agent_id: candidate.agent_id, project: candidate.project_id,
    goal: 'Run the approved Windows SDK acceptance fixture in the isolated workspace.',
    git_version: { mode: 'pinned', commit: requested.git_commit },
    test_recipe: { recipe_id: requested.recipe.key, revision: requested.recipe.revision },
    network: { selection },
  };
  if (f['--review']) {
    const review = readJson(f['--review']);
    assert(['frozen', 'preview'].includes(review.state) && review.input_patch?.base_commit === requested.git_commit
      && review.input_patch?.paths?.join() === 'src/answer.txt' && HASH.test(review.input_patch?.sha256),
    'Expected one reviewed fixture path and matching Git version');
    value.input_patch = review.input_patch;
  }
  return value;
}

function approve(f) {
  const mesh = new Mesh(f['--binary'], f['--node']);
  const request = readJson(f['--draft']);
  const record = mesh.call(['task', 'show', uuid(request.request_id)]);
  const local = mesh.call(['node', 'show']);
  assert(local.node_id === request.node_id && record.target_node_id === request.node_id && record.agent_id === request.agent_id
    && record.project_id === request.project && record.task_id === request.request_id
    && record.origin_node_id === uuid(f['--source'])
    && record.request.git_version?.commit === request.git_version.commit
    && record.request.test_recipe?.recipe_id === RECIPE
    && record.request.test_recipe.revision === request.test_recipe.revision
    && record.request.input_patch?.sha256 === request.input_patch?.sha256
    && record.status === 'PENDING_APPROVAL' && record.last_attempt_id == null, 'Task does not match the exact fixed pending draft');
  return mesh.call(['task', 'approve', record.task_id]);
}

function fault(f) {
  const mesh = new Mesh(f['--binary'], f['--node']);
  const dir = join(mesh.nodeDir, 'acceptance-faults');
  const mode = f['--kind'];
  assert(['isolate', 'drop'].includes(mode) && ['arm', 'clear'].includes(f['--action']), 'Unknown fault');
  const target = uuid(f['--target']);
  if (mode === 'isolate') {
    assert(mesh.call(['peers', 'list']).some(p => p.status === 'trusted' && p.card.node_id === target), 'Expected paired test peer');
  }
  const node = mesh.call(['node', 'show']);
  assert(node.name.startsWith('architecture-test-'), 'Faults are restricted to explicitly named acceptance nodes');
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  const marker = join(dir, `${mode}-${target}.armed`);
  if (f['--action'] === 'arm') writeFileSync(marker, 'three-host acceptance run\n', { flag: 'wx', mode: 0o600 });
  else rmSync(marker, { force: true });
  return { node_id: node.node_id, fault: mode, fault_target: target, action: f['--action'], at_ms: Date.now() };
}

const [command, ...args] = process.argv.slice(2);
const f = flags(args);
let value;
switch (command) {
  case 'query': value = query(f['--commit'], f['--sdk-version'], Number(f['--revision'] ?? 1)); break;
  case 'executor-config':
    value = configure({ fixture: readJson(f['--fixture']), source: f['--source'], agent: f['--agent'], project: f['--project'],
      sdkRoot: f['--sdk-root'], version: f['--sdk-version'], revision: Number(f['--revision'] ?? 1) });
    break;
  case 'draft': value = draft(f); break;
  case 'approve': value = approve(f); break;
  case 'fault': value = fault(f); break;
  default: throw new Error('Use query, executor-config, draft, approve, or fault');
}
console.log(JSON.stringify(value, null, 2));
