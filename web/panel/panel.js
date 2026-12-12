'use strict';
// All daemon and peer text is rendered with textContent, including tool payloads.
const $ = selector => document.querySelector(selector);
function el(tag, cls, text) { const node=document.createElement(tag); if(cls)node.className=cls; if(text!==undefined)node.textContent=String(text); return node; }
// Product labels come from the same catalog as the registration dialog.
const productArtwork = new Map([
  ['pi', ['pi.svg']],
  ['opencode', ['opencode.svg', 'opencode-dark.svg']],
  ['dsh', ['dsh.svg']],
  ['codex', ['codex.png', 'codex-dark.png']],
  ['claude-code', ['claude-code.png']],
  ['hermes', ['hermes.png']],
  ['kimi', ['kimi.png']],
  ['minimax', ['minimax.png']],
]);
function productName(kind) {
  const product = agentCatalog.find(entry => entry.kind === kind);
  return product && !product.custom ? product.label : 'ACP Agent';
}
function productIcon(kind) {
  const mark = el('span', 'product-icon');
  const files = productArtwork.get(kind);
  mark.dataset.product = files ? kind : 'acp';
  mark.setAttribute('aria-hidden', 'true');
  if (!files) {
    mark.append(icon('terminal', 'sm'));
    return mark;
  }
  for (const [index, file] of files.entries()) {
    const image = el('img', index === 0 ? 'product-light' : 'product-dark');
    image.alt = '';
    image.src = '/assets/agent-icons/' + file;
    mark.append(image);
  }
  return mark;
}
function button(text, cls, action) { const b=el('button',cls,text); b.addEventListener('click',action); return b; }
function empty(title, description='') { const node=el('div','empty'); node.append(el('div','empty-symbol','⊹'),el('strong','',title),el('span','',description)); return node; }
const labels={SUCCEEDED:'执行成功',FAILED:'执行失败',PENDING_APPROVAL:'待审批',QUEUED:'已排队',RUNNING:'执行中',CANCELLING:'取消中',WAITING_INPUT:'等待输入',CANCELLED:'已取消',REJECTED:'已拒绝',EXPIRED:'已过期',UNKNOWN:'结果不确定',UNCONFIRMED:'待确认',idle:'可用',busy:'忙碌',unverified:'待验证',disabled:'已停用',retired:'已退役',active:'有效',stopped:'已停止',expired:'已过期',online:'在线',unreachable:'不可达',not_probed:'未探测',outbound_only:'只调用',trusted:'已信任',revoked:'已撤销',failed_needs_input:'需要处理',healthy:'健康',running:'运行中',external:'外部进程'};
const active=new Set(['QUEUED','RUNNING','CANCELLING','WAITING_INPUT']);
const terminal=new Set(['SUCCEEDED','FAILED','CANCELLED','REJECTED','EXPIRED','UNKNOWN']);
function badge(value) { let tone=''; if(['SUCCEEDED','idle','healthy','online','active'].includes(value))tone='good'; else if(['PENDING_APPROVAL','WAITING_INPUT','unverified','UNCONFIRMED'].includes(value))tone='warn'; else if(['FAILED','UNKNOWN','unreachable','failed_needs_input'].includes(value))tone='bad'; else if(active.has(value)||value==='busy')tone='live'; return el('span',`badge ${tone}`,labels[value]||value||'未知'); }
const short=value=>value?String(value).slice(0,8):'—';
const time=value=>value?new Date(value*1000).toLocaleString('zh-CN',{month:'2-digit',day:'2-digit',hour:'2-digit',minute:'2-digit',hour12:false}):'—';
const fullTime=value=>value?new Date(value*1000).toLocaleString('zh-CN',{hour12:false}):'—';
const state={snapshot:null,runtime:null,details:new Map(),view:'progress',filter:'all',agentFilter:'all',agentPeer:'',refreshing:false,selected:null,cursor:0,events:0,eventsLoading:false,detailLoading:false,detailVersion:0,actionBusy:false,verificationBusy:false,detailObserved:0};
let access='';
try { access=new URLSearchParams(location.hash.slice(1)).get('access')||sessionStorage.getItem('hmesh.panel.access')||''; if(access)sessionStorage.setItem('hmesh.panel.access',access); } catch { access=new URLSearchParams(location.hash.slice(1)).get('access')||''; }
if(location.hash)history.replaceState(null,'',location.pathname);
function gate() { $('#access-gate').hidden=false; $('#app').hidden=true; $('#sidebar-agents').hidden=true; $('#sync-state').textContent='需要访问链接'; }
async function api(path, options={}) {
  if(options.method&&options.method!=='GET'&&path!=='/panel/stop'&&!canWrite())throw Object.assign(Error('面板处于只读模式，请查看运行版本与升级步骤。'),{code:'PANEL_READ_ONLY',submission_attempted:false});
  const response=await fetch('/api'+path,{...options,credentials:'omit',redirect:'error',headers:{Authorization:`Bearer ${access}`,...(options.body?{'content-type':'application/json'}:{})},signal:options.signal??AbortSignal.timeout(20000)});
  if(response.status===401){gate();throw Error('访问令牌已失效，请从启动终端重新打开链接。');}
  const body=await response.json();
  if(!response.ok)throw Object.assign(Error(body.error?.code||`HTTP ${response.status}`),body.error||{},{preflight:body.preflight});
  return body;
}
function unwrap(r) { if(r?.error)throw Object.assign(Error(r.error.code),r.error); return r?.data; }
function data(key,fallback=[]) { return state.snapshot?.[key]?.data??fallback; }
function canWrite(){return ['full','compatible'].includes(state.runtime?.mode)&&state.runtime.capabilities?.task_workflow===true&&state.runtime.capabilities?.task_preflight===true;}
function hasDevelopment(){return state.runtime?.capabilities?.development_workflows===true&&canWrite();}
function nodeName(id){const local=data('node',{}).node;return local?.node_id===id?`${local.display_name}（本机）`:data('peers').find(p=>p.card.node_id===id)?.card.display_name||short(id);}
function expectedArtifacts(task){return Array.isArray(task.request?.expected_artifacts)?task.request.expected_artifacts:[];}
function acceptance(task,response=state.details.get(task.task_id)?.response){
  const cached=data('tasks',{}).acceptance?.[task.task_id];
  const detail=state.details.get(task.task_id);
  if(cached&&(!response||(cached.observed_at||0)>(response.observed_at||0)))return {...cached,cached:cached.cached??task._direction==='outbound'};
  const records=response?.verification?.data;
  if(Array.isArray(records)){
    const current=records.filter(v=>!v.attempt_id||v.attempt_id===task.last_attempt_id),latest=new Map();
    const frozen=current.filter(v=>v.frozen_contract===true).at(-1);
    if(frozen)return {state:frozen.passed?'passed':'failed',observed_at:response.observed_at||detail?.observed_at,cached:task._direction==='outbound'};
    for(const v of current)latest.set(v.artifact?.name,v);
    const paths=expectedArtifacts(task),relevant=paths.length?paths.map(p=>latest.get(p)):[...latest.values()];
    const result=relevant.some(v=>v?.passed===false)?'failed':relevant.length&&relevant.every(v=>v?.passed===true)?'passed':paths.length?'pending':'not_required';
    return {state:result,observed_at:response.observed_at||detail?.observed_at,cached:task._direction==='outbound'};
  }
  if(response?.verification?.error)return {state:'unknown',cached:task._direction==='outbound'};
  return {state:expectedArtifacts(task).length?'pending':task.request?'not_required':'unknown',unread:true,cached:task._direction==='outbound'};
}
function acceptanceBadge(task,response){const result=acceptance(task,response),names={passed:'核验通过',failed:'核验失败',pending:'待验收',not_required:'未设置工件验收',restricted:'未授权查看核验结论',unknown:'核验状态未知'},b=el('span',`badge acceptance-state ${result.state==='passed'?'good':result.state==='failed'?'bad':['pending','unknown'].includes(result.state)?'warn':''}`,names[result.state]||names.unknown);b.dataset.state=result.state;b.title=result.unread?'尚未读取核验结果':`${result.cached?'远端最近观察；':''}${result.observed_at?fullTime(result.observed_at):'无当前核验证据'}`;return b;}
let runtimeKey='',pendingNotificationIds=null;
function renderRuntime(){
  if(!state.snapshot&&!state.runtime)return;
  const r=state.runtime,key=JSON.stringify(r);if(runtimeKey===key)return;runtimeKey=key;
  const box=$('#runtime-summary');box.dataset.mode=r?.mode||'read_only';box.dataset.alert=String(!r||r.mode!=='full'||!!r.upgrade?.required);
  if(!r){box.replaceChildren(el('strong','','运行能力暂不可读取 · 只读模式'),el('p','form-note','可以查看已有状态和关闭本次面板。恢复连接后刷新，不会自动升级或启动模型。'));}
  else if(r.mode==='restore_review'){
    box.replaceChildren(
      el('strong','','备份恢复待核对'),
      el('p','form-note','在节点本机运行 hmesh backup review，核对备份后的配对和共享变更。'),
      meta([['待核对任务',r.restore_review.tasks_to_reconcile],['待核对会话',r.restore_review.sessions_to_reconcile],['待核对工作流',r.restore_review.workflows_to_reconcile]])
    );
  }
  else if(r.mode==='maintenance'){
    box.replaceChildren(
      el('strong','','节点维护中'),
      el('p','form-note','新委派、审批和队列启动已暂停。原执行记录仍可查看。本机使用 hmesh maintenance status 核对排空状态，确认运行包后显式恢复。'),
      meta([['Daemon',`PID ${r.daemon.pid} / schema ${r.daemon.schema_version}`],['构建校验值',r.daemon.build_sha256||'未报告']])
    );
  }
  else{
    box.replaceChildren(el('strong','',r.mode==='full'?'运行版本与能力':r.mode==='compatible'?'兼容模式 · 基础任务管理':(r.daemon?.running?'只读模式 · 现有 Daemon 保持运行':'只读模式 · Daemon 不可达')),meta([['CLI',`${r.cli_version} / schema ${r.cli_schema_version}`],['Daemon',r.daemon?.running?`${r.daemon.version||"版本未报告"} / PID ${r.daemon.pid} / schema ${r.daemon.schema_version}`:'当前不可达'],['当前能力',canWrite()?'任务预检、审批与核验可用':'只读观察；提交、审批与其他写操作已停用']]));
    if(r.upgrade?.required){const details=el('details'),summary=el('summary','','查看显式升级步骤'),list=el('ol');for(const step of r.upgrade.steps||[])list.append(el('li','',step));details.append(summary,list,el('p','form-note','不会自动停止、迁移或重启现有 Daemon。'));box.append(details);}
  }
  for(const id of ['new-task','new-agent'])$('#'+id).disabled=!canWrite();
  applySections();
  if($('#save-task-template'))$('#save-task-template').hidden=!hasDevelopment();
}
function allTasks() {
  const rows=data('tasks',{}), tasks=new Map();
  for(const t of rows.submitted||[])tasks.set(t.task_id,{...t.last_observed,task_id:t.task_id,target_node_id:t.peer_id,_source_session_id:t.source_session_id,_request_id:t.request_id,_observed:t.last_observed_at,_direction:'outbound',status:t.last_observed?.status||'UNCONFIRMED'});
  for(const t of rows.executions||[])tasks.set(t.task_id,{...tasks.get(t.task_id),...t,_direction:'local'});
  for(const [id,task]of tasks){const latest=state.details.get(id)?.task;if(latest&&(latest.updated_at||0)>=(task.updated_at||0))tasks.set(id,{...task,...latest});}
  return [...tasks.values()].sort((a,b)=>(b.created_at||0)-(a.created_at||0));
}
let toastTimer;
function toast(message) { clearTimeout(toastTimer); $('#toast').textContent=message; $('#toast').hidden=false; toastTimer=setTimeout(()=>$('#toast').hidden=true,6500); }
const pages={sessions:['sessions'],inbox:['inbox'],progress:['progress'],tasks:['tasks'],agents:['agents'],nodes:['nodes'],settings:['startup','operations','services'],'legacy-agents':['agents'],'legacy-tasks':['legacy-task-tools','development']};
const pageNames={sessions:['旧版会话与草稿','查看原有会话并复制未发送的草稿。'],inbox:['工作待办','查看这台电脑可以处理的审批、工具授权和工件验收。'],progress:['运行与进展','查看本机和配对电脑上的执行状态、回复和原请求回执。'],tasks:['任务记录','搜索已有委派，查看原任务回执和工件。'],agents:['Agent 接入','连接本机 Agent、配置接单，并查看配对电脑开放的 Agent。'],nodes:['电脑与授权','管理配对、Agent 使用范围和接单审批。'],settings:['高级设置','管理本机服务、诊断和旧版面板功能。'],'legacy-agents':['模型服务与 Agent 管理','管理已登记 Agent 的模型服务和历史配置。'],'legacy-tasks':['旧版委派与工作流','管理原有的任务模板、工作流和面板委派。']};
function shownSections(name=state.view){return (pages[name]||[]).filter(part=>!['development','operations'].includes(part)||hasDevelopment());}
// The development part of the current page: 'development' (templates and
// workflows) on tasks, 'operations' (diagnostics and usage) on settings.
function devPart(){return shownSections().find(part=>['development','operations'].includes(part))||null;}
function applySections(){const shown=shownSections();for(const view of document.querySelectorAll('.view'))view.hidden=!shown.includes(view.id.replace(/-view$/,''));}
function showView(name) {
  if(!pageNames[name])return;
  state.view=name;$('#app').dataset.page=name;document.body.dataset.panelView=name;
  const nav=name==='tasks'?'progress':name;
  for(const b of document.querySelectorAll('[data-view]')){b.classList.toggle('selected',b.dataset.view===nav);b.setAttribute('aria-current',b.dataset.view===nav?'page':'false');}
  $('#sidebar-directory').hidden=name!=='sessions';
  $('#new-session').hidden=name!=='sessions';
  $('#pending-submission').hidden=name!=='legacy-tasks';
  $('#development-pending').hidden=!['legacy-tasks','settings'].includes(name);
  applySections();
  $('#page-title').textContent=pageNames[name][0];$('#breadcrumb').textContent=pageNames[name][0];$('#page-description').textContent=pageNames[name][1];
  render();
  if(name!=='sessions')$('#new-session')?.classList.remove('selected');
  if(name==='sessions'&&typeof sessionsShown==='function')sessionsShown();
  if(['agents','legacy-agents'].includes(name)&&typeof loadAgentDirectory==='function')loadAgentDirectory();
  if(name==='agents')refreshAgentOnboarding();
  if(name==='inbox'&&typeof refreshInbox==='function')refreshInbox();
  if(name==='progress'&&typeof refreshProgress==='function')refreshProgress(true);
  if(name==='settings')loadStartupSettings();
}
function renderPending() {
  const localTasks=allTasks().filter(t=>t._direction==='local');
  const pending=localTasks.filter(t=>t.status==='PENDING_APPROVAL').length;
  document.title=`${pending?`(${pending} 待审批) `:''}HarnessMesh · 本机控制台`;
  const inbox=$('#approval-inbox');inbox.replaceChildren();
  if(pending){const text=el('div');text.append(el('strong','',`${pending} 个本机待审批任务`),el('p','form-note',canWrite()?'先检查来源、目标与工件声明。批准后才会调用模型。':'当前面板只读，请在执行端本机 CLI 审阅；原任务保持待批。'));inbox.append(text,button(`审阅本机待审批（${pending}）`,'button secondary',()=>showView('inbox')));}
  inbox.hidden=!pending;
  const ids=new Set(localTasks.filter(t=>t.status==='PENDING_APPROVAL').map(t=>t.task_id));
  if(pendingNotificationIds&&document.hidden&&typeof Notification!=='undefined'&&Notification.permission==='granted'&&[...ids].some(id=>!pendingNotificationIds.has(id)))try{new Notification('HarnessMesh 本机待审批',{body:`${pending} 个任务等待本机 owner 审阅。`,tag:'hmesh-pending'});}catch{}
  pendingNotificationIds=ids;
}
function queueReason(waiting){
  const reason=({global_limit:'等待全局执行名额',project_limit:'等待项目执行名额',agent_limit:'等待 Agent 执行名额',shared_workspace:'等待共享工作目录',workspace_recovery:'等待 owner 确认原进程已停止',ready:'等待调度'})[waiting.reason]||waiting.reason;
  const blocker=waiting.workspace_blocker;
  return blocker?`${reason} · ${blocker.session_id?'会话 ':''}${short(blocker.session_id||blocker.task_id)} 自 ${time(blocker.started_at)} 占用`:reason;
}
function table(tasks) {
  if(!tasks.length)return empty('这里暂时没有任务','任务开始后，执行状态和事件会显示在这里。');
  const t=el('table','task-table'),head=el('thead'),tr=el('tr');for(const text of ['任务 / 项目','执行 / 工件验收','创建时间'])tr.append(el('th','',text));head.append(tr);const body=el('tbody');
  for(const task of tasks){const row=el('tr'),title=el('td');row.dataset.taskId=task.task_id;const b=button(task.request?.goal||'提交结果尚未确认','task-title',()=>openTask(task));b.title=task.request?.goal||task.task_id;title.append(b,el('div','task-sub',`${short(task.task_id)} · ${task.project_id||'—'} · ${task._direction==='local'?'本机执行':'发出 · 缓存'}`));const status=el('td','task-result');status.append(badge(task.status));if(task.status==='SUCCEEDED')status.append(acceptanceBadge(task));if(task.status==='PENDING_APPROVAL')status.append(el('div','queue-note',task._direction==='local'?'等待本机 owner 审阅':`等待 ${nodeName(task.target_node_id)} 审批`));const waiting=data('queue',{}).waiting?.find(w=>w.task_id===task.task_id);if(waiting)status.append(el('div','queue-note',queueReason(waiting)));row.append(title,status,el('td','task-time',time(task.created_at)));body.append(row);}t.append(head,body);return t;
}
function renderTasks() {
  const query=$('#task-search').value.trim().toLowerCase();
  const tasks=allTasks().filter(t=>{
    const check=acceptance(t).state;
    const matches=state.filter==='all'||(state.filter==='pending'&&t._direction==='local'&&t.status==='PENDING_APPROVAL')||(state.filter==='active'&&active.has(t.status))||(state.filter==='acceptance'&&t.status==='SUCCEEDED'&&['pending','unknown'].includes(check))||(state.filter==='attention'&&(['FAILED','UNKNOWN','WAITING_INPUT','UNCONFIRMED'].includes(t.status)||check==='failed'));
    return matches&&(!query||[t.task_id,t.project_id,t.request?.goal,t.agent_id].some(v=>String(v||'').toLowerCase().includes(query)));
  });
  $('#task-list').replaceChildren(table(tasks));
  for(const b of document.querySelectorAll('[data-filter]'))b.classList.toggle('selected',b.dataset.filter===state.filter);
}
function meta(pairs) { const dl=el('dl','entity-meta');for(const [key,value]of pairs)dl.append(el('dt','',key),el('dd','',value??'—'));return dl; }
// A newer peer may publish an additional catalog product over the ACP wire
// family. Use its display note for identity, keeping runtime behavior keyed
// to the wire family on the actual Agent card.
function agentProduct(node,agentId,family){
  const note=node?.agent_kinds?.find(item=>item.agent_id===agentId);
  return note||{kind:family,label:productName(family)};
}
function agentCard(agent,node,retired=false,legacy=false) {
  const remote=!node.local,ready=!retired&&sessionReady(node,agent);
  const discoveryOnly=agent.availability==='discover_only';
  const card=el('article','entity-card'),top=el('div','entity-top'),title=el('div');
  const name=el('h3','entity-name directory-name',agent.name);
  const product=agentProduct(node,agent.agent_id,agent.harness);
  name.prepend(productIcon(product.kind));
  card.dataset.ownerNode=node.node_id;
  card.dataset.agentSearch=[agent.name,product.label,node.name,...(agent.project_ids||[])].join(' ');
  card.dataset.agentKey=node.node_id+'/'+agent.agent_id;
  card.dataset.agentName=agent.name;
  card.dataset.agentKind=product.kind;
  card.dataset.agentNode=node.name;
  card.dataset.agentStatus=discoveryOnly?'仅可发现':remote&&!node.reachable?'电脑不可达':ready?'可接收请求':'待授权或验证';
  card.dataset.agentTone=ready&&!discoveryOnly?'ready':remote&&!node.reachable?'attention':'';
  title.append(name,el('div','entity-harness',product.label+' · '+node.name+(node.local?'（本机）':'')));
  top.append(title,discoveryOnly?el('span','badge','仅可发现'):badge(remote&&!node.reachable?'unreachable':agent.availability));
  const service=agent.service_configured?'单独配置':({configured:'用它自己的登录（已配好）',not_configured:'用它自己的登录（没检测到）'}[agent.own_login]||'用它自己的登录');
  card.append(top,meta(discoveryOnly?[
    ['项目',agent.project_ids?.join(' / ')],['会话','需要执行端开放使用权'],
  ]:[
    ['项目',agent.project_ids?.join(' / ')],
    ['可用状态',ready?'可接收请求':remote&&!node.reachable?'等待电脑上线':'请检查使用授权'],
    ['ACP 检查',agent.probe?.protocol_probe==='acp_initialize_passed'?'已通过':'未通过'],
    ['任务委派',agent.probe?.managed_run==='passed'?'已通过运行验证':'未报告验证通过'],
    ...(legacy?[['版本',agent.probe?.version||'—'],['模型服务',remote?'由对方电脑管理':service],['默认模型',agent.default_model||'—']]:[])
  ]));
  if(legacy)card.append(el('div','entity-id',agent.agent_id));
  const actions=el('div','entity-actions');
  if(legacy&&!retired){
    const start=button('开会话','button secondary',()=>startNew(node.node_id,agent.agent_id));
    start.disabled=!ready||!canWrite();
    start.title=ready?`使用 ${node.name} 上的 ${agent.name} 开会话`:'当前无法在这台电脑上开会话';
    actions.append(start);
  }
  if(legacy&&node.local&&!retired&&nativePanelControls())actions.append(button('接单与默认项目','button secondary',()=>openNativeAgentSettings(agent)));
  if(legacy&&node.local&&canWrite()){
    if(!retired&&state.runtime?.capabilities?.agent_settings===true)actions.append(button('模型服务','button secondary',()=>openService(agent,product.kind)));
    actions.append(button(retired?'恢复 Agent':'退役 Agent','button secondary',()=>act('agents',agent.agent_id,retired?'restore':'retire',retired?'恢复 Agent？':'退役 Agent？',`${agent.name}
${retired?'恢复后需通过 CLI 显式重新验证模型；不会自动调用模型。':'有未结束任务时服务端会拒绝退役。历史任务会保留。'}`)));
  }
  if(actions.childElementCount)card.append(actions);
  return card;
}
function outboundOnly(){return data('node',{}).outbound_only===true;}
function openAgentDirectory(peerId='',legacy=false){
  state.agentPeer=peerId;state.agentFilter=peerId?'paired':legacy?'all':'active';
  $('#agent-search').value='';
  showView(legacy?'legacy-agents':'agents');
}
async function readRegistryDirectory(){
  // Daemons without the merged session directory still expose each peer's
  // Agent registry. These read-only cards cannot be used as session targets.
  const peers=data('peers').filter(peer=>peer.status==='trusted'&&peer.node_connectivity!=='outbound_only');
  return Promise.all(peers.map(async peer=>{
    const node={node_id:peer.card.node_id,name:peer.card.display_name,local:false,directoryOnly:true};
    try{
      const agents=unwrap(await api('/peers/'+node.node_id+'/agents'));
      return {...node,reachable:true,agents};
    }catch{
      return {...node,reachable:false,agents:[]};
    }
  }));
}
const agentSelection={active:'',paired:'',detachResult:null};
function renderAgents() {
  const legacy=state.view==='legacy-agents';
  const guided=!legacy&&guidedOnboardingAvailable();
  $('#new-agent').hidden=!guided;
  $('#agent-search-box').hidden=!guided;
  if(!guided){
    $('#agent-connection-note').hidden=true;
    if($('#agent-picker').open)$('#agent-picker').close();
  }
  const note=$('#outbound-note');note.hidden=!outboundOnly();note.textContent=outboundOnly()?'这台电脑只用 MCP 调用别的电脑上的 Agent，不对外开放，配对的电脑用不了这里的 Agent。要分享本机 Agent，在终端运行 hmesh setup --full。':'';
  const filter=guided&&['all','retired'].includes(state.agentFilter)?'active':state.agentFilter;
  const retired=filter==='retired';
  // The overview includes retired Agents and can still be read when the
  // session directory is unavailable, for example during a daemon upgrade.
  const owner=data('node',{}).node;
  const local=conv.nodes.find(node=>node.local)||{local:true,reachable:false,node_id:owner?.node_id||'',name:owner?.display_name||'本机'};
  const peers=conv.nodes.filter(node=>!node.local);
  const chooser=$('#agent-peer');
  chooser.hidden=filter!=='paired'||(!state.agentPeer&&peers.length<2);
  if(!chooser.hidden){
    const select=chooser.querySelector('select');
    select.replaceChildren(new Option('全部已配对电脑',''),...peers.map(node=>new Option(node.name,node.node_id)));
    if(state.agentPeer&&!peers.some(node=>node.node_id===state.agentPeer))select.add(new Option(nodeName(state.agentPeer),state.agentPeer));
    select.value=state.agentPeer;
  }
  const cards=[];
  const localGuides=guided&&filter==='active';
  if(filter!=='paired'){
    if(!localGuides){
      for(const agent of data(retired?'retired':'agents'))cards.push(agentCard(agent,local,retired,legacy));
    }else cards.push(...guidedAgentCards(data('agents')));
  }
  if(filter==='all'||filter==='paired'){
    for(const node of peers){
      if(state.agentPeer&&node.node_id!==state.agentPeer)continue;
      for(const agent of node.agents)cards.push(agentCard(agent,node,false,legacy));
      if(!node.reachable&&!node.agents.length)cards.push(empty(node.name+' 暂不可达','恢复连接后可以查看这台电脑的 Agent。'));
    }
  }
  const query=guided?$('#agent-search').value.trim().toLowerCase():'';
  const visible=cards.filter(card=>!query||(card.dataset.agentSearch||card.textContent).toLowerCase().includes(query));
  const inspectable=guided?visible.filter(card=>card.dataset.agentKey):[];
  $('#new-agent').hidden=!guided||(filter==='active'&&!query&&(!cards.length||!!agentSelection.detachResult));
  renderAgentInspector(inspectable,filter,!!query,guided);
  const other=inspectable.length?visible.filter(card=>!card.dataset.agentKey):visible;
  const fallback=$('#agent-cards');
  fallback.hidden=guided&&!other.length;
  syncAgentCards(fallback,fallback.hidden?[]:other.length?other:[
    empty(query?'没有匹配的 Agent':retired?'没有已退役 Agent':filter==='paired'?'该范围内没有可见的 Agent':'还没有已接入的 Agent',
      query||retired||filter==='paired'?'':'点「接入 Agent」选择本机客户端。')
  ]);
  for(const b of document.querySelectorAll('[data-agent-filter]')){
    const selected=b.dataset.agentFilter===filter;
    b.hidden=guided&&['all','retired'].includes(b.dataset.agentFilter);
    b.classList.toggle('selected',selected);b.setAttribute('aria-pressed',String(selected));
  }
}
function renderAgentInspector(cards,scope,searching,guided){
  const panel=$('#agent-inspector'),list=$('#agent-inspector-list'),detail=$('#agent-inspector-detail');
  panel.hidden=!guided;
  if(!guided){
    syncAgentCards(list,[]);
    syncAgentCards(detail,[]);
    showAgentGuide();
    return;
  }
  const result=scope==='active'&&!searching?agentSelection.detachResult:null;
  if(!cards.length){
    const local=scope==='active';
    const message=searching?'没有匹配的 Agent':local?'暂无本机 Agent':'暂无可用的远端 Agent';
    const heading=searching?message:local?'还没有接入 Agent':message;
    const emptyDetail=el('div','agent-inspector-empty');
    if(local&&!searching)emptyDetail.append(icon('bot'));
    emptyDetail.append(el('h2','',heading));
    if(searching)emptyDetail.append(el('p','','清除搜索词可查看这个范围内的 Agent。'));
    else if(local){
      emptyDetail.append(el('p','','选择本机客户端后，可以配置发起委派或接收委派。'));
      const add=button('接入 Agent','button',toggleAgentPicker);
      add.disabled=!canWrite();
      emptyDetail.append(add);
    }else emptyDetail.append(el('p','','配对电脑开放的 Agent 会显示在这里。'));
    syncAgentCards(list,[el('p','agent-inspector-list-note',message)]);
    syncAgentCards(detail,[result?agentDetachResult(result):emptyDetail]);
    showAgentGuide();
    return;
  }
  const chosen=cards.find(card=>card.dataset.agentKey===agentSelection[scope])||cards[0];
  if(!searching&&chosen)agentSelection[scope]=chosen.dataset.agentKey;
  const previous=new Map([...list.children].map(row=>[row.dataset.agentKey,row]));
  const rows=cards.map(card=>{
    const {agentKey,agentName,agentKind,agentNode,agentStatus,agentTone}=card.dataset;
    const row=previous.get(agentKey)||button('','agent-inspector-item',()=>{
      agentSelection[scope]=agentKey;
      agentSelection.detachResult=null;
      renderAgents();
    });
    row.dataset.agentKey=agentKey;
    row.dataset.agentKind=agentKind;
    if(card===chosen&&!result)row.setAttribute('aria-current','true');
    else row.removeAttribute('aria-current');
    const signature=JSON.stringify([agentName,agentKind,agentNode,agentStatus,agentTone]);
    if(row.dataset.signature!==signature){
      const text=el('span','agent-inspector-labels');
      const name=el('strong','',agentName);
      name.title=agentName;
      const status=el('span','guide-card-state',agentStatus);
      status.dataset.tone=agentTone||'';
      text.append(name,status);
      if(agentNode)text.append(el('small','',agentNode));
      row.replaceChildren(productIcon(agentKind),text);
      row.dataset.signature=signature;
    }
    return row;
  });
  syncAgentCards(list,rows);
  syncAgentCards(detail,result?[agentDetachResult(result)]:chosen?[chosen]:[]);
  showAgentGuide(result?null:chosen);
}
function syncAgentCards(list,visible){
  // Keep active controls attached while refreshing unrelated cards.
  let position=list.firstElementChild;
  for(const card of visible){
    if(position===card)position=position.nextElementSibling;
    else list.insertBefore(card,position);
  }
  const keep=new Set(visible);
  for(const card of [...list.children])if(!keep.has(card))card.remove();
}
function isActive(row) { return row.enabled&&row.expires_at>Date.now()/1000; }
function renderServices() {
  const rows=data('services').filter(s=>$('#show-inactive').checked||isActive(s));
  $('#service-list').replaceChildren(...(rows.length?rows.map(s=>{
    const card=el('article','entity-card'),top=el('div','entity-top');top.append(el('h3','entity-name',s.name||short(s.id)),badge(s.status?.state));
    card.append(top,meta([['项目',s.project_id],['进程',`${labels[s.status?.process]||s.status?.process||'—'}${s.status?.pid?` · PID ${s.status.pid}`:''}`],['HTTP 健康',labels[s.status?.http_health]||s.status?.http_health||'—'],['Revision / 启动',`${s.revision} / ${s.status?.starts??0}`],['租约截止',fullTime(s.expires_at)]]),el('div','entity-id',s.id));
    const actions=el('div','entity-actions'),restart=button('重启服务','button secondary',()=>act('services',s.id,'restart','重启这个服务？',`${s.name}\n将停止并重启该服务的受管进程。`));restart.disabled=!canWrite()||!isActive(s)||!s.managed;const revoke=button('撤销服务','button secondary',()=>act('services',s.id,'revoke','撤销这个服务？',`${s.name}\n将关闭服务访问，并停止它的受管进程。`));revoke.disabled=!canWrite()||!isActive(s);actions.append(restart,revoke);card.append(actions);return card;
  }):[empty('当前没有有效服务','可显示历史记录，或通过 CLI 发布受管服务。')]));
  const connections=[...data('connections').map(r=>({...r,_kind:'连接'})),...data('tunnels').map(r=>({...r,_kind:'隧道'}))].filter(s=>$('#show-inactive').checked||isActive(s));
  $('#connection-list').replaceChildren(...(connections.length?connections.map(c=>{const row=el('div','connection-row'),name=el('div');name.append(el('strong','',c.name||`${c._kind} ${short(c.id)}`),el('div','mono',c.id));row.append(name,el('div','mono',c.status?.endpoint||c.project_id||c._kind),badge(c.status?.state));return row;}):[empty('没有有效的转发连接或隧道')]));
}
const peerAccessLabels = {auto: '自动开始', confirm: '本机确认'};
const agentGrantLabels = {private: '私有', discover: '可发现', use: '可使用'};
const agentGrantReasons = {peer_untrusted: '配对已失效', agent_retired: 'Agent 已退役', project_unavailable: '项目未共享或已隐藏', project_changed: '项目目录已变更'};

