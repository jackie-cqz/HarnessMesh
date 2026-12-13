// Real monitor, two isolated TLS daemons, synthetic ACP fixture. No model credentials.
import assert from 'node:assert/strict';
import {spawn,spawnSync} from 'node:child_process';
import {once} from 'node:events';
import {mkdirSync,mkdtempSync,rmSync,writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join,resolve} from 'node:path';
import {createInterface} from 'node:readline';
import {randomUUID} from 'node:crypto';
import {Mesh,until} from './acceptance/common.mjs';
const {chromium}=await import(process.env.HMESH_PLAYWRIGHT_MODULE||'playwright');
const root=mkdtempSync(join(tmpdir(),'hmesh-monitor-'));
const exe=process.platform==='win32'?'.exe':'';
const binary=resolve(process.env.HMESH_MONITOR_BINARY||'target/debug/hmesh'+exe);
const fixture=resolve('target/debug/hmesh-fixture'+exe);
const shots=process.env.HMESH_SCREENSHOT_DIR;
const children=[];
const errors=[];
let browser;
function start(dir,args){
 const child=spawn(binary,['--data-dir',dir,'--json',...args],{stdio:['ignore','pipe','ignore'],windowsHide:true});
 children.push(child);
 return child;
}
async function node(name){
 const dir=join(root,name);mkdirSync(dir);
 const mesh=new Mesh(binary,dir);
 mesh.call(['init','--port','0','--name',name]);
 const daemon=start(dir,['daemon','start']);
 await until(()=>{try{return mesh.call(['daemon','status']);}catch{return null;}});
 return {dir,mesh,daemon,card:mesh.call(['node','show'])};
}
async function panel(node,monitor){
 const child=start(node.dir,['panel','--port','0',...monitor?[]:['--monitor']]);
 const lines=createInterface({input:child.stdout});
 const line=await Promise.race([once(lines,'line'),once(child,'exit').then(()=>null),new Promise(resolve=>{
  const timer=setTimeout(()=>resolve(null),12000);timer.unref();
 })]);
 lines.close();
 assert.ok(line,monitor?'Monitor process did not publish a launch address':'Panel did not start');
 const ready=JSON.parse(line[0]),url=new URL(ready.url);
 return {child,url,scope:ready.scope,token:new URLSearchParams(url.hash.slice(1)).get('access')};
}
function register(node){
 const project=join(root,'fixture-project');mkdirSync(project);
 const config=join(root,'fixture.toml');
 writeFileSync(config,['[agent]','name="task-helper"','harness="acp"','project_id="demo"','[project]','root='+JSON.stringify(project),'allowed_tools=["read"]','[adapter]','executable='+JSON.stringify(fixture),'env_allowlist=[]',''].join('\n'));
 return node.mesh.call(['agent','register','--config',config]);
}
function fixtureTask(node,agent,message){
 const request_id=randomUUID();
 const frames=[
  {jsonrpc:'2.0',id:1,method:'initialize',params:{protocolVersion:'2025-06-18',clientInfo:{name:'monitor-test'}}},
  {jsonrpc:'2.0',id:2,method:'tools/call',params:{name:'mesh_send',arguments:{request_id,agent:agent.agent_id,expected_default_project:'demo',message}}},
 ];
 const mcp=spawnSync(binary,['--data-dir',node.dir,'mcp'],{encoding:'utf8',input:frames.map(frame=>JSON.stringify(frame)).join('\n')+'\n'});
 assert.equal(mcp.status,0,'Unable to dispatch the test request');
 const receipt=mcp.stdout.trim().split('\n').map(JSON.parse).find(x=>x.id===2)?.result?.structuredContent;
 assert.equal(receipt?.request_id,request_id);
 return request_id;
}
function connected(node,kind,name){
 const profile=node.mesh.call(['native','create',kind,name]);
 const initialize={jsonrpc:'2.0',id:1,method:'initialize',params:{protocolVersion:'2025-06-18',clientInfo:{name:kind+'-fixture'}}};
 const connection=spawnSync(binary,['--data-dir',node.dir,'mcp','--profile',profile.profile_id],{input:JSON.stringify(initialize)+'\n',encoding:'utf8'});
 assert.equal(connection.status,0);
 assert.ok(JSON.parse(connection.stdout).result.serverInfo);
 return profile.profile_id;
}
function measuredUsage(node){
 const profile=connected(node,'pi','Native metrics');
 const sample={event_id:'call-1',at:Math.floor(Date.now()/1000),model:'fixture-flash',tokens:{input_tokens:100,output_tokens:3,cached_read_tokens:25,cached_write_tokens:0,input_includes_cached_read:true}};
 const measure=()=>spawnSync(binary,['--data-dir',node.dir,'--json','native','observe',profile],{input:JSON.stringify({session:'NATIVE_SESSION_SECRET',state:'done',note:'NATIVE_PRIVATE_NOTE',sample}),encoding:'utf8'});
 assert.equal(measure().status,0);assert.equal(measure().status,0);
}

