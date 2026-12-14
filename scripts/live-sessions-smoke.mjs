// Three real mTLS daemons. Models are opt-in and run only in ephemeral folders.
import assert from 'node:assert/strict';
import {spawn,spawnSync} from 'node:child_process';
import {randomUUID} from 'node:crypto';
import {writeFileSync,readFileSync,copyFileSync,mkdirSync,mkdtempSync,realpathSync,rmSync} from 'node:fs';
import {fileURLToPath} from 'node:url';
import {homedir,tmpdir} from 'node:os';
import {join,resolve,delimiter} from 'node:path';
import {createInterface} from 'node:readline';
import {setTimeout as delay} from 'node:timers/promises';
import {Mesh,until} from './acceptance/common.mjs';
import {mcpCall} from './architecture-acceptance/capture.mjs';
import {dshWeb} from './pi-native-host-smoke.mjs';

const binary=resolve(process.env.HMESH_ACCEPTANCE_BIN||('target/debug/hmesh'+(process.platform==='win32'?'.exe':'')));
const root=realpathSync(mkdtempSync(join(tmpdir(),'live-mesh-')));
const all=[],children=[];
const real=process.argv.includes('--allow-model');
function start(args,cwd,env,stdio='ignore'){
  const proc=spawn(args[0],args.slice(1),{cwd,env,stdio,windowsHide:true});
  children.push(proc);
  return proc;
}
async function node(name,kind,port=0){
  const home=join(root,name),dir=join(home,'node'),cwd=join(home,'project');
  for(const path of [home,dir,cwd])mkdirSync(path,{mode:0o700});
  const mesh=new Mesh(binary,dir);
  const call=(...args)=>mesh.call(args);
  const live=(...args)=>call('native','live',...args);
  const id=call('init','--name',name,'--port',String(port)).node_id;
  const boot=async()=>{
    const child=start([binary,'--data-dir',dir,'daemon','start'],home,process.env);
    await until(()=>{try{return call('daemon','status')}catch{return null}},12,'daemon '+name);
    return child;
  };
  const daemon=await boot();
  const card=call('node','show');
  const profile=call('native','create',kind,name).profile_id;
  const project=live('project',cwd).project_id;
  const n={home,dir,cwd,id,call,live,card,profile,project,daemon,boot,kind};
  all.push(n);
  return n;
}
function connect(a,b){
  const pair=a.call('pair','request','--peer',b.card.endpoint,'--expect-fingerprint',b.card.fingerprint);
  b.call('pair','approve',pair.request_id,'--expect-fingerprint',a.card.fingerprint);
  a.call('pair','approve',pair.request_id,'--expect-fingerprint',b.card.fingerprint);
  for(const [x,y] of [[a,b],[b,a]])x.call('native','discovery',y.id,'enable');
  b.live('device',a.id,'enable');
  b.call('peers','access',a.id,'auto');
}
const mcp=(a,b,action,args={})=>mcpCall(binary,a.dir,a.profile,'mesh_live_session',{node_id:b.id,action,...args});
const grant=(a,b,ref,op='share')=>b.live(op,ref,'--source',a.id,'--profile',a.profile,...op==='share'?['--allow-result']:[]);
function stagePi(b,modes){
  const args=['integrations','plugin','pi','--project',b.project];
  if(modes)args.push('--return-text','--return-mode','notify,deliver_result,wake_origin');
  const preview=b.call(...args);
  return b.call(...args,'--confirm',preview.confirm).launch[2];
}
function realHost(b){
  const agent=join(b.home,'pi');
  mkdirSync(agent,{mode:0o700});
  const original=process.env.PI_CODING_AGENT_DIR||join(homedir(),'.pi','agent');
  const env={PATH:process.env.PATH,HOME:b.home,USERPROFILE:b.home,PI_CODING_AGENT_DIR:agent,
    HMESH_PROJECT_DIR:b.cwd,HMESH_PROJECT:b.project,HMESH_PROFILE:b.profile,HMESH_BINARY:binary,
    HMESH_DATA_DIR:b.dir,HMESH_RETURN_TEXT:'1'};
  if (b.kind==='pi')env.HMESH_RETURN_MODES='notify,deliver_result,wake_origin';
  let plugin;
  if (b.kind==='pi'){
    mcpCall(binary,b.dir,b.profile,'mesh_list_agents',{});
    plugin=stagePi(b,true);
  }
  const options=['--mode','rpc','--no-extensions','-e',plugin,
    '--no-tools','--no-mcp','--no-context-files','--no-skills','--offline','--no-approve',
    '--model',process.env.HMESH_PI_MODEL||'deepseek/deepseek-v4-flash','--thinking','off'];
  if(b.kind==='pi')copyFileSync(join(original,'models.json'),join(agent,'models.json'));
  const [program,args]=b.kind==='pi'?['pi',options]:dshWeb(env,b.home,original);
  const p=start([program,...args],b.cwd,env,['pipe','pipe','ignore']);
  b.turns=0; b.notices=[];
  createInterface({input:p.stdout}).on('line',line=>{
    try{
      const frame=JSON.parse(line);
      if(frame.type==='turn_start') b.turns++;
      if(frame.type==='extension_ui_request' && frame.method==='notify') b.notices.push(frame.message);
    }catch{}
  });
  return p;
}
async function runReal(a,b){
  realHost(b);
  const card=await until(()=>b.live('list').sessions.find(s=>s.online),25,'host registration '+b.kind);
  assert.equal(card.agent,b.kind);
  assert.deepEqual(mcp(a,b,'find').sessions,[]);
  await verify(b,card.session_ref);
  grant(a,b,card.session_ref);
  const token=randomUUID().replaceAll('-','').slice(0,12);
  const turns=[];
  for(const [message,expected] of [
    ['Remember the verification code '+token+'. Reply with only HMESH_FIRST.','HMESH_FIRST'],
    ['What was the verification code in the previous message? Reply with just the code.',token],
  ]){
    const found=mcp(a,b,'find');
    assert.equal(found.sessions.length,1);
    const {session_ref,selection}=found.sessions[0];
    assert.equal(session_ref,card.session_ref);
    const request_id=randomUUID(),payload={request_id,session_ref,selection,message};
    const sent=mcp(a,b,'send',payload);
    assert.equal(sent.status,'queued',sent.error?.code);
    assert.equal(mcp(a,b,'send',payload).request_id,request_id);
    const receipt=await until(()=>{
      const r=mcp(a,b,'get',{request_id});
      if(['failed','checking','cancelled','revoked'].includes(r.status)) throw Error('Unexpected status '+r.status);
      return r.status==='completed' && r;
    },120,'missing result '+b.kind);
    assert.equal(receipt.session_ref,card.session_ref);
    assert(receipt.preview?.trim()===expected,'did not recover expected context');
    turns.push({request_id,status:receipt.status,turn_ref:receipt.turn_ref,revision:receipt.revision});
    console.log(JSON.stringify({kind:b.kind,version:card.version,session_ref,...turns.at(-1),at:new Date()}));
  }
  assert.notEqual(turns[0].turn_ref,turns[1].turn_ref);
  assert.equal(b.live('monitor').requests.length,2);
  if (b.kind==='pi' && !process.argv.includes('--idle')){
    const old=mcp(a,b,'find').sessions[0];
    assert(old.capabilities.includes('wake_origin'));
    stagePi(b,false);
    assert.equal(mcp(a,b,'find').sessions.length,0);
    const stale=mcp(a,b,'send',{request_id:randomUUID(),message:'must not run',session_ref:old.session_ref,selection:old.selection});
    assert(stale.error);
    assert.equal(b.live('monitor').requests.length,2);
    console.log('PASS N22 reduced plugin configuration invalidates the existing window and ticket');
  }
}
export {node,connect,grant,realHost,binary,cleanup,fixture,mcp,verify};
if (process.argv[1] && resolve(process.argv[1])===fileURLToPath(import.meta.url)) try{
  const a=await node('Sender','codex'),b=await node('Worker','pi'),c=await node('Second','dsh');
  connect(a,b); connect(a,c);
  a.call('native','scope',a.profile,'cross-computer','--discoverable');
  if(real && process.argv.includes('--background')){
    await background(a,b);
  }else if(real && process.argv.includes('--returns')){
    connect(b,c);
    await returns(b,c);
  }else if(real){
    await runReal(a,b);
    await runReal(a,c);
    if(process.argv.includes('--idle')){
      const count=b.turns;
      await delay(30*60*1000);
      assert.equal(count,3);
      assert.equal(b.turns,count);
      assert(b.live('list').sessions.some(s=>s.online));
      console.log(JSON.stringify({idle_minutes:30,additional_pi_turns:b.turns-count}));
    }
  }else await fixtures(a,b,c);
}finally{await cleanup()}
async function cleanup(){
  for(const p of children.reverse())if(p.exitCode===null)p.kill();
  await delay(450);
  for(const p of children)if(p.exitCode===null && p.signalCode===null)p.kill('SIGKILL');
  rmSync(root,{recursive:true,force:true,maxRetries:3});
}

