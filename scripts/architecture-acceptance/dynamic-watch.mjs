import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';
import { assert, until } from '../acceptance/common.mjs';

// Keep one real native MCP connection open across grant and reachability changes.
export async function watchDirectory(node, query) {
  const child = spawn(node.mesh.binary, ['--data-dir',node.dir,'mcp','--profile',node.profile],
    { stdio: ['pipe','pipe','ignore'], windowsHide:true });
  const responses = new Map();
  const notices = [];
  const frames = createInterface({ input:child.stdout });
  frames.on('line', line => {
    const frame = JSON.parse(line);
    if (frame.id) responses.set(frame.id,frame);
    if (frame.params?.logger === 'harnessmesh.directory') notices.push(frame.params.data);
  });
  const send = frame => child.stdin.write(JSON.stringify({jsonrpc:'2.0',...frame})+'\n');
  const tool = async (id,args) => {
    send({id,method:'tools/call',params:{name:'mesh_watch',arguments:args}});
    const frame = await until(()=>responses.get(id),15,'Directory watch did not respond');
    assert(frame.result?.isError === false,'Directory watch failed');
    return frame.result.structuredContent;
  };
  const stop = () => child.stdin.end();
  try {
    send({id:1,method:'initialize',params:{protocolVersion:'2025-06-18',capabilities:{},clientInfo:{name:'directory-test',version:'1'}}});
    send({method:'notifications/initialized'});
    const initial = await tool(2,{action:'subscribe',query});
    return {
      initial,
      async change(label, predicate) {
        return until(() => {
          while (notices.length) {
            const notice = notices.shift();
            if (predicate(notice)) return notice;
          }
        }, 20, `Missing directory change notification: ${label}`);
      },
      async unsubscribe() {
        assert((await tool(3,{action:'unsubscribe'})).subscribed===false,'Unsubscribe failed');
      },
      stop,
    };
  } catch (error) { stop(); throw error; }
}
