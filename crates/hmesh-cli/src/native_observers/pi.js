
export default function observePi(pi) {
  const sendState = state => (_event, ctx) => emit(ctx.sessionManager.getSessionId(), state, ctx.cwd);
  pi.on('agent_start', sendState('working'));
  pi.on('agent_end', sendState('done'));
  pi.on('turn_end', (event, ctx) => {
    const message = event.message;
    if (message?.role !== 'assistant' || !Number.isFinite(message.timestamp)) return;
    const session = ctx.sessionManager.getSessionId();
    const entry = ctx.sessionManager.getBranch().findLast(item => item.type === 'message' &&
      item.message.role === 'assistant' && item.message.timestamp === message.timestamp);
    const source = message.usage ?? {};
    if (message.stopReason === 'error' && !source.totalTokens) return;
    const nano = Number.isFinite(source.cost?.total) ? count(Math.round(source.cost.total * 1e9)) : undefined;
    const sample = {
      event_id:stable(event.messageEntryId ?? entry?.id ?? message.timestamp), at: Math.floor(message.timestamp / 1000),
      model:modelId(message.model), tokens:usage(source.input, source.output, source.totalTokens, source.cacheRead, source.cacheWrite),
      cost:nano === undefined ? undefined : {currency:'USD', nano_amount:nano},
    };
    const note = config.content ? message.content?.findLast(block => block.type === 'text')?.text : undefined;
    emit(session, 'working', ctx.cwd, sample, note);
  });
}
