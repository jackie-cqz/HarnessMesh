'use strict';
// One read-only view of task execution, artifact acceptance and ACP owner work.
// Owner actions are explicit and read the current session before displaying choices.
const inboxState={sessions:null,sessionsObserved:null,sessionError:null,overviewError:null,taskRows:[],taskListError:null,taskObserved:null,taskObservations:new Map(),sessionObservations:new Map(),failures:new Map(),loading:false,lastRefresh:0,daemonPid:null,epoch:0,cursor:0,filter:'attention'};
const inboxCategoryNames={attention:'需要处理',approval:'本机审批',permission:'工具授权',execution:'执行中与等待',acceptance:'待验收',recent:'最近结果',all:'全部'};
const inboxTaskLabels={PENDING_APPROVAL:'待审批',QUEUED:'已排队',RUNNING:'执行中',CANCELLING:'取消中',WAITING_INPUT:'等待输入',SUCCEEDED:'执行成功',FAILED:'执行失败',CANCELLED:'已取消',REJECTED:'已拒绝',EXPIRED:'已过期',UNKNOWN:'执行结果不确定',UNCONFIRMED:'提交尚未确认'};
const inboxAcceptanceNames={passed:'核验通过',failed:'核验失败',pending:'待验收',not_required:'未设置工件验收',unknown:'验收状态未知'};
const inboxLatestTime=(a,b)=>Math.max(a||0,b||0)||null;

