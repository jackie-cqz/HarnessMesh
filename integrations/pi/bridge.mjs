// The host invokes only a local, explicitly configured executable. No peer
// supplies an executable name, path, CLI option, or environment variable.
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  closeSync,
  existsSync,
  fsyncSync,
  mkdirSync,
  openSync,
  readFileSync,
  realpathSync,
  writeFileSync,
} from 'node:fs';
import { dirname, isAbsolute, join } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';

export const uuid = /^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/i;
const hash = (text) => createHash('sha256').update(text).digest('hex');

export function hostConfig(url) {
  try {
    return loadConfig(url);
  } catch {
    return undefined;
  }
}

function loadConfig(url) {
  const file = join(dirname(fileURLToPath(url)), 'hmesh.config.json');
  const env = existsSync(file) ? JSON.parse(readFileSync(file, 'utf8')) : process.env;
  const {
    HMESH_BINARY: binary,
    HMESH_DATA_DIR: node,
    HMESH_PROJECT_DIR: cwd,
    HMESH_PROJECT: project,
    HMESH_PROFILE: profile,
  } = env;
  if (
    ![binary, node, cwd].every((v) => typeof v === 'string' && isAbsolute(v)) ||
    !uuid.test(profile) ||
    typeof project !== 'string' ||
    !project ||
    project.startsWith('-')
  )
    return;
  const enabled = String(env.HMESH_RETURN_MODES || '').split(',');
  return {
    binary: realpathSync(binary),
    node: realpathSync(node),
    cwd: realpathSync(cwd),
    project,
    profile,
    binding: env.HMESH_PLUGIN_BINDING,
    content: env.HMESH_RETURN_TEXT === '1',
    session: env.HMESH_SESSION_ID,
    modes: ['notify', 'deliver_result', 'wake_origin'].filter((mode) => enabled.includes(mode)),
  };
}

export function packageVersion(start, name) {
  if (!start || !existsSync(start)) return;
  for (let dir = dirname(realpathSync(start)); dir !== dirname(dir); dir = dirname(dir)) {
    const manifest = join(dir, 'package.json');
    if (existsSync(manifest)) {
      const pack = JSON.parse(readFileSync(manifest, 'utf8'));
      if (pack.name === name && typeof pack.version === 'string') return pack.version;
    }
  }
}

export function sameDirectory(left, right) {
  try {
    return realpathSync(left) === realpathSync(right);
  } catch {
    return false;
  }
}

// Intent is durable *before* the host can receive anything. Never persist
// prompts, result text or credentials in the local deduplication journal.
function writeRecord(path, value) {
  const fd = openSync(path, 'wx', 0o600);
  try {
    writeFileSync(fd, JSON.stringify(value));
    fsyncSync(fd);
  } finally {
    closeSync(fd);
  }
  if (process.platform !== 'win32') {
    const dir = openSync(dirname(path), 'r');
    try {
      fsyncSync(dir);
    } finally {
      closeSync(dir);
    }
  }
}