// A deterministic native-host fixture speaks the actual JSONL bridge protocol.
// Poll via monitor only, so opening a receipt must not claim or approve work.
async function nativeReceipt(origin,executor,monitor,page){
 const source=connected(origin,'pi','Pi sender');
 const receiver=connected(executor,'dsh','DSH receiver');
 origin.mesh.call(['native','scope',source,'cross-computer','--discoverable']);
 for(const [a,b] of [[origin,executor],[executor,origin]])a.mesh.call(['native','discovery',b.card.node_id,'enable']);
 executor.mesh.call(['native','live','device',origin.card.node_id,'enable']);
 executor.mesh.call(['peers','access',origin.card.node_id,'confirm']);
 const cwd=join(root,'payments');mkdirSync(cwd);
 const project=executor.mesh.call(['native','live','project',cwd]);
 const bridge=spawn(binary,['--data-dir',executor.dir,'native','bridge','--profile',receiver,'--project',project.project_id,'--session','PRIVATE_SESSION'],{cwd,stdio:['pipe','pipe','ignore']});
 children.push(bridge);
 const events=[];
 createInterface({input:bridge.stdout}).on('line',line=>events.push(JSON.parse(line)));
 const emit=frame=>bridge.stdin.write(JSON.stringify(frame)+'\n');
 const next=type=>until(()=>events.find(event=>event.type===type),8,'Missing bridge event '+type);
 emit({type:'ready',version:'0.2.2-rc.5',capabilities:['wake','queue','report'],busy:false,title:'核验退款回执'});
 const {session_ref}=await next('registered');
 const bin=join(root,'dsh-stub'); mkdirSync(bin);
 writeFileSync(join(bin,'dsh'),'#!/bin/sh\necho 0.2.2-rc.5\n',{mode:0o700});
 const oldPath=process.env.PATH;
 process.env.PATH=bin+':'+oldPath;
 const proof=executor.mesh.call(['native','live','verify',session_ref,'--allow-model']);
 process.env.PATH=oldPath;
 await next('offer');emit({type:'claim',request_id:proof.request_id});
 await next('execute');emit({type:'started',request_id:proof.request_id,turn_id:'verification'});
 emit({type:'completed',request_id:proof.request_id,turn_id:'verification'});
 await next('ack'); events.length=0;
 const grant=[session_ref,'--source',origin.card.node_id,'--profile',source];
 executor.mesh.call(['native','live','share',...grant,'--allow-result']);
 const route=['--profile',source,'--node',executor.card.node_id];
 const {sessions}=origin.mesh.call(['native','live','find',...route]);
 const request_id=randomUUID();
 const result=origin.mesh.call(['native','live','send',...route,'--session-ref',session_ref,'--selection',sessions[0].selection,
  '--request-id',request_id,'--message','PRIVATE_DELEGATION_MESSAGE']);
 assert.equal(result.status,'pending_approval');
 const read=async()=>{
  const body=await (await call(monitor,'/api/monitor')).text();
  assert.doesNotMatch(body,/PRIVATE_SESSION|PRIVATE_DELEGATION_MESSAGE|PRIVATE_TURN|session_ref|turn_ref|selection/);
  assert.ok(!body.includes(session_ref));
  return JSON.parse(body).rows.find(item=>item.request_id===request_id);
 };
 assert.equal((await read()).status,'pending_approval');
 assert.ok(!events.some(e=>e.type==='offer'));
 executor.mesh.call(['native','live','approve',request_id]);
 assert.equal((await next('offer')).request_id,request_id);
 emit({type:'claim',request_id});
 assert.equal((await next('execute')).request_id,request_id);
 emit({type:'started',request_id,turn_id:'PRIVATE_TURN'});
 await until(async()=>(await read()).status==='running');
 emit({type:'completed',request_id,turn_id:'PRIVATE_TURN',text:'退款报告可取：9 个用例已通过。'});
 await next('ack');
 const done=await read();
 assert.equal(done.status,'completed');assert.equal(done.delivery,'available');
 assert.equal(done.source,'Windows-PC');assert.equal(done.target,'MacBook-Air');
 assert.equal(done.project,'payments');
 // A pull updates the sender's receipt. The monitor cannot pull on behalf
 // of this MCP user or cache the response body for the next poll.
 assert.equal(origin.mesh.call(['native','live','get',...route,request_id]).status,'completed');
 const sender=await panel(origin,true);
 const outgoing=await (await call(sender,'/api/monitor')).json();
 const sent=outgoing.rows.find(item=>item.request_id===request_id);
 assert.equal(sent.status,'completed');assert.equal(sent.delivery,'available');
 assert.equal(sent.target,'MacBook-Air');assert.equal(sent.source,'Windows-PC');
 assert.doesNotMatch(JSON.stringify(outgoing),/PRIVATE_DELEGATION_MESSAGE|PRIVATE_TURN|session_ref|turn_ref|selection/);
 await page.getByRole('button',{name:/委派关系/}).click();
 await page.getByRole('button',{name:'刷新数据'}).click();
 const receipt=page.locator('#progress-view details').filter({hasText:request_id});
 await receipt.locator('summary').click();
 await receipt.getByText(/退款报告可取/).waitFor();
 const routeHeading=receipt.locator('xpath=ancestor::section[1]').locator('h2');
 assert.deepEqual(await routeHeading.locator('span').allTextContents(),['Windows-PC','MacBook-Air','payments']);
 await receipt.getByText('暂无数据',{exact:true}).waitFor();
 assert.equal(await receipt.getByText('未知',{exact:true}).count(),0);
 for(const width of [820,1280]){
  await page.setViewportSize({width,height:800});
  assert.ok(await receipt.getByText(request_id,{exact:true}).evaluate(node=>node.clientHeight<=Math.ceil(parseFloat(getComputedStyle(node).lineHeight))),
   'Request ID should fit on one line at width '+width);
  if(shots)await page.screenshot({path:join(shots,width===820?'native-receipt-narrow.png':'native-receipt-dark.png'),animations:'disabled'});
 }
 executor.mesh.call(['native','live','unshare',...grant]);
 const revoked=await read();
 assert.equal(revoked.delivery,'blocked');assert.ok(!revoked.preview && !revoked.title);
 assert.doesNotMatch(await (await call(sender,'/api/monitor')).text(),/退款报告可取|核验退款回执/);
 await page.getByText(/退款报告可取/).waitFor({state:'detached'});
 assert.doesNotMatch(await page.locator('body').textContent(),/退款报告可取|核验退款回执/);
 bridge.stdin.end();
 return request_id;
}
async function shotsOf(page,prefix){
 for(const theme of ['light','dark']){
  await page.locator('input[name="panel-theme"][value="'+theme+'"] + span').click();
  assert.equal(await page.locator('html').getAttribute('data-theme'),theme);
  assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
  if(shots)await page.screenshot({path:join(shots,prefix+'-'+theme+'.png'),animations:'disabled'});
 }
 return page.evaluate(()=>Object.fromEntries(['.brand','.sidebar','#page-title','#refresh'].map(selector=>{
  const node=document.querySelector(selector);
  return [selector,{height:node.clientHeight,font:getComputedStyle(node).fontSize,width:selector==='.sidebar'?node.clientWidth:null}];
 })));
}
function call(p,path,method='GET',token=p.token){
 return fetch(p.url.origin+path,{method,headers:{Origin:p.url.origin,Authorization:'Bearer '+token,'Content-Type':'application/json'},
  body:method==='GET'?undefined:'{}',signal:AbortSignal.timeout(12000)});
}
try{
 const mac=await node('MacBook-Air'),win=await node('Windows-PC');
 const pairing=mac.mesh.call(['pair','request','--peer',win.card.endpoint,'--expect-fingerprint',win.card.fingerprint]);
 win.mesh.call(['pair','approve',pairing.request_id,'--expect-fingerprint',mac.card.fingerprint]);
 mac.mesh.call(['pair','approve',pairing.request_id,'--expect-fingerprint',win.card.fingerprint]);
 const policy=join(root,'share.toml');
 writeFileSync(policy,'[[report_shares]]\npeer="'+mac.card.node_id+'"\nthread="report:refund"\ncontent=true\n');
 win.mesh.call(['policy','--file',policy]);
 const report=(node,thread,agent,title,summary,state)=>node.mesh.call(['report','--thread',thread,'--client',agent==='DeepSeek Harness'?'dsh':agent.toLowerCase(),'--agent',agent,'--title',title,'--summary',summary,'--state',state,'--prompt','HIDDEN_PRIVATE_PROMPT','--link','CI=https://example.invalid/private-job']);
 report(win,'refund','Pi','复查退款失败用例','进度 9/12，正在核对重复退款。','working');
 report(mac,'review','DeepSeek Harness','检查数据库迁移脚本','正在核对迁移前后的索引定义。','working');
 report(mac,'release','Codex','核对部署清单','等待用户确认。','waiting');
 report(mac,'complete','Codex','整理测试报告','已核对。','done');
 const conflict=spawnSync(binary,['--data-dir',mac.dir,'panel','--monitor','--start-daemon'],{timeout:3000});
 assert.equal(conflict.status,2,'Monitor must never own a daemon');
 const other=await panel(mac,false);
 browser=await chromium.launch({headless:true,...process.env.HMESH_CHROME?{executablePath:process.env.HMESH_CHROME}:{}});
 const page=await browser.newPage({locale:'zh-CN',viewport:{width:1280,height:800},deviceScaleFactor:2,reducedMotion:'reduce'});
 page.on('pageerror',e=>errors.push(e.message));page.setDefaultTimeout(17000);
 await page.goto(other.url.href);
 await page.locator('#progress-view').getByText('复查退款失败用例',{exact:true}).first().waitFor();
 const before=await shotsOf(page,'explicit');
 assert.equal(other.scope,'loopback-monitor');
 assert.equal(before['.sidebar'].width,263);
 assert.equal(before['#page-title'].font,'24px');
 assert.equal(before['.brand'].font,'15px');
 const monitor=await panel(mac,true);
 assert.equal(monitor.scope,'loopback-monitor');
 assert.equal((await call(other,'/api/overview','GET',monitor.token)).status,401);
 assert.equal((await call(monitor,'/api/monitor','GET','')).status,401);
 assert.equal((await fetch(monitor.url.origin+'/api/monitor',{headers:{Authorization:'Bearer '+monitor.token,Origin:'https://example.invalid'}})).status,403);
 for (const method of ['PATCH','DELETE','PUT']) assert.equal((await call(monitor,'/api/monitor',method)).status,403);
 assert.equal((await call(monitor,'/api/monitor','GET',other.token)).status,401);
 for(const path of ['/api/overview','/api/runtime','/api/tasks','/api/progress','/api/history','/assets/panel.js','/assets/onboarding.js','/assets/admin-preferences.js','/api/startup','/api/agents/detect','/api/native/profiles','/api/pairs/request']){
  assert.equal((await call(monitor,path)).status,404,'unexpected route '+path);
 }
 const id=randomUUID();
 for(const path of ['/api/tasks','/api/tasks/'+id+'/approve','/api/peers/'+id+'/access','/api/panel/stop','/api/monitor','/api/sessions']){
  assert.equal((await call(monitor,path,'POST')).status,403,'write path '+path);
 }
 const snapshot=await call(monitor,'/api/monitor');
 assert.equal(snapshot.status,200);assert.equal(snapshot.headers.get('Cache-Control'),'no-store');
 const raw=await snapshot.text();
 assert.doesNotMatch(raw,/HIDDEN_PRIVATE_PROMPT|private-job|owner_token|history|fingerprint/);
 assert.equal(JSON.parse(raw).tasks_unavailable,false);
 assert.equal(JSON.parse(raw).native_unavailable,false);
 assert.ok(!raw.includes(other.token)&&!raw.includes(monitor.token));
 await page.goto(monitor.url.href);
 const content=page.locator('#progress-view');
 const delegated=content.locator('details').filter({hasText:'复查退款失败用例'});
 await delegated.locator('summary').waitFor();
 assert.equal(new URL(page.url()).hash,'');
 assert.equal(await page.locator('nav button').count(),1);
 assert.equal(await content.getByText('整理测试报告',{exact:true}).count(),0);
 const after=await shotsOf(page,'after');
 if(process.argv.includes('--readme')){
  await page.screenshot({path:resolve('docs/images/native-agent-reports.png'),animations:'disabled'});
 }
 assert.deepEqual(after,before,'Progress page shell dimensions changed');
 await page.getByRole('button',{name:'当前任务 3'}).waitFor();
 assert.equal(await content.locator('.progress-list').count(),2);
 for(const width of [820,1280]){
  await page.setViewportSize({width,height:800});
  const layout=await content.locator('.progress-row').evaluateAll(rows=>rows.map(row=>{
   const title=row.querySelector('.progress-title'),agent=row.querySelector('.progress-agent');
   return {left:title.getBoundingClientRect().left,below:agent.getBoundingClientRect().top>=title.getBoundingClientRect().bottom,
    flat:getComputedStyle(row).boxShadow==='none'&&getComputedStyle(row).borderLeftWidth==='0px',
    fits:row.scrollWidth<=row.clientWidth+1};
  }));
  assert.equal(layout.length,3);
  assert.ok(layout.every(r=>r.left===layout[0].left&&r.below&&r.flat&&r.fits),'Task list layout at width '+width);
  if(shots&&width===820)await page.screenshot({path:join(shots,'monitor-narrow.png'),animations:'disabled'});
 }
 await page.getByRole('button',{name:'DeepSeek Harness',exact:true}).click();
 assert.equal(await content.locator('.progress-row').count(),1);
 await page.getByRole('button',{name:/委派关系/}).click();
 await content.getByText(/暂无可见的委派关系/).waitFor();
 await page.getByRole('button',{name:'全部进展'}).click();
 await content.locator('[data-state=waiting] summary').press('Enter');
 await content.getByText('等待用户确认。',{exact:true}).waitFor();
 await content.locator('[data-state=waiting] summary').press('Enter');
 await page.getByRole('button',{name:'Pi',exact:true}).click();
 await delegated.locator('summary').click();
 await delegated.getByText(/正在核对重复退款/).waitFor();
 await page.context().setOffline(true);
 await content.getByText(/状态待核对/).waitFor();
 assert.doesNotMatch(await page.locator('body').textContent(),/正在核对重复退款|复查退款失败用例|MacBook-Air|Windows-PC|Pi 的进展/);
 assert.equal(await page.locator('#sync-state').textContent(),'未连接');
 if(shots)await page.screenshot({path:join(shots,'monitor-offline.png'),animations:'disabled'});
 await page.context().setOffline(false);
 await delegated.locator('summary').click();
 await delegated.getByText(/正在核对重复退款/).waitFor();
 writeFileSync(policy,'');win.mesh.call(['policy','--file',policy]);
 await delegated.waitFor({state:'detached'});
 assert.doesNotMatch(await page.locator('body').textContent(),/正在核对重复退款|复查退款失败用例/);
 await page.getByRole('button',{name:/近期结果/}).click();
 await content.getByText('整理测试报告',{exact:true}).waitFor();
 measuredUsage(mac);
 const metrics=await (await call(monitor,'/api/monitor')).text();
 assert.doesNotMatch(metrics,/NATIVE_PRIVATE_NOTE|NATIVE_SESSION_SECRET/);
 const measurement=JSON.parse(metrics).rows.find(row=>row.agent==='Native metrics');
 assert.equal(measurement.usage.model_calls,1);
 assert.deepEqual([measurement.usage.turn.input_tokens,measurement.usage.turn.cached_read_tokens,measurement.usage.turn.cached_write_tokens],[100,25,0]);
 await page.getByRole('button',{name:'刷新数据'}).click();
 const measured=content.locator('details').filter({hasText:'Native metrics'});
 await measured.locator('summary').click();
 await measured.getByText('25 / 0',{exact:true}).waitFor();
 assert.ok(await measured.getByText('未知',{exact:true}).count()>0);
 const name='agent-with-a-very-long-display-name-for-visual-regression-12345';
 report(mac,'long','Codex',name.repeat(2),'<b>literal text</b>','done');
 mac.mesh.call(['report','--thread','sensitive','--client','codex','--agent','Codex','--state','done',
  '--summary','完成','--prompt','HIDDEN_TITLE_FALLBACK']);
 assert.doesNotMatch(await (await call(monitor,'/api/monitor')).text(),/HIDDEN_TITLE_FALLBACK/);
 await page.getByRole('button',{name:'刷新数据'}).click();
 const long=content.locator('details').filter({hasText:name});
 await long.locator('summary').click();
 await long.getByText('<b>literal text</b>',{exact:true}).waitFor();
 for(const width of [820,1280]){
  await page.setViewportSize({width,height:800});
  assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth&&
   [...document.querySelectorAll('.progress-row,.progress-toolbar,.progress-row summary')].every(row=>row.scrollWidth<=row.clientWidth+1)));
 }
 const nativeRequest=await nativeReceipt(win,mac,monitor,page);
 const agent=register(mac);
 const previous=fixtureTask(mac,agent,'fixture:reply');
 await page.getByRole('button',{name:/委派关系/}).click();
 const relation=content.locator('details').filter({hasText:previous});
 await relation.locator('summary').click();
 await relation.getByText(previous,{exact:true}).waitFor();
 if(shots)await page.screenshot({path:join(shots,'delegation-dark.png'),animations:'disabled'});
 const request=fixtureTask(mac,agent,'fixture:slow');
 const projected=async()=> (await (await call(monitor,'/api/monitor')).json()).rows.find(item=>item.request_id===request);
 await until(async()=>(await projected())?.status==='working',3,'Did not observe running session before closing monitor');
 assert.deepEqual(errors,[]);
 await page.close();
 const closed=once(monitor.child,'exit');monitor.child.kill();await closed;
 assert.equal(mac.daemon.exitCode,null);
 assert.ok(mac.mesh.call(['daemon','status']));
 const finished=await until(async()=>{
  const row=(await (await call(other,'/api/monitor')).json()).rows.find(t=>t.request_id===request);
  return row?.status==='done'&&row;
 },10,'Task did not complete after monitor closed');
 assert.match(finished.preview,/step by step done/);
 const evidence={passed:true,scope:'read-only monitor',model_calls:0,before,after,request,nativeRequest,final:finished.status,
  checks:['isolated-token','read-allowlist','write-denied','redacted','offline-clear','revoked','layout','title-alignment','agent-filter','keyboard-summary','empty-filter','narrow-receipt','absent-usage','long-title','measured-usage','native-approval','native-bridge-receipt','native-revoked','delegation-receipt','in-flight-completion-after-close']};
 if(shots)writeFileSync(join(shots,'monitor-evidence.json'),JSON.stringify(evidence,null,2)+'\n');
 console.log(JSON.stringify(evidence));
}finally{
 await browser?.close();
 await Promise.all(children.reverse().map(async child=>{if(child.exitCode===null&&child.signalCode===null){const ended=once(child,'exit');child.kill();await ended;}}));
 rmSync(root,{recursive:true,force:true});
}