async function returns(b,c){
  const pi=realHost(b);
  realHost(c);
  b.call('native','scope',b.profile,'cross-computer','--discoverable');
  const target=await until(()=>c.live('list').sessions.find(s=>s.online),25,'dsh registration');
  const origin=await until(()=>b.live('list').sessions.find(s=>s.online),25,'pi registration');
  await verify(c,target.session_ref);
  grant(b,c,target.session_ref);
  assert.equal(mcp(b,c,'find').sessions.length,1);
  async function command(message,match){
    const start=b.notices.length;
    pi.stdin.write(JSON.stringify({type:'prompt',message:'/mesh '+message})+'\n');
    return until(()=>b.notices.slice(start).find(v=>match.test(v)),18,'no reply for '+message.split(' ')[0]);
  }
  for(const [mode,expected] of [['pull','available'],['notify','notified'],['deliver_result','delivered'],['wake_origin','awakened']]){
    await command('find '+c.id,/1\. dsh/);
    const notice=await command('send 1 --return '+mode+' Reply only HMESH_OK.',/ · queued/);
    const request_id=notice.match(/[a-f0-9-]{36}/)?.[0];
    assert(request_id);
    if(mode==='pull'){
      const r=b.live('watch','--node',c.id,'--profile',b.profile,request_id,'--timeout','35');
      assert.equal(r.preview.trim(),'HMESH_OK');
      await command('get '+c.id+' '+request_id,/HMESH_OK/);
    }
    const row=await until(()=>{
      const r=b.live('monitor').requests.find(item=>item.request_id===request_id);
      return r?.delivery===expected && r;
    },45,'missing return '+mode);
    assert.equal(row.status,'completed');
    assert.equal(b.turns,mode==='wake_origin'?1:0);
    console.log(JSON.stringify({kind:'pi-to-dsh',origin:origin.session_ref,mode,delivery:row.delivery,request_id,pi_turns:b.turns,at:new Date()}));
  }
}

