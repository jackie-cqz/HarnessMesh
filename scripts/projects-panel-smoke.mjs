import {openPanelAdvanced,openPanelLegacyDraft} from './acceptance/common.mjs';
// Real browser + two real TLS nodes: projects, the sessions agents already
// keep in them, session names/pins/hiding, and a project shared with a paired
// computer. The only agent is the ACP test fixture; no model is called.
import {spawn,spawnSync} from 'node:child_process';
import {mkdtempSync,mkdirSync,writeFileSync,realpathSync,utimesSync,chmodSync,readFileSync,rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join,resolve} from 'node:path';
import {once} from 'node:events';
import {createInterface} from 'node:readline';
import {Mesh,assert,until} from './acceptance/common.mjs';
const {chromium}=await import(process.env.HMESH_PLAYWRIGHT_MODULE||'playwright');
// Folders are compared the way the daemon stores them: with links resolved.
const root=realpathSync(mkdtempSync(join(tmpdir(),'hmesh-projects-')));
const shots=resolve(process.env.SMOKE_SHOTS_DIR||join(root,'shots'));mkdirSync(shots,{recursive:true});
const binary=resolve('target/debug',process.platform==='win32'?'hmesh.exe':'hmesh');
const fixture=resolve('target/debug',process.platform==='win32'?'hmesh-fixture.exe':'hmesh-fixture');
const owned=[],taken=[];let browser;let stage='setup';
function start(args,stdout='ignore',env=process.env){const child=spawn(binary,args,{stdio:['ignore',stdout,'ignore'],windowsHide:true,env});owned.push(child);return child;}
async function node(name){
 const dir=join(root,name),init=spawnSync(binary,['--json','--data-dir',dir,'init','--name',name,'--port','0'],{encoding:'utf8'});
 assert(init.status===0,'CLI init failed');const mesh=new Mesh(binary,dir);start(['--data-dir',dir,'daemon','start']);
 const card=await until(()=>{try{mesh.call(['daemon','status']);return mesh.call(['node','show']);}catch{return null;}});
 return{mesh,card,dir,name};
}
function register(node,name,projectId,folder,args){
 const config=join(root,`${node.name}-${name}.toml`);
 writeFileSync(config,['[agent]',`name="${name}"`,'harness="acp"',`project_id="${projectId}"`,'[project]','root='+JSON.stringify(folder),'allowed_tools=["read","write","edit"]','[adapter]','executable='+JSON.stringify(fixture),'args='+JSON.stringify(args),'env_allowlist=[]',''].join('\n'));
 return node.mesh.call(['agent','register','--config',config]);
}
// A session the agent kept before HarnessMesh saw it, in the fixture's own store.
function seed(state,id,cwd,history,ageSeconds){
 const file=join(state,`${id}.json`);writeFileSync(file,JSON.stringify({cwd,history}));
 const at=Date.now()/1000-ageSeconds;utimesSync(file,at,at);
}
async function panel(node,env){
 const child=start(['--json','--data-dir',node.dir,'panel','--admin','--port','0'],'pipe',env);
 const lines=createInterface({input:child.stdout});
 const[line]=await Promise.race([once(lines,'line'),new Promise((_,reject)=>{const t=setTimeout(()=>reject(Error('Panel startup timeout')),20000);t.unref();})]);
 lines.close();return JSON.parse(line).url;
}
// This computer's folder dialog, played by a script: it answers with the
// folder the test chose (nothing is a cancel), and waits while asked to.
const picking=join(root,'picker');mkdirSync(picking);
const pickerScript=join(picking,'pick.sh'),pickAnswer=join(picking,'answer'),pickHold=join(picking,'hold'),pickCalls=join(picking,'calls');
writeFileSync(pickerScript,['#!/bin/sh',`echo "start=$1" >> ${JSON.stringify(pickCalls)}`,`while [ -e ${JSON.stringify(pickHold)} ]; do sleep 0.1; done`,`cat ${JSON.stringify(pickAnswer)} 2>/dev/null`,''].join('\n'));
chmodSync(pickerScript,0o755);
const answer=folder=>writeFileSync(pickAnswer,folder?folder+'\n':'');
const picks=()=>{try{return readFileSync(pickCalls,'utf8').split('\n').filter(Boolean).length;}catch{return 0;}};
const hold=on=>on?writeFileSync(pickHold,''):rmSync(pickHold,{force:true});
// A panel that finds no folder dialog of its own: no stand-in and, on Linux,
// no desktop session to show one in.
const noPicker=Object.fromEntries(Object.entries(process.env).filter(([k])=>!['HMESH_FOLDER_PICKER','DISPLAY','WAYLAND_DISPLAY'].includes(k)));
const settle=page=>page.waitForTimeout(400);
const stream=page=>page.locator('#conversation-stream');
const projectBlock=(page,name)=>page.locator('#session-list .project').filter({has:page.locator('.project-name',{hasText:new RegExp('^'+name+'$')})});
const rowsIn=block=>block.locator('.project-body > .session-item .session-row');
const projectNames=page=>page.locator('#session-list .project:not(.other) .project-name').allTextContents();
async function shot(page,name,options={}){const path=join(shots,name);await settle(page);await page.evaluate(()=>{document.querySelector('#toast').hidden=true;});await page.screenshot({path,...options});taken.push(path);}
// Nothing internal may reach the page; the agent's own replies may name folders.
async function noInternals(page,where){
 const text=await page.evaluate(()=>{
  let text=document.body.innerText;
  for(const bubble of document.querySelectorAll('.msg.agent .msg-text'))text=text.split(bubble.innerText).join('');
  return text;
 });
 for(const word of ['{"','session_id','agent_session_id','project_id','cwd='])assert(!text.includes(word),`${where}: the page shows "${word}"`);
 const id=/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/i.exec(text);
 assert(!id,`${where}: the page shows an ID ${id}`);
}
async function sessionMenu(page,item,choice){
 await item.hover();await item.locator('.row-menu').click();
 await page.locator('.side-menu').getByRole('menuitem',{name:choice,exact:true}).click();
}
async function projectMenu(page,name){
 const head=projectBlock(page,name).locator('.project-head');
 await head.hover();await head.getByRole('button',{name:'项目操作'}).click();
 await page.locator('.side-menu').waitFor();
}
async function waitIdle(page){await page.waitForFunction(()=>conv.record?.status==='idle',null,{timeout:30000});}
async function send(page,message){
 await page.waitForFunction(()=>!document.querySelector('#composer-send').disabled);
 await page.locator('#composer-input').fill(message);await page.locator('#composer-send').click();
}
try{
 const a=await node('mac-a'),b=await node('mac-b');
 const state=join(root,'fixture-state');mkdirSync(state);
 const folder=name=>{const dir=join(root,name);mkdirSync(dir);return realpathSync(dir);};
 const shop=folder('shop-app'),blog=folder('blog'),notes=folder('notes'),site=folder('site');
 seed(state,'shop-build',shop,[['user','检查一下构建脚本'],['agent','构建脚本没问题，可以直接发布。']],600);
 seed(state,'shop-deps',shop,[['user','升级一下依赖版本'],['agent','依赖都升级到最新的小版本了。']],2*86400);
 seed(state,'blog-outline',blog,[['user','整理博客的目录结构'],['agent','好的，目录已经按年份分好了。']],26*3600);
 seed(state,'blog-tags',blog,[['user','给文章加上标签'],['agent','每篇文章都加了两三个标签。']],3*86400);
 seed(state,'notes-topics',notes,[['user','把读书笔记按主题归类'],['agent','已经分成五个主题。']],5*3600);
 seed(state,'notes-tags',notes,[['user','给笔记加上标签'],['agent','标签都加好了。']],30*3600);
 const helper=register(a,'helper','shop-app',shop,['--state-dir',state]);
 assert(helper.probe?.protocol_probe==='acp_initialize_passed','fixture did not pass the ACP initialize check');
 // A second agent in the same folder that cannot list its sessions.
 register(a,'reviewer','shop-app',shop,['--state-dir',join(root,'reviewer-state'),'--no-list']);
 const pairing=a.mesh.call(['pair','request','--peer',b.card.endpoint,'--expect-fingerprint',b.card.fingerprint]);
 b.mesh.call(['pair','approve',pairing.request_id,'--expect-fingerprint',a.card.fingerprint]);a.mesh.call(['pair','approve',pairing.request_id,'--expect-fingerprint',b.card.fingerprint]);
 a.mesh.call(['peers','agent-access',b.card.node_id,'--agent',helper.agent_id,'--project','shop-app','use']);
 const urlA=await panel(a,{...process.env,HMESH_FOLDER_PICKER:pickerScript}),urlB=await panel(b,noPicker);
 browser=await chromium.launch({headless:true,...(process.env.HMESH_CHROME?{executablePath:process.env.HMESH_CHROME}:{})});
 const problems=[];let allowRefusal=false,refusals=0,revokedSession;
 async function open(url,name){
  const page=await browser.newPage({viewport:{width:1440,height:960}});
  page.on('pageerror',e=>problems.push(`${name}: ${e.message}`));
  page.on('console',m=>{
   if(m.type()!=='error')return;
   if(allowRefusal&&/status of 502/.test(m.text())){refusals++;return;}
   if(name==='mac-b'&&revokedSession&&m.location().url.includes(`/api/sessions/${revokedSession}/events`)&&/status of 502/.test(m.text()))return;
   problems.push(`${name}: ${new URL(m.location().url||page.url()).pathname}: ${m.text()}`);
  });
  await page.goto(url);await page.locator('#local-name').filter({hasText:name}).waitFor({state:'attached'});
  await openPanelAdvanced(page,'sessions');
  return page;
 }
 const page=await open(urlA,'mac-a');
 await page.waitForFunction(()=>state.runtime?.capabilities?.projects===true);

 stage='a session in the agent\'s own project';
 await openPanelLegacyDraft(page);await page.locator('#conversation-empty').waitFor();
 await page.locator('#hero-target button').click();
 await page.locator('#agent-list .entity-card').filter({has:page.getByRole('heading',{name:'helper',exact:true})}).getByRole('button',{name:'开会话',exact:true}).click();
 const picker=page.locator('#hero-project select');await picker.waitFor();
 assert(await picker.locator('option:checked').textContent()==='shop-app','the new session does not start in the agent\'s own project');
 await page.locator('#hero-input').fill('fixture:echo 第一次打招呼');await page.locator('#hero-send').click();
 await stream(page).getByText(/Echo #\d+: 第一次打招呼/).waitFor({timeout:30000});
 await waitIdle(page);

 stage='add a project: pick a folder in this computer\'s own dialog';
 const dialog=page.locator('#project-dialog'),preview=dialog.locator('#project-preview'),primary=dialog.locator('#project-add');
 const pickButton=dialog.getByRole('button',{name:'选择文件夹…'}),lookButton=dialog.getByRole('button',{name:'查看',exact:true}),pathBox=page.locator('#project-path');
 const agentTab=name=>preview.locator('.preview-agent-tab').filter({hasText:new RegExp('^'+name+'(?:\\d+)?$')});
 const selectAgent=async name=>{const tab=agentTab(name).first();await tab.waitFor({timeout:30000});if(await tab.getAttribute('aria-selected')!=='true')await tab.click();};
 const previewRow=(name,title)=>preview.locator('.preview-open').filter({hasText:title});
 const openDialog=async()=>{await page.locator('#session-list .add-project').click();await dialog.waitFor();};
 await openDialog();
 assert(await pickButton.isVisible(),'the folder dialog is not offered');
 assert(!await dialog.locator('#project-history').evaluate(d=>d.open),'the agents\' folders are not tucked away');
 assert(await dialog.locator('#project-folders > *').count()===0,'the agents\' folders are read before anyone asks for them');
 await noInternals(page,'add-project dialog');
 // Cancelling the folder dialog leaves this one where it was.
 answer('');await pickButton.click();
 await until(()=>picks()===1,20,'the button did not open the folder dialog');
 await dialog.locator('#project-waiting').waitFor({state:'hidden'});await pickButton.waitFor();
 assert(await preview.isHidden()&&!await page.locator('#project-message').innerText(),'cancelling the folder dialog changed this one');
 // A folder picked: what each agent has there.
 answer(blog);await pickButton.click();
 await preview.waitFor();await until(()=>picks()===2,20,'the folder dialog was not opened again');
 await preview.locator('.preview-name b').filter({hasText:/^blog$/}).waitFor();
 assert(await preview.locator('.preview-head .folder-path').innerText()===blog,'the preview does not show the folder\'s full path');
 await selectAgent('helper');
 const outline=previewRow('helper','整理博客的目录结构');await outline.waitFor({timeout:30000});
 assert((await outline.innerText()).includes('接着聊')&&(await outline.innerText()).includes('1天前'),'a session in the preview lacks its time or what clicking does: '+await outline.innerText());
 assert(await preview.locator('.preview-session').count()===2,'the preview does not list the chosen agent\'s sessions in this folder');
 assert(await preview.locator('.preview-select-count').innerText()==='已选 2 / 共 2','the preview does not count the selected sessions');
 await preview.getByRole('button',{name:'全不选'}).click();
 assert(await preview.locator('.preview-select-count').innerText()==='已选 0 / 共 2','全不选 did not clear the selection');
 await preview.locator('.preview-only input').check();
 await preview.getByText('没有选中的会话').waitFor();
 await preview.getByRole('button',{name:'全选'}).click();
 assert(await preview.locator('.preview-select-count').innerText()==='已选 2 / 共 2','全选 did not restore the selection');
 await selectAgent('reviewer');
 assert((await preview.innerText()).includes('不提供会话记录'),'an agent without session records is not named');
 assert(await primary.innerText()==='添加为项目','the preview does not offer to add the folder');
 await noInternals(page,'folder preview');
 await primary.click();await dialog.waitFor({state:'hidden'});
 const blogBlock=projectBlock(page,'blog');await blogBlock.waitFor();
 assert(await blogBlock.locator('.project-toggle').getAttribute('aria-expanded')==='true','an added project is not expanded in the sidebar');
 await blogBlock.locator('.session-row.earlier').filter({hasText:'整理博客的目录结构'}).waitFor();

 stage='look at a folder by its path';
 await openDialog();
 await pathBox.fill('relative/folder');await lookButton.click();
 await page.locator('#project-message.error').filter({hasText:'请填写文件夹的完整路径'}).waitFor();
 assert(await preview.isHidden(),'a relative path left the first step');
 allowRefusal=true;
 const missing=join(root,'no-such-folder');
 await pathBox.fill(missing);await lookButton.click();
 await page.locator('#project-message.error').filter({hasText:'这台电脑上没有这个文件夹'}).waitFor({timeout:30000});
 // The browser's note of the refused request can arrive after the page
 // shows the refusal: allow it until it is seen.
 for(let i=0;i<100&&refusals===0;i++)await page.waitForTimeout(100);
 allowRefusal=false;
 assert(await preview.isHidden()&&await pathBox.inputValue()===missing,'a refused path does not stay in the path box');
 await page.keyboard.press('Escape');await dialog.waitFor({state:'hidden'});
 // A folder that is a project already opens that project.
 const shopToggle=projectBlock(page,'shop-app').locator('.project-toggle');
 if(await shopToggle.getAttribute('aria-expanded')==='true')await shopToggle.click();
 await openDialog();
 await pathBox.fill(shop);await pathBox.press('Enter');
 await primary.filter({hasText:'打开项目'}).waitFor({timeout:30000});
 await selectAgent('helper');
 await previewRow('helper','检查一下构建脚本').waitFor({timeout:30000});
 const echoed=previewRow('helper','fixture:echo 第一次打招呼');
 assert((await echoed.innerText()).includes('打开')&&!(await echoed.innerText()).includes('接着聊'),'a session already continued here is offered again: '+await echoed.innerText());
 assert((await preview.locator('.preview-name').innerText()).includes('已是项目'),'the preview does not say the folder is a project');
 await noInternals(page,'preview of a project');
 await primary.click();await dialog.waitFor({state:'hidden'});
 await until(async()=>await shopToggle.getAttribute('aria-expanded')==='true',10,'打开项目 did not expand the project');
 // A session continued here already opens as it is.
 await openDialog();
 await pathBox.fill(shop);await lookButton.click();
 await echoed.waitFor({timeout:30000});await echoed.click();await dialog.waitFor({state:'hidden'});
 await stream(page).getByText(/Echo #\d+: 第一次打招呼/).waitFor({timeout:30000});
 // A folder without sessions, added by its path.
 await openDialog();
 await pathBox.fill(site);await lookButton.click();
 await selectAgent('helper');
 await preview.getByText('这个 Agent 在这个文件夹里没有会话').waitFor({timeout:30000});
 await selectAgent('reviewer');
 assert((await preview.innerText()).includes('不提供会话记录'),'an agent without session records is not named');
 await primary.click();await dialog.waitFor({state:'hidden'});
 await projectBlock(page,'site').waitFor();

 stage='without a folder dialog the path box is the way in';
 const without=await page.evaluate(()=>{
  const caps=state.runtime.capabilities,had=caps.folder_picker;caps.folder_picker=false;
  document.querySelector('#session-list .add-project').click();
  const seen={pick:document.querySelector('#project-pick').checkVisibility(),label:document.querySelector('#project-path-label').textContent,focus:document.activeElement?.id};
  document.querySelector('#project-dialog').close();caps.folder_picker=had;return seen;
 });
 assert(!without.pick&&without.label==='文件夹的完整路径'&&without.focus==='project-path','without a folder dialog the dialog still offers one: '+JSON.stringify(without));

 stage='a session in an added project';
 await openPanelLegacyDraft(page);await page.locator('#conversation-empty').waitFor();
 assert((await picker.locator('option').allTextContents()).join('|')==='shop-app|blog|site','the project picker does not offer every project');
 await picker.selectOption({label:'site'});
 await page.locator('#hero-input').fill('fixture:cwd');await page.locator('#hero-send').click();
 await stream(page).getByText(`cwd=${site} `).waitFor({timeout:30000});
 await waitIdle(page);

 stage='the sidebar lists this computer → project → sessions';
 const localGroup=page.locator('#session-list .session-group').first();
 assert(await localGroup.locator('.computer-name').innerText()==='mac-a'&&await localGroup.locator('.computer-kind').innerText()==='本机','this computer does not head the project list');
 await rowsIn(projectBlock(page,'shop-app')).filter({hasText:'fixture:echo 第一次打招呼'}).waitFor();
 await rowsIn(projectBlock(page,'site')).filter({hasText:'fixture:cwd'}).waitFor();
 assert(await rowsIn(projectBlock(page,'shop-app')).filter({hasText:'fixture:cwd'}).count()===0,'a session is listed under the wrong project');
 assert(await rowsIn(projectBlock(page,'site')).filter({hasText:'第一次打招呼'}).count()===0,'a session is listed under the wrong project');

 stage='expand a project and continue an earlier session';
 const shopEarlier=projectBlock(page,'shop-app').locator('.session-row.earlier').filter({hasText:'检查一下构建脚本'});
 await shopEarlier.waitFor({timeout:30000});
 assert(await projectBlock(page,'shop-app').locator('.session-row.earlier').filter({hasText:'fixture:echo'}).count()===0,'a session HarnessMesh already has is listed again as an earlier one');
 await projectBlock(page,'shop-app').locator('.side-note').filter({hasText:'reviewer 不提供之前的会话'}).waitFor();
 const blogEarlier=blogBlock.locator('.session-row.earlier').filter({hasText:'整理博客的目录结构'});
 if(await blogBlock.locator('.project-toggle').getAttribute('aria-expanded')!=='true')await blogBlock.locator('.project-toggle').click();
 await blogEarlier.waitFor({timeout:30000});
 assert((await blogEarlier.innerText()).includes('helper'),'the earlier session does not name its agent');
 await noInternals(page,'sidebar with earlier sessions');
 await blogEarlier.click();
 const user=stream(page).locator('.msg.user').filter({hasText:'整理博客的目录结构'}),reply=stream(page).locator('.msg.agent').filter({hasText:'好的，目录已经按年份分好了。'});
 await user.waitFor({timeout:30000});await reply.waitFor();
 await stream(page).getByText('已接上 Agent 里已有的会话，上面是之前的记录。').waitFor({timeout:30000});
 await waitIdle(page);
 const order=await page.evaluate(()=>{const items=[...document.querySelectorAll('#conversation-stream .msg,#conversation-stream .event-note')];return items.map(n=>n.textContent);});
 const at=text=>order.findIndex(t=>t.includes(text));
 assert(at('整理博客的目录结构')>=0&&at('整理博客的目录结构')<at('好的，目录已经按年份分好了')&&at('好的，目录已经按年份分好了')<at('已接上 Agent'),'the earlier conversation is out of order: '+JSON.stringify(order));
 await noInternals(page,'continued session');
 await send(page,'fixture:cwd');
 await stream(page).getByText(`cwd=${blog} `).waitFor({timeout:30000});
 await waitIdle(page);
 await rowsIn(blogBlock).filter({hasText:'整理博客的目录结构'}).waitFor();
 assert(await blogBlock.locator('.session-row.earlier').filter({hasText:'整理博客的目录结构'}).count()===0,'the continued session is still offered as an earlier one');
 // Continue the shop's earlier session too, so its project holds two sessions.
 await shopEarlier.click();
 await stream(page).locator('.msg.agent').filter({hasText:'构建脚本没问题，可以直接发布。'}).waitFor({timeout:30000});
 await waitIdle(page);
 await rowsIn(projectBlock(page,'shop-app')).filter({hasText:'检查一下构建脚本'}).waitFor();

 stage='search, rename, pin and hide sessions';
 const search=page.locator('#session-search');
 await search.fill('博客');
 await until(async()=>(await page.locator('#session-list .session-row').count())===1,10,'search did not narrow the list to one session');
 assert(await page.locator('#session-list .session-row').first().innerText().then(t=>t.includes('整理博客的目录结构')),'search kept the wrong session');
 assert(await projectBlock(page,'shop-app').count()===0&&await projectBlock(page,'site').count()===0,'projects without matches stay visible while searching');
 await search.fill('');await projectBlock(page,'site').waitFor();
 const shopRows=()=>rowsIn(projectBlock(page,'shop-app')).locator('.session-row-title').allTextContents();
 await sessionMenu(page,projectBlock(page,'shop-app').locator('.session-item').filter({hasText:'fixture:echo 第一次打招呼'}),'改名');
 await page.locator('#name-input').fill('回声测试');await page.locator('#name-save').click();
 await rowsIn(projectBlock(page,'shop-app')).filter({hasText:'回声测试'}).waitFor();
 assert((await shopRows()).join('|')==='检查一下构建脚本|回声测试','unexpected order before pinning: '+(await shopRows()).join('|'));
 await sessionMenu(page,projectBlock(page,'shop-app').locator('.session-item').filter({hasText:'回声测试'}),'置顶');
 await until(async()=>(await shopRows()).join('|')==='回声测试|检查一下构建脚本',10,'a pinned session is not listed first');
 assert(await projectBlock(page,'shop-app').locator('.session-item').filter({hasText:'回声测试'}).locator('.row-pin').count()===1,'a pinned session is not marked');
 await sessionMenu(page,projectBlock(page,'shop-app').locator('.session-item').filter({hasText:'回声测试'}),'隐藏');
 await until(async()=>!(await shopRows()).includes('回声测试'),10,'a hidden session is still listed');
 const showHidden=page.locator('#show-hidden');await showHidden.waitFor();
 await showHidden.check();
 const hiddenItem=projectBlock(page,'shop-app').locator('.session-item.is-hidden').filter({hasText:'回声测试'});await hiddenItem.waitFor();
 await sessionMenu(page,hiddenItem,'取消隐藏');
 await projectBlock(page,'shop-app').locator('.session-item:not(.is-hidden)').filter({hasText:'回声测试'}).waitFor();
 await showHidden.uncheck();
 assert((await shopRows()).includes('回声测试'),'an unhidden session did not come back');

 stage='project menu: rename, move and share';
 await projectMenu(page,'site');
 await page.locator('.side-menu').getByRole('menuitem',{name:'改名'}).click();
 await page.locator('#name-input').fill('网站');await page.locator('#name-save').click();
 await projectBlock(page,'网站').waitFor();
 assert((await projectNames(page)).join('|')==='shop-app|blog|网站','unexpected project order: '+(await projectNames(page)).join('|'));
 await projectMenu(page,'网站');await page.locator('.side-menu').getByRole('menuitem',{name:'上移'}).click();
 await until(async()=>(await projectNames(page)).join('|')==='shop-app|网站|blog',10,'moving a project up did not change the order');
 await projectMenu(page,'网站');
 const share=page.locator('.side-menu').getByRole('menuitemcheckbox',{name:'共享给配对的电脑'});
 assert(await share.getAttribute('aria-checked')==='false','a project is shared before the owner shares it');
 assert((await page.locator('.side-menu').innerText()).includes('读写里面的文件'),'sharing does not say what the other computer can do');
 await share.click();
 await projectBlock(page,'网站').locator('.project-flag').first().waitFor();
 await projectMenu(page,'网站');
 assert(await share.getAttribute('aria-checked')==='true','the share mark is not shown');
 await shot(page,'project-menu-light.png');
 await page.keyboard.press('Escape');

 await projectMenu(page,'blog');await page.locator('.side-menu').getByRole('menuitem',{name:'隐藏'}).click();
 await until(async()=>(await projectNames(page)).join('|')==='shop-app|网站',10,'a hidden project is still listed');
 await page.locator('#show-hidden').check();
 await page.locator('#session-list .project.is-hidden').filter({hasText:'blog'}).waitFor();
 await projectMenu(page,'blog');await page.locator('.side-menu').getByRole('menuitem',{name:'取消隐藏'}).click();
 await page.locator('#session-list .project:not(.is-hidden)').filter({has:page.locator('.project-name',{hasText:/^blog$/})}).waitFor();
 await page.locator('#show-hidden').uncheck();
 assert((await projectNames(page)).join('|')==='shop-app|网站|blog','an unhidden project did not come back in place');

 stage='continue a session from the agents\' folders';
 await openDialog();
 await dialog.locator('#project-history summary').click();
 const notesFolder=dialog.locator('#project-folders .folder-row').filter({hasText:notes});
 await notesFolder.waitFor({timeout:30000});
 assert((await notesFolder.innerText()).includes('2 个会话')&&(await notesFolder.innerText()).includes('helper'),'a folder from the agents\' history lacks its sessions or agent: '+await notesFolder.innerText());
 assert((await dialog.locator('#project-folders .folder-row').filter({hasText:blog}).innerText()).includes('已添加'),'an added folder is not marked');
 assert(await dialog.locator('#project-folders input').count()===0,'the agents\' folders are still a checklist');
 await noInternals(page,'the agents\' folders');
 await notesFolder.click();
 const topics=previewRow('helper','把读书笔记按主题归类');await topics.waitFor({timeout:30000});
 assert((await topics.innerText()).includes('接着聊'),'a session in the preview does not say it continues');
 // Rows are buttons: the keyboard continues one too.
 await topics.focus();await page.keyboard.press('Enter');
 await dialog.waitFor({state:'hidden',timeout:30000});
 await stream(page).locator('.msg.user').filter({hasText:'把读书笔记按主题归类'}).waitFor({timeout:30000});
 await stream(page).locator('.msg.agent').filter({hasText:'已经分成五个主题。'}).waitFor();
 await stream(page).getByText('已接上 Agent 里已有的会话，上面是之前的记录。').waitFor({timeout:30000});
 await waitIdle(page);
 const notesBlock=projectBlock(page,'notes');
 await rowsIn(notesBlock).filter({hasText:'把读书笔记按主题归类'}).waitFor();
 assert(await notesBlock.locator('.project-toggle').getAttribute('aria-expanded')==='true','the project of a continued session is not expanded');
 assert(await notesBlock.locator('.session-row.earlier').filter({hasText:'把读书笔记按主题归类'}).count()===0,'the continued session is still offered as an earlier one');

 stage='remove an added project: its sessions move to 其他';
 await projectMenu(page,'shop-app');
 assert(await page.locator('.side-menu').getByRole('menuitem',{name:'移除'}).count()===0,'an agent\'s own folder offers to be removed');
 await page.keyboard.press('Escape');
 await projectMenu(page,'notes');await page.locator('.side-menu').getByRole('menuitem',{name:'移除'}).click();
 // Redraw while the post-removal list is still in flight, as a session
 // update can do. Let the real server handle both removal and refresh.
 const removedId=await page.evaluate(()=>proj.list.find(p=>p.name==='notes').project_id);
 let removed=false,redrawn=false;
 const onRemove=resp=>{if(resp.url().endsWith('/'+removedId+'/remove')&&resp.ok())removed=true;};
 const redraw=async route=>{
  if(removed&&!redrawn){
   await page.evaluate(()=>renderSessionList());
   redrawn=true;
  }
  await route.continue();
 };
 page.on('response',onRemove);
 await page.route('**/api/projects',redraw);
 await page.getByRole('button',{name:'确认',exact:true}).click();
 await until(async()=>redrawn&&(await projectBlock(page,'notes').count())===0,10,'a removed project is still listed after redraw');
 await page.unroute('**/api/projects',redraw);
 page.off('response',onRemove);
 assert(await page.evaluate(id=>!proj.history.has(id),removedId),'a redraw queried history for a removed project');
 await page.locator('#session-list .project.other .session-row').filter({hasText:'把读书笔记按主题归类'}).waitFor();
 assert((await projectNames(page)).join('|')==='shop-app|网站|blog','removing a project changed the others');

 stage='a paired computer opens a session in the shared project';
 const sharedProject=await page.evaluate(async()=>unwrap(await api('/projects')).find(project=>project.name==='网站').project_id);
 a.mesh.call(['peers','agent-access',b.card.node_id,'--agent',helper.agent_id,'--project',sharedProject,'use']);
 const pageB=await open(urlB,'mac-b');
 // mac-b's panel has no stand-in for the folder dialog. On Linux without a
 // desktop session it finds none, so only the path box is offered; macOS
 // and Windows always have their own dialog.
 if(process.platform==='linux'){
  await pageB.waitForFunction(()=>state.runtime?.capabilities?.projects===true);
  assert(await pageB.evaluate(()=>state.runtime.capabilities.folder_picker)===false,'a panel without a folder dialog offers one');
  await pageB.locator('#session-list .add-project').click();await pageB.locator('#project-dialog').waitFor();
  assert(!await pageB.locator('#project-pick').isVisible()&&await pageB.locator('#project-path-label').innerText()==='文件夹的完整路径','without a folder dialog the add-project dialog still offers one');
  await pageB.keyboard.press('Escape');await pageB.locator('#project-dialog').waitFor({state:'hidden'});
 }
 await openPanelLegacyDraft(pageB);await pageB.locator('#conversation-empty').waitFor();
 await pageB.locator('#hero-target button').click();
 await pageB.locator('#agent-list .entity-card').filter({has:pageB.getByRole('heading',{name:'helper',exact:true})}).getByRole('button',{name:'开会话',exact:true}).click();
 const pickerB=pageB.locator('#hero-project select');await pickerB.waitFor({timeout:30000});
 assert((await pickerB.locator('option').allTextContents()).join('|')==='Agent 自己的目录|网站','the paired computer is not offered the shared project: '+(await pickerB.locator('option').allTextContents()).join('|'));
 assert(await pickerB.locator('option:checked').textContent()==='Agent 自己的目录','the paired computer does not start in the agent\'s own folder');
 await pickerB.selectOption({label:'网站'});
 await shot(pageB,'new-session-paired-light.png');
 await noInternals(pageB,'paired computer new session');
 await pageB.locator('#hero-input').fill('fixture:cwd');await pageB.locator('#hero-send').click();
 await stream(pageB).getByText(`cwd=${site} `).waitFor({timeout:30000});
 const sharedSession=await pageB.evaluate(()=>conv.record);
 await noInternals(pageB,'paired computer session');
 // The owner sees it in the shared project; the paired computer never sees the folder.
 await until(async()=>{await page.evaluate(()=>loadSessions());return (await rowsIn(projectBlock(page,'网站')).filter({hasText:'fixture:cwd'}).count())===2;},30,'the paired computer\'s session is not listed in the shared project');
 const seenB=await pageB.evaluate(()=>({nodes:JSON.stringify(conv.nodes),records:(conv.list?.remote||[]).every(r=>!('cwd' in r.session))}));
 assert(seenB.records&&!seenB.nodes.includes(site),'the shared folder reached the paired computer');

 stage='a project unshared while offline keeps a draft from switching directories';
 await openPanelLegacyDraft(pageB);
 await pickerB.selectOption({label:'网站'});const chosenProject=await pickerB.inputValue();
 await pageB.locator('#hero-input').fill('fixture:cwd');
 const offlinePeer=async route=>{
  if(route.request().method()!=='GET')return route.continue();
  const reply=await (await route.fetch()).json();
  const peer=reply.nodes.data.find(node=>node.node_id===a.card.node_id);
  peer.reachable=false;peer.agents=[];peer.projects=[];
  await route.fulfill({json:reply});
 };
 await pageB.route('**/api/sessions',offlinePeer);
 await until(async()=>{await pageB.evaluate(()=>loadSessions());return await pickerB.isDisabled();},15,'offline project picker is still active');
 revokedSession=sharedSession.session_id;
 await projectMenu(page,'网站');await share.click();
 await page.waitForFunction(()=>proj.list.some(p=>p.name==='网站'&&!p.shared));
 await pageB.unroute('**/api/sessions',offlinePeer);
 await until(async()=>{
  await pageB.evaluate(()=>loadSessions());
  return await pickerB.isEnabled()&&(await pickerB.locator('option').allTextContents()).includes('网站（已不可用）');
 },15,'the withdrawn project disappeared from the picker');
 assert(await pickerB.evaluate(select=>select.selectedOptions[0]?.disabled),'the selected project should be marked unavailable');
 assert(await pickerB.inputValue()===chosenProject&&await pickerB.locator('option:checked').textContent()==='网站（已不可用）','the unavailable project lost its identity');
 const attempts=[];
 pageB.on('request',req=>{if(req.method()==='POST'&&new URL(req.url()).pathname==='/api/sessions')attempts.push(req.postDataJSON());});
 assert(await pageB.locator('#hero-send').isDisabled()&&await pageB.locator('#hero-input').inputValue()==='fixture:cwd','draft was cleared or enabled for the wrong directory');
 await pageB.locator('#hero-note').filter({hasText:'重新选择工作目录'}).waitFor();
 await pageB.locator('#hero-input').press('Enter');
 await pageB.locator('#hero-input').press('Control+Enter');
 await pageB.locator('#hero-input').fill('/');
 await openPanelLegacyDraft(pageB);
 assert(await pickerB.inputValue()===chosenProject&&await pageB.locator('#hero-send').isDisabled(),'navigating back to a draft changed its project');
 assert(!attempts.length,'a first message or slash discovery opened a session in the default directory');
 await pickerB.selectOption({label:'Agent 自己的目录'});
 await pageB.locator('#hero-input').fill('fixture:cwd');await pageB.locator('#hero-send').click();
 await stream(pageB).getByText(`cwd=${shop} `).waitFor({timeout:30000});
 await pageB.evaluate(session=>selectSession({...session,_remote:true}),sharedSession);
 await pageB.locator('#conversation-note').filter({hasText:'执行电脑已收回该会话的访问权限'}).waitFor();
 assert(!await stream(pageB).getByText(`cwd=${site} `).count(),'revoked conversation kept its previous reply');
 assert(attempts.length===1&&!attempts[0].project_id,'explicit fallback did not open exactly one session in the agent directory');

 stage='older daemons keep the flat list';
 const legacy=await page.evaluate(()=>{
  const caps=state.runtime.capabilities;caps.projects=false;renderSessionList();
  const seen={tools:document.querySelector('#session-tools').hidden,footer:document.querySelector('#session-footer').hidden,projects:document.querySelectorAll('#session-list .project').length,rows:document.querySelectorAll('#session-list .session-row').length,earlier:document.querySelectorAll('#session-list .session-row.earlier').length};
  caps.projects=true;renderSessionList();return seen;
 });
 assert(legacy.tools&&legacy.footer&&!legacy.projects&&legacy.rows>0&&!legacy.earlier,'without the projects capability the sidebar is not the flat list: '+JSON.stringify(legacy));

 stage='screenshots';
 const blogSession=rowsIn(projectBlock(page,'blog')).filter({hasText:'整理博客的目录结构'});
 for(const mode of ['light','dark','narrow']){
  await page.locator('.theme-options label[title="'+(mode==='dark'?'深色':'浅色')+'"]').click();
  await page.setViewportSize(mode==='narrow'?{width:390,height:844}:{width:1440,height:960});
  const toggle=page.locator('#sidebar-toggle'),narrow=mode==='narrow';
  if(narrow&&await toggle.getAttribute('aria-expanded')!=='true')await toggle.click();
  await blogSession.click();await reply.waitFor();
  if(narrow)await page.evaluate(()=>scrollTo(0,0));
  await shot(page,`sidebar-${mode}.png`);
  if(narrow){await toggle.click();}
  await shot(page,`continued-session-${mode}.png`,{fullPage:narrow});
  if(narrow)assert(!await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth+1),'the continued session overflows a phone-sized window');
  if(narrow)await toggle.click();
  const fits=async what=>{if(!narrow)return;const box=await dialog.boundingBox();assert(box.x>=0&&box.x+box.width<=390,`the add-project dialog overflows a phone-sized window (${what})`);};
  await openDialog();
  await shot(page,`add-project-${mode}.png`);await fits('first step');
  // Waiting on this computer's own folder dialog.
  hold(true);answer(notes);
  await pickButton.click();await dialog.locator('#project-waiting').waitFor();
  await shot(page,`add-project-waiting-${mode}.png`);await fits('waiting');
  await dialog.getByRole('button',{name:'取消',exact:true}).click();
  await pickButton.waitFor();hold(false);
  assert(await preview.isHidden()&&!await page.locator('#project-message').innerText(),'stopping the wait changed the dialog');
  // The folders the agents have used, asked for.
  await dialog.locator('#project-history summary').click();
  await dialog.locator('#project-folders .folder-row').filter({hasText:notes}).waitFor({timeout:30000});
  await dialog.locator('#project-folders .folder-empty.loading').waitFor({state:'detached',timeout:30000});
  await shot(page,`add-project-folders-${mode}.png`);await fits('agents\' folders');
  await dialog.locator('#project-history summary').click();
  // One folder's sessions: one agent lists them, one keeps no records.
  await pickButton.click();
  await selectAgent('helper');
  await previewRow('helper','给笔记加上标签').waitFor({timeout:30000});
  assert((await previewRow('helper','把读书笔记按主题归类').innerText()).includes('打开'),'a continued session is offered again');
  await selectAgent('reviewer');
  assert((await preview.innerText()).includes('不提供会话记录'),'an agent without session records is not named');
  await shot(page,`add-project-preview-${mode}.png`);await fits('preview');
  await noInternals(page,`${mode} folder preview`);
  await page.keyboard.press('Escape');await dialog.waitFor({state:'hidden'});
  if(narrow)await toggle.click();
  await openPanelLegacyDraft(page);await page.locator('#conversation-empty').waitFor();
  await picker.selectOption({label:'blog'});
  await shot(page,`new-session-${mode}.png`);
  if(narrow)assert(!await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth+1),'the new-session screen overflows a phone-sized window');
  await noInternals(page,`${mode} screens`);
 }
 stage='owner adopts and hands back an existing native session';
 seed(state,'handback-native',shop,[['user','检查交还前的原上下文'],['agent','这是原来的回复。']],0);
 await page.evaluate(()=>api('/projects/shop-app',{method:'POST',body:JSON.stringify({shared:true})}));
 await page.evaluate(()=>api('/projects/shop-app/history?refresh=true'));
 const adopt=()=>page.evaluate(async agent=>unwrap(await api('/projects/shop-app/adopt-native',{
  method:'POST',body:JSON.stringify({agent_id:agent,agent_session_id:'handback-native',released_by_owner:true}),
 })),helper.agent_id);
 const adopted=await adopt();
 const kept=await until(()=>{
  const session=a.mesh.call(['session','show',adopted.session_id]);
  return session.status==='idle'&&session;
 },20,'Owner adoption did not settle');
 assert(!kept.last_error&&kept.agent_session_id==='handback-native','Adoption did not retain the original native conversation');
 assert((await adopt()).session_id===kept.session_id,'Repeated adoption created another session');
 const released=await page.evaluate(async id=>unwrap(await api(`/sessions/${id}/native-handback`,{method:'POST',body:'{}'})),kept.session_id);
 assert(released.released&&released.agent_session_id==='handback-native'&&a.mesh.call(['session','show',kept.session_id]).status==='closed','Handback did not release the exact native conversation');
 assert(problems.length===0,`browser errors: ${problems.join(' | ')}`);
 console.log(JSON.stringify({ok:true,model_calls:0,checks:['projects-in-sidebar','pick-folder-preview-add','preview-by-path-and-history','continue-from-preview','open-existing-project','no-folder-dialog-path-only','continue-earlier-session','search-rename-pin-hide','project-rename-move-share','paired-computer-uses-shared-project','unshared-project-blocks-draft-and-slash','native-adoption-handback','no-internals'],folder_dialog_hidden_checked:process.platform==='linux'?'real-panel-and-page':'page-only',screenshots:taken}));
 for(const path of taken)console.log(path);
}catch(e){console.error(`projects panel smoke failed at ${stage}: ${e.stack||e} diagnostics=${root}`);process.exitCode=1;}
finally{await browser?.close();for(const child of owned.reverse()){try{child.kill('SIGTERM');}catch{}}}
