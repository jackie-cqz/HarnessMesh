// Real browser + three real TLS nodes: the 进展 page. A session run by the
// ACP test fixture keeps its own line; Claude Code hooks (fed synthetic hook
// events) and hand reports add theirs; a paired computer's lines show under
// its name, and one that is down is named, not hidden. Reports are text:
// markup stays text and only web links become links. 卡住 and 等你 reports
// join 工作待办. Light, dark and narrow layouts are checked for overflow and
// kept as screenshots. No model is called.
import {spawn,spawnSync} from 'node:child_process';
import {randomUUID} from 'node:crypto';
import {mkdtempSync,mkdirSync,writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join,resolve} from 'node:path';
import {once} from 'node:events';
import {createInterface} from 'node:readline';
import {Mesh,assert,until} from './acceptance/common.mjs';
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
 const child=start(['--json','--data-dir',node.dir,'panel','--port','0'],'pipe');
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
 async function open(options={}){
  const page=await browser.newPage({viewport:{width:1280,height:900},...options});
  page.on('pageerror',e=>problems.push(e.message));page.on('console',m=>{if(m.type()==='error')problems.push(m.text());});
  await page.goto(ready.url);await page.locator('#local-name').filter({hasText:'studio'}).waitFor({state:'attached'});
  await page.waitForFunction(()=>state.runtime?.capabilities?.progress===true,null,{timeout:20000});
  return page;
 }
 const page=await open();
 stage='a session keeps its own line';
 await page.evaluate(id=>api('/sessions',{method:'POST',body:JSON.stringify({agent_id:id,message:'fixture:stream'})}),helper.agent_id);
 await until(async()=>(await page.evaluate(()=>api('/progress').then(r=>r.progress.data.threads))).some(t=>t.source==='session'&&t.state==='done'),30,'The session never finished its turn');
 await page.locator('nav [data-view="progress"]').click();
 await page.locator('#page-title').filter({hasText:'进展'}).waitFor();
 const session=row(page,'helper');await session.waitFor({timeout:15000});
 assert(await session.getAttribute('data-state')==='done','The session line is not done');
 assert((await session.locator('.progress-summary').textContent()).startsWith('Fixed The test failed because add subtracted'),'The turn summary is not shown');
 const facts=await session.locator('.progress-meta').textContent();
 assert(facts.includes('计划 3/3')&&facts.includes('改了 3 个文件')&&facts.includes('失败 2 步'),'The turn digest is not shown: '+facts);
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
 stage='filters';
 await view(page).locator('[data-progress-filter="attention"]').click();
 const attention=await view(page).locator('.progress-row').evaluateAll(rows=>rows.map(r=>r.dataset.state).sort());
 assert(JSON.stringify(attention)==='["blocked","waiting"]','需要你 does not show only the waiting and blocked lines: '+attention);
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
 const items=page.locator('#inbox-items .inbox-item[data-kind="progress"]');
 await until(async()=>await items.count()===2,20,'Reports that wait or are stuck are not in 工作待办');
 const stuck=items.filter({hasText:'Agent 卡住了'});
 assert((await stuck.locator('.inbox-location').textContent()).includes('Claude Code（自报）'),'The inbox does not say the report is self-reported');
 await stuck.getByRole('button',{name:'查看进展'}).click();
 await page.locator('#page-title').filter({hasText:'进展'}).waitFor();
 await view(page).locator('.progress-row.focused').filter({hasText:'Deploy the API'}).waitFor();
 checks.push('inbox-joins','inbox-opens-progress');
 stage='open the session';
 await row(page,'helper').getByRole('button',{name:'打开会话'}).click();
 await page.locator('#conversation').waitFor();
 await page.locator('#conversation-stream').filter({hasText:'Fixed'}).waitFor({timeout:15000});
 checks.push('opens-session');
 stage='no internals';
 await page.evaluate(()=>showView('progress'));await row(page,'helper').waitFor();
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
 assert(!problems.length,'Browser errors: '+problems.join(' | '));
 console.log(JSON.stringify({passed:true,artifacts:shots,model_calls:0,scope:'three isolated loopback nodes, synthetic hook events and a headless browser',checks}));
}catch(e){console.error(stage+': '+e.message+' diagnostics='+root);process.exitCode=1;}
finally{await browser?.close();for(const p of owned.reverse()){if(p.exitCode===null){p.kill();await Promise.race([once(p,'exit'),new Promise(r=>setTimeout(r,3000))]);}}}
