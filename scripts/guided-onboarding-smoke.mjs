// Real browser and two disposable TLS nodes. The Pi and DSH executables are ACP fixtures.
import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {chmodSync,copyFileSync,mkdirSync,mkdtempSync,rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {delimiter,join,resolve} from 'node:path';
import {createInterface} from 'node:readline';
import {Mesh,assert,until} from './acceptance/common.mjs';

const {chromium}=await import(process.env.HMESH_PLAYWRIGHT_MODULE||'playwright');
const root=mkdtempSync(join(process.platform==='darwin'?'/tmp':tmpdir(),'hmesh-guided-'));
const ext=process.platform==='win32'?'.exe':'';
const binary=resolve('target/debug/hmesh'+ext),fixture=resolve('target/debug/hmesh-fixture'+ext);
const children=[];
let browser,stage='setup';

function start(args,env,stdio='ignore'){
 const child=spawn(binary,args,{env,stdio,windowsHide:true});
 children.push(child);
 return child;
}
async function node(name,product){
 const dir=join(root,name),home=join(root,name+'-home'),bin=join(home,'bin'),work=join(home,'work');
 for(const path of [dir,home,bin,work])mkdirSync(path,{recursive:true});
 copyFileSync(fixture,join(bin,product+ext));chmodSync(join(bin,product+ext),0o755);
 const env={...process.env,HOME:home,USERPROFILE:home,PI_CODING_AGENT_DIR:join(home,'.pi','agent'),
  DSH_HOME:join(home,'.dsh'),PATH:[bin,process.env.PATH].filter(Boolean).join(delimiter)};
 const mesh=new Mesh(binary,dir);
 mesh.call(['init','--name',name,'--port','0']);
 const daemon=start(['--data-dir',dir,'daemon','start'],env);
 await until(()=>{try{return mesh.call(['daemon','status']);}catch{return null;}});
 const card=mesh.call(['node','show']);
 const child=start(['--data-dir',dir,'--json','panel','--port','0'],env,['ignore','pipe','inherit']);
 const lines=createInterface({input:child.stdout});
 const [line]=await once(lines,'line',{signal:AbortSignal.timeout(20000)});lines.close();
 return {dir,mesh,card,work,env,daemon,url:JSON.parse(line).url};
}
async function open(node){
 const page=await browser.newPage({viewport:{width:1360,height:900}});
 page.on('pageerror',error=>console.error(error.message));
 await page.goto(node.url);
 await page.waitForFunction(()=>state.runtime?.mode==='full');
 return page;
}
const exact=(scope,name)=>scope.getByRole('button',{name,exact:true});
const confirm=page=>exact(page.locator('#confirm-dialog'),'确认').click();
function pair(a,b){
 const request=a.mesh.call(['pair','request','--peer',b.card.endpoint,'--expect-fingerprint',b.card.fingerprint]);
 b.mesh.call(['pair','approve',request.request_id,'--expect-fingerprint',a.card.fingerprint]);
 a.mesh.call(['pair','approve',request.request_id,'--expect-fingerprint',b.card.fingerprint]);
}
function stdio(node,profile){
 const child=start(['--data-dir',node.dir,'mcp','--profile',profile],node.env,['pipe','pipe','inherit']);
 const lines=createInterface({input:child.stdout});let id=0;
 async function call(method,params){
  const result=once(lines,'line',{signal:AbortSignal.timeout(45000)});
  child.stdin.write(JSON.stringify({jsonrpc:'2.0',id:++id,method,params})+'\n');
  const [line]=await result,frame=JSON.parse(line);
  assert(frame.id===id&&!frame.error,`MCP ${method} failed: ${JSON.stringify(frame.error)}`);
  return frame.result;
 }
 const ready=call('initialize',{protocolVersion:'2025-06-18',clientInfo:{name:'guided-smoke'}});
 return {child,ready,tool:async(name,args)=>(await call('tools/call',{name,arguments:args})).structuredContent};
}
try{
 const mac=await node('fixture-mac','pi'),win=await node('fixture-windows','dsh');
 pair(mac,win);
 win.mesh.call(['peers','access',mac.card.node_id,'confirm']);
 for(const [node,other] of [[mac,win],[win,mac]])node.mesh.call(['native','discovery',other.card.node_id,'enable']);
 browser=await chromium.launch({headless:true,...(process.env.HMESH_CHROME?{executablePath:process.env.HMESH_CHROME}:{})});
 const a=await open(mac),b=await open(win);
 stage='only management in daily navigation';
 assert(await a.locator('nav[aria-label="主导航"] button').count()===4,'Wrong daily navigation count');
 assert(await a.locator('#new-session').isHidden()&&await a.locator('#sidebar-directory').isHidden(),'Legacy chat visible in daily progress');
 await exact(a,'工作待办').click();
 assert(await a.locator('#new-task').isHidden()&&await a.locator('#development-view').isHidden(),'Legacy editing leaked into inbox');
 await exact(a,'高级设置').click();
 await exact(a,'旧版会话与草稿').click();
 await a.getByLabel('第一条消息').fill('retain this draft');
 await a.locator('#copy-hero-draft').waitFor();
 await exact(a,'Agent 接入').click();
 assert(await a.locator('#open-agent-inventory').isHidden(),'Full scan in daily navigation');
 assert(await a.getByRole('button',{name:'开会话',exact:true}).count()===0,'Chat shortcut still in Agent page');

 stage='native Pi setup and continuous connection';
 await exact(a.locator('#agents-view'),'添加本机 Agent').click();
 await exact(a.locator('#agent-picker'),'Pi').click();
 const pi=a.locator('.agent-guide[data-harness="pi"]');
 await exact(pi,'发起委派').click();
 await exact(pi,'接入 HarnessMesh MCP').click();
 await confirm(a);
 const profile=await until(()=>mac.mesh.call(['native','profiles']).find(p=>p.harness==='pi'));
 await pi.getByText('待连接',{exact:true}).waitFor();
 const connection=stdio(mac,profile.profile_id);
 assert((await connection.ready).serverInfo?.name==='harnessmesh','Pi fixture failed to initialize MCP');
 await a.locator('#refresh').click();
 await pi.getByText('已连接 · 待授权',{exact:true}).waitFor({timeout:20000});
 const second=stdio(mac,profile.profile_id);await second.ready;
 const firstExited=once(connection.child,'exit');connection.child.stdin.end();await firstExited;
 assert(mac.mesh.call(['native','profiles'])[0].connection_state==='online','Closing one client dropped another connection');
 await a.reload();
 await exact(a,'Agent 接入').click();
 await pi.getByText('已连接 · 待授权',{exact:true}).waitFor({timeout:15000});
 await exact(pi,'发起委派').click();
 await pi.getByLabel('委派范围').selectOption('cross_computer');
 await pi.getByText('向开启双向发现的配对电脑显示名片').click();
 await exact(pi,'保存发起授权').click();
 await pi.getByText('已保存发起授权。',{exact:true}).waitFor();
 assert(!mac.mesh.call(['agent','inventory']).scanned_at,'MCP registration performed a full scan');
 assert(mac.mesh.call(['agents','list']).length===0,'Source-only setup also registered an ACP executor');

 stage='prepare, verify and authorize DSH on one card';
 await exact(b,'Agent 接入').click();
 await exact(b.locator('#agents-view'),'添加本机 Agent').click();
 const dshLabel=win.mesh.call(['agent','catalog']).agents.find(entry=>entry.kind==='dsh').label;
 await exact(b.locator('#agent-picker'),dshLabel).click();
 const dsh=b.locator('.agent-guide[data-harness="dsh"]');
 await exact(dsh,'发起委派').click();
 await exact(dsh,'接入 HarnessMesh MCP').click();
 await confirm(b);
 const dshProfile=await until(()=>win.mesh.call(['native','profiles']).find(p=>p.harness==='dsh'));
 const dshMcp=stdio(win,dshProfile.profile_id);await dshMcp.ready;
 await b.locator('#refresh').click();
 await dsh.getByText('已连接 · 待授权',{exact:true}).waitFor({timeout:15000});
 await exact(dsh,'接收委派').click();
 assert(await exact(dsh,'发起委派').getAttribute('aria-expanded')==='false'&&
  await exact(dsh,'接收委派').getAttribute('aria-expanded')==='true','Capabilities did not open independently');
 await dsh.getByText('添加项目目录',{exact:true}).click();
 await dsh.getByLabel('项目目录',{exact:true}).fill(win.work);
 await exact(dsh,'添加并选择目录').click();
 await dsh.getByLabel('默认会话项目').locator('option').filter({hasText:'work'}).waitFor({state:'attached'});
 await exact(dsh,'检查 ACP 并登记').click();
 let verificationId;
 const verifyPattern='**/api/agents/*/verify';
 await b.route(verifyPattern,async route=>{
  const response=await route.fetch();
  verificationId=(await response.json()).data?.task_id;
  await route.fulfill({status:502,json:{error:{code:'PEER_UNREACHABLE'}}});
 });
 await exact(dsh,'验证运行').click();
 await confirm(b);
 await dsh.locator('.guide-status.error').waitFor();
 assert(verificationId,'Verification never reached the executor');
 await b.unroute(verifyPattern);
 await exact(dsh,'验证运行').click();
 await dsh.getByText('运行验证已通过。',{exact:true}).waitFor({timeout:30000});
 const verification=win.mesh.call(['task','list']).executions;
 assert(verification.length===1&&verification[0].task_id===verificationId,'Recovering verification started a duplicate model request');
 assert(await dsh.getAttribute('data-agent-id')===dshProfile.profile_id,'Upgrading to receiver created a second identity');
 await exact(dsh,'确认开启接单').click();
 await confirm(b);
 const choice=dsh.getByLabel('来源 Agent');
 await until(async()=>{
  if(await choice.locator('option').filter({hasText:'fixture-mac'}).count())return true;
  await exact(dsh,'刷新接入状态').click();
  await exact(dsh,'刷新接入状态').waitFor();
 },20,'Source profile did not arrive through paired discovery');
 const sourceOption=choice.locator('option').filter({hasText:'fixture-mac'});
 assert(await sourceOption.count()===1,'Source discovery contained duplicates');
 await choice.selectOption({label:await sourceOption.textContent()});
 await exact(dsh,'授权来源').click();
 await confirm(b);
 await dsh.getByText('来源授权已保存。',{exact:true}).waitFor();
 assert(!win.mesh.call(['agent','inventory']).scanned_at,'Targeted ACP registration ran a full scan');
 await b.reload();
 await exact(b,'Agent 接入').click();
 await dsh.getByText('已开启',{exact:true}).waitFor({timeout:15000});
 const screenshots=process.env.HMESH_SCREENSHOT_DIR;
 if(screenshots){
  mkdirSync(screenshots,{recursive:true});
  const area=b.locator('#agents-view');
  await area.screenshot({path:join(screenshots,'agent-capabilities.png'),animations:'disabled'});
  await exact(dsh,'接收委派').click();
  await dsh.getByLabel('默认会话项目',{exact:true}).waitFor();
  await area.screenshot({path:join(screenshots,'agent-reception.png'),animations:'disabled'});
  await exact(dsh,'接收委派').click();
 }

 stage='native delegation and result';
 const registry=await second.tool('mesh_list_agents',{});
 const target=registry.agents.find(agent=>agent.node_id===win.card.node_id);
 assert(target?.ready,'Pi could not discover the authorized DSH receiver');
 const request=await second.tool('mesh_send',{agent:target.ref,expected_default_project:target.default_project_id,message:'HMESH_OK'});
 assert(request.request_id&&request.session_id&&request.status==='pending_approval','Expected an accepted request pending local approval');
 await exact(b,'工作待办').click();
 await b.locator('#refresh').click();
 await exact(b,'审阅会话审批').click();
 await exact(b.locator('#session-work-dialog'),'批准').click();
 const receipt=await second.tool('mesh_wait',{request_id:request.request_id,wait_seconds:30});
 assert(receipt.status==='completed'&&receipt.final_text?.includes('HMESH_OK'),'Windows fixture did not return the marker in its final reply');

 stage='independent profiles of the same product';
 const alternate=win.mesh.call(['native','create','dsh','Alternative DSH']);
 const alternateMcp=stdio(win,alternate.profile_id);await alternateMcp.ready;
 const alternative=await b.evaluate(async ({profile_id, project_id})=>unwrap(await api('/agent-inventory/onboard/dsh',{
  method:'POST',body:JSON.stringify({profile_id,project_id})
 })),{profile_id:alternate.profile_id,project_id:target.default_project_id});
 assert(alternative.agent_id===alternate.profile_id&&alternative.agent_id!==target.agent_id,'A second DSH profile inherited the first receiver identity');
 stage='disconnect retains identity';
 const exit=once(second.child,'exit');second.child.stdin.end();await exit;
 await a.locator('#refresh').click();
 await pi.getByText('已断开',{exact:true}).waitFor();
 assert(mac.mesh.call(['native','profiles'])[0].profile_id===profile.profile_id,'Disconnect changed the profile identity');
 console.log(JSON.stringify({passed:true,scope:'two isolated TLS nodes, real panel, ACP fixtures',model_calls:0,request_id:request.request_id,result:'HMESH_OK'}));
}catch(error){
 console.error(`Guided onboarding smoke failed during ${stage}: ${error.message}`);
 process.exitCode=1;
}finally{
 await browser?.close();
 for(const child of children.reverse()){
  if(child.exitCode!==null||child.signalCode!==null)continue;
  const stopped=once(child,'exit');child.kill();await stopped;
 }
 rmSync(root,{recursive:true,force:true});
}
