
export const name = 'harnessmesh-native-observer';
export const inject = ['sessions'];

export function apply(ctx) {
  ctx.on('session/event', (session, event) => {
    const folder = session.header?.cwd;
    if (event.type === 'turn/start' || event.type === 'turn/end') {
      emit(session.id, event.type === 'turn/start' ? 'working' : 'done', folder);
    } else if (event.type === 'assistant/message' || event.type === 'assistant/attempt') {
      if (!Number.isFinite(event.time) || !Number.isSafeInteger(event.seq)) return;
      if (event.type === 'assistant/attempt' && !event.data.usage) return;
      const source = event.data.usage ?? {};
      const sample = {event_id:String(event.seq), at:Math.floor(event.time / 1000),
        model:modelId(event.data.message?.model), tokens:usage(source.inputTokens, source.outputTokens, source.totalTokens, source.cacheReadTokens, source.cacheWriteTokens)};
      const blocks = config.content && Array.isArray(event.data.message?.content) ? event.data.message.content : [];
      emit(session.id, 'working', folder, sample, blocks.findLast(block => block.type === 'text')?.text);
    }
  });
}
