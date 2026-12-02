'use strict';
// 进展: what every agent on this computer and its paired ones is doing, one
// row per piece of work (a "thread"), grouped by computer, then project.
// What an agent reported is its own text: shown as text only, its links only
// when they are plain web links.
const progressState={board:null,error:null,loading:false,lastRefresh:0,filter:'all',focus:null};
const progressStates={working:['进行中','live'],waiting:['等你','warn'],blocked:['卡住','bad'],done:['完成','good'],closed:['已关闭','muted']};
const progressFilters={all:'全部',attention:'需要你',working:'进行中',done:'已完成',closed:'已关闭'};
// A report thread still "working" after this long has likely stopped.
const PROGRESS_STALE_SECONDS=30*60;
// Waiting and blocked reports join 工作待办 while they are this recent.
const PROGRESS_INBOX_SECONDS=24*3600;

function progressAvailable(){return state.runtime?.capabilities?.progress===true;}
function progressNeedsYou(t){return t.state!=='closed'&&(['waiting','blocked'].includes(t.state)||['waiting','blocked'].includes(t.reported?.state));}
function progressStale(t,now=Date.now()/1000){return t.source==='report'&&t.state==='working'&&now-(t.updated_at||0)>PROGRESS_STALE_SECONDS;}
function progressMatches(t,filter){
 if(filter==='attention')return progressNeedsYou(t);
 if(filter==='all')return t.state!=='closed';
 return t.state===filter;
}
function progressAgo(at,now=Date.now()/1000){
 const d=Math.max(0,now-(at||0));
 if(d<60)return '刚刚';if(d<3600)return `${Math.floor(d/60)} 分钟前`;if(d<86400)return `${Math.floor(d/3600)} 小时前`;
 return time(at);
}
// Rows that need someone first, then work in progress, then the rest; the
// most recently updated first within each.
function progressRank(t){return progressNeedsYou(t)?0:t.state==='working'?1:t.state==='closed'?3:2;}
// Kept free of the page so grouping and filtering can be checked on their own.
function groupProgress(board,filter='all'){
 const computers=new Map();
 const local=board.node_id;
 const nameOf=id=>id===local?(data('node',{}).node?.display_name||'这台电脑'):(board.peers||[]).find(p=>p.node_id===id)?.name||nodeName(id);
 for(const t of board.threads||[]){
  if(!progressMatches(t,filter))continue;
  if(!computers.has(t.node_id))computers.set(t.node_id,{node_id:t.node_id,name:nameOf(t.node_id),local:t.node_id===local,projects:new Map()});
  const projects=computers.get(t.node_id).projects,key=t.project||'';
  if(!projects.has(key))projects.set(key,{name:t.project||null,threads:[]});
  projects.get(key).threads.push(t);
 }
 const latest=threads=>Math.max(...threads.map(t=>t.updated_at||0));
 return [...computers.values()].map(c=>{
  const projects=[...c.projects.values()];
  for(const p of projects)p.threads.sort((a,b)=>progressRank(a)-progressRank(b)||(b.updated_at||0)-(a.updated_at||0)||a.thread_id.localeCompare(b.thread_id));
  projects.sort((a,b)=>latest(b.threads)-latest(a.threads)||String(a.name).localeCompare(String(b.name)));
  return {...c,projects};
 }).sort((a,b)=>Number(b.local)-Number(a.local)||a.name.localeCompare(b.name));
}
function progressLink(link){
 try{
  const url=new URL(String(link.url));
  if(!['http:','https:'].includes(url.protocol)||url.username||url.password)return null;
  const a=el('a','progress-link',String(link.label||url.host).slice(0,40));
  a.href=url.href;a.target='_blank';a.rel='noopener noreferrer';a.title=url.href;return a;
 }catch{return null;}
}
// The summary, without repeating the title or the state beside it: a turn
// "正在处理：<title>" is already said by 进行中 and the title.
function progressSummaryText(t){
 let text=String(t.summary||'');
 if(text===t.title)return '';
 if(t.title&&text.endsWith('：'+t.title))text=text.slice(0,-(t.title.length+1));
 return text==='正在处理'?'':text;
}
function progressStateLabel(name,text){const [label,tone]=progressStates[name]||['未知状态','muted'];return el('span',`progress-state ${tone}`,text??label);}
// A session can be opened here when it runs here, or when this computer
// opened it on a paired one.
function progressSessionRow(t){return typeof allSessions==='function'?allSessions().find(s=>s.session_id===t.session_id):null;}
async function progressOpenSession(t){
 const known=progressSessionRow(t);
 showView('sessions');
 if(known){selectSession(known);return;}
 try{const page=unwrap(await api(`/sessions/${t.session_id}/events?after=0&wait=0&status_only=true`));selectSession({...page.session,_remote:false});}
 catch(error){toast(`打不开这个会话：${error.code||error.message}`);}
}
function progressRow(t,localNode,now){
 const row=el('article','progress-row');row.dataset.thread=t.thread_id;row.dataset.node=t.node_id;row.dataset.state=progressStates[t.state]?t.state:'other';
 if(progressNeedsYou(t))row.dataset.attention='true';
 const main=el('div','progress-row-main'),heading=el('div','progress-row-heading');
 heading.append(progressStateLabel(t.state),el('strong','progress-agent',t.agent||'Agent'));
 if(t.source==='report'){const tag=el('span','progress-tag','自报');tag.title='名字、目录和进展都是这个 Agent 自己报的';heading.append(tag);}
 if(t.title)heading.append(el('span','progress-title',t.title));
 main.append(heading);
 const summary=progressSummaryText(t);if(summary)main.append(el('p','progress-summary',summary));
 if(t.reported?.summary){
  const said=el('p','progress-said');
  said.append(progressStateLabel(t.reported.state,`Agent 说${progressStates[t.reported.state]?'：'+progressStates[t.reported.state][0]:''}`),document.createTextNode(` ${t.reported.summary}`));
  main.append(said);
 }
 const facts=el('p','progress-meta'),when=el('span','',progressAgo(t.updated_at,now));when.title=fullTime(t.updated_at);facts.append(when);
 if(progressStale(t,now)){const stale=el('span','warn','可能停了');stale.title='超过 30 分钟没有新消息';facts.append(stale);}
 const d=t.detail||{};
 if(d.plan_total)facts.append(el('span','',`计划 ${d.plan_done||0}/${d.plan_total}`));
 if(d.files_changed){const files=el('span','',`改了 ${d.files_changed} 个文件`);if(d.files?.length)files.title=d.files.join('\n');facts.append(files);}
 if(d.failed_steps)facts.append(el('span','bad',`失败 ${d.failed_steps} 步`));
 if(t.source==='report'&&t.client&&t.client!==String(t.agent||'').toLowerCase().replace(/\s+/g,'-'))facts.append(el('span','',`经 ${t.client}`));
 facts.append(...(t.links||[]).map(progressLink).filter(Boolean));
 main.append(facts);
 row.append(main);
 if(t.session_id&&(t.node_id===localNode||progressSessionRow(t))){
  const actions=el('div','progress-row-actions');actions.append(button('打开会话','button secondary',()=>progressOpenSession(t)));row.append(actions);
 }
 return row;
}
// A paired computer whose lines could not be read gets its heading and
// one sentence why, in the place its lines would be.
const progressPeerWords={unreachable:'连不上，这次读不到它的进展。',unsupported:'上面的 HarnessMesh 版本太旧，还没有进展功能。',one_way:'只往外连（只装了 MCP），这台电脑读不到它的进展。'};
function progressPeerSections(board){
 return (board.peers||[]).filter(p=>p.status!=='ok').map(peer=>{
  const section=el('section','progress-computer');section.dataset.node=peer.node_id;section.dataset.status=peer.status;
  section.append(el('h2','progress-computer-name',peer.name||short(peer.node_id)),el('p','progress-computer-note',progressPeerWords[peer.status]||'这次读不到它的进展。'));
  return section;
 });
}
function renderProgress(){
 const box=document.querySelector('#progress-view');if(!box||state.view!=='progress')return;
 const toolbar=el('div','progress-toolbar');
 const refresh=button(progressState.loading?'正在读取…':'刷新','button secondary',()=>refreshProgress(true));refresh.id='progress-refresh';refresh.disabled=progressState.loading;
 if(!progressAvailable()){
  box.replaceChildren(empty(state.runtime?'这台电脑的 HarnessMesh 还没有进展功能':'正在读取运行状态','更新并重启 daemon 后，这里会列出每个 Agent 在做什么。'));return;
 }
 const board=progressState.board;
 if(!board){
  box.replaceChildren(toolbar,progressState.error?el('div','alert',`读不到进展（${progressState.error}）。稍后会再试，也可以点「刷新」。`):empty('正在读取进展',''));toolbar.append(el('span'),refresh);return;
 }
 const threads=board.threads||[],filters=el('div','segmented progress-filters'),scrolled=box.querySelector('.progress-filters')?.scrollLeft||0;
 filters.setAttribute('aria-label','进展筛选');
 for(const key of Object.keys(progressFilters)){
  const count=threads.filter(t=>progressMatches(t,key)).length;
  if(!count&&key!==progressState.filter&&!['all','attention'].includes(key))continue;
  const select=button(`${progressFilters[key]} · ${count}`,key===progressState.filter?'selected':'',()=>{progressState.filter=key;renderProgress();});
  select.dataset.progressFilter=key;select.setAttribute('aria-pressed',String(key===progressState.filter));filters.append(select);
 }
 toolbar.append(filters,refresh);
 const parts=[toolbar];
 if(progressState.error)parts.push(el('p','progress-stale-note',`这次没读到最新进展（${progressState.error}），下面是上次读到的。`));
 const now=Date.now()/1000,groups=groupProgress(board,progressState.filter);
 if(!groups.length){
  parts.push(threads.length?empty('这一类现在没有','换个筛选看看。'):empty('还没有进展','HarnessMesh 开的会话会自动出现在这里；终端里的 Claude Code、Codex 装好钩子（hmesh report）后也会出现。'));
 }
 for(const computer of groups){
  const section=el('section','progress-computer');section.dataset.node=computer.node_id;
  const heading=el('h2','progress-computer-name',computer.name);if(computer.local)heading.append(el('small','','本机'));
  section.append(heading);
  for(const project of computer.projects){
   section.append(el('h3','progress-project',project.name||'没有项目'));
   const list=el('div','progress-list');list.append(...project.threads.map(t=>progressRow(t,board.node_id,now)));section.append(list);
  }
  parts.push(section);
 }
 if(board.omitted>0)parts.push(el('p','list-note progress-omitted',`一次放不下，另有 ${board.omitted} 条没有列出（先省已关闭的会话，再省最久没更新的）。`));
 parts.push(...progressPeerSections(board));
 if(threads.some(t=>t.source==='report'))parts.push(el('p','list-note progress-foot','标「自报」的是外部 Agent 自己报上来的：名字、目录和进展都由它自己说。'));
 box.replaceChildren(...parts);filters.scrollLeft=scrolled;
 // The row 工作待办 pointed at stays marked a few seconds, through redraws.
 const focus=progressState.focus;
 if(focus&&Date.now()<focus.until){
  const target=[...box.querySelectorAll('.progress-row')].find(row=>row.dataset.thread===focus.thread&&row.dataset.node===focus.node);
  if(target){target.classList.add('focused');if(!focus.scrolled){target.scrollIntoView({block:'center'});focus.scrolled=true;}}
 }else progressState.focus=null;
}
async function refreshProgress(force=false){
 if(progressState.loading||!access||!progressAvailable()||(!force&&Date.now()-progressState.lastRefresh<7500))return;
 progressState.loading=true;progressState.lastRefresh=Date.now();renderProgress();
 try{const reply=await api('/progress');progressState.board=unwrap(reply.progress);progressState.error=null;}
 catch(error){progressState.error=error.code||'PROGRESS_UNAVAILABLE';}
 finally{progressState.loading=false;renderProgress();if(typeof renderInbox==='function')renderInbox();}
}
// Reports that wait for someone or cannot go on, for 工作待办. A session's
// own thread is left out there: the session itself is listed already.
function progressInboxThreads(now=Date.now()/1000){
 const board=progressState.board;if(!board)return [];
 return (board.threads||[]).filter(t=>t.source==='report'&&['waiting','blocked'].includes(t.state)&&now-(t.updated_at||0)<=PROGRESS_INBOX_SECONDS);
}
function progressShow(thread){progressState.focus={thread:thread.thread_id,node:thread.node_id,until:Date.now()+6000,scrolled:false};progressState.filter='all';showView('progress');}
if(typeof window!=='undefined')setInterval(()=>{if(!document.hidden&&!state.stopped&&state.view==='progress')refreshProgress();},10000);