async function openAgentAccess(peer) {
  const dialog = $('#agent-access-dialog');
  const endpoint = '/peers/' + peer.card.node_id + '/agent-access';
  const content = el('div');
  const status = el('p', 'form-note', '正在读取权限…');
  status.setAttribute('role', 'status');
  $('#agent-access-peer').textContent = '授权给 ' + peer.card.display_name;
  $('#agent-access-content').replaceChildren(content);
  const loading = el('div', 'service-fields');
  loading.append(status);
  content.append(loading);
  dialog.showModal();
  try {
    const [grants, projects] = await Promise.all([api(endpoint).then(unwrap), api('/projects').then(unwrap)]);
    if (!content.isConnected || !dialog.open) return;
    const agents = new Map(data('agents').map(agent => [agent.agent_id, agent]));
    for (const grant of grants) {
      if (!agents.has(grant.agent_id)) agents.set(grant.agent_id, {name: grant.agent_name, project_ids: []});
    }
    if (!agents.size) {
      status.textContent = '本机还没有已登记的 Agent。';
      return;
    }
    const form = el('form');
    const fields = el('div', 'service-fields');
    const grid = el('div', 'form-grid');
    const option = (value, label) => Object.assign(el('option', '', label), {value});
    const select = (name, label, parent) => {
      const control = Object.assign(el('select'), {name, id: 'agent-grant-' + name});
      const title = Object.assign(el('label', '', label), {htmlFor: control.id});
      const field = el('div', 'form-label');
      field.append(title, control);
      parent.append(field);
      return control;
    };
    const agent = select('agent', 'Agent', grid);
    const project = select('project', '项目', grid);
    fields.append(grid);
    const mode = select('mode', '权限', fields);
    agent.append(...[...agents].map(([id, entry]) => option(id, entry.name)));
    mode.append(...Object.entries(agentGrantLabels).map(([value, label]) => option(value, label)));
    fields.append(el('p', 'form-note', '可发现允许查看 Agent 和项目。可使用允许派活，实际开始仍按这台电脑的审批设置。'), status);
    const footer = el('div', 'service-footer');
    const save = Object.assign(el('button', 'button', '保存权限'), {type: 'submit'});
    footer.append(save);
    form.append(fields, footer);
    content.replaceChildren(form);

    function showGrant() {
      const grant = grants.find(item => item.agent_id === agent.value && item.project_id === project.value);
      mode.value = grant?.mode || 'private';
      status.textContent = !grant ? '当前权限为私有。' : `${grant.source === 'migration' ? '升级保留' : '本机授权'} · ${grant.effective ? '当前有效' : (agentGrantReasons[grant.reason] || '当前无效')}`;
      save.disabled = !project.value || !canWrite();
    }
    function showProjects() {
      const ids = new Set(agents.get(agent.value).project_ids || []);
      for (const entry of projects) if (entry.shared && !entry.hidden) ids.add(entry.project_id);
      for (const grant of grants) if (grant.agent_id === agent.value) ids.add(grant.project_id);
      project.replaceChildren(...[...ids].map(id => option(id, id)));
      showGrant();
    }
    agent.addEventListener('change', showProjects);
    project.addEventListener('change', showGrant);
    form.addEventListener('submit', async event => {
      event.preventDefault();
      if (save.disabled) return;
      const grant = {agent_id: agent.value, project_id: project.value, mode: mode.value};
      for (const field of [agent, project, mode, save]) field.disabled = true;
      try {
        unwrap(await api(endpoint, {method: 'POST', body: JSON.stringify(grant)}));
        if (content.isConnected && dialog.open) dialog.close();
        toast('Agent 权限已保存。');
        await refresh();
      } catch (error) {
        status.textContent = '保存未确认：' + error.message;
      } finally {
        for (const field of [agent, project, mode, save]) field.disabled = false;
      }
    });
    showProjects();
  } catch (error) {
    status.textContent = '读取权限失败：' + error.message;
  }
}

