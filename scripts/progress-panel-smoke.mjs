// Real browser + three real TLS nodes: the 进展 page. A session run by the
// ACP test fixture keeps its own line; Claude Code hooks (fed synthetic hook
// events) and hand reports add theirs; a paired computer's lines show under
// its name, and one that is down is named, not hidden. Reports are text:
// markup stays text and only web links become links. Self-reports stay in
// progress. Light, dark and narrow layouts are checked for overflow and
// kept as screenshots. No model is called.
import {spawn,spawnSync} from 'node:child_process';
import {randomUUID} from 'node:crypto';
import {mkdtempSync,mkdirSync,writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join,resolve} from 'node:path';
import {once} from 'node:events';
import {pathToFileURL} from 'node:url';
import {createInterface} from 'node:readline';
import {Mesh,assert,openPanelAdvanced,until} from './acceptance/common.mjs';
const {chromium}=await import(process.env.HMESH_PLAYWRIGHT_MODULE||'playwright');
const root=mkdtempSync(join(tmpdir(),'hmesh-progress-'));
const shots=process.env.HMESH_SCREENSHOT_DIR||root;
const binary=resolve('target/debug',process.platform==='win32'?'hmesh.exe':'hmesh');
const fixture=resolve('target/debug',process.platform==='win32'?'hmesh-fixture.exe':'hmesh-fixture');
const owned=[];let browser;let stage='setup';const checks=[];
function start(args,stdout='ignore'){const child=spawn(binary,args,{stdio:['ignore',stdout,'ignore'],windowsHide:true});owned.push(child);return child;}
async function node(name){
 const dir=join(root,name),init=spawnSync(binary,['--json','--data-dir',dir,'init','--name',name,'--port','0'],{encoding:'utf8'});
 assert(init.status===0,'CLI init failed');const mesh=new Mesh(binary,dir);start(['--data-dir',dir,'daemon','start']);
 const card=await until(()=>{try{mesh.call(['daemon','status']);return mesh.call(['node','show']);}catch{return null;}});
 return{mesh,card,dir};
}
function register(node,name){
 const project=join(root,`${name}-project`);mkdirSync(project);const config=join(root,`${name}.toml`);
 writeFileSync(config,['[agent]',`name="${name}"`,'harness="acp"','project_id="demo"','[project]','root='+JSON.stringify(project),'allowed_tools=["read","write","edit"]','[adapter]','executable='+JSON.stringify(fixture),'env_allowlist=[]',''].join('\n'));
 return node.mesh.call(['agent','register','--config',config]);
}
function pair(a,b){
 const pairing=a.mesh.call(['pair','request','--peer',b.card.endpoint,'--expect-fingerprint',b.card.fingerprint]);
 b.mesh.call(['pair','approve',pairing.request_id,'--expect-fingerprint',a.card.fingerprint]);a.mesh.call(['pair','approve',pairing.request_id,'--expect-fingerprint',b.card.fingerprint]);
}
// `hmesh report` the way a hook or a person runs it, in `folder`.
function report(node,folder,args,input=''){
 const env={...process.env};delete env.HMESH_SESSION_ID;
 const run=spawnSync(binary,['--data-dir',node.dir,'report',...args],{cwd:folder,input,encoding:'utf8',env,windowsHide:true});
 assert(run.status===0,`hmesh report ${args.join(' ')} failed: ${run.stderr}`);
 if(args[0]==='--from')assert(run.stdout==='','A hook printed on stdout: '+run.stdout);
 return run;
}
function folder(name){const dir=join(root,name);mkdirSync(dir,{recursive:true});return dir;}
async function panel(node){
 const child=start(['--json','--data-dir',node.dir,'panel','--admin','--port','0'],'pipe');
 const lines=createInterface({input:child.stdout});
 const[line]=await Promise.race([once(lines,'line'),new Promise((_,reject)=>{const t=setTimeout(()=>reject(Error('Panel startup timeout')),20000);t.unref();})]);
 lines.close();return JSON.parse(line);
}
const view=page=>page.locator('#progress-view');
const row=(page,text)=>view(page).locator('.progress-row').filter({hasText:text});
const fits=page=>page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth&&[...document.querySelectorAll('.progress-row,.progress-filters,.progress-toolbar')].every(e=>e.getBoundingClientRect().right<=innerWidth+1));
try{
 const studio=await node('studio'),laptop=await node('laptop'),spare=await node('spare');
 const helper=register(studio,'helper');
 pair(studio,laptop);pair(studio,spare);
 stage='reports';
 const shop=folder('work/shop'),api=folder('work/api'),docs=folder('work/docs');
 report(studio,shop,['--from','claude-code','--include-content'],JSON.stringify({hook_event_name:'UserPromptSubmit',session_id:'c1',cwd:shop,prompt:'Fix the checkout total',source:'user'}));
 report(studio,shop,['--from','claude-code','--include-content'],JSON.stringify({hook_event_name:'Stop',session_id:'c1',cwd:shop,stop_hook_active:false,last_assistant_message:'## Fixed\n\nThe total now **includes** tax.'}));
 const markup='<img src=x onerror="window.__progressInjected=1">';
 report(studio,docs,['--state','waiting','--client','codex','--agent','Codex','--title','Release notes','--summary',`Which version goes first? ${markup}`]);
 report(laptop,api,['--thread','deploy-api','--state','blocked','--client','claude-code','--agent','Claude Code','--title','Deploy the API','--summary','The staging database refuses the connection.','--link','CI=https://ci.example.com/run/7']);
 const laptopPolicy=join(root,'laptop-progress.toml');
 writeFileSync(laptopPolicy,`[[report_shares]]\npeer = "${studio.card.node_id}"\nthread = "report:deploy-api"\ncontent = true\n`);
 laptop.mesh.call(['policy','--file',laptopPolicy]);
 spare.mesh.call(['daemon','stop']);await until(()=>{try{spare.mesh.call(['daemon','status']);return null;}catch{return true;}});
 const ready=await panel(studio);
 browser=await chromium.launch({headless:true,...(process.env.HMESH_CHROME?{executablePath:process.env.HMESH_CHROME}:{})});
 const problems=[];
 let deniedReceiptPath='';
 async function open(options={}){
  const page=await browser.newPage({viewport:{width:1280,height:900},...options});
  page.on('pageerror',e=>problems.push(e.message));page.on('console',m=>{
   if(m.type()==='error'&&!(deniedReceiptPath&&m.location().url.includes(deniedReceiptPath)&&m.text().includes('403')))problems.push(m.text());
  });
  await page.goto(ready.url);await page.locator('#local-name').filter({hasText:'studio'}).waitFor({state:'attached'});
  await page.waitForFunction(()=>state.runtime?.capabilities?.progress===true,null,{timeout:20000});
  return page;
 }
 const page=await open();
 stage='native metrics are deduplicated and redact content by default';
 const profile=studio.mesh.call(['native','create','pi','Native metrics']);
 const initialize={jsonrpc:'2.0',id:1,method:'initialize',params:{protocolVersion:'2025-06-18',clientInfo:{name:'pi-fixture'}}};
 const connection=spawnSync(binary,['--data-dir',studio.dir,'mcp','--profile',profile.profile_id],{input:JSON.stringify(initialize)+'\n',encoding:'utf8'});
 assert(connection.status===0&&JSON.parse(connection.stdout).result?.serverInfo,'Native metrics profile could not connect');
 const sample={event_id:'call-1',at:Math.floor(Date.now()/1000),model:'fixture-flash',tokens:{input_tokens:100,output_tokens:3,cached_read_tokens:25,input_includes_cached_read:true}};
 const measure=note=>spawnSync(binary,['--data-dir',studio.dir,'--json','native','observe',profile.profile_id],{input:JSON.stringify({session:'native-test',state:'done',note,sample}),encoding:'utf8'});
 assert(measure('NATIVE_PRIVATE_PROBE').status===0&&measure('NATIVE_PRIVATE_PROBE').status===0,'Native measurements failed');
 const readNative=()=>page.evaluate(async()=>(await api('/progress')).progress.data.threads.find(t=>t.agent==='Native metrics'));
 const observed=await readNative();
 assert(observed.detail.usage.model_calls===1&&observed.detail.usage.turn.input_tokens===100&&!JSON.stringify(observed).includes('NATIVE_PRIVATE_PROBE'),'Native observation duplicated accounting or saved text by default');
 studio.mesh.call(['native','usage-scope',profile.profile_id,'content']);
 assert(measure('OWNER_OPTED_IN').status===0&&(await readNative()).summary==='OWNER_OPTED_IN','Owner content opt-in was not reflected');
 studio.mesh.call(['native','usage-scope',profile.profile_id,'metrics']);
 assert(!(await readNative()).summary,'Disabling text collection left the prior preview visible');
 checks.push('native-metrics-scope-and-deduplication');
 stage='Codex completion notifications use the native session identity';
 const codex=studio.mesh.call(['native','create','codex','Codex notifications']);
 const codexMcp=spawnSync(binary,['--data-dir',studio.dir,'mcp','--profile',codex.profile_id],{input:JSON.stringify(initialize)+'\n',encoding:'utf8'});
 assert(codexMcp.status===0&&JSON.parse(codexMcp.stdout).result?.serverInfo,'Codex profile could not connect');
 const previous=JSON.stringify([process.execPath,'-e','process.stdout.write(JSON.stringify(process.argv.slice(1)))','--','original arg']);
 const event={'type':'agent-turn-complete','thread-id':'native-codex-test','cwd':shop,'input-messages':['PRIVATE_CODEX_INPUT'],'last-assistant-message':'PRIVATE_CODEX_REPLY'};
 const notify=(body,env=process.env,dir=studio.dir)=>{
  const payload=JSON.stringify(body);
  const run=spawnSync(binary,['--data-dir',dir,'native','codex-notify',codex.profile_id,'--previous',previous,'--',payload],{encoding:'utf8',env,windowsHide:true});
  assert(run.status===0&&run.stdout===JSON.stringify(['original arg',payload]),'The original Codex notifier did not receive the unchanged event');
 };
 notify(event);
 notify({...event,'turn-id':'another-turn'});
 notify({...event,'thread-id':'a-managed-thread'},{...process.env,HMESH_SESSION_ID:randomUUID()});
 notify({...event,type:'unrelated-event'});
 notify(event,process.env,join(root,'offline-codex-node'));
 const readCodex=()=>page.evaluate(async()=>(await api('/progress')).progress.data.threads.filter(t=>t.agent==='Codex notifications'));
 const completed=await readCodex();
 assert(completed.length===1&&completed[0].state==='done'&&!completed[0].detail?.usage&&!JSON.stringify(completed).includes('PRIVATE_CODEX_'),'Codex completion was duplicated, attached to the wrong state, or included unmeasured data');
 notify({...event,'thread-id':'a-second-codex-thread'});
 assert((await readCodex()).length===2,'Codex merged distinct sessions in the same project');
 checks.push('scoped-codex-completion-notifications');
 stage='Codex reply preview follows the owner collection scope';
 studio.mesh.call(['native','usage-scope',codex.profile_id,'content']);
 notify({...event,'last-assistant-message':'First Codex reply.'});
 notify({...event,'last-assistant-message':'最新回复。'+'多'.repeat(2000)});
 const replies=await readCodex();
 assert(replies.length===2&&replies.some(t=>t.summary.startsWith('最新回复。')&&[...t.summary].length<=400)&&
  !JSON.stringify(replies).includes('PRIVATE_CODEX_INPUT')&&!JSON.stringify(replies).includes('First Codex reply.'),
  'Codex preview must keep a bounded copy of only the latest reply');
 await page.evaluate(()=>refreshProgress(true));
 await view(page).locator('.progress-summary').filter({hasText:'最新回复。'}).waitFor();
 studio.mesh.call(['native','usage-scope',codex.profile_id,'metrics']);
 assert((await readCodex()).every(t=>!t.summary),'Changing the Codex scope left its saved reply visible');
 studio.mesh.call(['native','usage-scope',codex.profile_id,'off']);
 notify({...event,'thread-id':'codex-off'});
 assert((await readCodex()).length===2,'A disabled Codex profile still reported a turn');
 checks.push('codex-owner-opt-in-reply-preview');
 stage='exported Pi and DSH hooks use the scoped measurement entry';
 for(const harness of ['pi','dsh']){
  const name=`${harness} observer fixture`;
  const observer=harness==='pi'?profile:studio.mesh.call(['native','create',harness,name]);
  const connected=spawnSync(binary,['--data-dir',studio.dir,'mcp','--profile',observer.profile_id],{input:JSON.stringify(initialize)+'\n',encoding:'utf8'});
  assert(connected.status===0,'Observer MCP handshake failed');
  const output=join(root,`${harness}-observer.mjs`);
  studio.mesh.call(['native','observer',observer.profile_id,'--output',output]);
  const plugin=await import(pathToFileURL(output));
  const callbacks=new Map(),api={on:(event,handler)=>callbacks.set(event,handler)};
  if(harness==='pi'){
   plugin.default(api);
   const message={role:'assistant',timestamp:Date.now(),model:'fixture',content:[{type:'text',text:'PRIVATE_PI_TEXT'}],usage:{input:60,output:10,cacheRead:25,cacheWrite:15,totalTokens:110,cost:{total:0.02}}};
   callbacks.get('turn_end')({message,messageEntryId:'durable-entry'},{cwd:shop,sessionManager:{getSessionId:()=>name,getBranch:()=>[]}});
  }else{
   plugin.apply(api);
   callbacks.get('session/event')({id:name,header:{cwd:shop}},{type:'assistant/message',seq:5,time:Date.now(),data:{message:{content:[{type:'text',text:'PRIVATE_DSH_TEXT'}]},usage:{inputTokens:60,outputTokens:10,cacheReadTokens:25,cacheWriteTokens:15,totalTokens:110}}});
  }
  const line=await until(()=>page.evaluate(async label=>(await api('/progress')).progress.data.threads.find(t=>
   t.agent===label&&t.detail?.usage?.turn?.cached_write_tokens===15),observer.label),15,'Exported hook did not report');
  assert(line.detail.usage.turn.input_tokens===100&&line.detail.usage.cache_rate.read_tokens===25&&!line.summary,'Hook lost cache attribution or included text');
 }
 checks.push('exported-pi-and-dsh-observers');
 stage='a session keeps its own line';
 const requestId=randomUUID();
 const frames=[
  {jsonrpc:'2.0',id:1,method:'initialize',params:{protocolVersion:'2025-06-18',clientInfo:{name:'progress-panel-test'}}},
  {jsonrpc:'2.0',id:2,method:'tools/call',params:{name:'mesh_send',arguments:{request_id:requestId,agent:helper.agent_id,expected_default_project:'demo',message:'fixture:stream'}}},
 ];
 const mcp=spawnSync(binary,['--data-dir',studio.dir,'mcp'],{encoding:'utf8',input:frames.map(x=>JSON.stringify(x)).join('\n')+'\n'});
 assert(mcp.status===0,'MCP fixture submission failed: '+mcp.stderr);
 const tracked=mcp.stdout.trim().split('\n').map(JSON.parse).find(x=>x.id===2)?.result?.structuredContent;
 assert(tracked?.request_id===requestId&&tracked.session_id,'The tracked session was not confirmed');
 await until(async()=>(await page.evaluate(()=>api('/progress').then(r=>r.progress.data.threads))).some(t=>t.request?.request_id===requestId&&t.state==='done'),30,'The session never finished its turn');
 await page.getByRole('heading',{name:'运行与进展',exact:true}).waitFor();
 await page.evaluate(()=>refreshProgress(true));
 const session=view(page).locator(`[data-thread="session:${tracked.session_id}"]`);await session.waitFor({timeout:15000});
 await session.locator('.progress-reply').waitFor();
 assert(await session.getAttribute('data-state')==='done','The session line is not done');
 assert((await session.locator('.progress-reply').textContent()).startsWith('Fixed The test failed because add subtracted'),'The authorized last reply is missing');
 const facts=await session.locator('.progress-meta').textContent();
 assert(!facts.includes('计划')&&!facts.includes('文件')&&facts.includes('费用 未上报'),'The session row did not limit details to its summary and measured usage: '+facts);
 assert(await session.locator('.progress-tag').count()===0,'A session is marked as self-reported');
 checks.push('session-line');
 stage='hook reports';
 const claude=row(page,'Fix the checkout total');
 assert(await claude.getAttribute('data-state')==='done','The hook line is not done');
 assert(await claude.locator('.progress-agent').textContent()==='Claude Code','The hook line is not Claude Code');
 assert(await claude.locator('.progress-tag').textContent()==='自报','A report is not marked 自报');
 assert(await claude.locator('.progress-summary').textContent()==='Fixed The total now includes tax.','The Stop summary is not shown');
 const projects=await view(page).locator('.progress-computer').first().locator('.progress-project').allTextContents();
 assert(projects.includes('shop')&&projects.includes('docs'),'Reports are not grouped by folder: '+projects);
 checks.push('hook-line','grouped-by-project');
 stage='reports are text';
 const waiting=row(page,'Release notes');
 assert(await waiting.getAttribute('data-state')==='waiting','The waiting report is not waiting');
 assert((await waiting.locator('.progress-summary').textContent()).includes(markup),'Markup in a report is not shown as text');
 assert(await view(page).locator('img').count()===0&&!(await page.evaluate(()=>window.__progressInjected)),'Markup in a report ran');
 checks.push('report-is-text');
 stage='paired computers';
 const computers=await view(page).locator('.progress-computer-name').allTextContents();
 assert(computers[0]==='studio本机'&&computers[1]==='laptop','Computers are not studio, then laptop: '+computers);
 const blocked=view(page).locator('.progress-computer').filter({hasText:'laptop'}).locator('.progress-row').filter({hasText:'Deploy the API'});
 assert(await blocked.getAttribute('data-state')==='blocked','The laptop line is not blocked');
 const ci=blocked.locator('a.progress-link');
 assert(await ci.getAttribute('href')==='https://ci.example.com/run/7'&&await ci.getAttribute('rel')==='noopener noreferrer'&&await ci.getAttribute('target')==='_blank','The CI link is not a safe web link');
 const down=view(page).locator('.progress-computer[data-status="unreachable"]');
 assert(await down.locator('.progress-computer-name').textContent()==='spare'&&await down.locator('.progress-computer-note').textContent()==='连不上，这次读不到它的进展。','The computer that is down is not named');
 checks.push('peer-lines','unreachable-peer-named','safe-links');
 stage='sidebar scopes reports to one computer and drops revoked content';
 const navBounds=await page.getByRole('navigation',{name:'主导航'}).boundingBox();
 const sidebarBounds=await page.getByRole('region',{name:'电脑与 Agent'}).boundingBox();
 const gap=sidebarBounds.y-navBounds.y-navBounds.height;
 assert(gap>=0&&gap<=24,'The Agent list is separated from the main navigation');
 const peerSidebar=id=>page.locator('#sidebar-agents .sidebar-computer').filter({has:page.locator(`summary[data-node="${id}"]`)});
 await peerSidebar(studio.card.node_id).getByRole('button',{name:'Claude Code',exact:true}).click();
 const agentReports=page.getByRole('region',{name:'Agent 上报'});
 await agentReports.getByText('Fix the checkout total',{exact:true}).waitFor();
 assert(!(await agentReports.textContent()).includes('Deploy the API'),'Reports from same-named Agents on different computers were mixed');
 await peerSidebar(laptop.card.node_id).getByRole('button',{name:'Claude Code',exact:true}).click();
 await agentReports.getByText('Deploy the API',{exact:true}).waitFor();
 await page.screenshot({path:join(shots,'agent-sidebar-reports.png'),animations:'disabled'});
 writeFileSync(laptopPolicy,`[[report_shares]]\npeer = "${studio.card.node_id}"\nthread = "report:deploy-api"\ncontent = false\n`);
 laptop.mesh.call(['policy','--file',laptopPolicy]);
 await page.locator('#progress-refresh').click();
 await agentReports.getByText('这个 Agent 当前不可见',{exact:true}).waitFor();
 assert(!(await agentReports.textContent()).includes('Deploy the API'),'The selected view kept content after access was revoked');
 writeFileSync(laptopPolicy,`[[report_shares]]\npeer = "${studio.card.node_id}"\nthread = "report:deploy-api"\ncontent = true\n`);
 laptop.mesh.call(['policy','--file',laptopPolicy]);
 await page.getByRole('button',{name:'返回全部进展',exact:true}).click();
 await blocked.waitFor();
 checks.push('sidebar-report-node-scope','sidebar-report-withdrawn');
 stage='filters';
 await view(page).locator('[data-progress-filter="attention"]').click();
 const attention=await view(page).locator('.progress-row').evaluateAll(rows=>rows.map(r=>r.dataset.state).sort());
 assert(JSON.stringify(attention)==='["waiting"]','需要你 does not show only the waiting and blocked lines: '+attention);
 await view(page).locator('[data-progress-filter="all"]').click();
 checks.push('attention-filter');
 // A report still working an hour later may have stopped; a board that had
 // to leave lines out says so. Rendered from a board as the daemon sends it.
 stage='stale and omitted';
 await page.evaluate(()=>{const board=progressState.board,line=board.threads.find(t=>t.title==='Fix the checkout total');line.state='working';line.updated_at=Date.now()/1000-3600;board.omitted=3;renderProgress();});
 const stale=row(page,'Fix the checkout total');
 assert(await stale.locator('.progress-meta .warn').textContent()==='可能停了','A report silent for an hour is not marked 可能停了');
 assert(await row(page,'Deploy the API').locator('.progress-meta .warn').count()===0,'A blocked line is marked 可能停了');
 assert((await view(page).locator('.progress-omitted').textContent()).includes('另有 3 条没有列出'),'Left-out lines are not said');
 await page.evaluate(()=>refreshProgress(true));
 await until(async()=>await view(page).locator('.progress-omitted').count()===0&&await row(page,'Fix the checkout total').getAttribute('data-state')==='done',15,'The page did not read the board again');
 checks.push('stale-marked','omitted-said');
 for(const [name,options] of [['light',{}],['dark',{colorScheme:'dark'}],['narrow',{viewport:{width:360,height:780}}]]){
  stage=`layout ${name}`;
  const shot=name==='light'?page:await open(options);
  if(shot!==page){await shot.evaluate(()=>showView('progress'));await row(shot,'Deploy the API').waitFor({timeout:15000});}
  assert(await fits(shot),`The progress page overflows (${name})`);
  await shot.screenshot({path:join(shots,`progress-${name}.png`),fullPage:true});
  if(shot!==page)await shot.close();
 }
 checks.push('layouts-fit');
 stage='inbox';
 await page.locator('nav [data-view="inbox"]').click();
 await page.locator('[data-inbox-filter="attention"]').click();
 assert(await page.locator('#inbox-items [data-kind="progress"]').count()===0,'Self-reports belong in progress, not in local action inbox');
 await page.locator('nav [data-view="progress"]').click();
 await view(page).locator('.progress-row').filter({hasText:'Release notes'}).waitFor();
 checks.push('inbox-local-action-only','self-reports-stay-in-progress');
 stage='check the original receipt';
 await session.getByRole('button',{name:'查看原回执'}).click();
 const trackedReceipt=page.locator('#recent-requests-dialog');
 await trackedReceipt.getByText(requestId,{exact:true}).waitFor();
 await trackedReceipt.locator('pre').filter({hasText:'Fixed'}).waitFor();
 assert(await page.getByRole('heading',{name:'运行与进展',exact:true}).isVisible(),'Receipt navigated to legacy chat');
 deniedReceiptPath=`/api/progress/sessions/${tracked.session_id}/receipt`;
 const receiptPath=`**${deniedReceiptPath}?**`;
 await page.route(receiptPath,route=>route.fulfill({status:403,json:{error:{code:'PERMISSION_DENIED'}}}));
 await trackedReceipt.locator('pre').filter({hasText:'Fixed'}).waitFor({state:'detached',timeout:14000});
 await page.unroute(receiptPath);
 deniedReceiptPath='';
 await trackedReceipt.locator('[data-close="recent-requests-dialog"]').click();
 checks.push('original-session-receipt','open-receipt-clears-revoked-detail');
 stage='no internals';
 await session.waitFor();
 const text=await view(page).evaluate(e=>e.innerText);
 for(const word of ['{"','undefined','null','thread_id','report:','session:','NaN']){assert(!text.includes(word),`Internal text on the page: ${word}`);}
 assert(!problems.length,'Browser errors: '+problems.join(' | '));
 checks.push('no-internal-fields');
 stage='receipt shows shared workspace wait';
 const holder=studio.mesh.call(['session','open','--agent',helper.agent_id,'--message','fixture:wait-after-output']);
 await until(()=>studio.mesh.call(['workspace','leases']).some(lease=>lease.session_id===holder.session_id&&lease.runtime_pid),15,'Workspace holder did not start');
 const waitingId=randomUUID();
 studio.mesh.call(['task','send',helper.agent_id,'--peer',studio.card.node_id,'--project','demo','--request-id',waitingId,'--prompt','fixture:reply']);
 await page.getByRole('button',{name:'最近委派',exact:true}).click();
 const requests=page.locator('#recent-requests-dialog');
 await requests.locator('.entity-card').filter({hasText:waitingId}).getByRole('button',{name:'查看原回执'}).click();
 await requests.getByText('等待共享工作目录',{exact:true}).waitFor();
 await requests.getByText('目录占用开始',{exact:true}).waitFor();
 studio.mesh.call(['session','cancel',holder.session_id]);
 await until(()=>studio.mesh.call(['task','show',waitingId]).status==='SUCCEEDED',20,'Released task did not complete');
 checks.push('workspace-wait-receipt');
 stage='receipt shows verified input transfer';
 // The transport regression covers the real cursor and resume. Exercise both
 // presentation states without losing network responses inside the browser.
 await page.route(url=>url.pathname===`/api/recent-requests/${waitingId}`,async route=>{
  await route.fulfill({json:{data:{observation:'not_found_at_executor',input_transfer:{received_bytes:64,size_bytes:128}}}});
 });
 await requests.getByRole('button',{name:'返回列表'}).click();
 await requests.locator('.entity-card').filter({hasText:waitingId}).getByRole('button',{name:'查看原回执'}).click();
 await requests.getByText('执行端尚未受理任务',{exact:true}).waitFor();
 await requests.getByText('64 / 128 字节已核对',{exact:true}).waitFor();
 checks.push('input-transfer-receipt');
 await requests.locator('[data-close="recent-requests-dialog"]').click();
 stage='stop the exact tracked session turn';
 const stoppingId=randomUUID();
 const stopFrames=structuredClone(frames);
 Object.assign(stopFrames[1].params.arguments,{request_id:stoppingId,message:'fixture:wait-after-output'});
 const stopMcp=spawnSync(binary,['--data-dir',studio.dir,'mcp'],{encoding:'utf8',input:stopFrames.map(x=>JSON.stringify(x)).join('\n')+'\n'});
 assert(stopMcp.status===0,'Stop fixture MCP submission failed');
 const stopping=stopMcp.stdout.trim().split('\n').map(JSON.parse).find(x=>x.id===2)?.result?.structuredContent;
 assert(stopping?.request_id===stoppingId,'No original stop fixture receipt');
 await until(()=>studio.mesh.call(['workspace','leases']).some(lease=>lease.session_id===stopping.session_id&&lease.runtime_pid),15,'Stop fixture did not start');
 await page.evaluate(()=>refreshProgress(true));
 await view(page).locator(`[data-thread="session:${stopping.session_id}"]`).getByRole('button',{name:'查看原回执'}).click();
 await requests.getByRole('button',{name:'停止本轮',exact:true}).click();
 await page.locator('#confirm-accept').click();
 await until(()=>studio.mesh.call(['session','show',stopping.session_id]).last_stop_reason==='cancelled',25,'The original tracked turn did not stop');
 await requests.getByText(stoppingId,{exact:true}).waitFor();
 await requests.locator('[data-close="recent-requests-dialog"]').click();
 checks.push('stop-original-session-turn');
 stage='reported usage retains zeroes and shows currency';
 const measured=studio.mesh.call(['session','open','--agent',helper.agent_id,'--message','fixture:usage']);
 await until(()=>studio.mesh.call(['session','show',measured.session_id]).status==='idle',20,'Usage fixture never settled');
 await page.evaluate(()=>refreshProgress(true));
 const usageRow=view(page).locator(`[data-thread="session:${measured.session_id}"]`);
 await usageRow.getByText('费用 0.0125 USD（执行端上报）',{exact:true}).waitFor();
 await usageRow.getByText('缓存读取 0 token',{exact:true}).waitFor();
 checks.push('measured-usage');

 stage='review inbound session from work inbox';
 studio.mesh.call(['peers','agent-access',laptop.card.node_id,'--agent',helper.agent_id,'--project','demo','use']);
 studio.mesh.call(['peers','access',laptop.card.node_id,'confirm']);
 const pending=laptop.mesh.call(['session','open','--peer',studio.card.node_id,'--agent',helper.agent_id,'--message','fixture:reply']);
 assert(pending.status==='pending_approval','Test session skipped local approval');
 await page.locator('nav [data-view="inbox"]').click();
 await page.locator(`[data-key="session:${pending.session_id}"]`).getByRole('button',{name:'审阅会话审批'}).click();
 const review=page.locator('#session-work-dialog');
 await review.getByText('fixture:reply',{exact:true}).last().waitFor();
 await review.getByRole('button',{name:'批准',exact:true}).click();
 await until(()=>studio.mesh.call(['session','show',pending.session_id]).last_final_text,20,'Approved fixture never replied');
 assert(await page.locator('#conversation').isHidden(),'Approval opened the conversation UI');
 checks.push('inbox-session-approval');

 stage='native settings and owner startup';
 await page.locator('nav [data-view="agents"]').click();
 await page.locator('#agent-inspector-list').getByText('helper',{exact:true}).click();
 const localAgent=page.locator('#agent-inspector-detail .entity-card');
 await localAgent.getByLabel('默认会话目录',{exact:true}).waitFor();
 const settings=page.locator('#native-settings-dialog');
 await page.locator('nav [data-view="nodes"]').click();
 await page.locator('.paired-card').filter({hasText:'laptop'}).getByRole('button',{name:'发现与连通性'}).click();
 await settings.getByRole('button',{name:'检查连接与能力'}).click();
 await settings.getByText('已通过配对认证，能力协商成功。',{exact:true}).waitFor();
 await settings.getByRole('button',{name:'关闭原生 MCP 设置'}).click();
 await page.evaluate(()=>api('/projects/demo',{method:'POST',body:JSON.stringify({shared:true})}));
 await page.locator('.paired-card').filter({hasText:'laptop'}).getByRole('button',{name:'会话共享',exact:true}).click();
 await settings.getByRole('combobox',{name:'本机会话'}).selectOption(measured.session_id);
 await settings.getByLabel('列出会话',{exact:true}).check();
 await settings.getByLabel('读取用量',{exact:true}).check();
 await settings.getByRole('button',{name:'保存共享权限'}).click();
 await settings.getByText('会话共享已保存。').waitFor();
 const viewer=await browser.newPage();
 await viewer.goto((await panel(laptop)).url);
 await viewer.locator('#local-name').filter({hasText:'laptop'}).waitFor({state:'attached'});
 const scoped=await until(()=>viewer.evaluate(async id=>(await api('/progress')).progress.data.threads.find(t=>t.session_id===id),measured.session_id),20,'Shared row not visible on the other node');
 assert(scoped.title==='共享会话'&&!scoped.reply_preview&&!scoped.request&&scoped.detail.usage?.cost?.currency==='USD','List and usage share exposed the title/reply or removed the allowed usage');
 await settings.getByLabel('列出会话',{exact:true}).uncheck();
 await settings.getByLabel('读取用量',{exact:true}).uncheck();
 await settings.getByRole('button',{name:'保存共享权限'}).click();
 await settings.getByText('会话共享已撤回。').waitFor();
 await until(()=>viewer.evaluate(async id=>!(await api('/progress')).progress.data.threads.some(t=>t.session_id===id),measured.session_id),20,'Revoked share remains visible');
 await viewer.close();
 await settings.getByRole('button',{name:'关闭原生 MCP 设置'}).click();
 await openPanelAdvanced(page,'settings');
 const startup=page.locator('#startup-view');
 await startup.getByLabel('MCP 连接时按需启动 Daemon').check();
 await startup.getByRole('button',{name:'保存按需启动'}).click();
 await startup.getByText('启动设置已保存。').waitFor();
 checks.push('native-owner-controls','session-share-preview-isolation','on-demand-startup');

 assert(!problems.length,'Browser errors: '+problems.join(' | '));
 console.log(JSON.stringify({passed:true,artifacts:shots,model_calls:0,scope:'three isolated loopback nodes, synthetic hook events and a headless browser',checks}));
}catch(e){console.error(stage+': '+e.message+' diagnostics='+root);process.exitCode=1;}
finally{await browser?.close();for(const p of owned.reverse()){if(p.exitCode===null){p.kill();await Promise.race([once(p,'exit'),new Promise(r=>setTimeout(r,3000))]);}}}