function fixture(b,session=randomUUID(),version='1.4.0'){
  const proc=start([binary,'--data-dir',b.dir,'native','bridge','--profile',b.profile,'--project',b.project,'--session',session],
    b.cwd,process.env,['pipe','pipe','ignore']);
  const frames=[];
  createInterface({input:proc.stdout}).on('line',line=>frames.push(JSON.parse(line)));
  const send=(type,args={})=>proc.stdin.write(JSON.stringify({type,...args})+'\n');
  send('ready',{version,title:'Payments',busy:false,capabilities:['wake','queue','report','cancel','deliver_result','wake_origin']});
  const next=(type,id)=>until(()=>{
    const i=frames.findIndex(f=>f.type===type && (!id || id===f.request_id));
    if(i>=0)return frames.splice(i,1)[0];
    if(proc.exitCode!==null)throw Error('host exited while waiting for '+type);
  },9,'missing host event '+type);
  // The bridge can outlive stdin while it records the disconnected session.
  const alive=setInterval(()=>{
    if(!proc.killed && proc.stdin.writable)send('state',{busy:false});
  },5000);
  const stopHeartbeat=()=>clearInterval(alive);
  proc.once('exit',stopHeartbeat);
  function disconnect(){
    stopHeartbeat();
    proc.stdin.end();
  }
  return {frames,send,next,session,proc,disconnect};
}
async function fixtures(a,b,c){
  const f=fixture(b),twin=fixture(b);
  const ref=(await f.next('registered')).session_ref;
  const other=(await twin.next('registered')).session_ref;
  assert.notEqual(ref,other);
  const dup=fixture(b,f.session);
  await until(()=>dup.proc.exitCode,5,'concurrent writer was accepted');
  const incompatible=fixture(b,randomUUID(),'999.0');
  await until(()=>incompatible.proc.exitCode,5,'incompatible version was accepted');
  const find=()=>mcp(a,b,'find').sessions;
  assert.deepEqual(find(),[]);
  assert.throws(()=>grant(a,b,ref));
  await verify(b,ref,f);
  await verify(b,other,twin);
  grant(a,b,ref);
  const card=find()[0];
  assert(!JSON.stringify(card).includes(b.cwd));
  assert.equal(card.session_ref,ref);
  const payload=(target=card)=>({selection:target.selection,session_ref:target.session_ref,message:'test delivery',request_id:randomUUID()});
  const post=(args)=>mcp(a,b,'send',args);
  const first=payload(),second=payload();
  assert.equal(post(first).status,'queued');
  const subscriber=start([binary,'--data-dir',a.dir,'mcp','--profile',a.profile],a.cwd,process.env,['pipe','pipe','ignore']);
  const notices=[];
  createInterface({input:subscriber.stdout}).on('line',line=>notices.push(JSON.parse(line)));
  const call=(id,method,params)=>subscriber.stdin.write(JSON.stringify({jsonrpc:'2.0',id,method,params})+'\n');
  call(1,'initialize',{protocolVersion:'2025-06-18',capabilities:{},clientInfo:{name:'status-only',version:'1'}});
  call(2,'tools/call',{name:'mesh_events',arguments:{action:'subscribe',kind:'live',request_id:first.request_id}});
  await until(()=>notices.find(row=>row.id===2)?.result?.structuredContent?.subscribed,12,'No live subscription');
  assert.equal(post(second).status,'queued');
  assert.equal(post(first).status,'queued');
  assert(post({...first,message:'wrong payload'}).error);
  assert(post({...payload(),session_ref:other}).error);
  assert(mcp(a,c,'send',first).error);
  assert.equal(c.live('monitor').requests.length,0);
  const get=request_id=>mcp(a,b,'get',{request_id});
  const status=id=>b.live('monitor').requests.find(row=>row.request_id===id);
  const claim=async(host,id)=>{
    await host.next('offer',id);
    host.send('claim',{request_id:id});
    return host.next('execute',id);
  };
  const finish=async(host,id)=>{
    const body={request_id:id,turn_id:randomUUID()};
    host.send('started',body);
    host.send('completed',{...body,text:'Verified'});
    await host.next('ack',id);
  };
  await claim(f,first.request_id);
  f.send('busy',{request_id:first.request_id});
  await until(()=>get(first.request_id).status==='queued');
  assert.equal(get(second.request_id).status,'queued');
  f.send('state',{busy:false});
  await claim(f,first.request_id);
  await finish(f,first.request_id);
  assert.equal(post(first).preview,'Verified');
  assert.equal(get(first.request_id).status,'completed');
  const notice=await until(()=>notices.find(row=>row.method==='notifications/message' && row.params.data.terminal),15,'No push for live request');
  assert.equal(notice.params.data.request_id,first.request_id);
  assert.equal(notice.params.data.status,'completed');
  assert(!JSON.stringify(notices).includes('Verified'));
  const unread=a.call('events','--as','codex','list').events;
  assert(unread.some(e=>e.event_id===notice.params.data.event_id));
  assert(unread.every(e=>e.request_id===first.request_id));
  assert.equal(a.call('events','--as','codex','unsubscribe','live',first.request_id).subscribed,false);
  assert.deepEqual(a.call('events','--as','codex','list').events,[]);
  subscriber.stdin.end();
  console.log('PASS live status-only MCP notification, durable inbox and unsubscribe');
  assert(!twin.frames.length);
  await claim(f,second.request_id);
  const running={request_id:second.request_id,turn_id:randomUUID()};
  f.send('started',running);
  await until(()=>get(second.request_id).status==='running');
  assert.equal(mcp(a,b,'cancel',{request_id:second.request_id}).status,'stopping');
  await f.next('cancel',second.request_id);
  f.send('cancelled',running);
  await f.next('ack',second.request_id);
  assert.equal(get(second.request_id).status,'cancelled');
  assert.equal(f.frames.filter(frame=>frame.type==='cancel').length,0);
  console.log('PASS N02/N04/N15/N17/N22 selection, FIFO, idempotency, writer, user priority, cancel');
  b.call('peers','access',a.id,'confirm');
  const approve=payload(find()[0]);
  assert.equal(post(approve).status,'pending_approval');
  b.live('approve',approve.request_id);
  await claim(f,approve.request_id);
  await finish(f,approve.request_id);
  const pending=payload(find()[0]);
  assert.equal(post(pending).status,'pending_approval');
  grant(a,b,ref,'unshare');
  assert.equal(status(pending.request_id).status,'revoked');
  assert(!get(first.request_id).preview);
  grant(a,b,ref);
  assert(post(payload(card)).error);
  assert(!get(first.request_id).preview);
  assert.throws(()=>b.live('approve',pending.request_id));
  b.call('peers','access',a.id,'auto');
  const stale=find()[0];
  f.disconnect();
  await until(()=>!find().length);
  const nextWriter=fixture(b,f.session);
  await until(()=>nextWriter.proc.exitCode,6);
  b.live('release',ref);
  const newHost=fixture(b,f.session);
  const newRef=(await newHost.next('registered')).session_ref;
  assert.notEqual(newRef,ref);
  await verify(b,newRef,newHost);
  grant(a,b,newRef);
  assert(post(payload(stale)).error);
  console.log('PASS N05/N06/N07 revoked history, stale seals, explicit handoff');
  const unknown=payload(find()[0]);
  post(unknown);
  await claim(newHost,unknown.request_id);
  newHost.disconnect();
  await until(()=>get(unknown.request_id).status==='checking');
  assert.equal(post(unknown).status,'checking');
  assert.throws(()=>b.live('release',newRef));
  assert.throws(()=>b.live('reconcile',unknown.request_id));
  grant(a,b,other);
  const next=find().find(row=>row.session_ref===other);
  const active=payload(next),waiting=payload(next);
  post(active);post(waiting);
  await claim(twin,active.request_id);
  const turn={request_id:active.request_id,turn_id:randomUUID()};
  twin.send('started',turn);
  await until(()=>get(turn.request_id).status==='running');
  a.call('native','scope',a.profile,'denied');
  await twin.next('cancel',turn.request_id);
  twin.send('completed',{...turn,text:'DO NOT SHOW'});
  await twin.next('ack',turn.request_id);
  assert.equal(status(turn.request_id).status,'revoked');
  assert(!status(turn.request_id).preview);
  assert.equal(status(waiting.request_id).status,'revoked');
  assert(get(turn.request_id).error);
  console.log('PASS N05/N16/N21 running + queued revocation and unproven crash, no replay');
}

