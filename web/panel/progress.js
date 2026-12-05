'use strict';
// 进展: what every agent on this computer and its paired ones is doing, one
// row per piece of work (a "thread"), grouped by computer, then project.
// What an agent reported is its own text: shown as text only, its links only
// when they are plain web links.
const progressState={board:null,error:null,loading:false,lastRefresh:0,filter:'all',focus:null,agent:null,sessionAgents:new Map()};
const agentSidebar={collapsed:new Set(),entries:new Map(),signature:''};
const sidebarNodeStatus={local:'本机',online:'在线',unreachable:'不可达',one_way:'仅发起',unknown:'等待同步'};
const progressStates={working:['进行中','live'],waiting:['等你','warn'],blocked:['卡住','bad'],done:['完成','good'],closed:['已关闭','muted']};
const progressFilters={all:'全部',attention:'需要你',working:'进行中',done:'已完成',closed:'已关闭'};
// A report thread still "working" after this long has likely stopped.
const PROGRESS_STALE_SECONDS=30*60;
// Waiting and blocked reports join 工作待办 while they are this recent.
const PROGRESS_INBOX_SECONDS=24*3600;

function progressAvailable(){return state.runtime?.capabilities?.progress===true;}
function recentRequestsAvailable(){return state.runtime?.daemon?.api_features?.includes('recent-requests-v1')===true;}
function nativeReportProfile(thread){
 return /^report:(?:native|observation):([0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12})(?=:|$)/i.exec(thread.thread_id)?.[1];
}
function openReportSource(thread){
 return JSON.stringify([thread.client||'',thread.agent]);
}
function visibleAgentReport(thread,local){
 return thread.source==='report'&&(local||!!thread.client||thread.title!=='共享进展');
}
function sidebarComputers(){
 const local=data('node',{}).node;
 if(!local)return [];
 const board=progressState.board;
 const peers=new Map((board?.peers||[]).map(peer=>[peer.node_id,peer.status]));
 const directory=new Map(conv.nodes.map(node=>[node.node_id,node]));
 const computers=[
  {card:local,status:'local'},
  ...data('peers').filter(peer=>peer.status==='trusted').map(({card,node_connectivity})=>{
   const peerStatus=peers.get(card.node_id),remote=directory.get(card.node_id);
   const status=node_connectivity==='outbound_only'||peerStatus==='one_way'?'one_way':
    remote?.reachable||(!progressState.error&&peerStatus==='ok')?'online':
    remote||peerStatus==='unreachable'?'unreachable':'unknown';
   return {card,status};
  })
 ];
 const reports=new Map();
 for(const thread of board?.threads||[]){
  if(!visibleAgentReport(thread,thread.node_id===local.node_id))continue;
  if(!reports.has(thread.node_id))reports.set(thread.node_id,[]);
  reports.get(thread.node_id).push(thread);
 }
 return computers.map(({card,status})=>{
  const nodeId=card.node_id,node=directory.get(nodeId),isLocal=status==='local';
  const managed=new Map((isLocal?data('agents'):node?.reachable?node.agents:[]).map(agent=>[agent.agent_id,agent]));
  const entries=new Map();
  const add=(id,entry)=>entries.set(id,{...entry,key:JSON.stringify([nodeId,id]),nodeId,nodeName:card.display_name,local:isLocal});
  if(isLocal&&guidedOnboardingAvailable())for(const profile of guidedProfiles){
   const receiver=managed.get(profile.receiver_agent_id||profile.profile_id);
   if(profile.detached||profile.selected===false){if(receiver)managed.delete(receiver.agent_id);continue;}
   if(!profile.registered_at&&!profile.mcp_verified_at&&!receiver)continue;
   const name=profile.label===profile.harness?productName(profile.harness):profile.label;
   add(profile.profile_id,{name:name||receiver?.name||productName(profile.harness),kind:profile.harness,agentId:receiver?.agent_id,profileId:profile.profile_id});
   if(receiver)managed.delete(receiver.agent_id);
  }
  for(const [id,agent] of managed)add(id,{name:agent.name,kind:agentProduct(node,id,agent.harness).kind,agentId:id});
  if(isLocal||(!progressState.error&&peers.get(nodeId)==='ok')){
   for(const thread of reports.get(nodeId)||[]){
    const profileId=nativeReportProfile(thread);
    const reportSource=profileId?null:openReportSource(thread),id=profileId||reportSource;
    const existing=entries.get(id);
    if(profileId&&isLocal&&guidedOnboardingAvailable()&&!existing)continue;
    if(!existing)add(id,{name:thread.agent,kind:thread.client,profileId,reportSource});
    else if(profileId&&!existing.profileId)existing.profileId=profileId;
   }
  }
  return {id:nodeId,name:card.display_name,status,agents:[...entries.values()].sort((a,b)=>a.name.localeCompare(b.name))};
 });
}
function renderAgentSidebar(){
 const section=$('#sidebar-agents'),list=$('#sidebar-agent-list');
 const computers=$('#app').hidden?[]:sidebarComputers();
 section.hidden=!computers.length;
 agentSidebar.entries=new Map(computers.flatMap(node=>node.agents.map(agent=>[agent.key,agent])));
 const selected=state.view==='progress'?progressState.agent:null;
 const signature=JSON.stringify([computers,selected]);
 if(signature===agentSidebar.signature)return;
 agentSidebar.signature=signature;
 const focused=document.activeElement?.dataset.sidebarKey;
 list.replaceChildren(...computers.map(node=>{
  const details=el('details','sidebar-computer');
  details.open=!agentSidebar.collapsed.has(node.id);
  details.addEventListener('toggle',()=>{
   if(!details.isConnected)return;
   if(details.open)agentSidebar.collapsed.delete(node.id);
   else agentSidebar.collapsed.add(node.id);
  });
  const summary=el('summary','sidebar-computer-label'),status=el('span','sidebar-peer-status',sidebarNodeStatus[node.status]);
  summary.dataset.sidebarKey=node.id;summary.dataset.node=node.id;status.dataset.status=node.status;
  const name=el('span','sidebar-entry-label',node.name);name.title=node.name;
  summary.append(icon('chevron-right','xs'),icon('monitor','sm'),name,status);
  const agents=el('div','sidebar-agent-children');
  for(const agent of node.agents){
   const row=button('','sidebar-agent',()=>{
    progressState.agent=agent.key;progressState.focus=null;showView('progress');
   });
   row.dataset.sidebarKey=agent.key;
   if(agent.profileId)row.dataset.profileId=agent.profileId;
   if(selected===agent.key)row.setAttribute('aria-current','true');
   const label=el('span','sidebar-entry-label',agent.name);label.title=agent.name;
   row.append(productIcon(agent.kind),label);agents.append(row);
  }
  if(!node.agents.length)agents.append(el('div','sidebar-agent-empty',node.status==='unreachable'?'暂时无法读取':'没有可见 Agent'));
  details.append(summary,agents);return details;
 }));
 if(focused)[...list.querySelectorAll('[data-sidebar-key]')].find(node=>node.dataset.sidebarKey===focused)?.focus({preventScroll:true});
}
function showAllProgress(){
 progressState.agent=null;showView('progress');
}
function reportsForAgent(board,agent){
 const reports=[];
 for(const thread of board?.threads||[]){
  if(thread.node_id!==agent.nodeId||thread.stale)continue;
  if(thread.source==='session'){
   const report=thread.reported;
   if(agent.local&&agent.agentId&&report&&progressState.sessionAgents.get(thread.session_id)===agent.agentId){
    reports.push({...thread,source:'report',state:report.state,summary:report.summary,updated_at:report.at,reported:null});
   }
  }else if(visibleAgentReport(thread,agent.local)){
   const profileId=nativeReportProfile(thread);
   if(profileId?profileId===agent.profileId:openReportSource(thread)===agent.reportSource)reports.push(thread);
  }
 }
 return reports.sort((a,b)=>b.updated_at-a.updated_at);
}
function renderAgentReports(box,refresh){
 const agent=agentSidebar.entries.get(progressState.agent);
 const toolbar=el('div','progress-toolbar agent-report-toolbar');
 toolbar.append(button('返回全部进展','button secondary',showAllProgress),refresh);
 const reports=el('section','agent-reports');reports.setAttribute('aria-label','Agent 上报');
 const header=el('header','agent-report-heading');
 const labels=el('div');labels.append(el('h2','',agent?.name||'Agent 上报'));
 if(agent)labels.append(el('p','form-note',agent.nodeName+' · 上报进展'));
 header.append(productIcon(agent?.kind),labels);reports.append(header);
 const board=progressState.board;
 const peerStatus=(board?.peers||[]).find(peer=>peer.node_id===agent?.nodeId)?.status;
 const threads=agent&&(agent.local||peerStatus==='ok')?reportsForAgent(board,agent):[];
 if(threads.length){
  const rows=el('div','progress-list'),now=Date.now()/1000;
  rows.append(...threads.map(thread=>progressRow(thread,board.node_id,now)));reports.append(rows);
 }else{
  const message=progressState.loading?'正在读取上报':!agent?'这个 Agent 当前不可见':
   progressState.error||(!agent.local&&peerStatus!=='ok')?'暂时读不到这台电脑的上报':'暂无可查看的上报';
  reports.append(empty(message,''));
 }
 box.replaceChildren(toolbar,reports);
}
function progressNeedsYou(t){
 const local=progressState.board?.node_id;
 return !t.stale&&(!local||t.node_id===local)&&t.state!=='closed'&&(['waiting','blocked'].includes(t.state)||['waiting','blocked'].includes(t.reported?.state));
}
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
const progressPhases={pending_approval:'待审批',waiting_permission:'等待工具授权',waiting_workspace:'等待共享工作区',waiting_origin_confirmation:'等待发起端确认',cancelling:'正在停止'};
const usageTokens=[['input_tokens','输入'],['output_tokens','输出'],['total_tokens','总计'],['cached_read_tokens','缓存读取'],['cached_write_tokens','缓存写入']];
function progressUsage(usage){
 const metrics=el('div','progress-meta progress-usage');
 const tokens=usage?.turn||{};
 const count=value=>Number.isSafeInteger(value)&&value>=0;
 for(const [key,label] of usageTokens){
  const reported=usage?.coverage?.[key],expected=usage?.counted_records;
  const partial=count(reported)&&count(expected)&&reported>0&&reported<expected?`（${reported}/${expected} 条）`:'';
  metrics.append(el('span','',`${label} ${count(tokens[key])?tokens[key].toLocaleString()+' token'+partial:'未上报'}`));
 }
 const cache=usage?.cache_rate||(tokens.input_includes_cached_read===true?{read_tokens:tokens.cached_read_tokens,input_tokens:tokens.input_tokens}:null);
 if(count(cache?.input_tokens)&&cache.input_tokens>0&&count(cache.read_tokens)&&cache.read_tokens<=cache.input_tokens){
  metrics.append(el('span','',`输入缓存命中率 ${(cache.read_tokens/cache.input_tokens).toLocaleString(undefined,{style:'percent',maximumFractionDigits:1})}`));
 }
 const costs=(usage?.costs||[usage?.cost]).filter(cost=>Number.isFinite(cost?.amount)&&cost.amount>=0&&typeof cost.currency==='string'&&cost.currency);
 const costText=costs.map(cost=>`${cost.amount.toLocaleString(undefined,{maximumSignificantDigits:8})} ${cost.currency}（${cost.source==='estimated'?'估算':'执行端上报'}）`).join(' · ')||'未上报';
 metrics.append(el('span','',`费用 ${costText}`));
 if(usage?.source==='native_report'){
  metrics.append(el('span','',`原生会话 · ${usage.model||'模型未上报'}`));
  metrics.append(el('span','',`模型调用 ${count(usage.model_calls)?usage.model_calls:'未上报'}`));
  if(count(usage.counted_records)&&count(usage.total_records)&&usage.counted_records!==usage.total_records)metrics.append(el('span','',`计入 ${usage.counted_records} / ${usage.total_records} 条样本`));
  if(usage.truncated)metrics.append(el('span','','仅统计最近样本'));
 }
 const context=usage?.context;
 if(count(context?.used)&&count(context?.size)&&context.size>0){
  metrics.append(el('span','',`上下文 ${context.used.toLocaleString()} / ${context.size.toLocaleString()}`));
 }
 return metrics;
}
function progressRow(t,localNode,now){
 const row=el('article','progress-row');row.dataset.thread=t.thread_id;row.dataset.node=t.node_id;row.dataset.state=progressStates[t.state]?t.state:'other';
 if(progressNeedsYou(t))row.dataset.attention='true';
 if(t.stale)row.dataset.stale='true';
 const main=el('div','progress-row-main'),heading=el('div','progress-row-heading');
 if(t.source==='session'){
  heading.append(progressStateLabel(t.state,progressPhases[t.session_phase]),el('strong','progress-title',t.title||'会话'));
  main.append(heading);
  if(t.stale)main.append(el('p','progress-meta',`上次确认 ${fullTime(t.observed_at)}`));
  else{
   if(t.reply_preview)main.append(el('p','progress-reply',t.reply_preview));
   main.append(progressUsage(t.detail?.usage));
  }
  row.append(main);
  if(t.request?.request_id&&recentRequestsAvailable()&&!t.stale&&
     (t.node_id===localNode||t.request.source_node_id===localNode)){
   const actions=el('div','progress-row-actions');
   actions.append(button('查看原回执','button secondary',()=>openRecentRequests({
    ...t.request,kind:'session',node_id:t.node_id,session_id:t.session_id,local:t.node_id===localNode
   })));
   row.append(actions);
  }
  return row;
 }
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
 if(d.usage)main.append(progressUsage(d.usage));
 if(d.plan_total)facts.append(el('span','',`计划 ${d.plan_done||0}/${d.plan_total}`));
 if(d.files_changed){const files=el('span','',`改了 ${d.files_changed} 个文件`);if(d.files?.length)files.title=d.files.join('\n');facts.append(files);}
 if(d.failed_steps)facts.append(el('span','bad',`失败 ${d.failed_steps} 步`));
 if(t.source==='report'&&t.client&&t.client!==String(t.agent||'').toLowerCase().replace(/\s+/g,'-'))facts.append(el('span','',`经 ${t.client}`));
 facts.append(...(t.links||[]).map(progressLink).filter(Boolean));
 main.append(facts);
 row.append(main);
 return row;
}
// A paired computer whose lines could not be read gets its heading and
// one sentence why, in the place its lines would be.
const progressPeerWords={unreachable:'连不上，这次读不到它的进展。',unsupported:'对方需要升级 HarnessMesh 才能按权限共享进展。',one_way:'只往外连（只装了 MCP），这台电脑读不到它的进展。'};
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
 const actions=el('div','detail-toolbar');
 if(recentRequestsAvailable())actions.append(button('最近委派','button secondary',openRecentRequests));
 const history=button('任务记录','button secondary',()=>{state.filter='all';showView('tasks');});
 history.id='task-history';actions.append(history);
 if(!progressAvailable()){
  toolbar.append(el('span'),actions);
  box.replaceChildren(toolbar,state.runtime
   ?empty('这台电脑的 HarnessMesh 还没有进展功能','更新并重启 Daemon 后，这里会列出每个 Agent 在做什么。')
   :empty('正在读取运行状态'));return;
 }
 if(progressState.agent){renderAgentReports(box,refresh);return;}
 actions.append(refresh);
 const board=progressState.board;
 if(!board){
  box.replaceChildren(toolbar,progressState.error?el('div','alert',`读不到进展（${progressState.error}）。稍后会再试，也可以点「刷新」。`):empty('正在读取进展',''));toolbar.append(el('span'),actions);return;
 }
 const threads=board.threads||[],filters=el('div','segmented progress-filters'),scrolled=box.querySelector('.progress-filters')?.scrollLeft||0;
 filters.setAttribute('aria-label','进展筛选');
 for(const key of Object.keys(progressFilters)){
  const count=threads.filter(t=>progressMatches(t,key)).length;
  if(!count&&key!==progressState.filter&&!['all','attention'].includes(key))continue;
  const select=button(`${progressFilters[key]} · ${count}`,key===progressState.filter?'selected':'',()=>{progressState.filter=key;renderProgress();});
  select.dataset.progressFilter=key;select.setAttribute('aria-pressed',String(key===progressState.filter));filters.append(select);
 }
 toolbar.append(filters,actions);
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
 try{
  const reply=await api('/progress'),board=unwrap(reply.progress);
  const unreachable=new Set(board.peers.filter(peer=>peer.status==='unreachable').map(peer=>peer.node_id));
  const stale=(progressState.board?.threads||[]).filter(thread=>unreachable.has(thread.node_id)&&thread.source==='session').map(thread=>({
   thread_id:thread.thread_id,node_id:thread.node_id,source:thread.source,state:thread.state,
   title:'共享会话',updated_at:thread.updated_at,observed_at:thread.observed_at,stale:true
  }));
  progressState.board={...board,threads:[...board.threads.map(thread=>({...thread,observed_at:board.observed_at})),...stale]};
  progressState.error=null;
  progressState.sessionAgents.clear();
  const agent=agentSidebar.entries.get(progressState.agent);
  if(agent?.local&&agent.agentId&&board.threads.some(thread=>thread.node_id===board.node_id&&thread.reported)){
   try{
    const sessions=unwrap((await api('/sessions/summary')).sessions);
    progressState.sessionAgents=new Map((sessions.sessions||[]).map(session=>[session.session_id,session.agent_id]));
   }catch{/* Native profile reports remain available if managed sessions cannot be read. */}
  }
 }
 catch(error){
  progressState.error=error.code||'PROGRESS_UNAVAILABLE';
  const board=progressState.board;
  if(board)progressState.board={...board,threads:board.threads.filter(t=>t.node_id===board.node_id),omitted:0};
 }
 finally{progressState.loading=false;renderAgentSidebar();renderProgress();if(typeof renderInbox==='function')renderInbox();}
}
// Reports that wait for someone or cannot go on, for 工作待办. A session's
// own thread is left out there: the session itself is listed already.
function progressInboxThreads(now=Date.now()/1000){
 const board=progressState.board;if(!board)return [];
 return (board.threads||[]).filter(t=>t.source==='report'&&['waiting','blocked'].includes(t.state)&&now-(t.updated_at||0)<=PROGRESS_INBOX_SECONDS);
}
function progressShow(thread){progressState.focus={thread:thread.thread_id,node:thread.node_id,until:Date.now()+6000,scrolled:false};progressState.filter='all';showAllProgress();}
if(typeof window!=='undefined')setInterval(()=>{if(!document.hidden&&!state.stopped&&state.view==='progress')refreshProgress();},10000);