export class HostBridge {
  constructor(config, host, send, dispose = () => {}) {
    this.config = config;
    this.host = host;
    this.send = send;
    this.dispose = dispose;
    this.closed = false;
    this.paused = false;
    this.dir = join(config.node, 'native-host-intents', config.profile);
    mkdirSync(this.dir, { mode: 0o700, recursive: true });
  }
  busy() {
    return !!this.active || this.paused || !this.host.idle();
  }
  state() {
    if (!this.closed) this.send({ type: 'state', busy: this.busy() });
  }
  receive(frame) {
    if (this.closed || !frame) return;
    if (frame.type === 'reply') return this.host.reply?.(frame);
    if (frame.type === 'registered') {
      if (!uuid.test(frame.session_ref) || (this.ref && this.ref !== frame.session_ref)) return this.close();
      this.ref = frame.session_ref;
      return;
    }
    if (!uuid.test(frame.request_id)) return;
    const { type, request_id: id, message, source } = frame;
    if (type === 'result') return this.deliver(frame);
    if (type === 'withdrawn') {
      if (this.offer?.request_id === id) this.offer = undefined;
      return;
    }
    if (type === 'cancel') {
      if (
        this.active?.request_id === id &&
        !this.active.returning &&
        this.active.turn_id &&
        !this.active.mixed
      )
        this.host.cancel?.();
      return;
    }
    if (type !== 'offer' && type !== 'execute') return;
    if (this.active?.request_id === id) return;
    const busy = () => this.send({ type: 'busy', request_id: id });
    if (
      typeof message !== 'string' ||
      !message.trim() ||
      Buffer.byteLength(message) > 65536 ||
      typeof source !== 'string' ||
      !source ||
      source.length > 512
    )
      return;
    if (type === 'offer') {
      if (this.busy() || (this.offer && this.offer.request_id !== id)) return busy();
      this.offer = { request_id: id, source, message };
      this.send({ type: 'claim', request_id: id });
      return;
    }
    if (this.offer?.request_id !== id) return;
    const offered = this.offer;
    this.offer = undefined;
    if (message !== offered.message || source !== offered.source || this.busy()) return busy();
    const record = join(this.dir, id);
    try {
      // An existing record, including a partial write or an unacknowledged
      // execution, must never trigger another model call after a restart.
      writeRecord(record, {
        session: hash(this.host.session),
        digest: hash(JSON.stringify([source, message])),
      });
      this.active = { request_id: id, record };
      const content = '[HarnessMesh · ' + JSON.stringify(source) + ' · ' + id + ']\n' + message;
      this.host.dispatch(id, content);
    } catch {
      // An exception here may be after the host started. Do not report busy,
      // which means known not dispatched. Leave reconciliation to the daemon.
      this.close();
    }
  }
  // A result may be retried after a dropped ACK. Only a proof for this same
  // session, event, mode, request and payload can resolve an earlier intent.
  deliver({ request_id, event_id, mode, session_ref, text }) {
    if (
      !this.ref ||
      session_ref !== this.ref ||
      !uuid.test(event_id) ||
      !this.host.modes?.includes(mode) ||
      !this.host.bound()
    )
      return;
    if (
      text !== undefined &&
      text !== null &&
      (!this.config.content || typeof text !== 'string' || Buffer.byteLength(text) > 65536)
    )
      return;
    const event = { request_id, event_id, mode };
    const file = join(this.dir, 'result-' + event_id);
    const digest = hash(JSON.stringify([this.host.session, session_ref, event, text ?? null]));
    try {
      if (existsSync(file)) {
        if (!existsSync(file + '.ack')) return;
        const saved = JSON.parse(readFileSync(file + '.ack', 'utf8'));
        const proof = saved.proof;
        if (
          saved.digest !== digest ||
          proof?.type !== 'result_ack' ||
          proof.request_id !== request_id ||
          proof.event_id !== event_id ||
          proof.mode !== mode
        )
          return;
        // A local journal is evidence for this event, never a source of
        // arbitrary commands or additional bridge fields.
        const frame = { type: 'result_ack', ...event };
        if (mode === 'wake_origin') {
          if (!proof.turn_id || typeof proof.turn_id !== 'string' || proof.turn_id.length > 256) return;
          frame.turn_id = proof.turn_id;
        }
        this.send(frame);
        return;
      }
      if (this.busy() || this.offer) return this.send({ type: 'result_deferred', ...event });
      writeRecord(file, { digest });
      const ack = (turn_id) => {
        if (this.closed || !this.host.bound()) return;
        const proof = { type: 'result_ack', ...event, ...(turn_id ? { turn_id } : {}) };
        writeRecord(file + '.ack', { digest, proof });
        this.send(proof);
      };
      if (mode === 'wake_origin') {
        this.active = { request_id, event_id, returning: ack };
        this.host.wake(event);
      } else if (mode === 'notify') {
        this.host.notify(event);
        ack();
      } else if (this.host.append(event, text)) {
        ack();
      }
    } catch {
      // No definitive host proof. Never repeat the append/wake on retry.
      this.close();
    }
  }
  started(turn) {
    const a = this.active;
    if (!a || this.closed || a.turn_id || !turn) return;
    a.turn_id = String(turn);
    try {
      if (a.returning) return a.returning(a.turn_id);
      writeRecord(a.record + '.started', { turn_id: a.turn_id });
      this.send({ type: 'started', request_id: a.request_id, turn_id: a.turn_id });
    } catch {
      this.close();
    }
  }
  finish(type, text) {
    const a = this.active;
    this.active = undefined;
    if (!a || this.closed) return;
    if (!a.turn_id || a.mixed) return this.close();
    try {
      const event = { type, request_id: a.request_id, turn_id: a.turn_id };
      writeRecord(a.record + '.end', event);
      if (type === 'cancelled') this.paused = true;
      if (type === 'completed' && this.config.content && typeof text === 'string') {
        // Never cut through a UTF-8 code point.
        event.text = Array.from(text).slice(0, 16000).join('');
      }
      this.send(event);
      this.state();
    } catch {
      this.close();
    }
  }
  close() {
    if (this.closed) return;
    this.closed = true;
    this.dispose();
  }
}

export function connect(config, host) {
  const id = host.session;
  if (!config.version || !id || typeof id !== 'string' || id.startsWith('-') || id.length > 256) return;
  const args = [
    '--data-dir',
    config.node,
    'native',
    'bridge',
    '--profile',
    config.profile,
    '--project',
    config.project,
    '--session',
    id,
  ];
  const env = Object.fromEntries(
    ['PATH', 'HOME', 'USERPROFILE', 'SystemRoot', 'TMP', 'TEMP', 'TMPDIR']
      .filter((key) => process.env[key])
      .map((key) => [key, process.env[key]])
  );
  const bridge = new HostBridge(
    config,
    host,
    (frame) => {
      if (child.stdin.writable) child.stdin.write(JSON.stringify(frame) + '\n');
    },
    () => {
      clearInterval(timer);
      lines.close();
      child.stdin.end();
    }
  );
  const child = spawn(config.binary, args, {
    cwd: config.cwd,
    env,
    windowsHide: true,
    stdio: ['pipe', 'pipe', 'ignore'],
  });
  const lines = createInterface({ input: child.stdout });
  child.on('error', () => bridge.close());
  child.stdin.on('error', () => bridge.close());
  child.once('exit', () => bridge.close());
  lines.on('line', (line) => {
    try {
      bridge.receive(JSON.parse(line));
    } catch {
      bridge.close();
    }
  });
  const timer = setInterval(() => bridge.state(), 5000);
  timer.unref();
  bridge.send({
    type: 'ready',
    binding: config.binding,
    version: config.version,
    title: host.title,
    busy: bridge.busy(),
    capabilities: ['wake', 'queue', 'report', ...(host.cancel ? ['cancel'] : []), ...(host.modes || [])],
  });
  return bridge;
}