async function background(a,b){
  const agent=join(b.home,'agent');
  mkdirSync(agent,{mode:0o700});
  copyFileSync(join(process.env.PI_CODING_AGENT_DIR||join(homedir(),'.pi','agent'),'models.json'),join(agent,'models.json'));
  writeFileSync(join(agent,'settings.json'),JSON.stringify({defaultProvider:'deepseek',defaultModel:'deepseek-v4-flash',defaultThinkingLevel:'off'}));
  const env={PATH:process.env.PATH,HOME:b.home,USERPROFILE:b.home,PI_CODING_AGENT_DIR:agent};
  const base=['--data-dir',b.dir,'--json'];
  b.call('native','scope',b.profile,'cross-computer','--discoverable');
  mcp(b,a,'find');
  const check=(input,resume)=>{
    const args=[...base,'integrations','run','pi','--project',b.project,'--request-id',randomUUID(),'--allow-model'];
    if(resume)args.push('--resume',resume);
    const res=spawnSync(binary,args,{env,input,encoding:'utf8',timeout:90000});
    assert.equal(res.status,0,'native CLI probe failed');
    const receipt=JSON.parse(res.stdout);
    assert.equal(receipt.status,'completed');
    return receipt;
  };
  const token=randomUUID().slice(0,8);
  const first=check('Keep the magic code '+token+'. Reply only OK');
  const second=check('What is the magic code? Only the code.',first.session_id);
  assert.equal(second.session_id,first.session_id);
  assert(second.text.trim()===token);
  const target=(...args)=>start([binary,...base,'native','live','background','--project',b.project,
    '--return-text','--allow-model',...args],b.home,env);
  const bad=target('--resume',randomUUID());
  await until(()=>bad.exitCode,12,'unknown session should fail');
  assert.equal(b.live('list').sessions.length,0);
  b.live('default',b.profile,'--project',b.project);
  const different=join(b.home,'other');
  mkdirSync(different);
  const replacement=b.live('project',different).project_id;
  for(const mode of ['create','resume','default']){
    const worker=target(...mode==='resume'?['--resume',first.session_id]:mode==='default'?['--default']:[]);
    const ref=await until(()=>b.live('list').sessions.find(s=>s.online && s.mode===mode)?.session_ref,15,'missing background '+mode);
    grant(a,b,ref);
    const find=()=>mcp(a,b,'find',{mode}).sessions;
    assert.equal(mcp(a,b,'find').sessions.length,0);
    const card=find()[0],request_id=randomUUID();
    assert.equal(card.session_ref,ref);
    const message=mode==='resume'?'What was the magic code? Only the code.':'Reply only HMESH_OK';
    const request={request_id,mode,message,session_ref:ref,selection:card.selection};
    assert.equal(mcp(a,b,'send',request).status,'queued');
    const receipt=a.live('watch','--node',b.id,'--profile',a.profile,request_id,'--timeout','40');
    assert.equal(receipt.status,'completed');
    assert.equal(receipt.mode,mode);
    assert(receipt.preview?.trim()===(mode==='resume'?token:'HMESH_OK'));
    const native=b.call('integrations','receipt','pi',request_id);
    if(mode==='resume')assert.equal(native.session_id,first.session_id);
    const origin=mode==='resume'?first.request_id:request_id;
    const file=join(b.dir,'integrations','pi','pi-'+origin+'.jsonl');
    assert.equal(JSON.parse(readFileSync(file,'utf8').split('\n')[0]).cwd,b.cwd);
    if(mode==='default'){
      b.live('default',b.profile,'--project',replacement);
      assert(!find().length);
      assert(mcp(a,b,'send',{...request,request_id:randomUUID()}).error);
    }
    worker.kill();
    b.live('release',ref);
    console.log(JSON.stringify({mode,request_id,session_ref:ref,actual_cwd_matches:true,context_matches:true,turn_ref:receipt.turn_ref}));
  }
}

async function verify(node,session,controlled){
  const previous=process.env.PATH;
  if(controlled){
    const bin=join(node.home,'probe-bin');
    mkdirSync(bin,{recursive:true});
    const program=join(bin,'pi');
    // Keep its inode and mtime stable across the two window checks.
    try{writeFileSync(program,'#!/bin/sh\necho 1.4.0\n',{mode:0o700,flag:'wx'})}
    catch(error){if(error.code!=='EEXIST')throw error}
    process.env.PATH=bin+delimiter+previous;
  }
  let check;
  try{check=node.live('verify',session,'--allow-model')}
  finally{process.env.PATH=previous}
  if(controlled){
    const {request_id}=check;
    await controlled.next('offer',request_id);
    controlled.send('claim',{request_id});
    await controlled.next('execute',request_id);
    const turn_id=randomUUID();
    controlled.send('started',{request_id,turn_id});
    controlled.send('completed',{request_id,turn_id});
    await controlled.next('ack',request_id);
  }
  await until(()=>node.live('list').sessions.some(row=>row.session_ref===session && row.verified && !row.busy),45,'local host verification missing');
}