const recentRequestKind={task:'任务',session:'会话轮次'};
const recentRequestStatus={pending_approval:'待审批',running:'执行中',waiting_permission:'等待工具授权',cancelling:'正在停止',completed:'已完成',failed:'失败',cancelled:'已取消',rejected:'已拒绝',interrupted:'执行中断'};
const requestObservation={current_local:'本机当前状态',last_confirmed:'最近确认状态',reserved:'尚未确认送达',confirmed:'已向执行端核对',executor_unreachable:'执行端暂不可达',result_unconfirmed:'结果待核对',not_found_at_executor:'执行端尚未接收',not_received:'执行端尚未接收'};

function openRecentRequests(original){
 const dialog=$('#recent-requests-dialog'),content=$('#recent-requests-content');
 const list=el('div'),details=el('div'),filters=el('div','form-grid'),rows=el('div','progress-list');
 details.hidden=true;
 const select=(label,choices)=>{
  const field=el('div','form-label'),title=el('label','',label),input=el('select');
  input.id='recent-request-filter-'+filters.childElementCount;title.htmlFor=input.id;
  for(const [value,name] of choices)input.append(Object.assign(el('option','',name),{value}));
  field.append(title,input);filters.append(field);return input;
 };
 const kind=select('类型',[['','全部'],...Object.entries(recentRequestKind)]);
 const target=select('执行电脑',[
  ['','全部电脑'],...[data('node',{}).node,...data('peers').map(peer=>peer.card)].filter(Boolean).map(card=>[card.node_id,nodeName(card.node_id)]),
 ]);
 const period=select('时间',[['','全部时间'],['86400','过去 24 小时'],['604800','过去 7 天']]);
 const note=el('p','form-note');note.setAttribute('role','status');
 const footer=el('div','detail-toolbar');
 const refresh=button('刷新列表','button secondary',()=>readPage(true));
 const more=button('加载更多','button secondary',()=>readPage(false));
 more.hidden=true;footer.append(refresh,more);
 list.append(filters,note,rows,footer);content.replaceChildren(list,details);dialog.showModal();
 let cursor=null,since=null,revision=0,receiptTimer;
 dialog.addEventListener('close',()=>clearTimeout(receiptTimer),{once:true});

 async function readPage(reset){
  const version=++revision;
  if(reset){cursor=null;since=period.value?Math.floor(Date.now()/1000)-Number(period.value):null;rows.replaceChildren();}
  const query=new URLSearchParams();
  if(kind.value)query.set('kind',kind.value);
  if(target.value)query.set('node_id',target.value);
  if(since!==null)query.set('since',since);
  if(cursor)query.set('cursor',cursor);
  note.textContent='正在读取本机记录…';more.disabled=true;
  try{
   const page=unwrap(await api('/recent-requests?'+query));
   if(version!==revision||!list.isConnected||!dialog.open)return;
   for(const request of page.requests){
    const card=el('article','entity-card'),heading=el('div','entity-top');
    heading.append(el('strong','entity-name',recentRequestKind[request.kind]+' · '+nodeName(request.node_id)),el('span','badge',recentRequestStatus[request.status]||labels[request.status]||requestObservation[request.observation]));
    const attention={executor_approval:`等待 ${nodeName(request.node_id)} 审批`,origin_review:'发起端需要核对执行',check_original:'可以检查原请求'}[request.attention];
    card.append(heading,meta([['项目',request.project],['发起时间',fullTime(request.requested_at)],['最后确认',fullTime(request.last_observed_at)],['待处理',attention]]),el('div','entity-id',request.request_id));
    card.append(button('查看原回执','button secondary',()=>readReceipt(request)));
    rows.append(card);
   }
   cursor=page.next_cursor;more.hidden=!cursor;
   note.textContent=rows.childElementCount?'状态来自本机记录，打开回执可向执行端核对。':'这个范围内没有委派记录。';
  }catch(error){
   if(version===revision&&list.isConnected)note.textContent='最近委派暂不可读取：'+error.message;
  }finally{if(version===revision)more.disabled=false;}
 }

 function readReceipt(request){
  clearTimeout(receiptTimer);
  list.hidden=true;details.hidden=false;
  const back=button('返回列表','button secondary',()=>{clearTimeout(receiptTimer);details.hidden=true;list.hidden=false;if(!rows.childElementCount)readPage(true);});
  const message=el('p','form-note','正在只读核对原回执…');message.setAttribute('role','status');
  const summary=el('div'),artifactHost=el('div');
  details.replaceChildren(back,el('h3','',recentRequestKind[request.kind]),el('p','mono',request.request_id),message,summary,artifactHost);
  const query=new URLSearchParams({kind:request.kind,include_result:'true'});
  let delivery=null,shown,reading=false;
  const current=()=>message.isConnected&&dialog.open&&!details.hidden;
  async function observe(){
  if(!current()||reading)return;
  clearTimeout(receiptTimer);
  reading=true;
  try{
   const localQuery=new URLSearchParams({request_id:request.request_id,source_node_id:request.source_node_id});
   const path=request.local?`/progress/sessions/${request.session_id}/receipt?${localQuery}`:`/recent-requests/${request.request_id}?${query}`;
   const reply=unwrap(await api(path));
   if(!current())return;
   const receipt=reply.receipt||reply.last_confirmed||reply;
   if(request.session_id&&((receipt.session_id&&receipt.session_id!==request.session_id)||
      (receipt.node_id&&receipt.node_id!==request.node_id))){
    throw Error('回执与选中的会话不匹配');
   }
   message.textContent=requestObservation[reply.observation]||'原回执已读取';
   const confirmable=request.local||reply.observation==='confirmed'||reply.observation==='current_local';
   if(!confirmable)delivery?.clear('暂时无法核对工件授权。');
   const observation=JSON.stringify(reply);
   if(observation===shown){if(confirmable)await delivery?.refresh();return;}
   shown=observation;
   summary.replaceChildren();
   const wait=reply.workspace_wait;
   const status=reply.execution_wait==='waiting_origin_confirmation'?'等待发起端确认':wait?(wait.needs_review?'等待 owner 核对原进程':'等待共享工作目录'):(recentRequestStatus[receipt.status]||labels[receipt.status]||'待确认');
   summary.append(meta([['执行电脑',nodeName(request.node_id)],['状态',status],['最后确认',fullTime(reply.last_observed_at||request.last_observed_at)],['执行标识',receipt.attempt_id||receipt.turn_id]]));
   if(reply.revocation_delivery)summary.append(meta([['撤权',reply.revocation_delivery==='delivered'?'已送达':'待送达']]));
   if(reply.execution_version){
    const version=reply.execution_version;
    summary.append(meta([['请求提交',version.requested?.commit||version.requested?.expected_commit||'未指定'],['实际基础提交',version.actual_commit||'未确认'],['请求输入 SHA-256',version.requested_input_sha256],['已应用输入 SHA-256',version.applied_input_sha256],['工作区',version.workspace_mode==='git-worktree'?'独立 Git worktree':version.workspace_mode==='shared'?'共享目录':'未确认']]));
   }
   if(reply.input_transfer){
    const {received_bytes,size_bytes}=reply.input_transfer;
    message.textContent='执行端尚未受理任务';
    summary.append(meta([['Git 输入',`${received_bytes.toLocaleString()} / ${size_bytes.toLocaleString()} 字节已核对`]]));
   }
   if(wait)summary.append(meta([['开始等待',fullTime(wait.since)],['目录占用开始',fullTime(wait.occupied_since)]]));
   const text=confirmable?(reply.result?.final_text??receipt.final_text):null;
   if(text)summary.append(el('h3','','已授权的最后回复'),el('pre','goal',text));
   const activeTurn=request.kind==='session'&&receipt.turn_id&&
    ['pending_approval','running','waiting_permission'].includes(receipt.status)&&
    (request.local||reply.observation==='confirmed');
   if(activeTurn&&canWrite()){
    const stop=button('停止本轮','button secondary',async()=>{
     if(!await confirmAction('停止本轮执行？',`请求 ${request.request_id}`))return;
     stop.disabled=true;
     const path=request.local?`/progress/sessions/${request.session_id}/cancel`:`/recent-requests/${request.request_id}/cancel-session`;
     const body=request.local?{request_id:request.request_id,source_node_id:request.source_node_id}:{};
     try{unwrap(await api(path,{method:'POST',body:JSON.stringify(body)}));await observe();refreshProgress(true);}
     catch(error){message.textContent='停止请求暂未确认：'+problem(error);stop.disabled=false;}
    });
    summary.append(stop);
   }
   if(reply.result_error_code)summary.append(el('p','form-note','结果暂不可读取：'+reply.result_error_code));
   if(reply.replaces_request_id)summary.append(meta([['关联原请求',reply.replaces_request_id]]));
   if(reply.test_delivery)summary.append(testDeliveryView(reply.test_delivery));
   if(reply.acceptance?.state){
    const states={passed:'已通过',failed:'未通过',pending:'待核验',not_ready:'尚未可核验',not_required:'无需核验'};
    const verdict=states[reply.acceptance.state];
    if(verdict)summary.append(meta([['工件验收',verdict]]));
   }
   if(request.kind==='task'&&terminal.has(receipt.status)&&state.runtime?.daemon?.api_features?.includes('task-snapshot-delivery-v1')){
    if(!delivery){delivery=requestArtifactDelivery(request.request_id);artifactHost.append(delivery.section);}
    if(confirmable)await delivery.refresh();
   }else if(delivery){
    delivery.clear('工件暂不可读取。');artifactHost.replaceChildren();delivery=null;
   }
   if(reply.approval_stop){
    const reasons={expired:'待审批请求已到期',legacy_approval:'升级前的审批缺少执行配置记录',execution_configuration_changed:'获批后执行配置发生变化',execution_authorization_changed:'获批后执行授权发生变化',git_version_changed:'获批后 Git 执行条件发生变化'};
    summary.append(el('p','form-note',`执行端确认未启动。${reasons[reply.approval_stop.reason]||'审批已失效'}。`));
    if(canWrite()&&state.runtime?.daemon?.api_features?.includes('task-approval-replacement-v1')){
     const replace=button('重新预检','button secondary',async()=>{
      replace.disabled=true;
      try{await openApprovalReplacement(reply);}catch(error){toast(problem(error));}
      finally{replace.disabled=false;}
     });
     summary.append(replace);
    }
   }
  }catch(error){
   if(current()){
    shown=null;summary.replaceChildren();delivery?.clear('暂时无法核对工件授权。');
    message.textContent='回执暂不可读取：'+problem(error);
   }
  }finally{
   reading=false;
   if(current())receiptTimer=setTimeout(observe,4000);
  }
  }
  observe();
 }

 for(const filter of [kind,target,period])filter.addEventListener('change',()=>readPage(true));
 if(original?.request_id)readReceipt(original);else readPage(true);
}

