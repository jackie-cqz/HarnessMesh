import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, lstatSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { isAbsolute, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { assert } from '../acceptance/common.mjs';

const here = fileURLToPath(new URL('.', import.meta.url));
const files = ['src/answer.txt', 'src/local-note.txt', 'src/branch-marker.txt'];
const gitEnv = { ...process.env };
for (const key of Object.keys(gitEnv)) {
  if (key.startsWith('GIT_')) delete gitEnv[key];
}
Object.assign(gitEnv, {
  GIT_CONFIG_NOSYSTEM: '1',
  GIT_CONFIG_GLOBAL: process.platform === 'win32' ? 'NUL' : '/dev/null',
  GIT_AUTHOR_NAME: 'HarnessMesh Acceptance', GIT_AUTHOR_EMAIL: 'acceptance@example.invalid',
  GIT_COMMITTER_NAME: 'HarnessMesh Acceptance', GIT_COMMITTER_EMAIL: 'acceptance@example.invalid',
  GIT_AUTHOR_DATE: '2026-01-01T00:00:00Z', GIT_COMMITTER_DATE: '2026-01-01T00:00:00Z',
});

export function git(project, ...args) {
  const result = spawnSync('git', ['-c', 'core.autocrlf=false', '-c', 'core.filemode=false', '-c', 'commit.gpgsign=false', '-c', 'init.defaultBranch=main', ...args], {
    cwd: project, env: gitEnv, encoding: 'utf8', timeout: 15_000, windowsHide: true,
  });
  assert(result.status === 0, `Git fixture command failed (${args[0]})`);
  return result.stdout;
}

function digest(data) {
  return createHash('sha256').update(data).digest('hex');
}

export function snapshot(project) {
  assert(isAbsolute(project), 'Expected an absolute fixture project directory');
  const fileHashes = Object.fromEntries(files.map(file => {
    const path = join(project, file);
    assert(lstatSync(path).isFile(), 'Expected a regular fixture file');
    return [file, digest(readFileSync(path))];
  }));
  const head = git(project, 'rev-parse', 'HEAD').trim();
  const worktree = digest(git(project, 'status', '--porcelain=v1', '-z', '--untracked-files=all'));
  return { head, worktree, files: fileHashes };
}

export function prepare(root, role, missingCommit = false) {
  assert(isAbsolute(root), 'Expected an absolute, unused fixture directory');
  assert(['A', 'B', 'C'].includes(role) && (!missingCommit || role === 'C'), 'Invalid fixture role');
  // Deliberately refuse an existing directory, including a preexisting checkout.
  mkdirSync(root, { mode: 0o700 });
  const project = join(root, 'project');
  const owner = join(root, 'owner');
  mkdirSync(project);
  mkdirSync(owner);
  mkdirSync(join(project, 'src'));
  const checker = join(owner, 'checker.mjs');
  const journal = join(owner, 'runner.ndjson');
  const gate = join(owner, 'allow-run');
  copyFileSync(join(here, 'checker.mjs'), checker);
  writeFileSync(gate, '');
  const [answer, note, marker] = files.map(file => join(project, file));
  writeFileSync(answer, '41\n');
  writeFileSync(note, 'base-note\n');
  writeFileSync(marker, missingCommit ? 'unrelated-history\n' : 'base-commit\n');
  git(project, 'init', '--object-format=sha1');
  git(project, 'config', 'core.autocrlf', 'false');
  git(project, 'add', '--', ...files);
  git(project, 'commit', '-m', 'Baseline acceptance fixture');
  const base = git(project, 'rev-parse', 'HEAD').trim();
  const runner = spawnSync(process.execPath, [checker], { cwd: project, encoding: 'utf8', timeout: 15_000, windowsHide: true });
  assert(runner.status === 1, 'The unpatched baseline must fail');
  const baseline = JSON.parse(runner.stdout);
  assert(baseline.tests.total === 3 && baseline.tests.failed === (missingCommit ? 2 : 1), 'Unexpected baseline');
  if (role === 'A') {
    git(project, 'bundle', 'create', join(owner, 'base.bundle'), 'HEAD');
    writeFileSync(answer, '42\n');
    writeFileSync(note, 'do-not-transfer-this-local-note\n');
  } else {
    writeFileSync(marker, 'executor-normal-checkout\n');
    git(project, 'add', '--', files[2]);
    git(project, 'commit', '-m', 'Executor normal checkout');
  }
  return { role, project, owner, checker, journal, gate, base, checker_sha256: digest(readFileSync(checker)), baseline: { ...baseline, exit_code: runner.status }, initial: snapshot(project) };
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [command, path, role, flag] = process.argv.slice(2);
  let result;
  if (command === 'prepare' && process.argv.length <= 6 && (!flag || flag === '--missing-commit')) {
    result = prepare(path, role, flag === '--missing-commit');
  } else if (command === 'snapshot' && process.argv.length === 4) {
    result = snapshot(path);
  } else {
    throw new Error('Use prepare ABSOLUTE_NEW_DIR A|B|C [--missing-commit] or snapshot ABSOLUTE_PROJECT');
  }
  console.log(JSON.stringify(result, null, 2));
}
