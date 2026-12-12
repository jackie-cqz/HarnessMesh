import {openPanelAdvanced,openPanelTaskHistory} from './acceptance/common.mjs';
// Real browser + two real TLS Nodes; the only executable Agent is the test fixture.
import {spawn,spawnSync} from 'node:child_process';
import {copyFileSync,existsSync,mkdtempSync,mkdirSync,writeFileSync,readFileSync,symlinkSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {delimiter,join,resolve} from 'node:path';
import {once} from 'node:events';
import {createInterface} from 'node:readline';
import {Mesh,assert,until} from './acceptance/common.mjs';
const {chromium}=await import(process.env.HMESH_PLAYWRIGHT_MODULE||'playwright');
const root=mkdtempSync(join(tmpdir(),'hmesh-panel-'));
const binary=resolve('target/debug',process.platform==='win32'?'hmesh.exe':'hmesh');
const fixture=resolve('target/debug',process.platform==='win32'?'hmesh-fixture.exe':'hmesh-fixture');
const clientBin=join(root,'native-bin'), clientHome=join(root,'profiles');
mkdirSync(clientBin);mkdirSync(clientHome);
copyFileSync(fixture,join(clientBin,process.platform==='win32'?'pi.exe':'pi'));
// Inventory must scan this test's Pi, not probe every installed personal CLI.
if(process.platform==='win32')copyFileSync(process.execPath,join(clientBin,'node.exe'));
else symlinkSync(process.execPath,join(clientBin,'node'));
const clientEnv={
 HOME:clientHome,USERPROFILE:clientHome,PI_CODING_AGENT_DIR:clientHome,
 PATH:[clientBin,...process.platform==='win32'?[]:['/usr/bin','/bin']].join(delimiter),
};
for(const key of ['SystemRoot','WINDIR','TEMP','TMP','TMPDIR']){
 if(process.env[key])clientEnv[key]=process.env[key];
}
const owned=[];let browser;let stage='setup';
function start(args,stdout='ignore'){
 const child=spawn(binary,args,{env:clientEnv,stdio:['ignore',stdout,'ignore'],windowsHide:true});owned.push(child);return child;
}
async function node(name){
 const dir=join(root,name),init=spawnSync(binary,['--json','--data-dir',dir,'init','--name',name,'--port','0'],{encoding:'utf8'});
 assert(init.status===0,'CLI init failed');const mesh=new Mesh(binary,dir);start(['--data-dir',dir,'daemon','start']);
 const card=await until(()=>{try{mesh.call(['daemon','status']);return mesh.call(['node','show']);}catch{return null;}});
 return{mesh,card,dir};
}
async function panel(node){
 const child=start(['--json','--data-dir',node.dir,'panel','--admin','--port','0'],'pipe');
 const lines=createInterface({input:child.stdout});
 const[line]=await Promise.race([once(lines,'line'),new Promise((_,reject)=>{const t=setTimeout(()=>reject(Error('Panel startup timeout')),20000);t.unref();})]);
 const ready=JSON.parse(line);lines.close();return ready;
}
async function succeeded(mesh,id){
 return until(()=>{const task=mesh.call(['task','show',id]);if(['FAILED','UNKNOWN','CANCELLED'].includes(task.status))throw Error('Fixture task ended '+task.status);return task.status==='SUCCEEDED'?task:null;});
}
async function confirm(page){await page.getByRole('button',{name:'确认',exact:true}).click();}
async function checkProductArtwork(page, theme){
 const choices=page.locator('#onboard-harness');
 // A <dialog> that is not open renders nothing, and the catalog can still be
 // one animation frame away on a slow runner: make sure the dialog is open
 // and its icons are on screen before counting.
 if(await page.locator('#onboard-dialog[open]').count()===0)await page.evaluate(()=>openOnboarding());
 await page.locator('#onboard-dialog[open]').waitFor({timeout:20000});
 await choices.locator('.product-icon').first().waitFor({state:'visible',timeout:20000});
 for(const kind of ['pi','opencode','dsh','codex','claude-code','hermes','kimi','minimax']){
  const image=choices.locator(`[data-product="${kind}"] img:visible`);
  // The dialog animates open; on a slow runner the first image is not laid
  // out yet when this runs, so give it a moment before counting.
  await image.first().waitFor({state:'visible',timeout:20000}).catch(()=>{});
  const count=await image.count();
  assert(count===1,`Expected one visible product icon for ${kind}, got ${count}`);
  await image.evaluate(img=>img.decode());
  if(kind==='opencode'||kind==='codex'){
   assert((await image.getAttribute('class'))==='product-'+theme,'Wrong theme asset for '+kind);
  }
 }
 const custom=choices.locator('label').filter({has:page.locator('input[value="acp"]')});
 assert(await custom.locator('[data-product="acp"] svg use[href="#i-terminal"]').count()===1,'Missing terminal icon for custom ACP');
}
async function checkTabIcon(page){
 const primary=page.locator('link[rel="icon"]');
 assert(await primary.count()===1&&await primary.getAttribute('href')==='/assets/brand.svg','Expected the theme-aware tab icon');
 const icons=await primary.evaluate(async link=>{
  return Promise.all([link.href,'/favicon.ico'].map(async path=>{
   const reply=await fetch(path);
   const image=new Image();image.src=path;await image.decode();
   return {path:new URL(path,location.origin).pathname,type:reply.headers.get('content-type'),width:image.naturalWidth};
  }));
 });
 assert(icons.some(i=>i.path==='/assets/brand.svg'&&i.type==='image/svg+xml'&&i.width>0),'Tab brand SVG did not load');
 assert(icons.some(i=>i.path==='/favicon.ico'&&i.type==='image/x-icon'&&i.width>=16),'Tab icon fallback did not load');
}
async function create(page,agent,goal,peer,lost=false,gitMode,artifact){
 await openPanelAdvanced(page,'legacy-tasks');await page.locator('#new-task').click();
 if(peer)await page.locator('#compose-peer').selectOption(peer);
 await page.waitForFunction(id=>document.querySelector('#compose-agent').value===id&&!document.querySelector('#compose-submit').disabled,agent);
 await page.locator('#compose-goal').fill(goal);
 if(artifact){
  await page.locator('#compose-artifact-settings > summary').click();
  await page.locator('#compose-artifacts').fill(artifact);
 }
 if(gitMode){
  await page.locator('#compose-git > summary').click();
  await page.locator('#git-mode').selectOption(gitMode);
 }
 const id=(await page.locator('#compose-binding').textContent()).split(' ').at(-1);
 if(lost)await page.route('**/api/tasks',async route=>{const response=await route.fetch();assert(response.ok(),'Submission before lost acknowledgement failed');await route.abort('failed');});
 await page.locator('#compose-submit').click();await confirm(page);
 if(lost){await page.locator('#compose-error').waitFor();await page.unroute('**/api/tasks');}
 else await page.locator('#task-detail .detail-id').filter({hasText:id}).waitFor();
 return id;
}
async function verify(page,value,label){
 await page.getByLabel('预期 JSON',{exact:true}).fill(JSON.stringify(value));
 await page.getByRole('button',{name:'核验工件',exact:true}).click();
 await page.locator('.verification-result > strong').filter({hasText:label}).first().waitFor();
}
try{
 const a=await node('panel-origin'),b=await node('panel-worker'),project=join(root,'project');mkdirSync(project);
 const config=join(root,'agent.toml');
 writeFileSync(config,['[agent]','name="panel-fixture"','harness="pi"','project_id="panel-test"','mode="managed"','[project]','root='+JSON.stringify(project),'allowed_tools=["read","write","edit"]','artifact_paths=["out/health.json"]','require_remote_task_approval=true','[adapter]','executable='+JSON.stringify(fixture),'provider="fixture"','model="fixture"','env_allowlist=[]',''].join('\n'));
 const agent=b.mesh.call(['agent','register','--config',config]);
 const pairing=a.mesh.call(['pair','request','--peer',b.card.endpoint,'--expect-fingerprint',b.card.fingerprint]);
 b.mesh.call(['pair','approve',pairing.request_id,'--expect-fingerprint',a.card.fingerprint]);a.mesh.call(['pair','approve',pairing.request_id,'--expect-fingerprint',b.card.fingerprint]);
 b.mesh.call(['peers','agent-access',a.card.node_id,'--agent',agent.agent_id,'--project','panel-test','use']);
 const policy=join(root,'policy.toml');
 writeFileSync(policy,['[default]','action="deny"','[peers]','default="confirm"','[[grant]]','peer="'+a.card.node_id+'"','agent="'+agent.agent_id+'"','project="panel-test"','actions=["agent.read","task.submit"]','require_approval=true',''].join('\n'));b.mesh.call(['policy','--file',policy]);
 // Explicit test double only, with an empty env allowlist and no credential reference.
 const probe=b.mesh.call(['agent','verify',agent.agent_id,'--allow-model','--prompt','fixture:create']);await succeeded(b.mesh,probe.task_id);
 const goal='<img src=x onerror="window.panelInjected=true"> synthetic pending request';
 const pending=a.mesh.call(['task','send',agent.agent_id,'--peer',b.card.node_id,'--project','panel-test','--prompt',goal]);assert(pending.status==='PENDING_APPROVAL','Expected owner approval');
 const ready=await panel(b),originReady=await panel(a);
 browser=await chromium.launch({headless:true,...(process.env.HMESH_CHROME?{executablePath:process.env.HMESH_CHROME}:{})});
 const page=await browser.newPage({viewport:{width:1440,height:1000},reducedMotion:'reduce'}),errors=[];page.on('pageerror',e=>errors.push(e.message));
 await page.goto(ready.url);await page.waitForLoadState('networkidle');await page.locator('#local-name').filter({hasText:'panel-worker'}).waitFor({state:'attached'});
 assert(!await page.evaluate(()=>!!window.panelInjected),'Task text executed');
 stage='local-agent-inventory';
 await openPanelAdvanced(page,'settings');
 await page.evaluate(()=>openAgentInventory());
 const inventory=page.locator('#agent-inventory-dialog');
 await inventory.locator('#agent-inventory-status').filter({hasText:'等待首次扫描'}).waitFor();
 await inventory.getByRole('button',{name:'重新扫描',exact:true}).click();
 await inventory.locator('#agent-inventory-status').filter({hasText:'上次扫描'}).waitFor();
 await inventory.locator('.entity-card').filter({hasText:'Pi'}).first().waitFor();
 stage='native-mcp-install-preview';
 const native=inventory.locator('.entity-card').filter({has:page.getByRole('heading',{name:'Pi',exact:true})});
 await native.getByRole('button',{name:'预览 MCP 接入',exact:true}).click();
 await page.getByRole('heading',{name:'写入 HarnessMesh MCP 配置？'}).waitFor();
 const profilePreview=await page.locator('#confirm-description').innerText();
 assert(profilePreview.includes('--profile')&&profilePreview.includes('权限默认关闭'),'Native MCP preview did not identify the profile permission boundary');
 assert(!existsSync(join(clientHome,'mcp.json')),'Panel preview wrote to the native profile');
 await page.locator('#confirm-dialog').getByRole('button',{name:'返回',exact:true}).click();
 assert(!existsSync(join(clientHome,'mcp.json')),'Panel cancelled preview wrote to the native profile');
 await native.getByRole('button',{name:'预览 MCP 接入',exact:true}).click();
 await confirm(page);
 await inventory.locator('#agent-inventory-install-status').filter({hasText:'MCP 握手通过'}).waitFor();
 const nativeArgs=JSON.parse(readFileSync(join(clientHome,'mcp.json'),'utf8')).mcpServers.harnessmesh.args;
 assert(nativeArgs[2]===b.mesh.nodeDir,'Panel connected the wrong node');
 stage='native-profile-permissions';
 const profileIndex=nativeArgs.indexOf('--profile');
 assert(profileIndex>=0&&nativeArgs[profileIndex+1],'Panel did not configure a native profile');
 const profileId=nativeArgs[profileIndex+1];
 const nativeProfile=inventory.locator('#native-profile-list .entity-card').filter({hasText:profileId});
 const nativeScope=nativeProfile.getByRole('combobox',{name:'委派范围',exact:true});
 const nativeDiscover=nativeProfile.getByRole('checkbox',{name:'向已开启双向发现的配对电脑显示名片'});
 await nativeScope.waitFor().catch(async error=>{throw Error(`${error.message}\nNative profile section: ${await inventory.locator('#native-profiles').innerText()}`);});
 assert(await nativeScope.inputValue()==='denied','A new MCP profile received default delegation permissions');
 await nativeScope.selectOption('local');
 await nativeDiscover.check();
 await nativeProfile.getByRole('button',{name:'保存授权',exact:true}).click();
 await nativeProfile.getByRole('status').filter({hasText:'已保存授权。'}).waitFor();
 await inventory.getByRole('button',{name:'刷新连接状态',exact:true}).click();
 await page.waitForFunction(()=>!document.querySelector('#refresh-native-profiles').disabled);
 assert(await nativeScope.inputValue()==='local','Native delegation scope did not persist');
 assert(await nativeDiscover.isChecked(),'Native discovery visibility did not persist');
 await inventory.getByRole('button',{name:'关闭本机接入扫描',exact:true}).click();
 await inventory.waitFor({state:'hidden'});
 stage='reject-and-archive';
 await openPanelTaskHistory(page);await page.locator('[data-filter="pending"]').click();await page.locator('#task-list .task-title').first().click();await page.locator('#task-detail .detail-id').waitFor();
 assert(await page.locator('#task-detail > pre.goal').innerText()===goal,'Full request missing');
 await page.getByRole('button',{name:'拒绝任务',exact:true}).click();await confirm(page);
 await until(()=>b.mesh.call(['task','show',pending.task_id]).status==='REJECTED');
 await page.locator('#task-detail .task-outcome > .badge').filter({hasText:'已拒绝'}).waitFor();
 await page.getByRole('button',{name:'归档事件',exact:true}).click();
 const archiveResponse=page.waitForResponse(r=>r.url().endsWith('/archive')&&r.request().method()==='POST');await confirm(page);
 assert((await(await archiveResponse).json()).data.archived_events>0,'Archive did not move events');
 await page.locator('[data-close="task-dialog"]').click();
 stage='local-create-run-verify';
 const localId=await create(page,agent.agent_id,'fixture:create');
 // The owner's own task starts without a self-approval step.
 assert(b.mesh.call(['task','show',localId]).status!=='PENDING_APPROVAL','Owner task waited for self-approval');
 await succeeded(b.mesh,localId);
 await page.locator('#task-detail .task-outcome > .badge').filter({hasText:'执行成功'}).waitFor();await verify(page,{status:'ok'},'核验通过');
 writeFileSync(join(project,'out/health.json'),JSON.stringify({status:'later-edit'}));
 await verify(page,{status:'ok'},'核验通过');assert(await page.locator('#task-detail').innerText().then(t=>t.includes('完成时快照')),'Snapshot source missing');
 await page.locator('[data-close="task-dialog"]').click();
 stage='remote-lost-ack-recover';
 const origin=await browser.newPage({viewport:{width:1440,height:1000},reducedMotion:'reduce'});origin.on('pageerror',e=>errors.push(e.message));
 await origin.goto(originReady.url);await origin.waitForLoadState('networkidle');
 const remoteId=await create(origin,agent.agent_id,'fixture:create',b.card.node_id,true,undefined,'out/health.json');
 const admitted=b.mesh.call(['task','show',remoteId]);assert(admitted.status==='PENDING_APPROVAL'&&!admitted.last_attempt_id,'Lost acknowledgement created an attempt');
 stage='locate-lost-acknowledgement-on-progress';
 const reopened=await browser.newPage({viewport:{width:1280,height:900}}),writes=[];
 reopened.on('request',request=>{if(request.method()==='POST'&&/\/api\/(tasks|recent-requests|requests)(\/|$)/.test(new URL(request.url()).pathname))writes.push(request.method());});
 await reopened.goto(originReady.url);await reopened.locator('#local-name').filter({hasText:'panel-origin'}).waitFor({state:'attached'});
 await reopened.locator('nav [data-view="progress"]').click();
 await reopened.getByRole('button',{name:'最近委派',exact:true}).click();
 const recent=reopened.locator('#recent-requests-dialog');
 await recent.getByLabel('类型',{exact:true}).selectOption('task');
 await recent.locator('.entity-card').filter({hasText:remoteId}).getByRole('button',{name:'查看原回执',exact:true}).click();
 await recent.getByText('已向执行端核对',{exact:true}).waitFor();
 await recent.getByText('待审批',{exact:true}).last().waitFor();
 assert(writes.length===0&&!b.mesh.call(['task','show',remoteId]).last_attempt_id,'Looking up the original reservation submitted work');
 await reopened.close();
 await origin.locator('#compose-submit').click();
 await origin.locator('#task-detail .detail-id').filter({hasText:remoteId}).waitFor();
 assert(b.mesh.call(['task','list']).executions.filter(t=>t.task_id===remoteId).length===1,'Recovery duplicated task');
 assert(!b.mesh.call(['task','show',remoteId]).last_attempt_id,'Recovery bypassed approval');
 b.mesh.call(['task','approve',remoteId]);const remote=await succeeded(b.mesh,remoteId);
 await origin.locator('#task-detail .task-outcome > .badge').filter({hasText:'执行成功'}).waitFor();
 stage='remote-artifact-verification';
 const basePolicy=readFileSync(policy,'utf8');
 const artifactPolicy=basePolicy+`\n[[artifact_exports]]\npeer=${JSON.stringify(a.card.node_id)}\nagent=${JSON.stringify(agent.agent_id)}\nproject="panel-test"\npaths=["out/health.json"]\n`;
 writeFileSync(policy,artifactPolicy);b.mesh.call(['policy','--file',policy]);
 await origin.locator('#refresh-task').click();
 await verify(origin,{status:'wrong'},'核验未通过');await verify(origin,{status:'ok'},'核验通过');
 assert(b.mesh.call(['task','show',remoteId]).last_attempt_id===remote.last_attempt_id,'Verification reran task');
 assert(a.mesh.call(['task','list']).submitted.find(t=>t.task_id===remoteId).last_observed_at,'No persisted observation');
 await origin.getByLabel('预期 JSON',{exact:true}).focus();
 writeFileSync(policy,basePolicy);b.mesh.call(['policy','--file',policy]);
 await origin.evaluate(()=>readDetail(state.detailVersion));
 await origin.locator('#task-detail .verification-result').first().waitFor({state:'hidden'});
 assert(await origin.getByRole('button',{name:'核验工件',exact:true}).count()===0,'An open task retained revoked verification details');
 await origin.locator('[data-close="task-dialog"]').click();
 stage='download-authorized-snapshot-from-original-receipt';
 await origin.locator('[data-view="progress"]').click();
 await origin.getByRole('button',{name:'最近委派',exact:true}).click();
 const artifactReceipt=origin.locator('#recent-requests-dialog');
 await artifactReceipt.locator('.entity-card').filter({hasText:remoteId}).getByRole('button',{name:'查看原回执',exact:true}).click();
 await artifactReceipt.getByRole('button',{name:'查看工件',exact:true}).click();
 await artifactReceipt.getByText('执行端未开放该工件，或已撤回授权。',{exact:true}).waitFor();
 assert(await artifactReceipt.getByRole('button',{name:'保存工件',exact:true}).count()===0,'Panel offered a download without authorization');
 writeFileSync(policy,artifactPolicy);
 b.mesh.call(['policy','--file',policy]);
 await artifactReceipt.getByRole('button',{name:'查看工件',exact:true}).click();
 await artifactReceipt.getByRole('button',{name:'保存工件',exact:true}).waitFor();
 const savedArtifact=join(root,'panel artifact.json');
 await artifactReceipt.getByLabel('保存文件的绝对路径',{exact:true}).fill(savedArtifact);
 writeFileSync(join(project,'out/health.json'),'{"status":"modified-after-sealing"}');
 await artifactReceipt.getByRole('button',{name:'保存工件',exact:true}).click();
 await artifactReceipt.getByText('工件已校验并保存到',{exact:false}).waitFor();
 assert(JSON.parse(readFileSync(savedArtifact,'utf8')).status==='ok','Panel saved a current file instead of the verified snapshot');
 writeFileSync(policy,basePolicy);b.mesh.call(['policy','--file',policy]);
 const deniedArtifact=join(root,'panel revoked.json');
 await artifactReceipt.getByLabel('保存文件的绝对路径',{exact:true}).fill(deniedArtifact);
 await artifactReceipt.getByRole('button',{name:'保存工件',exact:true}).click();
 await artifactReceipt.getByText('执行端未开放该工件，或已撤回授权。',{exact:true}).waitFor();
 assert(!existsSync(deniedArtifact),'Panel published a revoked snapshot');
 await artifactReceipt.locator('[data-close="recent-requests-dialog"]').click();
 stage='queue-wait-and-resume';
 const blockingId=await create(page,agent.agent_id,'fixture:wait');await until(()=>b.mesh.call(['task','show',blockingId]).status==='RUNNING');await page.locator('[data-close="task-dialog"]').click();
 const queuedId=await create(page,agent.agent_id,'fixture:create');
 await page.locator('#task-detail .detail-grid dd').filter({hasText:`等待共享工作目录 · ${blockingId.slice(0,8)}`}).waitFor();assert(!b.mesh.call(['task','show',queuedId]).last_attempt_id,'Waiting task started while the shared workspace was occupied');
 b.mesh.call(['task','cancel',blockingId]);await until(()=>b.mesh.call(['task','show',blockingId]).status==='CANCELLED');await succeeded(b.mesh,queuedId);await page.locator('#task-detail .task-outcome > .badge').filter({hasText:'执行成功'}).waitFor();await page.locator('[data-close="task-dialog"]').click();

 stage='replace-invalidated-approval-from-original-receipt';
 const locate=spawnSync(process.platform==='win32'?'where.exe':'which',['git'],{encoding:'utf8'});assert(locate.status===0,'Git is required for browser regression');const git=locate.stdout.trim().split(/\r?\n/)[0];
 mkdirSync(join(root,'disabled-test-hooks'));
 const gitCall=args=>{
  const result=spawnSync(git,['-c','core.hooksPath='+join(root,'disabled-test-hooks'),'-c','core.fsmonitor=false','-c','user.name=fixture','-c','user.email=fixture@invalid','-c','commit.gpgsign=false','-C',project,...args],{encoding:'utf8',timeout:30000});
  assert(result.status===0,'Git browser fixture setup failed');return result.stdout.trim();
 };
 gitCall(['init','-q']);gitCall(['add','.']);gitCall(['commit','-qm','initial version']);
 const reviewBlocker=await create(page,agent.agent_id,'fixture:wait');
 await until(()=>b.mesh.call(['workspace','leases']).some(lease=>lease.task_id===reviewBlocker&&lease.runtime_pid));
 await page.locator('[data-close="task-dialog"]').click();
 const staleId=await create(origin,agent.agent_id,'fixture:create',b.card.node_id,false,'current');
 assert(b.mesh.call(['task','approve',staleId]).status==='QUEUED','Expected reviewed work to wait for the directory');
 gitCall(['commit','--allow-empty','-qm','revised version']);
 const revisedCommit=gitCall(['rev-parse','HEAD']);
 b.mesh.call(['task','cancel',reviewBlocker]);
 await until(()=>b.mesh.call(['task','show',staleId]).status==='FAILED');
 await origin.locator('[data-close="task-dialog"]').click();
 await origin.locator('[data-view="progress"]').click();
 await origin.getByRole('button',{name:'最近委派',exact:true}).click();
 const replacementReceipt=origin.locator('#recent-requests-dialog');
 await replacementReceipt.locator('.entity-card').filter({hasText:staleId}).getByRole('button',{name:'查看原回执',exact:true}).click();
 await replacementReceipt.getByText('执行端确认未启动。获批后 Git 执行条件发生变化。',{exact:true}).waitFor();
 await replacementReceipt.getByRole('button',{name:'重新预检',exact:true}).click();
 await origin.getByRole('heading',{name:'重新预检委派',exact:true}).waitFor();
 await origin.waitForFunction(id=>document.querySelector('#compose-agent').value===id&&!document.querySelector('#compose-submit').disabled,agent.agent_id);
 const replacementId=(await origin.locator('#compose-binding').textContent()).split(' ').at(-1);
 assert(replacementId!==staleId&&await origin.locator('#compose-peer').isDisabled()&&await origin.locator('#compose-project').isDisabled(),'Original target or request ID was reused incorrectly');
 assert(await origin.locator('#compose-goal').inputValue()==='fixture:create','Replacement lost the reviewed goal');
 assert(!b.mesh.call(['task','list']).executions.some(task=>task.task_id===replacementId),'Opening a replacement draft submitted it');
 await origin.locator('#compose-check').click();
 await origin.getByRole('button',{name:'使用刚检查到的执行端提交',exact:true}).click();
 await origin.locator('#compose-submit').click();await confirm(origin);
 await origin.locator('#task-detail .detail-id').filter({hasText:replacementId}).waitFor();
 const parked=b.mesh.call(['task','show',replacementId]);
 assert(parked.status==='PENDING_APPROVAL'&&parked.request.replaces_request_id===staleId&&!parked.last_attempt_id&&parked.request.git_version.expected_commit===revisedCommit,'Replacement lost its association, version or approval requirement');
 b.mesh.call(['task','approve',replacementId]);await succeeded(b.mesh,replacementId);
 await origin.locator('[data-close="task-dialog"]').click();
 await replacementReceipt.locator('[data-close="recent-requests-dialog"]').click();
 stage='agent-lifecycle';
 await openPanelAdvanced(page,'legacy-agents');await page.getByRole('button',{name:'退役 Agent',exact:true}).click();await confirm(page);
 await until(()=>b.mesh.call(['agent','retired']).length===1);await page.locator('[data-agent-filter="retired"]').click();
 await page.getByRole('button',{name:'恢复 Agent',exact:true}).click();await confirm(page);
 await until(()=>b.mesh.call(['agents','list']).some(a=>a.agent_id===agent.agent_id&&a.probe.managed_run==='not_checked'));
 stage='onboarding-preview-register-recover';
 const beforePolicy=readFileSync(join(b.dir,'policy.toml'),'utf8');
 await page.locator('.theme-options label[title="深色"]').click();
 await page.reload();
 await checkTabIcon(page);
 await openPanelAdvanced(page,'settings');await page.evaluate(()=>openOnboarding());
 assert(await page.locator('html').getAttribute('data-theme')==='dark','Appearance lost on reload');
 await checkProductArtwork(page,'dark');
 await page.locator('#close-onboard').click();
 await page.locator('.theme-options label[title="浅色"]').click();
 await page.evaluate(()=>openOnboarding());
 await checkProductArtwork(page,'light');
 assert(await page.locator('#onboard-submit').isDisabled(),'Wizard allowed an unselected Agent');
 assert(await page.locator('#onboard-harness label').count()===await page.locator('#onboard-harness .product-icon').count(),'Missing product icon in the Agent catalog');
 await page.locator('.onboard-choice').filter({hasText:'其他 ACP Agent'}).click();
 await page.locator('#onboard-executable').fill(fixture);
 await page.locator('.onboard-choice').filter({hasText:'Codex'}).click();
 assert(await page.locator('#onboard-executable').inputValue()!==fixture,'Manual path leaked to another Agent type');
 await page.locator('.onboard-choice').filter({hasText:'其他 ACP Agent'}).click();
 assert(await page.locator('#onboard-executable').inputValue()===fixture,'Returning to a type lost its manual path');
 await page.locator('#onboard-submit').click();
 await page.waitForFunction(()=>document.querySelector('#onboard-project').value==='panel-test');
 await page.locator('#onboard-name').fill('wizard-fixture');
 assert(await page.locator('#onboard-legacy-root').isHidden(),'Asked twice for the project folder');
 const setProjectHidden=hidden=>page.evaluate(hidden=>api('/projects/panel-test',{method:'POST',body:JSON.stringify({hidden})}).then(unwrap),hidden);
 await setProjectHidden(true);await page.locator('#close-onboard').click();
 await page.route('**/api/projects',route=>route.abort('failed'));await page.evaluate(()=>openOnboarding());
 await page.locator('#onboard-retry-projects').waitFor();
 assert(await page.locator('#onboard-submit').isDisabled()&&await page.locator('#onboard-add-project').isHidden(),'Failed read treated as an empty project list');
 await page.unroute('**/api/projects');await page.locator('#onboard-retry-projects').click();
 await page.locator('#onboard-add-project').waitFor();
 assert(await page.locator('#onboard-submit').isDisabled(),'Hidden project still selectable');
 await page.locator('#onboard-add-project').click();
 const secondFolder=join(root,'second-project');mkdirSync(secondFolder);
 await page.locator('#project-path').fill(secondFolder);await page.locator('#project-look').click();await page.locator('#project-add').click();
 await page.locator('#onboard-dialog[open]').waitFor();
 await page.waitForFunction(()=>document.querySelector('#onboard-project').selectedOptions[0]?.textContent==='second-project');
 await setProjectHidden(false);
 await page.locator('#onboard-back').click();
 await page.locator('#onboard-submit').click();
 await page.locator('#onboard-project').selectOption('panel-test');
 assert(await page.locator('#onboard-name').inputValue()==='wizard-fixture','Back navigation lost the Agent name');
 assert(await page.locator('#onboard-peer').isHidden(),'Advanced options are expanded by default');
 await page.locator('#onboard-advanced summary').click();
 await page.locator('#onboard-peer').selectOption(a.card.node_id);
 const previewResponse=page.waitForResponse(r=>r.url().endsWith('/onboarding/preview'));
 await page.getByRole('button',{name:'预览登记',exact:true}).click();const preview=(await(await previewResponse).json()).data;
 assert(preview.project_id==='panel-test'&&preview.project_root.endsWith('project'),'Project ID or folder changed in the preview');
 assert(preview.model_called===false&&preview.policy_applied===false&&preview.policy_preview.includes(preview.agent_id)&&preview.policy_preview.includes(a.card.node_id),'Exact preview failed');
 await page.route('**/api/onboarding/register',async route=>{const response=await route.fetch();assert(response.ok(),'Onboarding registration failed');await route.abort('failed');});
 await page.locator('#onboard-grant summary').click();
 assert((await page.locator('#onboard-policy').textContent()).includes(preview.agent_id),'Exact policy is missing from review');
 await page.getByRole('button',{name:'登记此 Agent',exact:true}).click();await page.waitForFunction(()=>document.querySelector('#onboard-message').textContent.length>0&&!document.querySelector('#onboard-submit').disabled);await page.unroute('**/api/onboarding/register');
 const firstRegistration=b.mesh.call(['agents','list']).filter(a=>a.agent_id===preview.agent_id);assert(firstRegistration.length===1,'First registration missing');
 await page.getByRole('button',{name:'登记此 Agent',exact:true}).click();await page.getByRole('heading',{name:'已登记 wizard-fixture',exact:true}).waitFor();
 const registered=b.mesh.call(['agents','list']).filter(a=>a.agent_id===preview.agent_id);assert(registered.length===1&&registered[0].probe.managed_run!=='passed','Registration duplicated or called a model');
 assert(readFileSync(join(b.dir,'policy.toml'),'utf8')===beforePolicy,'Wizard applied policy');
 await page.locator('#onboard-service').click();
 await page.getByRole('heading',{name:'wizard-fixture 的模型服务',exact:true}).waitFor();
 await page.locator('#close-service').click();
 stage='onboarding-detected-node';
 // An adapter installed with a Node.js other than PATH's first one: the preview carries that Node.js, a hand-edited path does not.
 if(await page.locator('#onboard-dialog[open]').count())await page.locator('#close-onboard').click();
 await page.route('**/api/agents/detect',route=>route.fulfill({json:{data:[{harness:'dsh',command:'dsh',executable:fixture,node:process.execPath}]}}));
 await openPanelAdvanced(page,'settings');await page.evaluate(()=>openOnboarding());
 await page.locator('#onboard-status-dsh').filter({hasText:'本机已找到'}).waitFor();
 await page.locator('.onboard-choice').filter({hasText:'DeepSeek Harness'}).click();
 assert(await page.locator('#onboard-executable').inputValue()===fixture,'Detected DSH path missing');
 await page.locator('#onboard-submit').click();
 await page.waitForFunction(()=>document.querySelector('#onboard-project').options.length===3);
 assert(await page.locator('#onboard-project').inputValue()===''&&await page.locator('#onboard-submit').isDisabled(),'Multiple projects require an explicit choice');
 await page.locator('#onboard-project').selectOption('panel-test');await page.locator('#onboard-name').fill('node-fixture');
 const nodePreview=page.waitForRequest(r=>r.url().endsWith('/onboarding/preview'));await page.locator('#onboard-submit').click();
 assert((await nodePreview).postDataJSON().config.adapter.node_executable===process.execPath,'Detected Node.js missing from the registration');
 await page.locator('#onboard-summary').filter({hasText:process.execPath}).waitFor();
 await page.locator('#onboard-back').click();await page.locator('#onboard-back').click();
 await page.locator('#onboard-executable').fill(process.execPath);await page.locator('#onboard-submit').click();
 const manualPreview=page.waitForResponse(r=>r.url().endsWith('/onboarding/preview'));await page.locator('#onboard-submit').click();
 assert((await manualPreview).request().postDataJSON().config.adapter.node_executable===null,'Node.js kept for a hand-edited path');
 // Leave the wizard on its first step, as the later checks expect.
 await page.locator('#onboard-back:not([disabled])').click();await page.locator('#onboard-back').click();await page.locator('#onboard-harness').waitFor();
 await page.unroute('**/api/agents/detect');await page.locator('#close-onboard').click();
 stage='worktree-diff-review';
 writeFileSync(join(project,'out/health.json'),JSON.stringify({status:'base'}));gitCall(['add','.']);gitCall(['commit','-qm','fixture base']);
 const gitConfig=join(root,'git-agent.toml');writeFileSync(gitConfig,readFileSync(config,'utf8').replace('name="panel-fixture"','name="worktree-fixture"').replace('[adapter]','workspace_mode="git-worktree"\ngit_executable='+JSON.stringify(git)+'\n[adapter]'));
 const gitAgent=b.mesh.call(['agent','register','--config',gitConfig]);
 b.mesh.call(['peers','agent-access',a.card.node_id,'--agent',gitAgent.agent_id,'--project',gitAgent.project_ids[0],'use']);
 const gitTask=b.mesh.call(['agent','verify',gitAgent.agent_id,'--allow-model','--prompt','fixture:create']);await succeeded(b.mesh,gitTask.task_id);
 await openPanelTaskHistory(page);await page.locator('[data-filter="all"]').click();await page.locator('#task-list tr').filter({hasText:gitTask.task_id.slice(0,8)}).locator('.task-title').click();await page.getByRole('button',{name:'查看修改 diff',exact:true}).click();await page.locator('.workspace-diff').filter({hasText:'out/health.json'}).waitFor();await page.getByRole('button',{name:'diff 已读完',exact:true}).waitFor();
 assert(JSON.parse(readFileSync(join(project,'out/health.json'),'utf8')).status==='base','Worktree changed original project');await page.locator('[data-close="task-dialog"]').click();
 for(const [name,section] of [['sessions','sessions'],['inbox','inbox'],['agents','agents'],['nodes','nodes'],['settings','operations'],['settings','services']]){
  if(['sessions','settings'].includes(name))await openPanelAdvanced(page,name);
  else await page.locator('[data-view="'+name+'"]').click();
  assert(await page.locator('#'+section+'-view').isVisible(),'Navigation failed: '+name+' / '+section);
 }
 await openPanelTaskHistory(page);
 assert(await page.locator('#tasks-view').isVisible()&&await page.locator('#development-view').isHidden(),'Legacy development tools appeared in task history');
 assert(await page.locator('[data-view="progress"]').getAttribute('aria-current')==='page','Task history lost its progress navigation');
 assert(await page.locator('[data-view="overview"],[data-view="tasks"],[data-view="development"],[data-view="operations"],[data-view="services"],[data-view="settings"]').count()===0,'Old navigation entries are still shown');
 // The version box lives on the settings page; elsewhere it shows only when something needs attention.
 await openPanelTaskHistory(page);assert(await page.locator('#runtime-summary').isHidden(),'Version box shown outside settings');
 await openPanelAdvanced(page,'settings');assert(await page.locator('#runtime-summary').isVisible(),'Version box missing from settings');
 await page.setViewportSize({width:390,height:844});await openPanelTaskHistory(page);assert(!await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),'Mobile overflow');
 await page.setViewportSize({width:360,height:540});
  await openPanelAdvanced(page,'legacy-tasks');
  await page.locator('#new-task').click();
  assert(await page.evaluate(()=>{
   const scroll=document.querySelector('.delegation-scroll'),footer=document.querySelector('.delegation-footer');
   return scroll.scrollWidth<=scroll.clientWidth&&scroll.scrollHeight>scroll.clientHeight&&
    footer.getBoundingClientRect().bottom<=innerHeight;
  }),'Mobile delegation overflows or hides its actions');
  await page.locator('#close-compose').click();
 await openPanelAdvanced(page,'settings');await page.evaluate(()=>openOnboarding());
 await page.locator('.onboard-choice').filter({hasText:'其他 ACP Agent'}).click();
 await page.locator('#onboard-executable').fill(fixture);await page.locator('#onboard-submit').click();
 await page.locator('#onboard-advanced summary').click();
 assert(await page.evaluate(()=>{
  const scroll=document.querySelector('.onboard-scroll'),footer=document.querySelector('.onboard-footer');
  return document.documentElement.scrollWidth<=innerWidth&&scroll.scrollWidth<=scroll.clientWidth&&
   scroll.scrollHeight>scroll.clientHeight&&footer.getBoundingClientRect().bottom<=innerHeight;
 }),'Mobile onboarding overflows or hides its actions');
 await page.locator('#close-onboard').click();
 const privatePage=await browser.newPage();await privatePage.goto(new URL(ready.url).origin);await privatePage.locator('#access-gate').waitFor();
 assert(!await page.evaluate(()=>!!window.panelInjected)&&!errors.length,'Browser error or script execution');
 stage='stop-panel-preserves-existing-daemon';
 await page.locator('#stop-panel').click();await confirm(page);
 await until(()=>owned.find(p=>p.pid===ready.pid)?.exitCode===0,20);
 assert(b.mesh.call(['daemon','status']).running===true,'Stopping a reused panel stopped its Daemon');
 console.log(JSON.stringify({passed:true,model_calls:0,fixture_runs:8,scope:'isolated two-node mTLS and headless browser',checks:['inventory-scans-on-demand','native-mcp-install-preview','native-profile-permissions','worktree-diff-review','queue-wait-reason','queue-resumes-after-cancel','completion-snapshot-after-file-edit','onboarding-existing-project-selection','onboarding-add-project-return','onboarding-reference-preview','onboarding-idempotent-register','onboarding-no-policy-or-model','onboarding-detected-node','mobile-onboarding','navigation','pending-approval','request-text-XSS','reject','archive','local-create','local-runs-without-self-approval','local-verify','remote-create','lost-acknowledgement','original-request-recovery','no-duplicate-attempt','replace-invalidated-approval-from-original-receipt','remote-verification-fail','remote-verification-pass','verified-artifact-save','artifact-revocation','observation-time','retire','restore-unverified','mobile','access-gate','stop-preserves-existing-daemon']}));
}catch(e){console.error(stage+': '+e.message+' diagnostics='+root);process.exitCode=1;}
finally{await browser?.close();for(const p of owned.reverse()){if(p.exitCode===null){p.kill();await Promise.race([once(p,'exit'),new Promise(r=>setTimeout(r,3000))]);}}}
