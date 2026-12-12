// Real browser and two disposable TLS nodes. The Pi and DSH executables are ACP fixtures.
import {spawn} from 'node:child_process';
import {randomUUID} from 'node:crypto';
import {once} from 'node:events';
import {chmodSync,copyFileSync,cpSync,existsSync,mkdirSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {delimiter,join,resolve} from 'node:path';
import {createInterface} from 'node:readline';
import {Mesh,assert,openPanelAdvanced,until} from './acceptance/common.mjs';
import {prepare} from './architecture-acceptance/fixture.mjs';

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
 const child=start(['--data-dir',dir,'--json','panel','--admin','--port','0'],env,['ignore','pipe','inherit']);
 const lines=createInterface({input:child.stdout});
 const [line]=await once(lines,'line',{signal:AbortSignal.timeout(20000)});lines.close();
 return {dir,mesh,card,work,env,daemon,url:JSON.parse(line).url};
}
async function open(node){
 const page=await browser.newPage({viewport:{width:1360,height:900}});
 page.on('pageerror',error=>console.error(error.message));
 await page.goto(node.url);
 await page.waitForFunction(()=>state.runtime?.mode==='full');
 assert(await page.evaluate(()=>state.runtime.daemon.api_features.includes('single-native-agent-v1')),
  'The panel did not advertise native Agent selection');
 assert(await page.evaluate(()=>state.runtime.daemon.api_features.includes('device-grants-v1')),
  'The panel did not advertise device permissions');
 assert(await page.evaluate(()=>state.runtime.daemon.api_features.includes('native-detach-cleanup-v1')),
  'The panel did not advertise two-part Agent cleanup');
 return page;
}
const exact=(scope,name)=>scope.getByRole('button',{name,exact:true});
const confirm=page=>page.locator('#confirm-accept').click();
function pair(a,b){
 const request=a.mesh.call(['pair','request','--peer',b.card.endpoint,'--expect-fingerprint',b.card.fingerprint]);
 b.mesh.call(['pair','approve',request.request_id,'--expect-fingerprint',a.card.fingerprint]);
 a.mesh.call(['pair','approve',request.request_id,'--expect-fingerprint',b.card.fingerprint]);
}
// Provision only the fixed test and its evidence. The panel still has to grant
// this device access to the enrolled receiver, and revoking it must stop both.
function registerFixedTest(win,mac,id){
 const files=prepare(join(root,'guided-test'),'B');
 cpSync(files.project,win.work,{recursive:true});
 const {agent,project_id}=win.mesh.call(['agent','summary',id]);
 const project_ref='guided-work',evidence='out/hmesh-test-evidence.json';
 const recipe={recipe_id:'guided-check',revision:1};
 const config=join(files.owner,'agent.toml');
 writeFileSync(config,[
  '[agent]',`name=${JSON.stringify(agent.name)}`,'harness="dsh"',`project_id="${project_id}"`,
  '[project]',`root=${JSON.stringify(win.work)}`,`logical_ref="${project_ref}"`,'allowed_tools=["read"]',`artifact_paths=["${evidence}"]`,
  '[adapter]',`executable=${JSON.stringify(join(win.env.HOME,'bin','dsh'+ext))}`,'env_allowlist=[]'
 ].join('\n'));
 win.mesh.call(['agent','update',id,'--config',config]);
 const registration=join(files.owner,'recipe.json');
 writeFileSync(registration,JSON.stringify({
  card:{reference:recipe,agent_id:id,project_id,checker_sha256:files.checker_sha256},
  runner:process.execPath,checker:files.checker
 }));
 win.mesh.call(['test-recipe','register','--file',registration]);
 const policy=join(files.owner,'policy.toml');
 writeFileSync(policy,[
  '[[artifact_exports]]',`peer="${mac.card.node_id}"`,`agent="${id}"`,`project="${project_id}"`,`paths=["${evidence}"]`,
  '[[test_recipe_grants]]',`peer="${mac.card.node_id}"`,`recipe={recipe_id="${recipe.recipe_id}",revision=${recipe.revision}}`
 ].join('\n'));
 win.mesh.call(['policy','--file',policy]);
 win.mesh.call(['peers','access',mac.card.node_id,'confirm']);
 return {project_ref,recipe,commit:files.base};
}
function stdio(node,profile){
 const idValue=typeof profile==='string'?profile:profile.profile_id;
 const installation=typeof profile==='string'?null:profile.installation;
 const child=start(['--data-dir',node.dir,'mcp','--profile',idValue,...(installation?['--installation',installation]:[])],node.env,['pipe','pipe','inherit']);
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
 await a.locator('#agent-inspector-detail').getByRole('button',{name:'接入 Agent',exact:true}).waitFor();

 stage='explicitly switch an existing Pi to the managed configuration';
 const oldPi=mac.mesh.call(['native','create','pi','Existing Pi']);
 const oldPiMcp=stdio(mac,oldPi.profile_id);await oldPiMcp.ready;
 const oldReport=await oldPiMcp.tool('mesh_report',{state:'done',summary:'Pi progress before switching'});
 mac.mesh.call(['native','scope',oldPi.profile_id,'cross-computer','--discoverable']);
 await a.locator('#refresh').click();
 await a.locator('#agent-inspector-list').getByText('Existing Pi',{exact:true}).waitFor();
 await exact(a.locator('#agents-view'),'接入 Agent').click();
 const cards=a.locator('#agent-picker-products button');
 const cardRows=await cards.evaluateAll(cards=>cards.map(card=>card.getBoundingClientRect().top));
 assert(cardRows.length>=4&&cardRows[0]===cardRows[2]&&cardRows[3]>cardRows[2],'Desktop Agent picker does not have three columns');
 assert(await cards.first().evaluate(card=>getComputedStyle(card).borderRadius)==='8px','Agent picker inherited the capsule button style');
 const pickerIcons=cards.locator('img:visible');
 assert(await pickerIcons.count()===await cards.count(),'Missing product artwork in the Agent picker');
 await pickerIcons.evaluateAll(images=>Promise.all(images.map(image=>image.decode())));
 await exact(a.locator('#agent-picker'),'Pi').click();
 const pi=a.locator(`.agent-guide[data-native-profile="${oldPi.profile_id}"]`);
 await pi.waitFor();
 const switchPreview=mac.mesh.call(['agent','connect-mcp','pi']);
 assert(switchPreview.switch_required,'Preview did not require an explicit configuration switch');
 assert(await a.locator('#agent-inspector-list [data-agent-kind="pi"]').count()===1,'Picker created a duplicate Pi card');
 const rejectedSwitch=await a.evaluate(async confirm=>{
  try{await api('/agent-inventory/mcp/pi',{method:'POST',body:JSON.stringify({confirm})});return null;}
  catch(error){return error.code;}
 },switchPreview.confirm);
 assert(rejectedSwitch==='TASK_CONFLICT','An implicit switch changed the active Pi connection');
 await exact(pi,'切换接入配置').click();
 await a.getByText('切换接入配置？',{exact:true}).waitFor();
 await a.locator('#confirm-cancel').click();
 assert((await oldPiMcp.tool('mesh_list_agents',{})).error===undefined,'Cancel revoked the active Pi connection');
 const editPath=switchPreview.config;
 const existed=existsSync(editPath);
 const beforeSwitch=existed?readFileSync(editPath,'utf8'):null;
 const changedSwitch=JSON.stringify({mcpServers:{unrelated:{command:'fixture-keep'}}});
 mkdirSync(mac.env.PI_CODING_AGENT_DIR,{recursive:true});
 writeFileSync(editPath,changedSwitch);
 const staleInstall=await a.evaluate(async confirm=>{
  try{await api('/agent-inventory/mcp/pi',{method:'POST',body:JSON.stringify({confirm,switch:true})});return null;}
  catch(error){return error.code;}
 },switchPreview.confirm);
 assert(staleInstall==='TASK_CONFLICT'&&readFileSync(editPath,'utf8')===changedSwitch,
  'A stale write preview altered the client configuration');
 if(existed)writeFileSync(editPath,beforeSwitch);else rmSync(editPath);
 await exact(pi,'切换接入配置').click();
 await confirm(a);
 const profile=await until(()=>mac.mesh.call(['native','profiles']).find(p=>p.profile_id===oldPi.profile_id&&p.mcp_verified_at));
 assert(await a.locator('#agent-inspector-list [aria-current="true"]').getAttribute('data-agent-key')===profile.profile_id,'Switch did not stay on the original card');
 assert(mac.mesh.call(['native','profiles']).filter(p=>p.harness==='pi').length===1&&profile.scope==='denied'&&!profile.discoverable,
  'Switch created a profile or preserved authorization');
 assert((await oldPiMcp.tool('mesh_report',{state:'working',summary:'Stale Pi'})).error?.code==='UNAUTHENTICATED',
  'The old connection retained its credential');
 await exact(a,'运行与进展').click();
 assert(oldReport.thread_id,'Old Pi report was not recorded');
 await a.locator('.progress-row').filter({hasText:'Pi progress before switching'}).waitFor();
 await exact(a,'Agent 接入').click();
 assert(!profile.registered_at&&!profile.last_connected_at&&profile.connection_state==='awaiting_connection',
  'Setup verification claimed that the real Pi client connected');
 await pi.locator('.guide-card-state').filter({hasText:/^握手通过$/}).waitFor();
 await exact(pi,'重新检查连接').waitFor();
 assert(await pi.getByLabel('委派范围',{exact:true}).isHidden(),'An unconnected MCP profile skipped the client connection step');
 const connection=stdio(mac,profile);
 assert((await connection.ready).serverInfo?.name==='harnessmesh','Pi fixture failed to initialize MCP');
 await a.locator('#refresh').click();
 await pi.locator('.guide-card-state').filter({hasText:/^已连接$/}).waitFor({timeout:20000});
 await pi.getByLabel('委派范围',{exact:true}).selectOption('cross_computer');
 await exact(pi,'保存发起授权').click();
 await pi.getByText('已保存发起授权。',{exact:true}).waitFor();
 if(screenshots){
  mkdirSync(screenshots,{recursive:true});
  await a.locator('#agent-inspector-detail').screenshot({path:join(screenshots,'source-mcp.png'),animations:'disabled'});
 }
 await pi.getByRole('tab',{name:'接入检查'}).click();
 await pi.getByRole('tabpanel').getByText('已连接',{exact:true}).waitFor();
 await pi.getByRole('tab',{name:'委派与授权'}).click();
 const second=stdio(mac,profile);await second.ready;
 const firstExited=once(connection.child,'exit');connection.child.stdin.end();await firstExited;
 assert(mac.mesh.call(['native','profiles']).find(p=>p.profile_id===profile.profile_id).connection_state==='online','Closing one client dropped another connection');
 await a.reload();
 await exact(a,'Agent 接入').click();
 await a.locator(`#agent-inspector-list [data-agent-key="${profile.profile_id}"]`).click();
 await pi.locator('.guide-card-state').filter({hasText:/^已连接$/}).waitFor({timeout:15000});
 assert(await pi.getByLabel('委派范围',{exact:true}).inputValue()==='cross_computer','Saved MCP scope was lost after refresh');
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
 const inspectionRoute='**/api/agent-inventory/onboard/dsh';
 const finishInspection=Promise.withResolvers();
 let inspections=0;
 await b.route(inspectionRoute,async route=>{
  if(++inspections===1)return route.fulfill({status:502,json:{error:{code:'PEER_UNREACHABLE'}}});
  await finishInspection.promise;
  return route.continue();
 });
 await exact(b.locator('#agent-picker'),dshLabel).click();
 const dsh=b.locator('.agent-guide[data-harness="dsh"]');
 await exact(dsh,'重新读取').click();
 await dsh.getByText('正在读取接入设置…',{exact:true}).waitFor();
 assert(await dsh.getByRole('tablist').count()===0&&await exact(dsh,'解除接入').count()===0,
  'An unloaded Agent flashed its settings or detach button');
 finishInspection.resolve();
 const sourcePanel=dsh.getByRole('region',{name:'发起委派',exact:true});
 const receiverPanel=dsh.getByRole('region',{name:'接收委派',exact:true});
 const initialInstall=exact(sourcePanel,'接入 MCP');
 const registerReceiver=exact(receiverPanel,'检查 ACP 并登记');
 const currentStep=track=>track.locator('.guide-capability-step[aria-current=step]');
 const stepLabels=track=>track.locator('.guide-capability-step > span:nth-child(2)').allTextContents();
 await initialInstall.waitFor();
 await b.unroute(inspectionRoute);
 const sameEdge=async(first,second)=>{
  const [a,b]=await Promise.all([first.boundingBox(),second.boundingBox()]);
  assert(a&&b&&Math.abs((a.x+a.width)-(b.x+b.width))<1,'Controls in the same group do not end on the same edge');
 };
 const assertSameBounds=(actual,expected,message)=>{
  assert(actual&&expected&&['x','y','width','height'].every(key=>Math.abs(actual[key]-expected[key])<1),message);
 };
 const [installBounds,registerBounds]=await Promise.all([initialInstall.boundingBox(),registerReceiver.boundingBox()]);
 assert(installBounds&&registerBounds&&Math.abs(installBounds.y-registerBounds.y)<1,'Dual-track actions should share a bottom row');
 assert(await receiverPanel.getByLabel('默认会话目录',{exact:true}).isVisible(),'Initial execution track hid its directory picker');
 assert(JSON.stringify(await stepLabels(sourcePanel))===JSON.stringify(['写入 MCP 配置','验证握手','客户端连接','设置委派范围']),
  'The MCP track did not match the proposal order');
 assert(JSON.stringify(await stepLabels(receiverPanel))===JSON.stringify(['选择项目目录','检查并登记 ACP','验证运行','开启接单']),
  'Built-in ACP did not use the proposal order');
 await currentStep(sourcePanel).getByText('写入 MCP 配置',{exact:true}).waitFor();
 await currentStep(receiverPanel).getByText(await registerReceiver.isDisabled()?'选择项目目录':'检查并登记 ACP',{exact:true}).waitFor();
 if(screenshots){
  await b.locator('.theme-options label[title="深色"] .theme-button').click();
  await dsh.screenshot({path:join(screenshots,'delegation-before-connection.png'),animations:'disabled'});
  await b.locator('.theme-options label[title="浅色"] .theme-button').click();
 }
 const mcpVerifyPattern='**/api/native/profiles/*/verify-mcp';
 await b.route(mcpVerifyPattern,route=>route.fulfill({status:502,json:{error:{code:'PEER_UNREACHABLE'}}}));
 await initialInstall.click();
 await confirm(b);
 const mcpRetry=exact(sourcePanel,'验证 MCP 连接');
 await mcpRetry.waitFor();
 await currentStep(sourcePanel).getByText('验证握手',{exact:true}).waitFor();
 await b.unroute(mcpVerifyPattern);
 await mcpRetry.click();
 const dshProfile=await until(()=>win.mesh.call(['native','profiles']).find(p=>p.harness==='dsh'&&p.mcp_verified_at));
 assert(!dshProfile.registered_at,'Setup verification claimed that the real DSH client connected');
 await currentStep(sourcePanel).getByText('客户端连接',{exact:true}).waitFor();
 await exact(sourcePanel,'重新检查连接').waitFor();
 const dshMcp=stdio(win,dshProfile);await dshMcp.ready;
 await b.locator('#refresh').click();
 await dsh.locator('.guide-card-state').filter({hasText:/^已连接$/}).waitFor({timeout:15000});
 await b.evaluate(()=>{state.runtime.capabilities.folder_picker=true;});
 await sourcePanel.waitFor();
 await receiverPanel.waitFor();
 await sourcePanel.getByText('MCP 已连接',{exact:true}).waitFor();
 await currentStep(sourcePanel).getByText('设置委派范围',{exact:true}).waitFor();
 assert(await exact(sourcePanel,'查看接入').isVisible(),'A connected client lost its MCP entry');
 assert(await initialInstall.count()===0,'A connected client offered a duplicate MCP installation');
 const [sourceBounds,receiverBounds]=await Promise.all([sourcePanel.boundingBox(),receiverPanel.boundingBox()]);
 assert(sourceBounds&&receiverBounds&&Math.abs(sourceBounds.y-receiverBounds.y)<1&&sourceBounds.x+sourceBounds.width<=receiverBounds.x,
  'Delegation and execution were not arranged side by side');
 const sourceDraft=sourcePanel.getByLabel('委派范围',{exact:true});
 const scopeBounds=await sourceDraft.boundingBox();
 const inspectBounds=await exact(sourcePanel,'查看接入').boundingBox();
 await sourceDraft.selectOption('cross_computer');
 assertSameBounds(await sourceDraft.boundingBox(),scopeBounds,'Changing scope moved its selector');
 assertSameBounds(await exact(sourcePanel,'保存发起授权').boundingBox(),inspectBounds,'Saving scope did not reuse the right-hand action position');
 assert(await exact(sourcePanel,'查看接入').isHidden(),'Editing scope showed two competing actions');
 const chooseFolder=exact(receiverPanel,'选择文件夹…');
 await sameEdge(chooseFolder,registerReceiver);
 assert((await registerReceiver.boundingBox()).y>(await chooseFolder.boundingBox()).y,'The ACP action was not below the directory picker');
 if(screenshots){
  await b.locator('.theme-options label[title="深色"] .theme-button').click();
  await dsh.screenshot({path:join(screenshots,'delegation-receive-setup.png'),animations:'disabled'});
  await b.locator('.theme-options label[title="浅色"] .theme-button').click();
 }
 const extraFolder=join(root,'extra-project');
 const privateFolder=join(root,'private-project');
 for(const path of [extraFolder,privateFolder])mkdirSync(path);
 const privateProject=await b.evaluate(async path=>{
  const project=unwrap(await api('/projects',{method:'POST',body:JSON.stringify({path})}));
  return unwrap(await api('/projects/'+project.project_id,{method:'POST',body:JSON.stringify({hidden:true})}));
 },privateFolder);
 assert(privateProject.hidden,'The private test project was not hidden');
 let pickerInvoked=false;
 await b.route('**/api/folders/pick',route=>{
  pickerInvoked=route.request().method()==='POST'&&route.request().postDataJSON().multiple===true;
  return route.fulfill({json:{data:{paths:[win.work,extraFolder]}}});
 });
 await exact(receiverPanel,'选择文件夹…').click();
 const initialDirectory=receiverPanel.getByLabel('默认会话目录');
 for(const name of ['work','extra-project']){
  await initialDirectory.locator('option').filter({hasText:name}).waitFor({state:'attached'});
 }
 assert(pickerInvoked,'Adding a project did not invoke the system folder picker API');
 assert(await sourceDraft.inputValue()==='cross_computer','Adding a receiver project discarded the source scope draft');
 const selectedBeforeCancel=await initialDirectory.inputValue();
 assert(await initialDirectory.locator('option:checked').textContent()==='work','The first selected folder did not remain the default');
 await b.unroute('**/api/folders/pick');
 await b.route('**/api/folders/pick',route=>route.fulfill({json:{data:{cancelled:true}}}));
 const projectsBeforeCancel=await b.evaluate(async()=>unwrap(await api('/projects')));
 const cancellation=b.waitForResponse(resp=>resp.url().endsWith('/api/folders/pick')&&resp.request().method()==='POST');
 await exact(receiverPanel,'选择文件夹…').click();
 await cancellation;
 await until(()=>exact(receiverPanel,'选择文件夹…').isEnabled());
 const projectsAfterCancel=await b.evaluate(async()=>unwrap(await api('/projects')));
 assert(JSON.stringify(projectsBeforeCancel)===JSON.stringify(projectsAfterCancel)&&
  await initialDirectory.inputValue()===selectedBeforeCancel,'Cancelling the picker changed the projects or default');
 await sourceDraft.selectOption('denied');
 await b.unroute('**/api/folders/pick');
 await exact(dsh,'检查 ACP 并登记').click();
 await b.locator('#agent-inspector-detail [data-harness="dsh"][data-agent-id]').waitFor();
 await currentStep(receiverPanel).getByText('验证运行',{exact:true}).waitFor();
 const fixed=registerFixedTest(win,mac,dshProfile.profile_id);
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
 await currentStep(receiverPanel).getByText('开启接单',{exact:true}).waitFor();
 const verification=win.mesh.call(['task','list']).executions;
 assert(verification.length===1&&verification[0].task_id===verificationId,'Recovering verification started a duplicate model request');
 assert(await dsh.getAttribute('data-agent-id')===dshProfile.profile_id,'Upgrading to receiver created a second identity');
 await exact(dsh,'确认开启接单').click();
 await confirm(b);
 await dsh.getByText('接单已开启。',{exact:true}).waitFor();
 const grantName='fixture-mac 的任务与会话授权';
 const grantDevice=dsh.getByRole('switch',{name:grantName});
 await grantDevice.waitFor();
 assert(await receiverPanel.locator('.guide-capability-step[data-state=complete]').count()===4,'Enabled ACP track did not show all steps complete');
 assert(await grantDevice.getAttribute('aria-checked')==='false','A newly paired computer was authorized automatically');
 const unauthorized=await second.tool('mesh_list_agents',{});
 assert(!unauthorized.agents.some(agent=>agent.node_id===win.card.node_id),'An ungranted device could discover the receiver');
 await grantDevice.click();
 await dsh.getByText('已授权',{exact:true}).waitFor();
 await exact(b,'电脑与授权').click();
 await exact(b.locator('.paired-card').filter({hasText:'fixture-mac'}),'管理授权').click();
 const deviceSettings=b.locator('#native-settings-dialog');
 const sharedSwitch=deviceSettings.getByRole('switch',{name:grantName});
 assert(await sharedSwitch.getAttribute('aria-checked')==='true','The two pages did not share the device authorization');
 assert(await deviceSettings.getByRole('switch',{name:'fixture-mac 的远端任务审批'}).getAttribute('aria-checked')==='true',
  'Enabling the device changed its separate approval mode');
 await exact(deviceSettings,'完成').click();
 await exact(b,'Agent 接入').click();
 await dsh.getByRole('tab',{name:'执行与目录'}).click();
 const workspace=dsh.getByLabel('工作区模式',{exact:true});
 await workspace.selectOption('git-worktree');
 await dsh.getByLabel('Git 可执行文件',{exact:true}).fill(process.platform==='win32'?'C:\\Git\\bin\\git.exe':'/usr/bin/git');
 await exact(dsh,'保存工作区').click();
 await dsh.getByText('已保存工作区设置。',{exact:true}).waitFor();
 const savedWorkspace=await b.evaluate(async id=>unwrap(await api('/native/receivers/'+id)).workspace,dshProfile.profile_id);
 assert(savedWorkspace.workspace_mode==='git-worktree','Saving did not change the Agent workspace');
 await workspace.selectOption('shared');
 await exact(dsh,'保存工作区').click();
 await until(()=>b.evaluate(async id=>unwrap(await api('/native/receivers/'+id)).workspace.workspace_mode==='shared',dshProfile.profile_id));
 await b.route('**/api/folders/pick',route=>route.fulfill({json:{data:{path:extraFolder}}}));
 await exact(dsh,'添加项目目录').click();
 await dsh.getByRole('button',{name:'编辑 extra-project'}).waitFor();
 await b.unroute('**/api/folders/pick');
 await dsh.getByRole('tab',{name:'委派与授权'}).click();
 const defaultDirectory=receiverPanel.getByLabel('默认会话目录',{exact:true});
 const savedDirectory=await defaultDirectory.inputValue();
 const directoryBounds=await defaultDirectory.boundingBox();
 await defaultDirectory.selectOption({label:'extra-project'});
 const saveDirectory=exact(receiverPanel,'保存默认会话目录');
 assertSameBounds(await defaultDirectory.boundingBox(),directoryBounds,'Changing the default directory moved its selector');
 await sameEdge(defaultDirectory,saveDirectory);
 await defaultDirectory.selectOption(savedDirectory);
 assert(await saveDirectory.isHidden(),'Returning to the saved directory left a save action');
 assert(!win.mesh.call(['agent','inventory']).scanned_at,'Targeted ACP registration ran a full scan');
 await b.reload();
 await exact(b,'Agent 接入').click();
 await receiverPanel.getByText('已开启',{exact:true}).waitFor({timeout:15000});
 const delegationFields=await dsh.getByRole('tabpanel',{name:'委派与授权'}).locator('.guide-capability-actions select,.settings-actions select').evaluateAll(selects=>
  selects.map(select=>{
   const style=getComputedStyle(select);
   const lineHeight=parseFloat(style.lineHeight)||parseFloat(style.fontSize)*1.4;
   return select.clientHeight-parseFloat(style.paddingTop)-parseFloat(style.paddingBottom)>=lineHeight;
  }));
 assert(delegationFields.length===2&&delegationFields.every(Boolean),'Compact delegation controls clip their selected text');
 if(screenshots){
  mkdirSync(screenshots,{recursive:true});
  const area=b.locator('#agents-view');
  await area.screenshot({path:join(screenshots,'agent-capabilities.png'),animations:'disabled'});
   await dsh.getByLabel('默认会话目录',{exact:true}).waitFor();
  await area.screenshot({path:join(screenshots,'agent-reception.png'),animations:'disabled'});
  }

 stage='native delegation and result';
 const registry=await second.tool('mesh_list_agents',{});
 const target=registry.agents.find(agent=>agent.node_id===win.card.node_id);
 assert(target?.ready,'Pi could not discover the authorized DSH receiver');
 const available=target.available_projects.map(project=>project.name);
 assert(available.includes('work')&&available.includes('extra-project')&&!available.includes('private-project'),
  'The device grant did not cover the registered projects or exposed a hidden project');
 const secondSource=mac.mesh.call(['native','create','codex','Mac Codex']);
 const secondSourceMcp=stdio(mac,secondSource.profile_id);await secondSourceMcp.ready;
 mac.mesh.call(['native','scope',secondSource.profile_id,'cross-computer']);
 const otherRegistry=await secondSourceMcp.tool('mesh_list_agents',{});
 assert(otherRegistry.agents.some(agent=>agent.agent_id===target.agent_id&&agent.projects.length===2),
  'The device rule did not apply to another authenticated Agent on the same computer');
 const extraProject=target.available_projects.find(project=>project.name==='extra-project');
 const draft={request_id:randomUUID(),agent:target.ref,project:extraProject.project_id,message:'HMESH_OK'};
 const request=await second.tool('mesh_send',draft);
 assert(request.request_id&&request.session_id&&request.status==='pending_approval','Expected an accepted request pending local approval');
 const repeated=await second.tool('mesh_send',draft);
 assert(repeated.request_id===request.request_id&&repeated.session_id===request.session_id,
  'Retrying the same native request created another session');
 const detachPreflight=()=>b.evaluate(async profileId=>{
  try{await api(`/native/profiles/${profileId}/detach`);return null;}catch(error){return error.code;}
 },dshProfile.profile_id);
 assert(await detachPreflight()==='TASK_CONFLICT','Detaching was offered while the managed session awaited approval');
 await exact(b,'工作待办').click();
 await b.locator('#refresh').click();
 await exact(b,'审阅会话审批').click();
 await exact(b.locator('#session-work-dialog'),'批准').click();
 const receipt=await second.tool('mesh_wait',{request_id:request.request_id,wait_seconds:30});
 assert(receipt.status==='completed'&&receipt.final_text?.includes('HMESH_OK'),'Windows fixture did not return the marker in its final reply');
 const completedRequest=win.mesh.call(['session','show',request.session_id]);
 assert(completedRequest.turns===1,'The duplicate request ran more than one turn');
 assert(completedRequest.project_id===extraProject.project_id,
  'The remote request ran outside the explicitly selected folder');
 const sessionQuery={node_id:win.card.node_id,agent_id:target.agent_id,project_id:extraProject.project_id};
 const visibleSessions=await second.tool('mesh_list_sessions',sessionQuery);
 assert(visibleSessions.sessions?.some(session=>session.session_id===request.session_id),
  'The completed native session was not visible in its project directory');
 const existing=await b.evaluate(async ({agent_id,project_id})=>unwrap(await api('/sessions',{
  method:'POST',body:JSON.stringify({agent_id,project_id,message:'owner session before sharing'})
 })),sessionQuery);
 await until(()=>win.mesh.call(['session','show',existing.session_id]).last_final_text);
 assert(!(await second.tool('mesh_list_sessions',sessionQuery)).sessions.some(session=>session.session_id===existing.session_id),
  'The device grant exposed an existing owner conversation without explicit sharing');
 await exact(b,'电脑与授权').click();
 await exact(b.locator('.paired-card').filter({hasText:'fixture-mac'}),'会话共享').click();
 await deviceSettings.getByLabel('本机会话').selectOption(existing.session_id);
 for(const scope of ['列出会话','追加消息','允许使用原会话上下文','读取自己发起的轮次结果']){
  await deviceSettings.getByLabel(scope,{exact:true}).check();
 }
 await exact(deviceSettings,'保存共享权限').click();
 await deviceSettings.getByText('会话共享已保存。',{exact:true}).waitFor();
 const shared=(await second.tool('mesh_list_sessions',sessionQuery)).sessions.find(session=>session.session_id===existing.session_id);
 assert(shared?.can_continue&&shared.title==='共享会话'&&!shared.access.read_history,'Scoped device sharing did not expose only permitted session data');
 const followUp=await second.tool('mesh_send',{node_id:win.card.node_id,session_id:existing.session_id,message:'HMESH_OK'});
 assert(followUp.status==='pending_approval','Continuation did not respect device approval');
 win.mesh.call(['session','approve',existing.session_id]);
 const followUpReceipt=await second.tool('mesh_wait',{request_id:followUp.request_id,wait_seconds:30});
 assert(followUpReceipt.status==='completed'&&followUpReceipt.final_text?.includes('HMESH_OK'),'Could not continue a shared session without a folder-specific grant');
 await exact(deviceSettings,'关闭原生 MCP 设置').click();
 const pending=await second.tool('mesh_send',{agent:target.ref,project:extraProject.project_id,message:'pending when revoked'});
 assert(pending.status==='pending_approval','The next session did not wait for confirmation');
 const query={operation:'test',project_ref:fixed.project_ref,requirements:{git_commit:fixed.commit,
  recipe:{key:fixed.recipe.recipe_id,revision:fixed.recipe.revision},artifact_kind:'test-evidence'}};
 const found=await second.tool('mesh_find_candidates',query);
 const candidate=found.nodes?.find(node=>node.node_id===win.card.node_id)?.candidates.find(c=>
  c.agent_id===target.agent_id&&c.project_id===target.default_project_id);
 assert(candidate?.selection&&candidate.requires_approval,
  `No approvable fixed test for the enrolled receiver: ${JSON.stringify(candidate?.checks??found.error)}`);
 const taskDraft={request_id:randomUUID(),node_id:win.card.node_id,agent_id:target.agent_id,project:target.default_project_id,
  goal:'Fixture task pending at revocation',git_version:{mode:'pinned',commit:fixed.commit},
  test_recipe:fixed.recipe,network:{selection:candidate.selection}};
 const task=await second.tool('mesh_submit_task',taskDraft);
 assert(task.status==='PENDING_APPROVAL',`Device grant did not authorize one-shot tasks: ${JSON.stringify(task)}`);
 const running=await second.tool('mesh_send',{agent:target.ref,project:extraProject.project_id,message:'fixture:wait-after-output'});
 assert(running.status==='pending_approval','The running-session fixture did not wait for approval');
 win.mesh.call(['session','approve',running.session_id]);
 await until(()=>b.evaluate(async id=>{
  const events=unwrap(await api('/sessions/'+id+'/events?after=0'));
  return JSON.stringify(events).includes('partial reply before interruption');
 },running.session_id));
 assert(await detachPreflight()==='TASK_CONFLICT','Detaching was offered while the managed session was running');
 await exact(b,'电脑与授权').click();
 await exact(b.locator('.paired-card').filter({hasText:'fixture-mac'}),'管理授权').click();
 await sharedSwitch.click();
 await deviceSettings.getByText('未授权',{exact:true}).waitFor();
 await exact(deviceSettings,'完成').click();
 const afterRevoke=await secondSourceMcp.tool('mesh_list_agents',{});
 assert(!afterRevoke.agents.some(agent=>agent.agent_id===target.agent_id),'Disabling the device left the DSH receiver available');
 const deniedSession=await second.tool('mesh_send',{node_id:win.card.node_id,session_id:request.session_id,message:'revoked follow-up'});
 assert(deniedSession.error,'Disabling the device allowed continuing a session');
 const deniedTask=await second.tool('mesh_submit_task',{...taskDraft,request_id:randomUUID()});
 assert(deniedTask.observation==='preflight_blocked'||deniedTask.error,'Disabling the device allowed sending a task');
 assert(win.mesh.call(['task','show',task.task_id]).status==='EXPIRED','The pending task was not expired');
 assert(win.mesh.call(['session','show',pending.session_id]).status==='closed','The pending session was not closed');
 await until(()=>{
  const record=win.mesh.call(['session','show',running.session_id]);
  return ['idle','closed','failed'].includes(record.status)&&!record.active_turn_id;
 });
 await exact(b,'Agent 接入').click();
 assert(await grantDevice.getAttribute('aria-checked')==='false','Revoking in the device dialog did not update the Agent page');

 stage='one native profile per product and independent reports for different products';
 let duplicateDenied=false;
 try{win.mesh.call(['native','create','dsh','Duplicate DSH']);}catch(error){duplicateDenied=String(error).includes('TASK_CONFLICT');}
 assert(duplicateDenied,'The CLI registered a second DSH on the same node');
 const alternate=win.mesh.call(['native','create','codex','Alternative Codex']);
 mkdirSync(win.env.CODEX_HOME,{recursive:true});
 writeFileSync(join(win.env.CODEX_HOME,'config.toml'),
  `[mcp_servers.harnessmesh]\ncommand = ${JSON.stringify(binary)}\nargs = ${JSON.stringify(['--data-dir',win.dir,'mcp','--profile',alternate.profile_id])}\n`);
 const alternateMcp=stdio(win,alternate.profile_id);await alternateMcp.ready;
 win.mesh.call(['native','scope',alternate.profile_id,'local','--discoverable']);
 win.mesh.call(['native','scope',dshProfile.profile_id,'local','--discoverable']);
 const localDirectory=await alternateMcp.tool('mesh_list_agents',{});
 const localDsh=localDirectory.agents.find(agent=>agent.agent_id===target.agent_id);
 assert(localDsh?.local&&localDsh.ready,'Local Codex could not see DSH without a source grant');
 assert(!localDirectory.native_presence.some(card=>card.profile_id===alternate.profile_id),
  'The caller saw its own published name card as another Agent');
 assert(localDirectory.native_presence.some(card=>card.profile_id===dshProfile.profile_id),
  'The directory also removed the other Agent name card');
 const dshDirectory=await dshMcp.tool('mesh_list_agents',{});
 assert(!dshDirectory.agents.some(agent=>agent.agent_id===target.agent_id),
  'A native receiver could delegate a new request to itself');
 const localRequest=await alternateMcp.tool('mesh_send',{agent:localDsh.ref,expected_default_project:localDsh.default_project_id,message:'HMESH_OK'});
 const localReceipt=await alternateMcp.tool('mesh_wait',{request_id:localRequest.request_id,wait_seconds:30});
 assert(localReceipt.status==='completed'&&localReceipt.final_text?.includes('HMESH_OK'),'Local dispatch needed a per-source grant');

 stage='detach removes exactly one MCP registration and its progress';
 const report=await dshMcp.tool('mesh_report',{state:'done',summary:'Original DSH progress'});
 const otherReport=await alternateMcp.tool('mesh_report',{state:'working',summary:'Alternate Codex progress'});
 assert(report.thread_id&&otherReport.thread_id&&report.thread_id!==otherReport.thread_id,'Native reports did not bind to distinct profiles');
 await exact(b,'运行与进展').click();
 const progress=b.locator('.progress-row');
 await progress.filter({hasText:'Original DSH progress'}).waitFor();
 await progress.filter({hasText:'Alternate Codex progress'}).waitFor();
 await b.locator(`.progress-row[data-thread="session:${request.session_id}"]`).waitFor();
 stage='sidebar reports use the exact profile';
 const originalSidebar=b.locator(`#sidebar-agents [data-profile-id="${dshProfile.profile_id}"]`);
 const alternateSidebar=b.locator(`#sidebar-agents [data-profile-id="${alternate.profile_id}"]`);
 await originalSidebar.click();
 const reports=b.getByRole('region',{name:'Agent 上报'});
 await reports.getByText('Original DSH progress',{exact:true}).waitFor();
 assert(!(await reports.textContent()).includes('Alternate Codex progress'),'The sidebar mixed reports from different Agents');
 await alternateSidebar.click();
 await reports.getByText('Alternate Codex progress',{exact:true}).waitFor();
 assert(!(await reports.textContent()).includes('Original DSH progress'),'Changing selection left the previous report');
 await exact(b,'返回全部进展').click();
 await progress.filter({hasText:'Original DSH progress'}).waitFor();
 stage='detach removes exactly one MCP registration and its progress';
 await exact(b,'Agent 接入').click();
 const originalCard=b.locator(`.agent-guide[data-native-profile="${dshProfile.profile_id}"]`);
 const alternateCard=b.locator(`.agent-guide[data-native-profile="${alternate.profile_id}"]`);
 const directory=b.locator('#agent-inspector-list');
 await directory.getByRole('button',{name:new RegExp('^'+dshLabel)}).click();
 assert(await directory.getByText(dshLabel,{exact:true}).evaluate(label=>{
  const text=document.createRange();
  text.selectNodeContents(label);
  return text.getClientRects().length===1&&label.scrollWidth<=label.clientWidth;
 }),'DeepSeek Harness does not fit on one line in the desktop Agent list');
 await originalCard.getByRole('tab',{name:'委派与授权'}).click();
 await originalCard.getByText('已完成接入 · 可发起委派并接单',{exact:true}).waitFor();
 assert(await originalCard.getByLabel('委派范围',{exact:true}).inputValue()==='local','Completion and scope selector showed different saved states');
 if(screenshots)await originalCard.screenshot({path:join(screenshots,'delegation-complete.png'),animations:'disabled'});
 await directory.getByRole('button',{name:/Alternative Codex/}).click();
 await alternateCard.waitFor();
 assert(await originalCard.isHidden(),'Selecting another Agent left the previous details visible');
 stage='configure native Codex reporting from its Agent card';
 await alternateCard.getByRole('tab',{name:'委派与授权'}).click();
 assert(JSON.stringify(await stepLabels(alternateCard.getByRole('region',{name:'接收委派',exact:true})))===
  JSON.stringify(['选择项目目录','安装 ACP 适配器','检查并登记 ACP','验证运行','开启接单']),
  'A separate ACP adapter did not show its installation step in order');
 await alternateCard.getByRole('tab',{name:'执行与目录'}).click();
 const sourceOnlyExecution=alternateCard.getByRole('tabpanel',{name:'执行与目录'});
 assert(await sourceOnlyExecution.getByText('ACP 待登记',{exact:true}).isVisible(),'Source-only Codex did not explain why execution settings are unavailable');
 assert(await exact(sourceOnlyExecution,'添加项目目录').isVisible(),'Source-only Codex lost access to the project directory');
 assert(await sourceOnlyExecution.getByLabel('工作区模式',{exact:true}).count()===0,'Source-only Codex offered workspace settings without an executor');
 const observation=alternateCard.getByRole('combobox',{name:'上报范围'});
 await alternateCard.getByRole('tab',{name:'会话上报'}).click();
 await observation.waitFor();
 assert(await observation.inputValue()==='metrics','Codex did not default to completion status');
 const settings=id=>win.mesh.call(['native','profiles']).find(profile=>profile.profile_id===id);
 await observation.selectOption('content');
 assert(settings(alternate.profile_id).usage_scope==='metrics','Changing the selector saved content collection before confirmation');
 await exact(alternateCard,'保存上报范围').click();
 await alternateCard.getByText('已保存会话上报范围。',{exact:true}).waitFor();
 assert(settings(alternate.profile_id).usage_scope==='content'&&settings(alternate.profile_id).scope==='local',
  'Saving the Codex reporting scope changed its delegation settings');
 assert(settings(dshProfile.profile_id).usage_scope==='metrics','Saving Codex reporting changed another Agent');
 await b.reload();
 await exact(b,'Agent 接入').click();
 await directory.getByRole('button',{name:/Alternative Codex/}).click();
 await alternateCard.getByRole('tab',{name:'会话上报'}).click();
 await observation.waitFor();
 assert(await observation.inputValue()==='content','The saved Codex reporting range was lost when reloading');
 await observation.selectOption('metrics');
 await exact(alternateCard,'保存上报范围').click();
 await alternateCard.getByText('已保存会话上报范围。',{exact:true}).waitFor();
 stage='detach removes exactly one MCP registration and its progress';
 await directory.getByText(dshLabel,{exact:true}).click();
 await originalCard.waitFor();
 await originalCard.getByRole('tab',{name:'接入检查'}).click();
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
 const dshPackage=await b.evaluate(async()=>unwrap(await api('/agents/install')).find(item=>item.harness==='dsh'));
 const managed=join(win.dir,'agent-runtimes','dsh',dshPackage.version);
 mkdirSync(managed,{recursive:true});
 await exact(originalCard,'解除接入').click();
 await confirm(b);
 await exact(originalCard,'重试解除').waitFor();
 const pendingCleanup=win.mesh.call(['native','profiles']).find(p=>p.profile_id===dshProfile.profile_id).detach_cleanup;
 assert(pendingCleanup.mcp.status==='complete'&&pendingCleanup.acp.status==='failed','An ACP cleanup failure did not preserve completed MCP cleanup');
 const cleanedConfig=readFileSync(dshConfig,'utf8');
 const managedPackage=join(managed,'node_modules','@deepseek-ai','dsh');
 mkdirSync(join(managedPackage,'lib'),{recursive:true});
 writeFileSync(join(managedPackage,'package.json'),JSON.stringify({name:dshPackage.package,version:dshPackage.version,bin:{dsh:'lib/bin.js'}}));
 writeFileSync(join(managedPackage,'lib','bin.js'),'// disposable fixture\n');
 const invalidConfig='invalid unparseable YAML: [';
 writeFileSync(dshConfig,invalidConfig);
 await b.reload();
 await exact(b,'Agent 接入').click();
 await directory.getByText(dshLabel,{exact:true}).click();
 await exact(originalCard,'重试解除').click();
 await confirm(b);
 await originalCard.waitFor({state:'detached'});
 assert(readFileSync(dshConfig,'utf8')===invalidConfig,'ACP-only retry attempted MCP cleanup again');
 assert(!existsSync(managed),'The node-owned ACP package was not removed after retry');
 writeFileSync(dshConfig,cleanedConfig);
 const detachResult=b.locator('.agent-detach-result');
 await detachResult.getByRole('heading',{name:/已解除接入$/}).waitFor();
 assert(await detachResult.getByText('已清理',{exact:true}).count()===2,'Detach receipt did not show both cleanup results');
 // The inventory refresh can replace the receipt between the assertion and
 // Playwright's scroll. Re-resolve only that stale DOM node, never retry detach.
 if(screenshots)await until(async()=>{
  if(await detachResult.getByText('已清理',{exact:true}).count()!==2)return false;
  try{
   await detachResult.screenshot({path:join(screenshots,'detach-complete.png'),animations:'disabled',timeout:4000});
   return true;
  }catch(error){
   if(!error.message.includes('Element is not attached to the DOM'))throw error;
   return false;
  }
 },8,'Could not capture the completed detach receipt');
 await directory.getByRole('button',{name:/Alternative Codex/}).click();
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
 await progress.filter({hasText:'Alternate Codex progress'}).waitFor();
 await progress.filter({hasText:'Original DSH progress'}).waitFor({state:'detached'});
 await b.locator(`.progress-row[data-thread="session:${request.session_id}"]`).waitFor({state:'detached'});
 const saved=win.mesh.call(['session','show',request.session_id]);
 assert(saved.last_final_text?.includes('HMESH_OK'),'Detaching deleted the original result');

 stage='reattach ACP independently without restoring MCP';
 await exact(b,'Agent 接入').click();
 await exact(b.locator('#agents-view'),'接入 Agent').click();
 await exact(b.locator('#agent-picker'),dshLabel).click();
 const receiverOnly=b.locator('#agent-inspector-detail [data-harness="dsh"]');
 await receiverOnly.getByLabel('默认会话目录',{exact:true}).selectOption(target.default_project_id);
 await exact(receiverOnly,'检查 ACP 并登记').click();
 await receiverOnly.getByText('ACP 检查已通过。',{exact:true}).waitFor();
 assert(await receiverOnly.getAttribute('data-agent-id')===dshProfile.profile_id,'Independent ACP reattach created another Agent identity');
 const acpOnlyProfile=win.mesh.call(['native','profiles']).find(p=>p.profile_id===dshProfile.profile_id);
 assert(!acpOnlyProfile.detached&&acpOnlyProfile.connection_state==='not_configured'&&acpOnlyProfile.scope==='denied'&&
  !acpOnlyProfile.registered_at&&!acpOnlyProfile.mcp_verified_at,'ACP reattach restored an MCP connection or delegated authority');
 assert(readFileSync(dshConfig,'utf8')===afterDetach,'ACP reattach rewrote the DSH MCP configuration');
 assert((await dshMcp.tool('mesh_report',{state:'done',summary:'Revoked before ACP-only reattach'})).error?.code==='UNAUTHENTICATED',
  'ACP-only reattach revived the old MCP credential');
 await exact(receiverOnly,'验证运行').waitFor();

 stage='reattach requires a new MCP connection and consent';
 const preview=win.mesh.call(['agent','connect-mcp','dsh']);
 const reapplied=win.mesh.call(['agent','connect-mcp','dsh','--confirm',preview.confirm]);
 assert(reapplied.installed&&reapplied.args.includes(dshProfile.profile_id),'Reattachment changed the profile identity');
 const reattached=win.mesh.call(['native','profiles']).find(p=>p.profile_id===dshProfile.profile_id);
 assert(!reattached.detached&&reattached.scope==='denied'&&!reattached.registered_at&&!reattached.mcp_verified_at,
  'Reattachment restored old permissions or stale connection evidence');
 assert((await dshMcp.tool('mesh_report',{state:'done',summary:'Old connection after reattach'})).error,'Reattachment revived an old MCP credential');
 const fresh=stdio(win,reattached);await fresh.ready;
 const preparedAgain=await b.evaluate(async ({profile_id,project_id})=>unwrap(await api('/agent-inventory/onboard/dsh',{
  method:'POST',body:JSON.stringify({profile_id,project_id})
 })),{profile_id:dshProfile.profile_id,project_id:target.default_project_id});
 assert(preparedAgain.agent_id===dshProfile.profile_id&&preparedAgain.managed_run==='not_checked',
  'Reopening receiver setup did not retain the identity and require a fresh verification');
 await exact(b,'运行与进展').click();
 await b.locator('#progress-refresh').click();
 await progress.filter({hasText:'Alternate Codex progress'}).waitFor();
 await progress.filter({hasText:'Original DSH progress'}).waitFor({state:'detached'});
 await b.locator(`.progress-row[data-thread="session:${request.session_id}"]`).waitFor({state:'detached'});

 stage='disconnect retains identity';
 const exit=once(second.child,'exit');second.child.stdin.end();await exit;
 await a.locator('#refresh').click();
 await pi.locator('.guide-card-state').filter({hasText:/^已断开$/}).waitFor();
 assert(mac.mesh.call(['native','profiles']).find(p=>p.profile_id===profile.profile_id)?.connection_state==='disconnected','Disconnect changed the profile identity');
 stage='MCP-only retry preserves completed ACP cleanup';
 const piConfig=join(mac.env.PI_CODING_AGENT_DIR,'mcp.json');
 const originalPiConfig=readFileSync(piConfig,'utf8');
 writeFileSync(piConfig,'{"mcpServers":');
 const detachPi=()=>a.evaluate(async id=>{
  const path='/native/profiles/'+id+'/detach',preview=unwrap(await api(path));
  return guidedRequest(path,{confirm:preview.confirm});
 },profile.profile_id);
 const partialPi=await detachPi();
 assert(!partialPi.detached&&partialPi.cleanup.mcp.status==='failed'&&partialPi.cleanup.acp.status==='complete','A broken MCP config prevented independent ACP cleanup');
 const piPackage=await a.evaluate(async()=>unwrap(await api('/agents/install')).find(item=>item.harness==='pi'));
 const piRuntime=join(mac.dir,'agent-runtimes','pi',piPackage.version);
 mkdirSync(piRuntime,{recursive:true});
 writeFileSync(piConfig,originalPiConfig);
 const finishedPi=await detachPi();
 assert(finishedPi.detached&&finishedPi.cleanup.mcp.status==='complete'&&existsSync(piRuntime),'MCP-only retry touched completed ACP cleanup');
 stage='manual MCP and ACP use one Agent and reattach with fresh consent';
 const fixtureBin=mac.env.PATH.split(delimiter)[0];
 const kimiFixture=join(fixtureBin,'kimi'+ext);
 copyFileSync(fixture,kimiFixture);
 const manualProject=join(mac.work,'manual-project');
 mkdirSync(manualProject,{recursive:true});
 const manual=mac.mesh.call(['native','create','kimi','Kimi fixture']);
 const manualClient=stdio(mac,manual);await manualClient.ready;
 await until(()=>mac.mesh.call(['native','profiles']).find(
  profile=>profile.profile_id===manual.profile_id&&profile.registered_at));
 const manualReceiver=await a.evaluate(async ({id,path})=>{
  const project=unwrap(await api('/projects',{method:'POST',body:JSON.stringify({path})}));
  return guidedRequest('/agent-inventory/onboard/kimi',{profile_id:id,project_id:project.project_id});
 },{id:manual.profile_id,path:manualProject});
 assert(manualReceiver.acp==='initialize_passed'&&manualReceiver.agent_id===manual.profile_id,
  'Manual MCP and ACP did not bind to the same Agent');
 const manualInspection=await a.evaluate(async()=>unwrap(await api('/agent-inventory/onboard/kimi')));
 assert(manualInspection.current_configuration,'A manually configured MCP was mistaken for a managed configuration switch');
 const manualDetach=await a.evaluate(async id=>{
  const path='/native/profiles/'+id+'/detach',preview=unwrap(await api(path));
  return guidedRequest(path,{confirm:preview.confirm});
 },manual.profile_id);
 assert(manualDetach.detached&&manualDetach.cleanup.acp.status==='complete','Manual Agent ACP did not detach');
 const reconnectedManual=mac.mesh.call(['native','create','kimi','Kimi fixture']);
 assert(reconnectedManual.profile_id===manual.profile_id&&!reconnectedManual.detached&&
  reconnectedManual.scope==='denied'&&!reconnectedManual.registered_at,'Manual MCP revived stale consent or changed identity');
 const manualReconnection=stdio(mac,reconnectedManual);await manualReconnection.ready;
 const oldManual=await manualClient.tool('mesh_list_agents',{});
 assert(oldManual.error?.code==='UNAUTHENTICATED','Reattaching manual MCP revived its old connection');
 stage='standalone receiver cleanup also removes legacy local MCP';
 await b.close();
 const stoppedWindows=once(win.daemon,'exit');
 win.daemon.kill();
 await stoppedWindows;
 const standaloneNode=await node('fixture-standalone-receiver','dsh');
 const legacyDshDir=join(standaloneNode.env.DSH_HOME,'profiles','web');
 const legacyDshConfig=join(legacyDshDir,'cordis.patch.yml');
 mkdirSync(legacyDshDir,{recursive:true});
 writeFileSync(legacyDshConfig,[
  '- id: mcp-harnessmesh','  name: "@deepseek-ai/dsh-mcp-client"','  config:',
  '    serverName: harnessmesh','    transport: stdio',`    command: ${JSON.stringify(binary)}`,
  `    args: ${JSON.stringify(['--data-dir',standaloneNode.dir,'mcp'])}`,
 ].join('\n')+'\n');
 const standaloneAgent=standaloneNode.mesh.call(['agent','scan','--project',standaloneNode.work]).entries.find(entry=>entry.harness==='dsh');
 assert(standaloneAgent.agent_id&&!standaloneNode.mesh.call(['native','profiles']).length,'Standalone fixture was already connected as a native profile');
 const standalonePage=await open(standaloneNode);
 await exact(standalonePage,'Agent 接入').click();
 await standalonePage.locator(`#agent-inspector-list [data-agent-key="${standaloneAgent.agent_id}"]`).click();
 const standaloneCard=standalonePage.locator(`.agent-guide[data-agent-id="${standaloneAgent.agent_id}"]`);
 await standaloneCard.getByRole('tab',{name:'接入检查'}).click();
 await exact(standaloneCard,'解除接入').click();
 await standalonePage.locator('#confirm-description').getByText('ACP · 接单执行',{exact:true}).waitFor();
 const completedStandalone=standalonePage.waitForResponse(response=>
  response.url().endsWith('/detach')&&response.request().method()==='POST');
 await confirm(standalonePage);
 const result=(await (await completedStandalone).json()).data;
 assert(result.detached&&result.cleanup.acp.status==='complete'&&result.cleanup.mcp.status==='complete'&&
  !readFileSync(legacyDshConfig,'utf8').includes('mcp-harnessmesh'),'Standalone receiver left ACP or legacy local MCP active');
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
