import { appendFileSync, existsSync, lstatSync, readFileSync } from 'node:fs';
import { isAbsolute } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

// Fixed, owner-reviewed runner. No subprocesses or network I/O.
const [journal, gate] = process.argv.slice(2);
if (process.argv.length > 4 || [journal, gate].some(p => p && !isAbsolute(p))) {
  throw new Error('Expected absolute evidence and gate paths');
}
const invocation = { pid: process.pid, at: Date.now() };
const record = (phase, details = {}) => {
  if (journal) appendFileSync(journal, JSON.stringify({ ...invocation, phase, time: Date.now(), ...details }) + '\n');
};
record('started');
if (gate) {
  const expires = Date.now() + 120_000;
  while (!existsSync(gate) && Date.now() < expires) await delay(100);
  if (!existsSync(gate)) {
    record('gate_expired');
    process.exit(124);
  }
}

function exactContents(path, expected) {
  try {
    return lstatSync(path).isFile() && readFileSync(path, 'utf8') === expected;
  } catch {
    return false;
  }
}

const checks = {
  'answer-is-corrected': exactContents('src/answer.txt', '42\n'),
  'unselected-file-is-unchanged': exactContents('src/local-note.txt', 'base-note\n'),
  'tested-commit-is-the-base': exactContents('src/branch-marker.txt', 'base-commit\n'),
};
const failures = Object.entries(checks).filter(([, passed]) => !passed).map(([name]) => name);
const report = { tests: { total: Object.keys(checks).length, failed: failures.length }, failures };
const exit_code = failures.length ? 1 : 0;
record('completed', { ...report, exit_code });
console.log(JSON.stringify(report));
process.exitCode = exit_code;
