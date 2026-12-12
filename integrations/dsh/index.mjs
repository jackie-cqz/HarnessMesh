// Cordis plugin for an explicitly selected live Web session. No history restore.
import { realpathSync } from 'node:fs';
import { createRequire } from 'node:module';
import { pathToFileURL } from 'node:url';
import { connect, hostConfig, packageVersion, sameDirectory } from './bridge.mjs';

export const name = 'harnessmesh-native-host';
export const inject = ['agents', 'sessions', 'tools'];

export async function apply(ctx) {
  const config = hostConfig(import.meta.url);
  if (!config?.session) return;
  const launcher = realpathSync(process.argv[1]);
  config.version = packageVersion(launcher, '@deepseek-ai/dsh');
  if (config.version !== '0.2.2-rc.5') return;
  // Use the same message factory as this particular DSH installation.
  const llm = createRequire(launcher).resolve('@deepseek-ai/dsh-llm');
  const { createUserMessage } = await import(pathToFileURL(llm));
  if (typeof createUserMessage === 'function') {
    wireDsh(ctx, config, createUserMessage, (host) => connect(config, host));
  }
}

export function wireDsh(ctx, config, createUserMessage, attach) {
  let bridge, owner;
  const session = config.session;
  if (!session || !ctx.tools?.guard) return;
  const owned = (agent) =>
    !!agent &&
    agent === ctx.agents.get(session) &&
    agent.id === session &&
    agent.session?.id === session &&
    sameDirectory(agent.session.header?.cwd, config.cwd);
  function launch(agent) {
    if (!owned(agent) || owner === agent) return;
    bridge?.close();
    owner = agent;
    bridge = attach({
      session,
      title: 'DeepSeek Harness',
      idle: () => owned(agent) && agent.status === 'idle' && agent.inbox?.hasPending === false,
      dispatch: (request_id, text) => {
        const message = createUserMessage({
          source: { kind: 'harnessmesh', request_id },
          content: [{ type: 'text', text }],
        });
        bridge.active.message = message.id;
        // followup enqueues the message. Wait for the native claim below.
        agent.followup(message);
      },
    });
  }
  function release() {
    bridge?.close();
    owner = bridge = undefined;
  }
  // Register a final denial without changing ordinary user turns or other agents.
  ctx.tools.guard(({ agent }) =>
    agent === owner && bridge?.active ? 'HarnessMesh remote turns cannot use local tools.' : undefined
  );
  ctx.effect(() => release);
  ctx.on('agent/created', ({ agent }) => launch(agent), { global: true });
  ctx.on(
    'agent/disposed',
    ({ agent }) => {
      if (owner === agent) release();
    },
    { global: true }
  );
  ctx.on(
    'agent/inbox/claimed',
    ({ agent, message, turn }) => {
      const a = bridge?.active;
      if (!a || agent !== owner) return;
      if (a.message !== message?.id || turn !== a.turn || !owned(agent)) {
        a.mixed = true;
        return;
      }
      bridge.started(turn);
    },
    { global: true }
  );
  ctx.on(
    'session/event',
    (current, { type, data }) => {
      const a = bridge?.active;
      if (!a || current !== owner?.session) return;
      if (type === 'turn/start' && Number.isSafeInteger(data.turn) && data.turn > 0) {
        if (a.turn && a.turn !== data.turn) a.mixed = true;
        else a.turn = data.turn;
      }
      if (!a.turn || data.turn !== a.turn) return;
      if (type === 'assistant/message' && a.turn_id) {
        a.answer = data.message?.content
          ?.filter((part) => part.type === 'text')
          .map((part) => part.text)
          .join('\n');
      }
      if (type === 'turn/end') {
        if (!owned(owner)) a.mixed = true;
        const reason = data.reason?.kind;
        bridge.finish(
          reason === 'completed' ? 'completed' : reason === 'aborted' ? 'cancelled' : 'failed',
          a.answer
        );
      }
    },
    { global: true }
  );
  launch(ctx.agents.get(session));
}
