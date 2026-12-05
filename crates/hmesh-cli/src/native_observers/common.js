import {spawn} from 'node:child_process';
import {createHash} from 'node:crypto';

const stable = value => createHash('sha256').update(String(value)).digest('hex');
const count = value => Number.isSafeInteger(value) && value >= 0 ? value : undefined;
const modelId = model => typeof model === 'string' && /^[\w./:\-]{1,120}$/.test(model) ? model : undefined;
const managed = process.env.HMESH_MANAGED_MCP || process.env.HMESH_SESSION_ID;
let writing = false;
const queue = [];

function emit(session, state, folder, sample, note) {
  if (managed || !session) return;
  const item = {session: stable(session), state, folder, sample, note: config.content ? note?.slice(0, 800) : undefined};
  if (queue.length < 256) queue.push(item);
  pump();
}

function pump() {
  if (writing || !queue.length) return;
  writing = true;
  const args = ['--data-dir', config.node, '--json', 'native', 'observe', config.profile];
  if (config.installation) args.push('--installation', config.installation);
  const child = spawn(config.binary, args, {
    stdio: ['pipe', 'ignore', 'ignore'], windowsHide: true, timeout: 15000,
  });
  child.on('error', () => {});
  child.stdin.on('error', () => {});
  child.stdin.end(JSON.stringify(queue.shift()));
  child.once('close', () => { writing = false; pump(); });
}

function usage(input, output, total, read, write) {
  const [uncached, cacheRead, cacheWrite] = [input, read, write].map(count);
  const gross = [uncached, cacheRead, cacheWrite].every(value => value !== undefined)
    ? count(uncached + cacheRead + cacheWrite) : undefined;
  return {input_tokens:gross ?? uncached, output_tokens:count(output), total_tokens:count(total),
    cached_read_tokens:cacheRead, cached_write_tokens:cacheWrite, input_includes_cached_read:gross !== undefined};
}
