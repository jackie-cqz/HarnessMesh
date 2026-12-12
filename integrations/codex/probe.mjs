// Read-only probe of a caller-selected *existing* Codex app-server socket.
// Loading a thread does not prove the original UI still owns the window.
import { realpathSync } from 'node:fs';
import { isAbsolute, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const unavailable = { host: 'unavailable', deliver_result: false, wake_origin: false, receive: 'poll' };
const uuid = /^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/i;

export async function inspectOrigin(call, id, project) {
  if (!uuid.test(id) || !isAbsolute(project)) return unavailable;
  let cursor;
  // Bound both work and wait time. Never search history for an absent target.
  for (let page = 0; page < 32; page++) {
    const batch = await call('thread/loaded/list', { cursor, limit: 64 });
    if (!Array.isArray(batch.data)) return unavailable;
    if (batch.data.includes(id)) {
      const { thread } = await call('thread/read', { threadId: id, includeTurns: false });
      if (
        thread?.id === id &&
        ['idle', 'active'].includes(thread.status?.type) &&
        realpathSync(thread.cwd) === realpathSync(project)
      ) {
        return { ...unavailable, host: thread.status.type };
      }
      return unavailable;
    }
    if (!batch.nextCursor || batch.nextCursor === cursor) break;
    cursor = batch.nextCursor;
  }
  return unavailable;
}

// Only explicit loopback WebSocket addresses are accepted. The probe never
// starts or resumes a thread. A connected app-server is not a UI guarantee.
export async function connectLocal(endpoint) {
  if (!/^ws:\/\/127\.0\.0\.1:[1-9]\d{0,4}$/.test(endpoint)) throw Error('Expected a loopback app-server');
  const socket = new WebSocket(endpoint);
  let pending,
    id = 0;
  function close() {
    const current = pending;
    pending = undefined;
    clearTimeout(timer);
    current?.reject(Error('App-server unavailable'));
    socket.close();
  }
  const timer = setTimeout(close, 8000);
  socket.onerror = socket.onclose = close;
  socket.onmessage = ({ data }) => {
    try {
      const frame = JSON.parse(data);
      if (!pending || frame.method || frame.id !== id) return;
      const call = pending;
      pending = undefined;
      if (frame.error) call.reject(Error('App-server declined request'));
      else call.resolve(frame.result);
    } catch {
      close();
    }
  };
  const send = (frame) => socket.send(JSON.stringify(frame));
  const call = (method, params) =>
    new Promise((resolve, reject) => {
      if (pending || socket.readyState !== WebSocket.OPEN) return reject(Error('App-server not ready'));
      pending = { resolve, reject };
      send({ id: ++id, method, params });
    });
  try {
    await new Promise((resolve, reject) => {
      pending = { reject };
      socket.onopen = () => {
        pending = undefined;
        resolve();
      };
    });
    await call('initialize', { clientInfo: { name: 'hmesh_probe', version: '1.0.0' }, capabilities: null });
    send({ method: 'initialized' });
    return { call, close };
  } catch (error) {
    close();
    throw error;
  }
}

async function probe(endpoint, id, project) {
  if (!uuid.test(id) || !isAbsolute(project)) return unavailable;
  const { call, close } = await connectLocal(endpoint);
  try {
    return await inspectOrigin(call, id, project);
  } finally {
    close();
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  let result;
  try {
    result = await probe(...process.argv.slice(2));
  } catch {
    result = unavailable;
  }
  console.log(JSON.stringify(result));
  if (result.host === 'unavailable') process.exitCode = 1;
}