// Kept independent of browser state so status/freshness rules can be verified
// without a model, a running Node or a browser.
function buildInboxItems({tasks=[],sessions=[],pairs=[],progress=[],localNodeId=null,taskObserved=null,sessionObserved=null,progressObserved=null,now=Date.now()/1000}={}){
 const items=[];
 // An agent's own report that it waits for someone or cannot go on.
 for(const thread of progress){
  if(localNodeId&&thread.node_id!==localNodeId)continue;
  const waiting=thread.state==='waiting';
  items.push({key:`progress:${thread.node_id}:${thread.thread_id}`,kind:'progress',id:thread.thread_id,title:thread.summary||thread.title||'Agent 的进展',nodeId:thread.node_id,category:'attention',status:thread.state,statusLabel:waiting?'Agent 在等你':'Agent 卡住了',acceptance:null,observedAt:progressObserved,cached:false,record:thread,needsOwner:false});
 }
 // Pair requests: another computer asking this one (yours to approve), and
 // requests sent from here that wait for the other side.
 for(const pair of pairs){
  if(pair.status!=='pending'||!(pair.expires_at>now))continue;
  const incoming=pair.direction==='incoming';
  items.push({key:`pair:${pair.request_id}`,kind:'pair',id:pair.request_id,title:incoming?`${pair.card?.display_name} 想和这台电脑配对`:`等 ${pair.card?.display_name} 批准配对`,nodeId:pair.card?.node_id,category:incoming?'approval':'execution',status:'pending',statusLabel:incoming?'等你批准配对':'等对方批准配对',acceptance:null,observedAt:null,cached:false,record:pair,needsOwner:incoming});
 }
 for(const task of tasks){
  const outbound=task._direction==='outbound',status=task.status||'UNCONFIRMED',check=task._acceptance||{state:task.request?.expected_artifacts?.length?'pending':'not_required'};
  let category='recent';
  if(status==='PENDING_APPROVAL')category=outbound?'execution':'approval';
  else if(['QUEUED','RUNNING','CANCELLING'].includes(status))category='execution';
  else if(['FAILED','UNKNOWN','WAITING_INPUT','UNCONFIRMED'].includes(status))category='attention';
  else if(status==='SUCCEEDED'&&check.state==='failed')category='attention';
  else if(status==='SUCCEEDED'&&['pending','unknown'].includes(check.state))category='acceptance';
  items.push({key:`task:${task.task_id}`,kind:'task',id:task.task_id,title:task.request?.goal||task.project_id||'提交尚未确认',nodeId:task.target_node_id,category,status,statusLabel:status==='PENDING_APPROVAL'&&outbound?'等待执行端审批':inboxTaskLabels[status]||status,acceptance:status==='SUCCEEDED'?check.state:null,observedAt:outbound?(task._observed||null):inboxLatestTime(task._observed,taskObserved),cached:outbound||!!task._sourceCached,requestId:task._request_id,record:task,needsOwner:category==='approval'});
 }
 for(const session of sessions){
  const remote=!!session._remote,status=session.status;
  const mayAnswer=session.approver!=='auto'&&(!remote||(session.approver==='origin'&&session.origin?.node_id===localNodeId));
  let category='recent',statusLabel=({pending_approval:'等待执行端批准',idle:session.turns?'本轮已结束':'等待第一条消息',running:'正在处理',waiting_permission:'等待工具授权',closed:'已关闭'})[status]||status;
  if(status==='pending_approval'){category=remote?'execution':'approval';if(!remote)statusLabel='本机会话待批准';}
  else if(status==='waiting_permission'){category=mayAnswer?'permission':'execution';statusLabel=mayAnswer?'等待你回答工具授权':session.approver==='auto'?'自动授权处理中':'等待执行端回答工具授权';}
  else if(status==='running')category='execution';
  if(session.last_error&&!['running','waiting_permission','pending_approval'].includes(status))category='attention';
  items.push({key:`session:${session.session_id}`,kind:'session',id:session.session_id,title:(typeof markOf==='function'&&markOf(session.session_id)?.title)||session.title||session.agent_name||'Agent 会话',nodeId:session.node_id,category,status,statusLabel,acceptance:null,observedAt:remote?(session._observed||null):inboxLatestTime(session._observed,sessionObserved),cached:remote||!!session._sourceCached,record:session,needsOwner:category==='approval'||category==='permission'});
 }
 return items.sort((a,b)=>Number(b.needsOwner)-Number(a.needsOwner)||((b.record.updated_at||b.record.created_at||0)-(a.record.updated_at||a.record.created_at||0))||a.key.localeCompare(b.key));
}
function inboxRemember(map,id,value){map.delete(id);map.set(id,value);if(map.size>512)map.delete(map.keys().next().value);}
function noteInboxOverviewError(error){inboxState.overviewError=error?(error.code||'OVERVIEW_UNAVAILABLE'):null;renderInbox();}
function inboxCheckInstance(){
 const pid=state.runtime?.daemon?.running?state.runtime.daemon.pid:null;
 if(!pid)return;
 if(inboxState.daemonPid&&inboxState.daemonPid!==pid){
  // A new owner process may have recovered interrupted turns. Old in-memory
  // observations must not override its new list, even within the same second.
  inboxState.taskObservations.clear();inboxState.sessionObservations.clear();inboxState.sessionsObserved=null;
  inboxState.sessionError=inboxState.sessions?'NODE_RESTARTED':null;inboxState.lastRefresh=0;inboxState.epoch++;
 }
 inboxState.daemonPid=pid;
}
function inboxObservationToken(){inboxCheckInstance();return inboxState.epoch;}
function noteInboxSession(record,observedAt=Date.now()/1000,epoch=inboxObservationToken()){
 if(!record?.session_id||epoch!==inboxObservationToken())return;
 inboxRemember(inboxState.sessionObservations,record.session_id,{record,observedAt});inboxState.failures.delete(`session:${record.session_id}`);
 if(typeof renderInbox==='function')renderInbox();
}
function inboxTasks(){
 const reply=state.snapshot?.tasks;
 if(reply?.data){inboxState.taskRows=allTasks();inboxState.taskObserved=state.snapshot.observed_at;inboxState.taskListError=null;}
 else if(reply?.error)inboxState.taskListError=reply.error.code||'TASK_LIST_UNAVAILABLE';
 return inboxState.taskRows.map(row=>{
  const observation=inboxState.taskObservations.get(row.task_id),detail=state.details.get(row.task_id);
  let task={...row,_sourceCached:!!inboxState.taskListError||!!inboxState.overviewError};
  const current=observation&&(observation.record.updated_at||0)>=(task.updated_at||0)&&(!detail||observation.observedAt>=(detail.observed_at||0))&&observation.observedAt>=(row._observed||0);
  if(current)task={...task,...observation.record,_observed:observation.observedAt};
  const response=current&&observation.verification?{observed_at:observation.observedAt,verification:observation.verification}:undefined;
  task._acceptance=acceptance(task,response);return task;
 });
}
function inboxSessions(){
 const rows=inboxState.sessions||{sessions:[],remote:[]};
 return [...(rows.sessions||[]).map(record=>({...record,_remote:false,_sourceCached:!!inboxState.sessionError})),...(rows.remote||[]).map(row=>({...row.session,_remote:true,_peer:row.peer_id}))].map(row=>{
  const observed=inboxState.sessionObservations.get(row.session_id);
  return observed&&(observed.record.updated_at||0)>=(row.updated_at||0)&&observed.observedAt>=(row._observed||0)?{...row,...observed.record,_observed:observed.observedAt}:row;
 });
}
function inboxModel(){
 inboxCheckInstance();
 const tasks=inboxTasks();
 // Unknown POST acknowledgements are held in the existing stable-ID ledger.
 if(typeof pendingDraft!=='undefined'&&pendingDraft&&!tasks.some(t=>t.task_id===pendingDraft.request_id))tasks.push({task_id:pendingDraft.request_id,_request_id:pendingDraft.request_id,_direction:'outbound',target_node_id:pendingDraft.peer_id,project_id:pendingDraft.project_id,request:{goal:pendingDraft.goal,expected_artifacts:pendingDraft.expected_artifacts},status:'UNCONFIRMED'});
 return buildInboxItems({tasks,sessions:inboxSessions(),pairs:typeof pairingReady==='function'&&pairingReady()?data('pairs'):[],progress:typeof progressInboxThreads==='function'?progressInboxThreads():[],localNodeId:data('node',{}).node?.node_id,taskObserved:inboxState.taskObserved,sessionObserved:inboxState.sessionsObserved,progressObserved:typeof progressState!=='undefined'?progressState.board?.observed_at:null});
}
function inboxMatches(item,category){return category==='all'||(category==='attention'?['attention','approval','permission','acceptance'].includes(item.category):item.category===category);}
async function inboxOpen(item){
 if(item.kind==='task'){await openTask(item.record);return;}
 if(item.kind==='progress'){progressShow(item.record);return;}
 if(item.kind==='pair'){showView('nodes');setTimeout(()=>document.querySelector(`.pair-check[data-request="${item.id}"]`)?.focus(),0);return;}
 if(item.needsOwner)return reviewSessionWork(item);
 const thread=progressState.board?.threads.find(thread=>thread.node_id===item.nodeId&&thread.session_id===item.id);
 if(thread)progressShow(thread);else showView('progress');
}