function requestArtifactDelivery(requestId){
 const section=el('section','entity-card'),result=el('div'),note=el('p','form-note');
 const route=`/recent-requests/${requestId}/artifacts`;
 note.setAttribute('role','status');
 const errors={PERMISSION_DENIED:'执行端未开放该工件，或已撤回授权。',PEER_UNREACHABLE:'暂时联系不上执行端，可恢复连接后继续。',ARTIFACT_OUTPUT_EXISTS:'该文件已存在，请选择其他保存位置。',ARTIFACT_OUTPUT_REQUIRES_ABSOLUTE_PATH:'请输入本机文件的绝对路径。',ARTIFACT_SAVE_FAILED:'本机无法保存到该位置，请检查目录和写入权限。',TASK_CONFLICT:'快照无法继续交付，请刷新清单核对状态。'};
 let watching=false,reading=false,shown=null,revision=0;
 const clear=message=>{revision++;shown=null;result.replaceChildren();if(watching)note.textContent=message;};
 const read=button('查看工件','button secondary',()=>{watching=true;refresh();});
 async function refresh(){
  if(!watching||reading||!section.isConnected)return;
  reading=true;read.disabled=true;
  const version=revision;
  try{
   const manifest=unwrap(await api(route));
   if(version!==revision||!section.isConnected)return;
   const files=manifest.artifacts||[];
   const snapshot=JSON.stringify(files);
   if(snapshot===shown)return;
   shown=snapshot;result.replaceChildren();
   const states={available:'可下载',purged_by_owner:'正文已清理',expired:'正文已到期',snapshot_corrupt:'快照损坏',not_captured:'未封存',unavailable_at_completion:'完成时不可用'};
   if(!files.length){note.textContent='这一执行没有可交付工件。';return;}
   note.textContent='已核对执行端工件清单。';
   const rows=el('ul');
   for(const file of files)rows.append(el('li','',`${file.path} · ${states[file.state]||'不可用'}`));
   result.append(rows);
   const available=files.filter(file=>file.state==='available');
   if(!available.length||!canWrite())return;
   const form=el('form','form-grid'),fileField=el('label','form-label','要保存的工件'),file=el('select');
   for(const item of available)file.append(new Option(item.path,item.artifact_id));
   fileField.append(file);
   const outputField=el('label','form-label full-field','保存文件的绝对路径'),output=el('input');
   output.required=true;output.autocomplete='off';outputField.append(output);
   const save=el('button','button','保存工件');save.type='submit';
   form.append(fileField,outputField,save);result.append(form);
   form.addEventListener('submit',async event=>{
    event.preventDefault();
    save.disabled=true;read.disabled=true;note.textContent='正在下载并核对工件摘要…';
    try{
     const saved=unwrap(await api(route,{method:'POST',body:JSON.stringify({artifact_id:file.value,output:output.value.trim()}),signal:AbortSignal.timeout(180000)}));
     note.textContent=`工件已校验并保存到 ${saved.output}${saved.staging_cleared===false?'。本机暂存清理失败。':''}`;
    }catch(error){
     const message=errors[error.code]||'工件暂未保存，请核对执行端状态。';
     if(['PERMISSION_DENIED','PEER_UNREACHABLE','TASK_UNKNOWN','UNAUTHENTICATED'].includes(error.code))clear(message);
     else note.textContent=message;
    }
    finally{save.disabled=false;read.disabled=false;}
   });
  }catch(error){if(version===revision)clear(errors[error.code]||'工件清单暂不可读取。');}
  finally{reading=false;read.disabled=false;}
 }
 section.append(el('h3','','完成工件'),read,note,result);
 return {section,refresh,clear};
}
