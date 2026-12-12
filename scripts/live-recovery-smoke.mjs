// Crash boundaries and offline revocation with real daemons and a controlled
// JSONL host. Only test directories are touched. No model calls.
import {strict as assert} from 'node:assert';
import {createHash,randomUUID} from 'node:crypto';
import {createServer} from 'node:net';
import {once} from 'node:events';
import {join} from 'node:path';
import {mkdirSync,writeFileSync} from 'node:fs';
import {setTimeout as delay} from 'node:timers/promises';
import {until} from './acceptance/common.mjs';
import {node,connect,grant,fixture,mcp,cleanup,verify} from './live-sessions-smoke.mjs';

async function freePort(){
  const server=createServer().listen(0,'127.0.0.1');
  await once(server,'listening');
  const {port}=server.address();
  await new Promise(resolve=>server.close(resolve));
  return port;
}
const digest=s=>createHash('sha256').update(s).digest('hex');
const receipt=(b,id)=>b.live('monitor').requests.find(r=>r.request_id===id);

try{
  const a=await node('Initiator','pi',await freePort());
  const b=await node('Executor','pi',await freePort());
  connect(a,b);
  a.call('native','scope',a.profile,'cross-computer','--discoverable');
  const src=fixture(a),other=fixture(a),target=fixture(b);
  const origin=(await src.next('registered')).session_ref;
  await other.next('registered');
  const ref=(await target.next('registered')).session_ref;
  await verify(b,ref,target);
  grant(a,b,ref);
  const card=()=>mcp(a,b,'find').sessions.find(s=>s.session_ref===ref);
  const send=async(mode='pull')=>{
    const request_id=randomUUID(),message='recovery-only';
    const op={action:'send',request_id,message,session_ref:ref,selection:card().selection};
    const correlation_id=randomUUID();
    src.send('dispatch',{correlation_id,node_id:b.id,op,mode});
    const reply=await src.next('reply');
    assert.equal(reply.correlation_id,correlation_id);
    assert.equal(reply.ok,true);
    return {request_id,turn_id:randomUUID()};
  };
  const claim=async body=>{
    await target.next('offer',body.request_id);
    target.send('claim',{request_id:body.request_id});
    return target.next('execute',body.request_id);
  };
  const execute=async body=>{
    await claim(body);
    target.send('started',body);
    target.send('completed',{...body,text:'private reply'});
    await target.next('ack',body.request_id);
  };
  if(process.argv.includes('--expire-wake')){
    // Real subscription lifetime, without changing the machine clock or
    // reaching into either database. Both host bridges continue heartbeating.
    const slow=await send('wake_origin');
    await claim(slow);
    target.send('started',slow);
    await until(()=>receipt(b,slow.request_id)?.status==='running');
    assert.equal(receipt(a,slow.request_id).delivery,'pending');
    const start=Date.now();
    await delay(902_000);
    assert.equal(receipt(a,slow.request_id).delivery,'blocked');
    target.send('completed',{...slow,text:'late result'});
    await target.next('ack',slow.request_id);
    assert.equal(mcp(a,b,'get',{request_id:slow.request_id}).status,'completed');
    await delay(3500);
    assert.equal(receipt(a,slow.request_id).delivery,'blocked');
    assert.equal(src.proc.exitCode,null);
    assert(![...src.frames,...other.frames].some(f=>f.type==='result'));
    console.log(JSON.stringify({case:'N20',request_id:slow.request_id,
      elapsed_seconds:Math.floor((Date.now()-start)/1000),delivery:'blocked',wakes:0}));
  }
  const ack=await send('deliver_result');
  await execute(ack);
  const frame=await src.next('result',ack.request_id);
  assert.equal(frame.session_ref,origin);
  assert.equal(frame.text,'private reply');
  assert.equal(receipt(a,ack.request_id).delivery,'checking');
  // A lost ACK alone never causes a second write, even after another poll.
  await delay(2400);
  assert(!src.frames.some(f=>f.type==='result'));
  a.call('daemon','stop');
  await until(()=>a.daemon.exitCode!==null);
  await delay(750);
  a.daemon=await a.boot();
  assert.equal(receipt(a,ack.request_id).delivery,'checking');
  const {request_id,event_id,mode}=frame;
  const proof={request_id,event_id,mode};
  const folder=join(a.dir,'native-host-intents',a.profile);
  mkdirSync(folder,{recursive:true});
  writeFileSync(join(folder,'result-'+event_id+'.ack'),JSON.stringify({
    digest:digest(JSON.stringify([src.session,origin,proof,frame.text])),proof:{type:'result_ack',...proof},
  }));
  const replay=await src.next('result',request_id);
  assert.deepEqual(replay,frame);
  src.send('result_ack',proof);src.send('result_ack',proof);
  await until(()=>receipt(a,request_id).delivery==='delivered');
  assert(!other.frames.length);
  const closed=await send('wake_origin');
  src.proc.stdin.end();
  await execute(closed);
  assert.equal(mcp(a,b,'get',{request_id:closed.request_id}).status,'completed');
  assert(!other.frames.length);
  console.log('PASS N18/N19 bound subscriber, dropped ACK, repeated ACK, no reassignment');
  const interrupted={request_id:randomUUID(),turn_id:randomUUID()};
  const request={request_id:interrupted.request_id,message:'fixture journal',session_ref:ref,selection:card().selection};
  assert.equal(mcp(a,b,'send',request).status,'queued');
  const executing=await claim(interrupted);
  target.send('started',interrupted);
  await until(()=>receipt(b,interrupted.request_id).status==='running');
  const dir=join(b.dir,'native-host-intents',b.profile);
  mkdirSync(dir,{recursive:true});
  const file=join(dir,interrupted.request_id);
  writeFileSync(file,JSON.stringify({session:digest(target.session),digest:digest(JSON.stringify([executing.source,executing.message]))}));
  writeFileSync(file+'.started',JSON.stringify({turn_id:interrupted.turn_id}));
  target.proc.stdin.end();
  await until(()=>receipt(b,interrupted.request_id).status==='checking');
  assert.throws(()=>b.live('reconcile',interrupted.request_id));
  writeFileSync(file+'.end',JSON.stringify({type:'completed',...interrupted,turn_id:randomUUID()}));
  assert.throws(()=>b.live('reconcile',interrupted.request_id));
  writeFileSync(file+'.end',JSON.stringify({type:'completed',...interrupted}));
  assert.equal(b.live('reconcile',interrupted.request_id).status,'completed');
  assert.equal(mcp(a,b,'send',request).status,'completed');
  console.log('PASS N16 matching journal only, rejected missing and wrong terminal evidence');
  const last=fixture(b);
  const latest=(await last.next('registered')).session_ref;
  await verify(b,latest,last);
  grant(a,b,latest);
  const issue=()=>{
    const c=mcp(a,b,'find').sessions.find(s=>s.session_ref===latest);
    return mcp(a,b,'send',{request_id:randomUUID(),session_ref:latest,selection:c.selection,message:'offline'});
  };
  const queued=issue();
  b.call('peers','access',a.id,'confirm');
  const pending=issue();
  assert.equal(queued.status,'queued');
  assert.equal(pending.status,'pending_approval');
  b.call('daemon','stop');
  await until(()=>b.daemon.exitCode!==null);
  a.call('native','scope',a.profile,'denied');
  b.daemon=await b.boot();
  for(const {request_id} of [queued,pending]){
    await until(()=>receipt(b,request_id)?.status==='revoked',30,'offline revocation was not delivered');
    assert(!receipt(b,request_id).preview);
    assert.throws(()=>b.live('approve',request_id));
  }
  assert(!receipt(b,ack.request_id).preview);
  assert(!last.frames.some(f=>f.type==='execute'));
  console.log('PASS N05/N21 offline revocation redelivered after daemon restart, receipt content withheld');
} finally {await cleanup()}
