// Real browser and two disposable TLS nodes. The Pi and DSH executables are ACP fixtures.
import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {chmodSync,copyFileSync,mkdirSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {delimiter,join,resolve} from 'node:path';
import {createInterface} from 'node:readline';
import {Mesh,assert,openPanelAdvanced,until} from './acceptance/common.mjs';

const {chromium}=await import(process.env.HMESH_PLAYWRIGHT_MODULE||'playwright');
const root=mkdtempSync(join(process.platform==='darwin'?'/tmp':tmpdir(),'hmesh-guided-'));
const ext=process.platform==='win32'?'.exe':'';
const binary=resolve('target/debug/hmesh'+ext),fixture=resolve('target/debug/hmesh-fixture'+ext);
const children=[];
let browser,stage='setup';
const screenshots=process.env.HMESH_SCREENSHOT_DIR;

function start(args,env,stdio='ignore'){
 const child=spawn(binary,args,{env,stdio,windowsHide:true});
 children.push(child);
 return child;
}
async function node(name,product){
 const dir=join(root,name),home=join(root,name+'-home'),bin=join(home,'bin'),work=join(home,'work');
 for(const path of [dir,home,bin,work])mkdirSync(path,{recursive:true});
 copyFileSync(fixture,join(bin,product+ext));chmodSync(join(bin,product+ext),0o755);
 const env={...process.env,HOME:home,USERPROFILE:home,CODEX_HOME:join(home,'.codex'),PI_CODING_AGENT_DIR:join(home,'.pi','agent'),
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
 const codexPath=join(mac.env.CODEX_HOME,'config.toml');
 const codexOther='# Keep the other server\n[mcp_servers.other]\ncommand = "keep-me"\n';
 const codexLegacy=`[mcp_servers.harnessmesh]\ncommand = ${JSON.stringify(binary)}\nargs = ["--data-dir", ${JSON.stringify(mac.dir)}, "mcp"]\nenabled = false\n\n${codexOther}`;
 mkdirSync(mac.env.CODEX_HOME,{recursive:true});
 writeFileSync(codexPath,codexLegacy);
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
 assert(await a.locator('[data-view="settings"], #advanced-tools-view').count()===0,'Old settings still have an entry point');
 await openPanelAdvanced(a,'sessions');
 await a.getByLabel('第一条消息').fill('retain this draft');
 await a.locator('#copy-hero-draft').waitFor();
 await exact(a,'Agent 接入').click();
 assert(await exact(a,'本机接入扫描').count()===0,'Full scan in daily navigation');
 assert(await a.getByRole('button',{name:'开会话',exact:true}).count()===0,'Chat shortcut still in Agent page');

 stage='detach a disabled legacy Codex registration';
 const legacyCodex=a.locator('.agent-guide[data-harness="codex"][data-legacy-mcp]');
 await a.locator('#agent-inspector-list [data-agent-kind="codex"][aria-current="true"]').waitFor();
 await a.locator('#agent-search').fill('no such Agent');
 await a.locator('#agent-inspector-detail').getByText('没有匹配的 Agent',{exact:true}).waitFor();
 await a.locator('#agent-search').fill('Codex');
 await exact(legacyCodex,'解除接入').click();
 await a.locator('#confirm-description').getByText(codexPath,{exact:true}).waitFor();
 assert(readFileSync(codexPath,'utf8')===codexLegacy,'Opening the Codex preview changed the file');
 await confirm(a);
 await legacyCodex.waitFor({state:'detached'});
 const codexAfter=readFileSync(codexPath,'utf8');
 assert(!codexAfter.includes('mcp_servers.harnessmesh')&&codexAfter.includes(codexOther),'Removing legacy Codex changed another server or left the HarnessMesh entry');
 assert(mac.mesh.call(['native','profiles']).length===0,'Removing legacy Codex created a native profile');
 await a.locator('#agent-search').fill('');
 assert(await a.locator('#agent-inspector-list').getByText('暂无本机 Agent',{exact:true}).isVisible(),'Empty state lost the left list');
 await a.locator('#agent-inspector-detail').getByRole('button',{name:'选择客户端',exact:true}).waitFor();

 stage='onboard a new Pi configuration alongside an existing profile';
 const oldPi=mac.mesh.call(['native','create','pi','Existing Pi']);
 const oldPiMcp=stdio(mac,oldPi.profile_id);await oldPiMcp.ready;
 await a.locator('#refresh').click();
 await a.locator('#agent-inspector-list').getByText('Existing Pi',{exact:true}).waitFor();
 await exact(a.locator('#agents-view'),'接入 Agent').click();
 await exact(a.locator('#agent-picker'),'Pi').click();
 const piDraft=a.locator('#agent-inspector-detail [data-agent-key="product:pi"]');
 await exact(piDraft,'发起委派').click();
 await exact(piDraft,'接入 HarnessMesh MCP').click();
 await confirm(a);
 const profile=await until(()=>mac.mesh.call(['native','profiles']).find(p=>p.profile_id!==oldPi.profile_id&&p.harness==='pi'&&p.mcp_verified_at));
 const pi=a.locator(`.agent-guide[data-native-profile="${profile.profile_id}"]`);
 await pi.waitFor();
 assert(await a.locator('#agent-inspector-list [aria-current="true"]').getAttribute('data-agent-key')===profile.profile_id,'Selection returned to the old profile after installation');
 assert(mac.mesh.call(['native','profiles']).find(p=>p.profile_id===oldPi.profile_id)?.scope==='denied','New installation changed the original profile');
 assert(!profile.registered_at&&!profile.last_connected_at&&profile.connection_state==='awaiting_connection',
  'Setup verification claimed that the real Pi client connected');
 await pi.locator('.guide-card-state').filter({hasText:/^握手通过$/}).waitFor();
 await pi.getByRole('radio',{name:'允许跨电脑',exact:true}).check();
 await pi.getByText('向开启双向发现的配对电脑显示名片').click();
 await exact(pi,'保存发起授权').click();
 await pi.getByText('已保存发起授权。',{exact:true}).waitFor();
 if(screenshots){
  mkdirSync(screenshots,{recursive:true});
  await a.locator('#agent-inspector-detail').screenshot({path:join(screenshots,'source-mcp.png'),animations:'disabled'});
 }
 const connection=stdio(mac,profile.profile_id);
 assert((await connection.ready).serverInfo?.name==='harnessmesh','Pi fixture failed to initialize MCP');
 await a.locator('#refresh').click();
 await pi.locator('.guide-card-state').filter({hasText:/^已连接$/}).waitFor({timeout:20000});
 await pi.locator('.guide-mcp-line').getByText('客户端在线',{exact:true}).waitFor();
 const second=stdio(mac,profile.profile_id);await second.ready;
 const firstExited=once(connection.child,'exit');connection.child.stdin.end();await firstExited;
 assert(mac.mesh.call(['native','profiles']).find(p=>p.profile_id===profile.profile_id).connection_state==='online','Closing one client dropped another connection');
 await a.reload();
 await exact(a,'Agent 接入').click();
 await a.locator(`#agent-inspector-list [data-agent-key="${profile.profile_id}"]`).click();
 await pi.locator('.guide-card-state').filter({hasText:/^已连接$/}).waitFor({timeout:15000});
 await exact(pi,'发起委派').click();
 assert(await pi.getByRole('radio',{name:'允许跨电脑',exact:true}).isChecked(),'Preconfigured source scope was lost at native connect');
 await a.locator('#agent-inspector-list [data-agent-kind="pi"][aria-current="true"]').waitFor();
 assert(!mac.mesh.call(['agent','inventory']).scanned_at,'MCP registration performed a full scan');
 assert(mac.mesh.call(['agents','list']).length===0,'Source-only setup also registered an ACP executor');

 stage='prepare, verify and authorize DSH on one card';
 const dshConfigDir=join(win.env.DSH_HOME,'profiles','web');
 const dshConfig=join(dshConfigDir,'cordis.patch.yml');
 const otherConfig="# Keep this DSH service\n- id: other-server\n  name: '@deepseek-ai/dsh-mcp-client'\n  config:\n    serverName: fixture\n    transport: stdio\n    command: fixture-elsewhere\n";
 mkdirSync(dshConfigDir,{recursive:true});
 writeFileSync(dshConfig,otherConfig);
 await exact(b,'Agent 接入').click();
 await exact(b.locator('#agents-view'),'接入 Agent').click();
 const dshLabel=win.mesh.call(['agent','catalog']).agents.find(entry=>entry.kind==='dsh').label;
 await exact(b.locator('#agent-picker'),dshLabel).click();
 const dsh=b.locator('.agent-guide[data-harness="dsh"]');
 await exact(dsh,'发起委派').click();
 await exact(dsh,'接入 HarnessMesh MCP').click();
 await confirm(b);
 const dshProfile=await until(()=>win.mesh.call(['native','profiles']).find(p=>p.harness==='dsh'&&p.mcp_verified_at));
 assert(!dshProfile.registered_at,'Setup verification claimed that the real DSH client connected');
 const dshMcp=stdio(win,dshProfile.profile_id);await dshMcp.ready;
 await b.locator('#refresh').click();
 await dsh.locator('.guide-card-state').filter({hasText:/^已连接$/}).waitFor({timeout:15000});
 await exact(dsh,'接收委派').click();
 assert(await exact(dsh,'发起委派').getAttribute('aria-expanded')==='false'&&
  await exact(dsh,'接收委派').getAttribute('aria-expanded')==='true','Capabilities did not open independently');
 await dsh.getByText('添加项目目录',{exact:true}).click();
 await dsh.getByLabel('项目目录',{exact:true}).fill(win.work);
 await exact(dsh,'添加并选择目录').click();
 await dsh.getByLabel('默认会话项目').locator('option').filter({hasText:'work'}).waitFor({state:'attached'});
 await exact(dsh,'检查 ACP 并登记').click();
 await b.locator('#agent-inspector-detail [data-harness="dsh"][data-agent-id]').waitFor();
 await exact(dsh,'接收委派').click();
 let verificationId;
 const verifyPattern='**/api/agents/*/verify';
 await b.route(verifyPattern,async route=>{
  const response=await route.fetch();
  verificationId=(await response.json()).data?.task_id;
  await route.fulfill({status:502,json:{error:{code:'PEER_UNREACHABLE'}}});
 });
 await exact(dsh.locator('.guide-next-action'),'验证运行').click();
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
 const cannotDetach=await b.evaluate(async profileId=>{
  try{await api(`/native/profiles/${profileId}/detach`);return null;}catch(error){return error.code;}
 },dshProfile.profile_id);
 assert(cannotDetach==='TASK_CONFLICT','Detaching was offered while the managed session awaited approval');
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

 stage='detach removes exactly one MCP registration and its progress';
 const report=await dshMcp.tool('mesh_report',{state:'done',summary:'Original DSH progress'});
 const otherReport=await alternateMcp.tool('mesh_report',{state:'working',summary:'Alternate DSH progress'});
 assert(report.thread_id&&otherReport.thread_id&&report.thread_id!==otherReport.thread_id,'Native reports did not bind to distinct profiles');
 await exact(b,'运行与进展').click();
 const progress=b.locator('.progress-row');
 await progress.filter({hasText:'Original DSH progress'}).waitFor();
 await progress.filter({hasText:'Alternate DSH progress'}).waitFor();
 await b.locator(`.progress-row[data-thread="session:${request.session_id}"]`).waitFor();
 stage='sidebar reports use the exact profile';
 const originalSidebar=b.locator(`#sidebar-agents [data-profile-id="${dshProfile.profile_id}"]`);
 const alternateSidebar=b.locator(`#sidebar-agents [data-profile-id="${alternate.profile_id}"]`);
 await originalSidebar.click();
 const reports=b.getByRole('region',{name:'Agent 上报'});
 await reports.getByText('Original DSH progress',{exact:true}).waitFor();
 assert(!(await reports.textContent()).includes('Alternate DSH progress'),'The sidebar mixed two DSH profiles');
 await alternateSidebar.click();
 await reports.getByText('Alternate DSH progress',{exact:true}).waitFor();
 assert(!(await reports.textContent()).includes('Original DSH progress'),'Changing selection left the previous report');
 await exact(b,'返回全部进展').click();
 await progress.filter({hasText:'Original DSH progress'}).waitFor();
 stage='detach removes exactly one MCP registration and its progress';
 await exact(b,'Agent 接入').click();
 const originalCard=b.locator(`.agent-guide[data-native-profile="${dshProfile.profile_id}"]`);
 const alternateCard=b.locator(`.agent-guide[data-native-profile="${alternate.profile_id}"]`);
 const directory=b.locator('#agent-inspector-list');
 await directory.getByRole('button',{name:/Alternative DSH/}).click();
 await alternateCard.waitFor();
 assert(await originalCard.isHidden(),'Selecting another Agent left the previous details visible');
 await directory.getByText(dshLabel,{exact:true}).click();
 await originalCard.waitFor();
 if(screenshots){
  await b.setViewportSize({width:1280,height:800});
  const bounds=await b.locator('#agent-inspector-detail').boundingBox();
  const heading=await originalCard.locator('.entity-top').boundingBox();
  assert(heading&&bounds&&heading.width>bounds.width-50,'The selected Agent details do not fill the right pane');
  await b.screenshot({path:join(screenshots,'agent-inspector.png'),animations:'disabled'});
 }
 await exact(originalCard,'解除接入').click();
 await b.locator('#confirm-description').getByText(dshConfig,{exact:true}).waitFor();
 const beforeDetach=readFileSync(dshConfig,'utf8');
 await b.locator('#confirm-cancel').click();
 assert(readFileSync(dshConfig,'utf8')===beforeDetach,'Cancel modified the original configuration');
 await exact(originalCard,'解除接入').click();
 await b.locator('#confirm-dialog').waitFor();
 const editedConfig=beforeDetach+'\n# changed after preview\n';
 writeFileSync(dshConfig,editedConfig);
 const rejectedDetach=b.waitForResponse(response=>response.url().endsWith('/detach')&&response.request().method()==='POST');
 await confirm(b);
 const rejected=await (await rejectedDetach).json();
 assert(rejected.error?.code==='TASK_CONFLICT',`Stale preview returned ${rejected.error?.code||'success'}`);
 assert(readFileSync(dshConfig,'utf8')===editedConfig,'A stale detach preview overwrote a config edit');
 await exact(originalCard,'解除接入').click();
 await confirm(b);
 await originalCard.waitFor({state:'detached'});
 await alternateCard.waitFor();
 await originalSidebar.waitFor({state:'detached'});
 await alternateSidebar.waitFor();
 const afterDetach=readFileSync(dshConfig,'utf8');
 assert(!afterDetach.includes(dshProfile.profile_id)&&afterDetach.includes(otherConfig)&&afterDetach.includes('# changed after preview'),'Detaching removed another service or left the MCP entry');
 const detached=win.mesh.call(['native','profiles']).find(p=>p.profile_id===dshProfile.profile_id);
 assert(detached?.detached&&detached.connection_state==='detached'&&detached.scope==='denied','The removed MCP profile stayed authorized');
 const revoked=await dshMcp.tool('mesh_report',{state:'working',summary:'Revoked client update'});
 assert(revoked.error?.code==='UNAUTHENTICATED',`Detached profile credential returned ${revoked.error?.code||'success'}`);
 await exact(b,'运行与进展').click();
 await progress.filter({hasText:'Alternate DSH progress'}).waitFor();
 await progress.filter({hasText:'Original DSH progress'}).waitFor({state:'detached'});
 await b.locator(`.progress-row[data-thread="session:${request.session_id}"]`).waitFor({state:'detached'});
 const saved=win.mesh.call(['session','show',request.session_id]);
 assert(saved.last_final_text?.includes('HMESH_OK'),'Detaching deleted the original result');

 stage='reattach requires a new MCP connection and consent';
 const preview=win.mesh.call(['agent','connect-mcp','dsh']);
 const reapplied=win.mesh.call(['agent','connect-mcp','dsh','--confirm',preview.confirm]);
 assert(reapplied.installed&&reapplied.args.includes(dshProfile.profile_id),'Reattachment changed the profile identity');
 const reattached=win.mesh.call(['native','profiles']).find(p=>p.profile_id===dshProfile.profile_id);
 assert(!reattached.detached&&reattached.scope==='denied'&&!reattached.registered_at&&!reattached.mcp_verified_at,
  'Reattachment restored old permissions or stale connection evidence');
 assert((await dshMcp.tool('mesh_report',{state:'done',summary:'Old connection after reattach'})).error,'Reattachment revived an old MCP credential');
 const fresh=stdio(win,dshProfile.profile_id);await fresh.ready;
 const preparedAgain=await b.evaluate(async ({profile_id,project_id})=>unwrap(await api('/agent-inventory/onboard/dsh',{
  method:'POST',body:JSON.stringify({profile_id,project_id})
 })),{profile_id:dshProfile.profile_id,project_id:target.default_project_id});
 assert(preparedAgain.agent_id===dshProfile.profile_id&&preparedAgain.managed_run==='not_checked',
  'Reopening receiver setup did not retain the identity and require a fresh verification');
 await b.locator('#progress-refresh').click();
 await progress.filter({hasText:'Alternate DSH progress'}).waitFor();
 await progress.filter({hasText:'Original DSH progress'}).waitFor({state:'detached'});
 await b.locator(`.progress-row[data-thread="session:${request.session_id}"]`).waitFor({state:'detached'});

 stage='disconnect retains identity';
 const exit=once(second.child,'exit');second.child.stdin.end();await exit;
 await a.locator('#refresh').click();
 await pi.locator('.guide-card-state').filter({hasText:/^已断开$/}).waitFor();
 assert(mac.mesh.call(['native','profiles']).find(p=>p.profile_id===profile.profile_id)?.connection_state==='disconnected','Disconnect changed the profile identity');
 console.log(JSON.stringify({passed:true,scope:'two isolated TLS nodes, real panel, ACP fixtures',model_calls:0,request_id:request.request_id,result:'HMESH_OK',detach_verified:true}));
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