async function reviewSessionWork(item){
 const dialog=$('#session-work-dialog'),content=$('#session-work-content');
 const note=el('p','form-note','正在核对会话状态…');
 note.setAttribute('role','status');
 content.replaceChildren(note);
 dialog.showModal();
 let busy=false;
 const write=async(path,value)=>{
  if(busy||!dialog.open)return;
  busy=true;
  for(const control of content.querySelectorAll('button'))control.disabled=true;
  try{
   const updated=unwrap(await api(path,{method:'POST',body:JSON.stringify(value)}));
   noteInboxSession(updated);
   dialog.close();
   await refreshInbox(true);
  }catch(error){
   note.textContent=inboxProblem(error.code||error.message);
   for(const control of content.querySelectorAll('button'))control.disabled=!canWrite();
  }finally{busy=false;}
 };
 try{
  const path=`/sessions/${item.id}`;
  const page=unwrap(await api(`${path}/events?after=0&wait=0&status_only=true`));
  if(!dialog.open||!note.isConnected)return;
  const session=page.session;
  const heading=el('h3','',session.title||'会话');
  content.prepend(heading,meta([['执行电脑',nodeName(session.node_id)],['项目',session.project_id],['Agent',session.agent_name]]));
  if(session.status==='pending_approval'&&!item.record._remote){
   note.textContent='等待本机审批';
   if(session.pending_message)content.append(el('pre','goal',session.pending_message));
   const actions=el('div','detail-toolbar');
   actions.append(button('拒绝','button secondary',()=>write(`${path}/reject`,{})),
     button('批准','button',()=>write(`${path}/approve`,{})));
   content.append(actions);
  }else if(session.status==='waiting_permission'){
   const pending=new Map();
   let after=0;
   for(let i=0;i<100;i++){
    const batch=unwrap(await api(`${path}/events?after=${after}&wait=0`));
    if(!dialog.open||!note.isConnected)return;
    if(batch.session.status!=='waiting_permission')break;
    for(const {kind,payload} of batch.events){
     if(kind==='permission_request')pending.set(payload.key,payload);
     if(kind==='permission_resolved')pending.delete(payload.key);
     if(kind==='turn_end'||kind==='error')pending.clear();
    }
    if(!batch.events.length){after=null;break;}
    after=batch.next;
   }
   if(after!==null)pending.clear();
   note.textContent=pending.size?'等待工具授权':'授权请求已处理或当前无法读取';
   for(const request of pending.values()){
    const actions=el('div','detail-toolbar');
    actions.append(...permissionButtons(request,item.record._remote,
     (key,value)=>write(`${path}/permissions/${encodeURIComponent(key)}`,value)));
    content.append(el('h4','',request.title||'工具授权'),actions);
   }
  }else note.textContent='当前会话没有待审批的操作';
  for(const control of content.querySelectorAll('button'))control.disabled=!canWrite();
 }catch(error){if(note.isConnected)note.textContent=inboxProblem(error.code||error.message);}
}
// Plain words for the read failures people meet most; other codes as they are.
function inboxProblem(code){return ({PEER_UNREACHABLE:'对方电脑连不上',READ_UNAVAILABLE:'暂时读不到',VERIFICATION_UNAVAILABLE:'验收结果暂时读不到',UNAUTHENTICATED:'对方不认这台电脑',PERMISSION_DENIED:'对方不允许读取'})[code]||code;}
function inboxCard(item){
 const card=el('article','inbox-item');card.dataset.key=item.key;card.dataset.kind=item.kind;card.dataset.category=item.category;
 const text=el('div','inbox-item-main'),heading=el('div','inbox-item-heading');heading.append(el('span','inbox-kind',({task:'任务',pair:'配对',progress:'进展'})[item.kind]||'会话'),el('strong','inbox-status',item.statusLabel));
 if(item.acceptance)heading.append(el('span',`badge ${item.acceptance==='passed'?'good':item.acceptance==='failed'?'bad':'warn'}`,inboxAcceptanceNames[item.acceptance]||'验收状态未知'));
 const title=el('p','inbox-title',String(item.title).slice(0,240));
 // Where it runs, and when its state was last read: from the other computer
 // (a cached copy) or here.
 const where=item.kind==='pair'?(typeof pairHost==='function'?`${pairHost(item.record)} · ${pairLeft(item.record)}`:''):[item.kind==='session'?item.record?.agent_name:item.kind==='progress'?`${item.record?.agent||'Agent'}（自报）`:null,item.kind==='progress'?item.record?.project:null,nodeName(item.nodeId)].filter(Boolean).join(' · ');
 const when=item.observedAt?time(item.observedAt):null;
 const observedText=item.cached?(when?`上次同步 ${when}`:'还没从对方读到最新状态'):(when?`更新于 ${when}`:'');
 const details=el('p','inbox-location',observedText?`${where} · ${observedText}`:where);details.title=item.id;if(item.observedAt)details.dataset.observedAt=item.observedAt;
 text.append(heading,title,details);
 const failure=inboxState.failures.get(item.key);if(failure)text.append(el('p','inbox-connection-note',`当前读取失败（${inboxProblem(failure)}），显示的是上次同步到的状态，没有重新执行。`));
 const actions=el('div','inbox-item-actions'),label=item.kind==='pair'?(item.needsOwner?'去批准':'查看'):item.kind==='progress'?'查看进展':item.kind==='task'?'查看任务与验收':item.category==='permission'?'审阅工具授权':item.category==='approval'?'审阅会话审批':'查看会话摘要';
 actions.append(button(label,'button secondary',()=>inboxOpen(item)));
 if(item.kind==='task'&&item.status==='UNCONFIRMED'&&item.requestId&&typeof recoverOriginal==='function'){
  const recover=button('检查原请求','text-button',()=>recoverOriginal(item.requestId));recover.disabled=!canWrite();actions.append(recover);
 }
 card.append(text,actions);return card;
}
function renderInbox(){
 const box=document.querySelector('#inbox-view');if(!box)return;
 const items=inboxModel(),actionCount=items.filter(item=>item.needsOwner).length,badgeNode=document.querySelector('#nav-inbox-count');
 if(badgeNode){badgeNode.textContent=actionCount;badgeNode.hidden=!actionCount;}
 if(state.view!=='inbox')return;
 // One row: the kinds that have something (plus 需要处理, 全部 and the one
 // chosen), and refresh. The page title already says what this page is.
 const toolbar=el('div','inbox-toolbar');
 const refresh=button(inboxState.loading?'正在读取…':'刷新','button secondary',()=>refreshInbox(true));refresh.id='inbox-refresh';refresh.disabled=inboxState.loading;
 const filters=el('div','segmented inbox-filters'),scrolled=box.querySelector('.inbox-filters')?.scrollLeft||0;filters.setAttribute('aria-label','待办类型');
 for(const key of ['attention','approval','permission','execution','acceptance','recent','all']){
  const count=items.filter(item=>inboxMatches(item,key)).length;
  if(!count&&key!==inboxState.filter&&!['attention','all'].includes(key))continue;
  const select=button(`${inboxCategoryNames[key]} · ${count}`,key===inboxState.filter?'selected':'',()=>{inboxState.filter=key;renderInbox();});select.dataset.inboxFilter=key;filters.append(select);
 }
 toolbar.append(filters,refresh);
 const problems=el('section','inbox-connectivity');problems.id='inbox-connectivity';problems.setAttribute('aria-label','连接与读取状态');
 const notes=[];if(inboxState.overviewError)notes.push(`状态读取失败：${inboxState.overviewError}`);if(inboxState.taskListError)notes.push(`任务列表读取失败：${inboxState.taskListError}`);if(inboxState.sessionError)notes.push(`会话列表读取失败：${inboxState.sessionError}`);
 for(const [key,code]of inboxState.failures)notes.push(`${key.startsWith('task:')?'任务':'会话'} ${short(key.split(':')[1])}：${inboxProblem(code)}`);
 if(state.snapshot?.peers?.error)notes.push(`节点探测不可用：${state.snapshot.peers.error.code}`);
 for(const peer of data('peers'))if(peer.node_connectivity==='unreachable')notes.push(`${peer.card.display_name} 当前不可达；历史任务结果保持不变。`);
 if(notes.length){problems.append(el('h3','','当前连接与读取问题'),...notes.slice(0,12).map(note=>el('p','',note)),el('p','form-note','这里的读取问题不代表任务执行失败。可打开原记录核对；不会自动重提。'));}else problems.hidden=true;
 const shown=items.filter(item=>inboxMatches(item,inboxState.filter));
 const list=el('div','inbox-list');list.id='inbox-items';list.append(...(shown.length?shown.slice(0,100).map(inboxCard):[empty('这一类现在没有','换个分类看看，或点「全部」。')]));
 const foot=shown.length>100?[el('p','list-note inbox-foot',`只显示最近 100 条，共 ${shown.length} 条。`)]:[];
 box.replaceChildren(toolbar,problems,list,...foot);filters.scrollLeft=scrolled;
}
function inboxCandidates(items){return items.filter(item=>item.kind==='task'?item.record._direction==='outbound'&&(inboxState.failures.has(item.key)||['UNCONFIRMED','PENDING_APPROVAL','QUEUED','RUNNING','CANCELLING','WAITING_INPUT','UNKNOWN'].includes(item.status)||(item.status==='SUCCEEDED'&&['pending','unknown'].includes(item.acceptance))):item.record._remote&&(item.status!=='closed'||inboxState.failures.has(item.key)));}
async function observeInboxItem(item,epoch){
 try{
  if(item.kind==='task'){
   const reply=unwrap(await api(`/tasks/${item.id}/observation`)),observedAt=reply.observed_at||Date.now()/1000;
   if(epoch!==inboxObservationToken())return;
   inboxRemember(inboxState.taskObservations,item.id,{record:reply.task,verification:reply.verification,observedAt});
   if(reply.verification?.error){inboxState.failures.set(item.key,reply.verification.error.code||'VERIFICATION_UNAVAILABLE');return;}
  }else{
   const reply=unwrap(await api(`/sessions/${item.id}/events?after=0&wait=0&status_only=true`));if(epoch!==inboxObservationToken())return;noteInboxSession(reply.session,Date.now()/1000,epoch);
  }
  inboxState.failures.delete(item.key);
 }catch(error){if(epoch===inboxObservationToken())inboxState.failures.set(item.key,error.code||'READ_UNAVAILABLE');}
}
async function refreshInbox(force=false){
 inboxCheckInstance();
 if(inboxState.loading||!access||(!force&&Date.now()-inboxState.lastRefresh<7500))return;
 const epoch=inboxState.epoch;inboxState.lastRefresh=Date.now();inboxState.loading=true;renderInbox();
 try{
  if(state.runtime?.capabilities?.sessions){
   try{const reply=await api('/sessions/summary');if(epoch!==inboxObservationToken())return;inboxState.sessions=unwrap(reply.sessions);inboxState.sessionsObserved=reply.observed_at;inboxState.sessionError=null;}
   catch(error){if(epoch!==inboxObservationToken())return;inboxState.sessionError=error.code||'SESSIONS_UNAVAILABLE';}
  }else{inboxState.sessions=null;inboxState.sessionError=null;}
  if(typeof refreshProgress==='function')refreshProgress();
  const candidates=inboxCandidates(inboxModel()),length=candidates.length;
  if(length){const selected=Array.from({length:Math.min(8,length)},(_,i)=>candidates[(inboxState.cursor+i)%length]);inboxState.cursor=(inboxState.cursor+selected.length)%length;
   let next=0;await Promise.all([0,1].map(async()=>{while(next<selected.length&&epoch===inboxObservationToken()){const item=selected[next++];await observeInboxItem(item,epoch);}}));
  }
 }finally{inboxState.loading=false;renderInbox();}
}
if(typeof window!=='undefined')setInterval(()=>{if(!document.hidden&&state.view==='inbox'&&!state.stopped)refreshInbox();},10000);