const deviceGrantLabels={enabled:'已授权',disabled:'未授权',ungranted:'未授权',legacy:'旧版授权'};
const deviceGrantWrites=new Set();
function deviceGrantsReady(){
  return state.runtime?.daemon?.api_features?.includes('device-grants-v1');
}
function settingsRow(label,...controls){
  const row=el('div','settings-row'),actions=el('div','settings-actions');
  actions.append(...controls);row.append(el('span','settings-label',label),actions);
  return row;
}
function settingsSwitch(label,enabled,status,action){
  const control=el('span','settings-switch');
  const value=el('span','settings-switch-value',status);
  const toggle=button('','settings-toggle',()=>action(toggle));
  toggle.type='button';toggle.setAttribute('role','switch');toggle.setAttribute('aria-label',label);
  toggle.setAttribute('aria-checked',String(enabled));toggle.disabled=!canWrite();
  control.append(value,toggle);
  return control;
}
function peerGrantControl(peer){
  const {node_id:id,display_name:name}=peer.card;
  const control=settingsSwitch(name+' 的任务与会话授权',false,'',toggle=>changeDeviceGrant(peer,toggle));
  const toggle=control.querySelector('button');toggle.dataset.deviceGrantPeer=id;
  displayDeviceGrant(toggle,peer);
  return control;
}
function displayDeviceGrant(toggle,peer){
  const grant=peer.device_grant;
  toggle.previousElementSibling.textContent=deviceGrantLabels[grant]||'暂不可用';
  toggle.setAttribute('aria-checked',String(grant==='enabled'||grant==='legacy'));
  toggle.disabled=!canWrite()||!Object.hasOwn(deviceGrantLabels,grant)||deviceGrantWrites.has(peer.card.node_id);
}
async function changeDeviceGrant(peer,toggle){
  const {node_id:id,display_name:name}=peer.card;
  if(deviceGrantWrites.has(id)||!canWrite())return;
  const enabled=toggle.getAttribute('aria-checked')!=='true';
  deviceGrantWrites.add(id);
  function sync(){
    const current=data('peers').find(item=>item.card.node_id===id)||peer;
    document.querySelectorAll('[data-device-grant-peer]').forEach(control=>{
      if(control.dataset.deviceGrantPeer===id)displayDeviceGrant(control,current);
    });
  }
  sync();
  const release=await claimAction();
  try{
    const saved=unwrap(await api('/peers/'+id+'/device-grant',{method:'POST',body:JSON.stringify({enabled})}));
    peer.device_grant=saved;
    const current=data('peers').find(item=>item.card.node_id===id);
    if(current)current.device_grant=saved;
    toast(enabled?'已授权 '+name+' 使用任务和会话。':'已关闭 '+name+' 的任务与会话授权。');
    await refresh();
  }catch(error){toast('设备授权未确认。'+problem(error));}
  finally{deviceGrantWrites.delete(id);sync();release();}
}
function peerApprovalControl(peer){
  const control=settingsSwitch(peer.card.display_name+' 的远端任务审批',peer.access==='confirm',peerAccessLabels[peer.access],
    toggle=>changePeerAccess(peer,toggle.getAttribute('aria-checked')==='true'?'auto':'confirm'));
  control.querySelector('button').dataset.peerApproval=peer.card.node_id;
  return control;
}
function peerAccessRow(peer) {
  return settingsRow('远端任务审批',peerApprovalControl(peer));
}
function openDeviceAuthorization(peer){
  const {dialog,content}=nativePanelDialog(peer.card.display_name+' · 设备授权');
  const done=button('完成','button',()=>dialog.close());done.type='button';
  const footer=el('div','settings-actions');footer.append(done);
  content.replaceChildren(settingsRow('任务与会话',peerGrantControl(peer)),peerAccessRow(peer),footer);
}
async function changePeerAccess(peer, mode) {
  const release = await claimAction();
  try {
    const {display_name: name, node_id: id} = peer.card;
    const description = mode === 'auto'
      ? '来自这台电脑、且已获得使用权的新任务和新会话会自动开始。Agent 委派的会话会自动处理工具审批，显式要求审批的任务仍需批准。'
      : '来自这台电脑、且已获得使用权的新任务和新会话会在「工作待办」等待本机确认。';
    if (!await confirmAction('将 ' + name + ' 设为' + peerAccessLabels[mode] + '？', description)) return;
    const saved = unwrap(await api('/peers/' + id + '/access', {
      method: 'POST', body: JSON.stringify({access: mode}),
    }));
    const current = data('peers').find(item => item.card.node_id === id);
    if (current) current.access = saved.access;
    peer.access=saved.access;
    document.querySelectorAll('[data-peer-approval]').forEach(control=>{
      if(control.dataset.peerApproval!==id)return;
      control.setAttribute('aria-checked',String(saved.access==='confirm'));
      control.previousElementSibling.textContent=peerAccessLabels[saved.access];
    });
    if (state.view === 'nodes') renderNodes();
    toast(name + ' 已设为' + peerAccessLabels[saved.access] + '。');
    await refresh();
  } catch (e) {
    toast('访问模式未确认：' + e.message + '。请刷新后检查当前设置。');
  } finally {
    release();
  }
}
function renderNodes() {
  if(typeof renderPairing==='function')renderPairing();
  const pairing=typeof pairingReady==='function'&&pairingReady();
  const peers=data('peers').filter(peer=>peer.status==='trusted');
  const cards=peers.map(peer=>{
    const calls=peer.node_connectivity==='outbound_only';
    const card=el('article','entity-card paired-card'),top=el('div','entity-top');
    const identity=el('div','paired-identity'),name=el('div');
    name.append(el('h3','entity-name',peer.card.display_name),el('p','paired-endpoint mono',calls?'仅发起连接':peer.card.endpoint));
    identity.append(icon('monitor'),name);
    const flags=el('div','paired-flags');
    flags.append(badge(peer.status),badge(peer.node_connectivity));
    top.append(identity,flags);
    const inventory=el('div','paired-inventory');
    if(calls)inventory.append(el('p','muted','这台电脑通过 MCP 调用已配对的 Agent。'));
    else{
      inventory.append(meta([['可见 Agent',peer.visible_agent_count],['可运行 Agent',peer.runnable_agent_count]]));
      if(!peer.registry_readable)inventory.append(el('p','muted','暂未读取到 Agent 列表'));
    }
    const details=el('details','paired-record');
    details.append(el('summary','','节点标识'),el('p','mono',peer.card.node_id));
    const view=button('查看远端 Agent','button secondary',()=>openAgentDirectory(peer.card.node_id));
    const actions=el('div','paired-actions');actions.append(details);
    if(!calls)actions.append(view);
    if(nativePanelControls())actions.append(
      button('发现与连通性','button secondary',()=>openNativePeerSettings(peer)),
      button('会话共享','button secondary',()=>openSessionShares(peer)));
    if(deviceGrantsReady()){
      actions.append(button('管理授权','button secondary',()=>openDeviceAuthorization(peer)));
    }else if(state.runtime?.daemon?.api_features?.includes('agent-project-access-v1')){
      actions.append(button('本机 Agent 权限','button secondary',()=>openAgentAccess(peer)));
    }
    const unpair=button('解除配对','button secondary paired-revoke',()=>act(
      'peers',peer.card.node_id,'revoke',`解除与 ${peer.card.display_name} 的配对？`,
      '这台电脑将失去对本机的访问权限。它在本机打开的会话会关闭，本机历史记录仍可查阅。以后互相调用需要重新配对。'
    ));
    unpair.disabled=!canWrite();actions.append(unpair);
    card.append(top,inventory);
    if(Object.hasOwn(peerAccessLabels,peer.access)){
      if(deviceGrantsReady())card.append(settingsRow('任务与会话',el('span','settings-switch-value',deviceGrantLabels[peer.device_grant]||'暂不可用')));
      else card.append(peerAccessRow(peer));
    }
    if(!calls&&typeof peerReachRows==='function')card.append(...peerReachRows(peer));
    if(!calls&&typeof peerAddressRow==='function'&&addressesReady())card.append(peerAddressRow(peer));
    card.append(actions);
    return card;
  });
  // Keep an address being typed, and where, across the periodic redraw.
  const typing=document.activeElement?.classList?.contains('paired-address-input')?document.activeElement:null,caret=typing?.selectionStart;
  $('#node-list').replaceChildren(...(cards.length?cards:[
    pairing?empty('还没有配对的电脑','点击「配对新电脑」开始。'):empty('还没有配对节点','通过 CLI 核对指纹并完成双端配对。')
  ]));
  const input=typing&&$('#node-list .paired-address-input');
  if(input){input.focus();if(caret!=null)input.setSelectionRange(caret,caret);}
}
function render() {
  if(!state.snapshot)return;
  renderRuntime();renderPending();renderAgentSidebar();
  if(state.view==='tasks')renderTasks();if(['agents','legacy-agents'].includes(state.view))renderAgents();if(state.view==='settings')renderServices();if(state.view==='nodes')renderNodes();if(typeof renderSessions==='function')renderSessions();
  if(typeof renderWorkflow==='function')renderWorkflow();
  if(typeof renderInbox==='function')renderInbox();
  if(typeof renderProgress==='function')renderProgress();
  if(typeof renderSessionWork==='function')renderSessionWork();
  if(typeof renderDevelopment==='function'&&hasDevelopment())renderDevelopment();else $('#development-pending').replaceChildren();
}
async function refresh() {
  if(state.stopped||state.refreshing||!access)return;state.refreshing=true;$('#refresh').disabled=true;$('#sync-state').textContent='同步中…';
  try {
    const [snapshot,runtime]=await Promise.all([api('/overview'),api('/runtime').then(unwrap).catch(()=>null)]);state.snapshot=snapshot;state.runtime=runtime;if(typeof noteInboxOverviewError==='function')noteInboxOverviewError(null);const node=data('node',{});$('#access-gate').hidden=true;$('#app').hidden=false;
    $('#local-name').textContent=node.node?.display_name||'Daemon 不可读取';$('#local-network').textContent=node.network==='tailscale'?'Tailnet 直连':node.network==='direct'?(node.networks?.every_interface&&(node.networks.trusted||[]).some(t=>t.tailnet)?'局域网直连 · Tailscale':'局域网直连'):node.network?'仅本机回环':'Daemon 不可达';
    const names={node:'本机 Daemon',peers:'配对节点',agents:'Agent',retired:'退役 Agent',tasks:'任务',services:'服务',connections:'连接',tunnels:'隧道'};
    const failures=Object.entries(names).filter(([key])=>state.snapshot[key]?.error);
    const down=failures.length>0&&failures.every(([key])=>state.snapshot[key].error.code==='PEER_UNREACHABLE');
    $('#alerts').replaceChildren(...(failures.length?[el('div','alert',down
      ?'本机 Daemon 没有响应：部分状态来自上次读取，提交、审批和其他写操作已停用；恢复连接后会自动刷新。'
      :`部分状态暂不可读取。${failures.map(([key,name])=>`${name}: ${state.snapshot[key].error.code}`).join('；')}`)]:[]));
    $('#sync-state').textContent=failures.length?'部分数据不可用':'已同步 · 10 秒刷新';$('#last-observed').textContent=`最后观察 ${fullTime(state.snapshot.observed_at)}`;render();
    void refreshAgentOnboarding();
    void loadAgentDirectory();
    if(state.view!=='progress')void refreshProgress();
    if($('#task-dialog').open&&state.selected)await Promise.all([readDetail(state.detailVersion),loadEvents(state.detailVersion)]);
  }catch(e){if(typeof noteInboxOverviewError==='function')noteInboxOverviewError(e);$('#sync-state').textContent='连接中断';$('#alerts').replaceChildren(el('div','alert',`读取失败：${e.message}。页面可能保留上次观察结果，未自动重试任何操作。`));}
  finally{state.refreshing=false;$('#refresh').disabled=false;if(typeof renderInbox==='function')renderInbox();if(state.view==='inbox'&&typeof refreshInbox==='function')refreshInbox();}
}
function confirmAction(title,description,{accept='确认',danger=false}={}) {
  return new Promise(resolve=>{
    const dialog=$('#confirm-dialog'),structured=description instanceof HTMLElement;
    dialog.classList.toggle('structured-confirm',structured);
    dialog.classList.toggle('danger-confirm',danger);
    $('#confirm-accept').textContent=accept;
    $('#confirm-title').textContent=title;
    const body=$('#confirm-description');
    body.replaceChildren(structured?description:el('p','',description));
    let accepted=false;
    const yes=()=>{accepted=true;dialog.close();},no=()=>dialog.close();
    const done=()=>{
      dialog.classList.remove('danger-confirm');
      $('#confirm-accept').textContent='确认';
      $('#confirm-accept').removeEventListener('click',yes);
      $('#confirm-cancel').removeEventListener('click',no);
      resolve(accepted);
    };
    $('#confirm-accept').addEventListener('click',yes);
    $('#confirm-cancel').addEventListener('click',no);
    dialog.addEventListener('close',done,{once:true});
    dialog.showModal();
    body.scrollTop=0;
    $('#confirm-cancel').focus();
  });
}
async function act(kind,id,name,title,description) {
  if(!canWrite())return toast('当前面板只读，请查看运行能力与升级步骤。');
  const release=await claimAction();
  try {
    if(kind==='tasks'&&name==='approve'){const check=unwrap(await api(`/tasks/${id}/preflight`));if(!check.ready)throw Object.assign(Error('执行条件未通过，请检查工件声明与 Agent 配置。'),{code:'TASK_PREFLIGHT_FAILED',preflight:check});}
    if(!await confirmAction(title,description))return;
    if(kind==='tasks'&&name==='approve'){const check=unwrap(await api(`/tasks/${id}/preflight`));if(!check.ready)throw Object.assign(Error('确认期间执行条件已变化，未批准任务。'),{code:'TASK_PREFLIGHT_FAILED',preflight:check});}
    await api(`/${kind}/${id}/${name}`,{method:'POST',body:'{}'});
    toast('操作已提交，正在读取最新状态。');await refresh();if(state.selected&&$('#task-dialog').open)await readDetail(state.detailVersion);
  } catch(e){toast(e.preflight?'执行条件未通过，任务未批准。请查看预检结果。':`操作未确认：${e.message}。先刷新检查状态，请勿重复提交。`);if(e.preflight&&state.selected?.task_id===id){state.lastDetail='';await readDetail(state.detailVersion);}}
  finally{release();}
}
// One owner action at a time. A click while another action is still finishing
// waits for it instead of being dropped.
async function claimAction(){
  while(state.actionBusy)await state.actionDone;
  let release;state.actionBusy=true;state.actionDone=new Promise(resolve=>{release=resolve;});
  return ()=>{state.actionBusy=false;release();};
}
async function openTask(task) {
  state.selected=task;state.cursor=0;state.events=0;const version=++state.detailVersion;
  state.verificationDraft=null;
  state.lastDetail='';state.deferredDetail=null;$('#detail-updates').hidden=true;$('#task-read-error').hidden=true;
  $('#task-detail').replaceChildren(empty('正在读取任务…'));$('#event-list').replaceChildren();$('#event-count').textContent='0 events';$('#load-events').disabled=false;$('#load-events').textContent='加载后续事件';
  if(!$('#task-dialog').open)$('#task-dialog').showModal();
  await Promise.all([readDetail(version),loadEvents(version)]);
}
function captureVerificationDraft(editedOnly=false){
 const form=$('#task-detail .verify-form'),expected=form?.querySelector('textarea');
 if(!expected||(editedOnly&&!expected.dataset.edited))return null;
 const select=form.querySelector('select'),focused=document.activeElement;
 return {artifact:select?.value,expected:expected.value,edited:expected.dataset.edited,
  focus:focused===expected||focused===select?focused.tagName:null,
  start:focused===expected?expected.selectionStart:null,end:focused===expected?expected.selectionEnd:null};
}
async function readDetail(version,force=false) {
  if(state.detailLoading===version)return;state.detailLoading=version;
  const selected=state.selected;
  if(!selected){state.detailLoading=false;return;}
  try {
    const response=await api(`/tasks/${selected.task_id}`);const task=unwrap(response.task);if(version!==state.detailVersion)return;
    $('#task-read-error').hidden=true;
    state.selected={...selected,...task,_observed:response.observed_at};
    if(selected._direction==='local'&&task.status==='PENDING_APPROVAL'&&canWrite())try{response.preflight={data:unwrap(await api(`/tasks/${task.task_id}/preflight`))};}catch(e){response.preflight={error:{code:e.code||'PREFLIGHT_UNAVAILABLE'}};}
    if(version!==state.detailVersion)return;
    const previous=state.details.get(task.task_id)?.response;
    const disclosureReduced=selected._direction==='outbound'&&previous&&taskDisclosureReduced(previous,response);
    state.details.set(task.task_id,{task,response,observed_at:response.observed_at});if(state.details.size>200)state.details.delete(state.details.keys().next().value);
    if(state.view==='tasks')renderTasks();
    const stable=r=>r?.data??r?.error?.code;const check=response.preflight?.data;const detailKey=JSON.stringify({task:stable(response.task),verification:stable(response.verification),artifacts:stable(response.artifacts),workspace:stable(response.workspace),test_delivery:stable(response.test_delivery),preflight:check?{ready:check.ready,configuration_sha256:check.configuration_sha256,checks:check.checks}:response.preflight?.error?.code,writable:canWrite(),queue:data('queue',{}).waiting?.find(w=>w.task_id===task.task_id)});
    if(state.lastDetail===detailKey){const observed=$('#last-task-observed');if(observed)observed.textContent='最近成功观察 '+fullTime(response.observed_at);return;}
    const focused=document.activeElement,editing=focused&&$('#task-detail').contains(focused)&&focused.matches('input,textarea,select');
    if(!disclosureReduced&&(state.verificationBusy||editing&&!force)){state.deferredDetail=true;$('#detail-updates').hidden=false;return;}
    const originalDraft=captureVerificationDraft(disclosureReduced);
    const draft=originalDraft||state.verificationDraft;
    if(disclosureReduced)state.verificationDraft=draft;
    state.lastDetail=detailKey;state.deferredDetail=null;$('#detail-updates').hidden=true;
    const title=el('div','detail-id',task.task_id),status=el('div','task-outcome'),grid=el('dl','detail-grid');status.append(badge(task.status));
    if(task.status==='SUCCEEDED'){const checkBadge=acceptanceBadge(task,response);checkBadge.id='acceptance-state';status.append(checkBadge);}
    const agent=data('agents').find(a=>a.agent_id===task.agent_id)||data('retired').find(a=>a.agent_id===task.agent_id);
    const checkState=acceptance(task,response).state;
    for(const [k,v]of [['项目',task.project_id],['Agent',agent?.name||task.agent_id],['方向',selected._direction==='local'?'本机执行':'发往远端 · 本次实时查询'],['执行节点',nodeName(task.target_node_id)],['Attempt',task.last_attempt_id||'尚未创建'],['创建时间',fullTime(task.created_at)],['限额',`${task.request?.limits?.timeout_seconds??'—'} 秒 / ${(task.request?.limits?.max_output_bytes/1048576).toFixed(0)} MiB 输出`],['工件契约',expectedArtifacts(task).join(' · ')||'未设置工件验收'],['工件核验',({passed:'核验通过',failed:'最新核验失败',pending:'待验收',not_required:'未设置工件验收',unknown:'暂不可读取'})[checkState]]])grid.append(el('dt','',k),el('dd','',v));
    const waiting=data('queue',{}).waiting?.find(w=>w.task_id===task.task_id);
    if(waiting)grid.append(el('dt','','调度'),el('dd','',queueReason(waiting)));
    const recipe=task.request?.test_recipe;
    if(recipe){
      grid.append(el('dt','','证据来源'),el('dd','','执行端固定测试配方 '+recipe.recipe_id+' · 修订 '+recipe.revision));
      const proof=(response.verification?.data||[]).findLast(v=>v.source==='test-recipe'&&v.attempt_id===task.last_attempt_id)?.test_evidence;
      if(proof?.tests)grid.append(el('dt','','实际用例'),el('dd','',proof.tests.total+' 项，失败 '+proof.tests.failed+' 项'));
      if(proof?.exit_code!=null)grid.append(el('dt','','测试退出码'),el('dd','',proof.exit_code));
    }
    const goal=el('pre','goal',task.request?.goal||'—'),actions=el('div','detail-actions');
    if(selected._direction==='local'&&task.status==='PENDING_APPROVAL'){
      const execution=recipe?'执行固定测试配方 '+recipe.recipe_id+' · 修订 '+recipe.revision:'批准后可能调用模型并产生费用。';
      const approve=button('批准执行','button',()=>act('tasks',task.task_id,'approve','批准执行这个任务？',`来源：${nodeName(task.origin_node_id)}\n项目：${task.project_id}\nAgent：${agent?.name||task.agent_id}\n工件：${expectedArtifacts(task).join(' · ')||'未设置工件验收'}\n${execution}\n\n${task.request.goal}`));approve.id='task-approve';approve.disabled=!canWrite()||response.preflight?.data?.ready!==true;approve.title=approve.disabled?'通过执行条件预检后才能批准':'';const reject=button('拒绝任务','button secondary',()=>act('tasks',task.task_id,'reject','拒绝这个任务？','拒绝后该任务不会执行，需要新的请求才能再次提交。'));reject.disabled=!canWrite();actions.append(approve,reject);
    }
    if(canWrite()&&!terminal.has(task.status)&&task.status!=='UNCONFIRMED')actions.append(button('取消任务','button secondary',()=>act('tasks',task.task_id,'cancel','请求取消任务？','已发生的副作用不会撤销。仅在进程清理得到确认后，任务才会标记为已取消。')));
    if(canWrite()&&selected._direction==='local'&&terminal.has(task.status))actions.append(button('归档事件','button secondary',()=>act('tasks',task.task_id,'archive','归档任务事件？','事件仍可完整回放；这是同库逻辑归档，不删除历史，也不缩减数据库文件。')));
    const children=[status,title,grid,el('h3','','任务请求'),goal,actions];
    if(selected._direction==='local'&&task.status==='PENDING_APPROVAL'){const preflight=el('section','preflight');preflight.id='task-preflight';renderPreflight(preflight,response.preflight?.data,response.preflight?.error);children.push(preflight);}
    if(task.error)children.push(el('div','alert',`${task.error.code}: ${task.error.message}`));if(typeof workflowDetail==='function')children.push(workflowDetail(state.selected,response));$('#task-detail').replaceChildren(...children);
    const newForm=$('#task-detail .verify-form');
    if(draft&&newForm){
      const select=newForm.querySelector('select'),textarea=newForm.querySelector('textarea');
      if(Array.from(select.options).some(o=>o.value===draft.artifact)){
        select.value=draft.artifact;textarea.value=draft.expected;
        if(draft.edited)textarea.dataset.edited=draft.edited;
        if(draft.focus){const input=draft.focus==='TEXTAREA'?textarea:select;input.focus({preventScroll:true});if(draft.start!==null)textarea.setSelectionRange(draft.start,draft.end);}
      }
      state.verificationDraft=null;
    }
  }catch(e){
    if(version===state.detailVersion){
      if($('#task-detail .detail-id')?.textContent===selected.task_id){
        if(selected._direction==='outbound'){
          state.verificationDraft=captureVerificationDraft(true)||state.verificationDraft;
          state.details.delete(selected.task_id);state.lastDetail='';
          $('#task-detail .workflow-detail')?.remove();
        }
        const notice=$('#task-read-error');notice.textContent=`读取失败：${typeof problem==='function'?problem(e):e.message}。保留上次观察与未提交输入，稍后继续只读检查原任务。`;notice.hidden=false;
      }else $('#task-detail').replaceChildren(typeof workflowFailure==='function'?workflowFailure(e,selected):empty('任务暂不可读取',e.message));
    }
  }
  finally{if(state.detailLoading===version)state.detailLoading=false;}
}
function taskDisclosureReduced(previous,next){
 const paths=response=>response.artifacts?.data?.artifacts||[];
 const checks=response=>(response.verification?.data||[]).filter(row=>row.disclosure!=='summary'&&row.artifact?.name);
 const disclosed=new Set(checks(next).map(row=>row.artifact.name));
 return paths(previous).some(path=>!paths(next).includes(path))
  ||checks(previous).some(row=>!disclosed.has(row.artifact.name))
  ||(previous.workspace?.data?.patch_sha256&&!next.workspace?.data?.patch_sha256)
  ||(previous.test_delivery?.data&&!next.test_delivery?.data);
}
async function loadEvents(version=state.detailVersion) {
  if(state.eventsLoading===version||!state.selected||state.events>=2000)return;state.eventsLoading=version;$('#load-events').disabled=true;
  try {
    const rows=unwrap(await api(`/tasks/${state.selected.task_id}/events?after=${state.cursor}`));if(version!==state.detailVersion)return;
    if(!Array.isArray(rows))throw Error('INVALID_EVENT_RESPONSE');
    for(const event of rows){if(state.events>=2000)break;if(event.seq<=state.cursor)throw Error('INVALID_EVENT_CURSOR');const row=el('div','event'),head=el('div','event-header');head.append(el('span','',`#${event.seq}`),el('strong','',event.event_type),el('span','',time(event.created_at)));const scoped=state.selected._direction==='outbound'&&['artifact','verification'].includes(event.event_type);row.append(head,el('pre','',scoped?'查看任务详情中的当前授权核验结果。':JSON.stringify(event.payload,null,2)));$('#event-list').append(row);state.cursor=event.seq;state.events++;}
    $('#event-count').textContent=`${state.events} events · seq ${state.cursor}`;
    $('#load-events').textContent=state.events>=2000?'已显示 2000 条，完整回放请使用 CLI':rows.length?'继续加载后续事件':'已读到当前末尾 · 再次检查';
  }catch(e){if(version===state.detailVersion)toast(`读取事件失败：${e.message}`);}
  finally{if(state.eventsLoading===version)state.eventsLoading=false;if(version===state.detailVersion)$('#load-events').disabled=state.events>=2000;}
}
for(const b of document.querySelectorAll('[data-view]'))b.addEventListener('click',()=>{
  if(b.dataset.view==='progress')showAllProgress();
  else showView(b.dataset.view);
});
for(const b of document.querySelectorAll('[data-filter]'))b.addEventListener('click',()=>{state.filter=b.dataset.filter;renderTasks();});
for(const b of document.querySelectorAll('[data-agent-filter]'))b.addEventListener('click',()=>{state.agentFilter=b.dataset.agentFilter;state.agentPeer='';renderAgents();});
$('#agent-peer select').addEventListener('change',event=>{state.agentPeer=event.target.value;renderAgents();});
$('#agent-search').addEventListener('input',renderAgents);
for(const b of document.querySelectorAll('[data-close]'))b.addEventListener('click',()=>$('#'+b.dataset.close).close());
$('.brand').addEventListener('click',e=>{e.preventDefault();showAllProgress();});
$('#task-search').addEventListener('input',renderTasks);$('#show-inactive').addEventListener('change',renderServices);
$('#load-events').addEventListener('click',()=>loadEvents());$('#refresh').addEventListener('click',refresh);
$('#refresh-task').addEventListener('click',()=>Promise.all([readDetail(state.detailVersion,true),loadEvents()]));
$('#apply-detail-updates').addEventListener('click',()=>readDetail(state.detailVersion,true));
$('#task-dialog').addEventListener('close',()=>{state.selected=null;state.detailVersion++;state.deferredDetail=null;state.verificationDraft=null;$('#detail-updates').hidden=true;});
$('#clear-access').addEventListener('click',()=>{try{sessionStorage.removeItem('hmesh.panel.access');}catch{}access='';toast('已清除，请重新打开终端中的访问链接。');});
// The initial render uses the agent catalog and the other deferred modules.
document.addEventListener('DOMContentLoaded',async()=>{
  if(!access){gate();return;}
  await refresh();
  showView(state.view);
});
setInterval(()=>{if(!document.hidden)refresh();},10000);
setInterval(()=>{if(!document.hidden&&$('#task-dialog').open&&state.selected&&!terminal.has(state.selected.status)){readDetail(state.detailVersion);loadEvents();}},2500);
