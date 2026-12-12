// Minimal loopback Responses stream shared by the CLI acceptance tests.
import { randomUUID } from 'node:crypto';

export function sse(res, item) {
  const response = {
    id: 'resp_' + randomUUID(),
    object: 'response',
    model: 'gpt-5.4',
    status: 'completed',
    output: [item],
    usage: { input_tokens: 12, output_tokens: 5, total_tokens: 17 },
  };
  const events = [
    { type: 'response.created', response: { ...response, output: [], status: 'in_progress' } },
    {
      type: 'response.output_item.added',
      output_index: 0,
      item: { ...item, ...(item.type === 'message' ? { content: [] } : { arguments: '' }) },
    },
    item.type === 'message'
      ? { type: 'response.output_text.delta', output_index: 0, content_index: 0, delta: item.content[0].text }
      : {
          type: 'response.function_call_arguments.delta',
          output_index: 0,
          item_id: item.id,
          delta: item.arguments,
        },
    { type: 'response.output_item.done', output_index: 0, item },
    { type: 'response.completed', response },
  ];
  res.writeHead(200, { 'content-type': 'text/event-stream' });
  for (const event of events) res.write('event: ' + event.type + '\ndata: ' + JSON.stringify(event) + '\n\n');
  res.end();
}
