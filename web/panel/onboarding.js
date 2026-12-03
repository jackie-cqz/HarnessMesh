'use strict';

const onboard=id=>$('#onboard-'+id);
const onboardDialog=onboard('dialog');
// Kind → [name, command, custom], from the agent catalog (agents.js). An
// agent without a command of its own is filled in by hand.
const onboardKinds=Object.fromEntries(agentCatalog.map(a=>[a.kind,[a.custom?'其他 ACP Agent':a.label,a.command,a.custom]]));
const onboardCustom=kind=>!!onboardKinds[kind]?.[2];
const onboardPaths=new Map();
let onboardStep='agent',onboardHarness='',onboardBusy=false,onboardDetecting=false;
let onboardDetected=[],onboardOffers=[],onboardDetectionError=false,onboardVerified=null;
let onboardBody=null,onboardRegistered=null,onboardId=null;
let onboardProjectRead=0,onboardProjectId='';

const inventoryDialog=$('#agent-inventory-dialog');
let inventoryPoll;
let inventoryGeneration=0;
let inventoryMcpBusy=false;
let nativeProfilesGeneration=0;
const nativeScopeLabels={denied:'禁止委派',local:'仅本机',cross_computer:'允许跨电脑'};
const mcpStatus={not_configured:'未接入',configured:'指向本节点 · 加载状态待核对',other_node:'指向其他节点',disabled:'已停用',unresolved:'配置待核对',manual:'手动接入'};
const acpStatus={not_installed:'未找到',initialize_passed:'握手通过',protocol_unsupported:'协议版本不兼容',probe_failed:'握手失败',product_missing:'缺少产品命令'};
const inventoryStatus={not_registered:'未登记',needs_project:'请选择目录',needs_binding:'请选择已有 Agent',local:'已登记 · 仅本机',shared:'已共享',disabled:'已停用',retired:'已退役',registration_failed:'登记失败'};

function nativeProfileCard(profile){
 const card=el('article','entity-card'),heading=el('div','entity-top');
 heading.append(productIcon(profile.harness),el('h4','entity-name',profile.label));
 card.append(heading,meta([
  ['MCP 登记',profile.registered_at?'已连接登记':'待首次连接'],
  ['上次连接',profile.last_connected_at?fullTime(profile.last_connected_at):'未连接']
 ]));
 const id=el('code','mono native-profile-id',profile.profile_id);
 id.setAttribute('aria-label','配置档 ID');card.append(id);
 const fields=el('div','native-profile-fields'),scopeLabel=el('label','form-label','委派范围'),scope=el('select');
 scope.setAttribute('aria-label','委派范围');
 for(const [value,label]of Object.entries(nativeScopeLabels))option(scope,value,label);
 scopeLabel.append(scope);
 const discoverLabel=el('label','native-profile-discovery'),discover=el('input');
 discover.type='checkbox';discoverLabel.append(discover,el('span','','向已开启双向发现的配对电脑显示名片'));
 const status=el('p','form-note');status.setAttribute('role','status');
 let saved=profile,saving=false;
 const save=button('保存授权','button secondary',async()=>{
  saving=true;sync();status.textContent='正在保存授权…';
  try{
   saved=unwrap(await api(`/native/profiles/${saved.profile_id}`,{method:'POST',body:JSON.stringify({scope:scope.value,discoverable:discover.checked})}));
   scope.value=saved.scope;discover.checked=saved.discoverable;status.textContent='已保存授权。';
  }catch(error){status.textContent=problem(error);}
  finally{saving=false;sync();}
 });
 save.type='button';
 function sync(){
  scope.disabled=discover.disabled=saving||!canWrite();
  save.disabled=scope.disabled||(scope.value===saved.scope&&discover.checked===saved.discoverable);
 }
 scope.value=saved.scope;discover.checked=saved.discoverable;
 scope.addEventListener('change',sync);discover.addEventListener('change',sync);sync();
 fields.append(scopeLabel,discoverLabel,save,status);card.append(fields);
 return card;
}

async function readNativeProfiles(){
 const section=$('#native-profiles'),refresh=$('#refresh-native-profiles'),status=$('#native-profiles-status');
 section.hidden=!state.runtime?.daemon?.api_features?.includes('native-delegation-v1');
 if(section.hidden)return;
 const generation=++nativeProfilesGeneration;
 refresh.disabled=true;status.textContent='正在读取连接记录…';
 const current=()=>inventoryDialog.open&&generation===nativeProfilesGeneration;
 try{
  const profiles=unwrap(await api('/native/profiles'));
  if(!current())return;
  $('#native-profile-list').replaceChildren(...profiles.map(nativeProfileCard));
  status.textContent=profiles.length?'':'尚无配置档。安装 MCP 后，请重新载入原生客户端。';
 }catch(error){if(current())status.textContent=problem(error);}
 finally{if(current())refresh.disabled=false;}
}

function renderAgentInventory(inventory){
 const list=$('#agent-inventory-list');
 const rows=inventory.entries.map(agent=>{
  const card=el('article','entity-card'),heading=el('div','entity-top');
  heading.append(productIcon(agent.harness),el('h3','entity-name',onboardKinds[agent.harness]?.[0]||agent.harness));
  card.append(heading,meta([
   ['产品',agent.product_path?'已找到':'未找到'],['MCP',mcpStatus[agent.mcp]],
   [agent.separate_adapter?'ACP 适配器':'ACP 入口',acpStatus[agent.acp]],['ACP 版本',agent.acp_version],
   ['登记',inventoryStatus[agent.registration]],['项目',agent.project_id],['登录',agent.login],['运行验证',agent.managed_run]
  ]));
  if(agent.acp==='initialize_passed'){
   const value=flag=>flag===true?'已确认':flag===false?'未声明':'待验证';
   card.append(meta([['新建会话',value(agent.capabilities.new_session)],['历史目录',value(agent.capabilities.list_sessions)],['续接会话',value(agent.capabilities.resume_session)],['取消',value(agent.capabilities.cancel)],['用量',value(agent.capabilities.usage)]]));
  }
  if(agent.mcp_config)card.append(el('p','mono form-note',agent.mcp_config));
  const nativeInstall=state.runtime?.daemon?.api_features?.includes('native-mcp-install-v1');
  if(nativeInstall&&agent.product_path&&agent.mcp==='not_configured'&&['pi','dsh','opencode'].includes(agent.harness)&&canWrite()){
   card.append(button('预览 MCP 接入','button secondary',()=>connectInventoryMcp(agent.harness)));
  }
  if(agent.acp==='not_installed'&&agentCatalog.some(entry=>entry.kind===agent.harness&&entry.installable)&&canWrite()){
   card.append(button('设置 ACP','button secondary',()=>{inventoryDialog.close();openOnboarding(agent.harness);}));
  }
  if(agent.registration==='needs_binding'&&canWrite()){
   const local=[...data('agents'),...data('retired')].filter(card=>card.harness===agent.harness);
   if(local.length){
    const label=el('label','form-label','关联已有 Agent'),select=el('select');
    option(select,'','请选择 Agent');for(const card of local)option(select,card.agent_id,card.name);label.append(select);
    const bind=button('关联','button secondary',async()=>{
     if(!select.value)return;
     bind.disabled=true;
     try{await api(`/agent-inventory/${agent.profile_id}/bind`,{method:'POST',body:JSON.stringify({agent_id:select.value})}).then(unwrap);await readAgentInventory();}
     catch(error){$('#agent-inventory-status').textContent=problem(error);bind.disabled=false;}
    });
    bind.disabled=true;select.addEventListener('change',()=>{bind.disabled=!select.value;});card.append(label,bind);
   }
  }
  return card;
 });
 list.replaceChildren(...rows);
 $('#agent-inventory-status').textContent=inventory.scanning?'正在扫描本机配置和 ACP 入口…':inventory.scanned_at?`上次扫描 ${fullTime(inventory.scanned_at)}`:'等待首次扫描';
 $('#scan-agents').disabled=inventory.scanning||!canWrite();
 const input=$('#agent-inventory-project');
 if(!input.value)input.value=inventory.default_project||'';
}

async function connectInventoryMcp(harness){
 if(inventoryMcpBusy)return;
 inventoryMcpBusy=true;
 const status=$('#agent-inventory-install-status'),route=`/agent-inventory/mcp/${harness}`;
 status.hidden=false;status.textContent='正在检查原生客户端配置…';
 try{
  const preview=unwrap(await api(route));
  if(!preview.confirm){status.textContent=mcpStatus[preview.state];readAgentInventory();return;}
  const detail=el('div');
  const boundary=preview.args.includes('--profile')
   ?'这个 MCP 入口使用独立配置档，委派权限默认关闭。保存后重新载入原生客户端，再为该配置档选择委派范围。'
   :'当前 Daemon 安装的 MCP 入口使用本机 owner 权限。保存后在原生客户端重新载入。';
  detail.append(meta([['客户端',onboardKinds[harness]?.[0]||harness],['配置文件',preview.config],['启动程序',preview.executable],['启动参数',preview.args.join(' ')]]),el('p','',boundary));
  if(!await confirmAction('写入 HarnessMesh MCP 配置？',detail)){status.textContent='接入预览已关闭';return;}
  const saved=unwrap(await api(route,{method:'POST',body:JSON.stringify({confirm:preview.confirm})}));
  status.textContent=saved.installed?'配置已保存。请在原生客户端重新载入，确认 HarnessMesh 已连接。':mcpStatus[saved.state];
  await Promise.all([readAgentInventory(),readNativeProfiles()]);
 }catch(error){status.textContent=problem(error);}
 finally{inventoryMcpBusy=false;}
}

async function readAgentInventory(){
 const generation=++inventoryGeneration;
 clearTimeout(inventoryPoll);
 try{
  const inventory=unwrap(await api('/agent-inventory'));
  if(!inventoryDialog.open||generation!==inventoryGeneration)return;
  renderAgentInventory(inventory);
  if(inventory.scanning)inventoryPoll=setTimeout(readAgentInventory,1200);
 }catch(error){if(inventoryDialog.open&&generation===inventoryGeneration)$('#agent-inventory-status').textContent=problem(error);}
}

$('#open-agent-inventory').addEventListener('click',()=>{$('#agent-inventory-install-status').hidden=true;inventoryDialog.showModal();readAgentInventory();readNativeProfiles();});
$('#refresh-native-profiles').addEventListener('click',readNativeProfiles);
inventoryDialog.addEventListener('close',()=>{inventoryGeneration++;nativeProfilesGeneration++;clearTimeout(inventoryPoll);refresh();});
$('#scan-agents').addEventListener('click',async()=>{
 const scan=$('#scan-agents');scan.disabled=true;
 try{
  const project=$('#agent-inventory-project').value.trim();
  await api('/agent-inventory',{method:'POST',body:JSON.stringify(project?{project}:{})}).then(unwrap);
  await readAgentInventory();
 }catch(error){$('#agent-inventory-status').textContent=problem(error);scan.disabled=false;}
});

function onboardValue(id){return onboard(id).value.trim();}
function onboardList(id){return onboardValue(id).split(',').map(s=>s.trim()).filter(Boolean);}
function onboardMessage(text='',error=false){
 const message=onboard('message');
 message.textContent=text;
 message.classList.toggle('error',error);
}

function initOnboardChoices(){
 if(onboard('harness').firstElementChild)return;
 for(const [kind,[name]] of Object.entries(onboardKinds)){
  const label=el('label','onboard-choice'),radio=el('input');
  radio.type='radio';radio.name='onboard-kind';radio.value=kind;radio.required=true;
  const title=el('strong','',name),status=el('span','onboard-choice-status');
  title.id='onboard-name-'+kind;status.id='onboard-status-'+kind;
  radio.setAttribute('aria-labelledby',title.id);
  radio.setAttribute('aria-describedby',status.id);
  label.append(radio,productIcon(kind),title,status);
  onboard('harness').append(label);
 }
}

function renderOnboardAdapter(){
 for(const kind of Object.keys(onboardKinds)){
  const status=onboard('status-'+kind),found=onboardDetected.some(a=>a.harness===kind);
  status.dataset.found=String(found);
  status.textContent=onboardCustom(kind)?'自定义命令':onboardDetecting?'检测中…':found?'本机已找到':
    onboardOffers.some(a=>a.harness===kind)?'可一键安装':onboardDetectionError?'检测不可用':'未找到';
 }
 onboard('launch').hidden=!onboardHarness;
 onboard('executable').disabled=!onboardHarness;
 onboard('args-label').hidden=!onboardCustom(onboardHarness);
 if(!onboardHarness)return;
 const found=onboardDetected.find(a=>a.harness===onboardHarness);
 const offer=onboardOffers.find(a=>a.harness===onboardHarness);
 const input=onboard('executable');
 input.placeholder=onboardKinds[onboardHarness][1]||'ACP 可执行文件';
 const path=onboardPaths.get(onboardHarness)??found?.executable??'';
 if(input.value!==path)input.value=path;
 const usingDetected=found&&input.value===found.executable;
 const canInstall=!!offer&&!found&&!input.value&&!onboardDetecting&&canWrite();
 onboard('install').hidden=!canInstall;
 onboard('retry').hidden=!onboardDetectionError||onboardDetecting||onboardCustom(onboardHarness);
 onboard('install-details').hidden=!canInstall;
 onboard('install-details').textContent=canInstall?installDetails(offer):'';
 onboard('detected').textContent=onboardCustom(onboardHarness)?'提供支持 ACP 的启动命令。':
  usingDetected&&found.executable===onboardVerified?'已通过 ACP 握手':
  usingDetected?`已找到本机命令 ${found.command}`:
  input.value?'将使用手动指定的命令。':
  onboardDetecting?'正在检测本机命令…':
  onboardDetectionError?'检测未完成，可以重试或手动填入路径。':
  canInstall?`可安装 ${onboardKinds[onboardHarness][1]}`:
  `未找到 ${onboardKinds[onboardHarness][1]}。安装后填入路径，或指定已有命令。`;
}
async function detectOnboardAgents(){
 if(onboardDetecting)return;
 onboardDetecting=true;
 renderOnboardAdapter();
 const [detected,offered]=await Promise.allSettled([api('/agents/detect').then(unwrap),api('/agents/install').then(unwrap)]);
 onboardDetected=detected.status==='fulfilled'?detected.value||[]:[];
 onboardOffers=offered.status==='fulfilled'?offered.value||[]:[];
 onboardDetectionError=detected.status==='rejected'||offered.status==='rejected';
 onboardDetecting=false;
 renderOnboardAdapter();
}

function renderOnboard(focus=false){
 const picking=onboardStep==='agent',editing=onboardStep==='project',done=onboardStep==='done';
 onboard('agent').hidden=!picking;
 onboard('agent').disabled=!picking||onboardBusy;
 onboard('project-fields').hidden=!editing;
 onboard('project-fields').disabled=!editing||onboardBusy;
 onboard('review').hidden=picking||editing;
 onboard('back').hidden=picking||done;
 onboard('back').disabled=onboardBusy;
 $('#close-onboard').disabled=onboardBusy;
 onboard('done').hidden=!done;
 onboard('done').disabled=onboardBusy;
 onboard('service').hidden=!done||state.runtime?.capabilities?.agent_settings!==true;
 onboard('service').disabled=onboardBusy;
 onboard('submit').hidden=done;
 onboard('submit').disabled=onboardBusy||(picking&&!onboardHarness)||(editing&&projectsSupported()&&!onboardProject());
 const submitLabels={agent:'继续设置',project:'预览登记',review:'登记此 Agent'};
 onboard('submit').textContent=submitLabels[onboardStep]||'';
 const current=picking?0:editing?1:2;
 [...onboard('steps').children].forEach((item,index)=>{
  if(index===current)item.setAttribute('aria-current','step');
  else item.removeAttribute('aria-current');
  item.classList.toggle('complete',index<current||done);
 });
 if(focus){
  const target=picking?onboard('harness').querySelector('input:checked')||onboard('harness').querySelector('input'):
   editing?onboard('name'):onboard('review-title');
  onboardDialog.querySelector('.onboard-scroll').scrollTop=0;
  target.focus({preventScroll:true});
 }
}

function resetOnboard(){
 onboard('form').reset();
 onboardPaths.clear();onboardProjectId='';
 onboardHarness='';onboardStep='agent';
 onboardBody=null;onboardRegistered=null;onboardId=null;
 onboard('advanced').open=false;
 updateOnboardWorkspace();
 renderOnboardAdapter();
}
function updateOnboardPeers(){
 const peers=onboard('peer'),previous=peers.value;
 peers.replaceChildren();
 option(peers,'','仅本机使用');
 for(const p of data('peers').filter(p=>p.status==='trusted'))option(peers,p.card.node_id,`${p.card.display_name} · ${short(p.card.node_id)}`);
 if([...peers.options].some(o=>o.value===previous))peers.value=previous;
}
function onboardProject(){
 const selected=onboard('project').selectedOptions[0];
 return selected?.dataset.path ? {project_id:selected.value,path:selected.dataset.path} : null;
}
async function visibleOnboardProjects(){
 return unwrap(await api('/projects')).filter(project=>!project.hidden);
}
async function loadOnboardProjects(){
 const read=++onboardProjectRead,select=onboard('project');
 const supported=projectsSupported(),help=onboard('project-help'),status=onboard('project-status');
 for(const id of ['legacy-project','legacy-root']){
  const input=onboard(id);input.disabled=supported;input.closest('label').hidden=supported;
 }
 select.disabled=true;select.replaceChildren();onboard('project-label').hidden=!supported;
 onboard('project-path').textContent='';help.hidden=false;
 onboard('add-project').hidden=true;onboard('retry-projects').hidden=true;
 if(!supported){
  status.textContent='此版本的节点需要手动指定已有项目。';
  return;
 }
 status.textContent='正在读取本机项目…';
 renderOnboard();
 try{
  const projects=await visibleOnboardProjects();
  if(read!==onboardProjectRead)return;
  if(!projects.length){
   onboardProjectId='';
   status.textContent='还没有可选的本机项目。';
   onboard('project-label').hidden=true;onboard('add-project').hidden=false;
   return;
  }
  const names=new Set(),duplicates=new Set();
  for(const p of projects){if(names.has(p.name))duplicates.add(p.name);names.add(p.name);}
  select.append(new Option('选择已有项目',''));
  for(const p of projects){
   const option=new Option(duplicates.has(p.name)?p.name+' · '+p.path:p.name,p.project_id);
   option.dataset.path=p.path;select.append(option);
  }
  if(!projects.some(p=>p.project_id===onboardProjectId))onboardProjectId=projects.length===1?projects[0].project_id:'';
  select.value=onboardProjectId;
  help.hidden=true;select.disabled=false;
  onboard('project-path').textContent=onboardProject()?.path||'';
 }catch(e){
  if(read!==onboardProjectRead)return;
  status.textContent='未能读取本机项目。'+projectProblem(e);
  onboard('retry-projects').hidden=false;
 }finally{
  if(read===onboardProjectRead)renderOnboard();
 }
}
function openOnboarding(preferred){
 if(!canWrite())return toast('当前面板只读，请查看运行能力与升级步骤。');
 if(onboardBusy||onboardDialog.open)return;
 initOnboardChoices();
 if(onboardStep==='done')resetOnboard();
 if(onboardStep==='agent'&&typeof preferred==='string'&&Object.hasOwn(onboardKinds,preferred)){
  onboard('harness').querySelector(`input[value="${preferred}"]`).checked=true;
  onboardHarness=preferred;
 }
 if(onboardStep!=='review')updateOnboardPeers();
 const local=data('node',{}).node?.display_name;
 onboard('local').textContent=local?`执行电脑 · ${local}（本机）`:'执行电脑 · 本机';
 onboardMessage();
 renderOnboard();
 onboardDialog.showModal();
 renderOnboard(true);
 if(onboardStep==='project')loadOnboardProjects();
 detectOnboardAgents();
}

async function installOnboardAdapter(){
 if(onboardBusy||onboard('install').hidden||!canWrite())return;
 const kind=onboardHarness,offer=onboardOffers.find(a=>a.harness===kind);
 if(!offer)return;
 onboardMessage();
 onboardBusy=true;
 renderOnboard();
 let installed=false,ticking=null;
 try{
  const large=offer.download_mb>=500?'\n\n'+`安装后约占 ${(offer.download_mb/1000).toFixed(1)} GB，下载可能需要几分钟。`:'';
  if(!await confirmAction('安装 ACP 适配器？',`${offer.package}@${offer.version}\n\n将下载到当前节点的数据目录，并检查 ACP 握手。${large}`))return;
  onboard('install').textContent='安装并检查中…';
  const started=Date.now(),detected=onboard('detected');
  detected.textContent='正在下载适配器并检查 ACP。';
  // A large adapter takes minutes; show that it is still going.
  ticking=setInterval(()=>{detected.textContent=`正在下载适配器并检查 ACP，已用 ${Math.round((Date.now()-started)/1000)} 秒。`;},1000);
  const result=unwrap(await api('/agents/install',{method:'POST',body:JSON.stringify({harness:kind}),signal:AbortSignal.timeout(((offer.timeout_s||120)+50)*1000)}));
  if(result.protocol_probe!=='acp_initialize_passed')throw Error('适配器未通过 ACP 握手。');
  onboardVerified=result.agent.executable;
  onboardDetected=[...onboardDetected.filter(a=>a.harness!==kind),result.agent];
  onboardPaths.delete(kind);
  installed=true;
 }catch(error){
  onboardMessage(`安装或握手失败。${error.message||error.code}`,true);
 }finally{
  clearInterval(ticking);
  onboardBusy=false;
  onboard('install').textContent='安装推荐版本';
  renderOnboardAdapter();
  renderOnboard();
  (installed?onboard('submit'):onboard('install')).focus();
 }
}

function updateOnboardWorkspace(){
 const worktree=onboardValue('workspace')==='git-worktree';
 onboard('git-label').hidden=!worktree;
 onboard('git').required=worktree;
}
// The package, the Node.js it needs, a command it starts and its size.
function installDetails(offer){
 const parts=[`${offer.package}@${offer.version}`,`Node.js ≥ ${offer.node}`];
 if(offer.needs)parts.push(`需要已安装 ${offer.needs.command} ${offer.needs.version}+`);
 if(offer.download_mb)parts.push(`约 ${offer.download_mb>=1000?(offer.download_mb/1000).toFixed(1)+' GB':offer.download_mb+' MB'}`);
 return parts.join(' · ');
}
// The detected agent the form points at, with the Node.js it runs with.
function onboardDetectedChoice(){return onboardDetected.find(a=>a.harness===onboardHarness&&a.executable===onboardValue('executable'));}
function buildOnboardBody(){
 const workspace=onboardValue('workspace');
 const project=projectsSupported()?onboardProject():{project_id:onboardValue('legacy-project'),path:onboardValue('legacy-root')};
 if(!project)throw Error('请选择已有的本机项目。');
 return {
  agent_id:onboardId??=crypto.randomUUID(),
  peer_id:onboardValue('peer')||null,
  config:{
   agent:{name:onboardValue('name'),harness:onboardHarness,project_id:project.project_id,mode:'managed'},
   project:{
    root:project.path,allowed_tools:onboardList('tools'),artifact_paths:onboardList('artifacts'),
    require_remote_task_approval:true,workspace_mode:workspace,
    git_executable:workspace==='git-worktree'?onboardValue('git'):null
   },
   adapter:{
    executable:onboardValue('executable'),
    node_executable:onboardDetectedChoice()?.node||null,
    args:onboardCustom(onboardHarness)?onboardValue('args').split(/\s+/).filter(Boolean):[],
    env_allowlist:onboardList('env')
   }
  }
 };
}
function renderOnboardPreview(preview,body){
 const {adapter,project}=body.config;
 onboard('review-title').textContent=preview.name;
 onboard('review-note').textContent='本机路径与引用检查已通过。登记会检查 ACP，模型服务可在登记后配置。';
 const peer=body.peer_id?onboard('peer').selectedOptions[0]?.textContent:null;
 const summary=[
  ['Agent 类型',onboardKinds[onboardHarness][0]],['项目 ID',preview.project_id],['项目目录',preview.project_root],
  ['工作目录',preview.workspace_mode==='git-worktree'?'独立 Git worktree':'共享目录'],
  ['允许工具',project.allowed_tools.join(' · ')],
  ['启动命令',[adapter.executable,...(preview.launch_args||adapter.args)].join(' ')]
 ];
 if(adapter.node_executable)summary.push(['Node.js',adapter.node_executable]);
 if(project.git_executable)summary.push(['Git 路径',project.git_executable]);
 if(project.artifact_paths.length)summary.push(['工件',project.artifact_paths.join(' · ')]);
 if(adapter.env_allowlist.length)summary.push(['环境变量名',adapter.env_allowlist.join(' · ')]);
 summary.push(['远端授权',peer?`${peer} · 登记后在「配对节点」设置权限`:'仅本机配置']);
 onboard('summary').replaceChildren(meta(summary));
 onboard('grant').hidden=!peer;
 onboard('grant').open=false;
 onboard('policy').textContent=peer?(preview.agent_access_command||preview.policy_preview):'';
}
function onboardError(error){
 const hints={
  'local project directory is unavailable':'这个工作目录已经不可用，请返回运行设置并选择本机已有的项目。',
  'project root must be a directory':'项目路径指向的是文件，请选择文件夹。',
  'local executable/model/credential reference check failed; no model was called':'本机引用检查失败。请检查启动命令、Git 路径和环境变量名。',
  'select a currently trusted peer':'该电脑已不在受信任列表中，请重新选择。'
 };
 if(error.code==='TASK_CONFLICT')return 'Agent 名称已被占用，或配置与预览时不同。请检查已登记的 Agent，再返回修改。';
 return hints[error.message]||error.message||problem(error);
}

$('#new-agent').addEventListener('click',openOnboarding);
$('#close-onboard').addEventListener('click',()=>onboardDialog.close());
onboardDialog.addEventListener('cancel',event=>{if(onboardBusy)event.preventDefault();});
onboard('harness').addEventListener('change',event=>{
 onboardHarness=event.target.value;
 onboardMessage();
 renderOnboardAdapter();
 renderOnboard();
});
onboard('executable').addEventListener('input',()=>{
 onboardPaths.set(onboardHarness,onboard('executable').value);
 onboardMessage();
 renderOnboardAdapter();
});
onboard('install').addEventListener('click',installOnboardAdapter);
onboard('retry').addEventListener('click',detectOnboardAgents);
onboard('project').addEventListener('change',()=>{
 onboardProjectId=onboard('project').value;
 onboard('project-path').textContent=onboardProject()?.path||'';
 renderOnboard();
});
onboard('retry-projects').addEventListener('click',loadOnboardProjects);
onboard('add-project').addEventListener('click',()=>{
 onboardDialog.close();
 $('#project-dialog').addEventListener('close',()=>{
  if(state.view==='agents')openOnboarding();
 },{once:true});
 openProjectDialog();
});
onboard('workspace').addEventListener('change',updateOnboardWorkspace);
onboard('advanced').addEventListener('invalid',()=>{onboard('advanced').open=true;},true);
onboard('back').addEventListener('click',()=>{
 if(onboardBusy)return;
 onboardStep=onboardStep==='review'?'project':'agent';
 if(onboardStep==='project'){updateOnboardPeers();loadOnboardProjects();}
 onboardMessage();
 renderOnboard(true);
});
onboard('done').addEventListener('click',()=>onboardDialog.close());
onboard('service').addEventListener('click',()=>{
 onboardDialog.close();
 openService(onboardRegistered,onboardHarness);
});
onboard('form').addEventListener('submit',async event=>{
 event.preventDefault();
 if(onboardBusy||onboardStep==='done')return;
 if(!canWrite())return onboardMessage('当前面板只读，请查看运行能力与升级步骤。',true);
 onboardMessage();
 if(onboardStep==='agent'){
  onboard('project-agent').replaceChildren(productIcon(onboardHarness),document.createTextNode(onboardKinds[onboardHarness][0]));
  onboardStep='project';
  loadOnboardProjects();
  renderOnboard(true);
  return;
 }
 const reviewing=onboardStep==='review';
 onboardBusy=true;
 renderOnboard();
 onboard('submit').textContent=reviewing?'正在登记…':'正在检查…';
 let moved=false;
 try{
  if(!reviewing)onboardBody=buildOnboardBody();
  if(projectsSupported()){
   // Another panel may have removed or hidden this folder during review.
   const {agent,project}=onboardBody.config;
   const current=await visibleOnboardProjects();
   if(!current.some(p=>p.project_id===agent.project_id&&p.path===project.root)){
    onboardStep='project';
    await loadOnboardProjects();
    throw Error('所选项目已变更，请重新选择本机项目。');
   }
  }
  if(reviewing){
   const {agent}=unwrap(await api('/onboarding/register',{method:'POST',body:JSON.stringify(onboardBody)}));
   onboardRegistered=agent;
   onboardStep='done';
   onboard('review-title').textContent=`已登记 ${agent.name}`;
   const ready=agent.probe?.protocol_probe==='acp_initialize_passed';
   onboard('review-note').textContent=ready?'ACP 握手已通过。接下来可在模型服务里检查登录或设置 API。':
    'ACP 握手未通过。请在 Agents 列表查看检查状态。';
   state.agentFilter='active';
   renderAgents();
   await refresh();
  }else{
   const preview=unwrap(await api('/onboarding/preview',{method:'POST',body:JSON.stringify(onboardBody)}));
   onboardBody.expected_sha256=preview.configuration_sha256;
   renderOnboardPreview(preview,onboardBody);
   onboardStep='review';
  }
  moved=true;
 }catch(error){
  onboardMessage(onboardError(error),true);
 }finally{
  onboardBusy=false;
  renderOnboard(moved);
 }
});

function nativePanelControls(){
 return state.runtime?.daemon?.api_features?.includes('native-panel-controls-v1')===true;
}

function nativePanelDialog(title){
 const dialog=$('#native-settings-dialog'),content=$('#native-settings-content');
 $('#native-settings-title').textContent=title;
 const status=el('p','form-note','正在读取…');status.setAttribute('role','status');
 content.replaceChildren(status);
 dialog.showModal();
 return {dialog,content,status};
}

function nativeSettingsField(label,control){
 const field=el('label','form-label',label);
 field.append(control);
 return field;
}

async function openNativeAgentSettings(agent){
 const {dialog,content,status}=nativePanelDialog(agent.name+' · 接单与默认项目');
 const route='/native/receivers/'+agent.agent_id;
 const post=(path,value)=>api(path,{method:'POST',body:JSON.stringify(value)}).then(unwrap);
 let version=0;
 async function refresh(){
  const current=++version;
  const [receiver,projects]=await Promise.all([api(route).then(unwrap),api('/projects').then(unwrap)]);
  if(!dialog.open||version!==current||!status.isConnected)return;
  status.textContent=receiver.enabled?'已开启原生 MCP 接单':receiver.configured?'原生 MCP 接单已停用':'尚未设置原生 MCP 接单';
  const select=el('select');
  const projectOptions=projects.filter(project=>!project.hidden&&project.project_id!==receiver.own_project_id);
  option(select,'',`Agent 自带目录 · ${receiver.own_project_id}`);
  for(const project of projectOptions)option(select,project.project_id,project.name);
  if(receiver.default_project_id!==receiver.own_project_id&&!projectOptions.some(p=>p.project_id===receiver.default_project_id)){
   option(select,receiver.default_project_id,receiver.default_project_id);
  }
  select.value=receiver.default_project_id===receiver.own_project_id?'':receiver.default_project_id;
  const fields=el('div','form-grid');
  const actions=el('div','detail-toolbar');
  const run=async control=>{
   for(const button of content.querySelectorAll('button'))button.disabled=true;
   try{await control();await refresh();}
   catch(error){
    if(status.isConnected)status.textContent=problem(error);
    for(const button of content.querySelectorAll('button'))button.disabled=!canWrite();
   }
  };
  const saveDefault=button('保存默认项目','button secondary',()=>run(async()=>{
   await post('/agents/'+agent.agent_id+'/session-default',{project_id:select.value||null});
  }));
  const toggle=button(receiver.enabled?'停用原生接单':'开启原生接单','button secondary',async()=>{
   const enable=!receiver.enabled;
   const explanation=enable?'开启后，跨机写请求须使用获准的原生配置档。':'停用此 Agent 的原生接单，并撤销受此开关管理的执行授权。';
   if(await confirmAction(toggle.textContent+'？',explanation))await run(()=>post(route,{enabled:enable}));
  });
  fields.append(nativeSettingsField('默认会话项目',select),saveDefault);
  actions.append(toggle);
  const grantList=el('div','entity-list');
  for(const grant of receiver.grants){
   const row=el('article','entity-card');
   row.append(meta([['来源电脑',nodeName(grant.source_node)],['配置档 ID',grant.source_profile],['项目',grant.project],
    ['权限',grant.operation==='session'?'会话':'任务']]));
   row.append(button('撤回授权','text-button',async()=>{
    if(await confirmAction('撤回该来源授权？',nodeName(grant.source_node)+' · '+grant.project)){
     await run(()=>post(route,{...grant,enabled:false}));
    }
   }));
   grantList.append(row);
  }
  if(!receiver.grants.length)grantList.append(el('p','form-note','暂无已保存的来源授权。'));
  const form=el('form','form-grid');
  const source=el('select'),profile=el('input'),project=el('select'),operation=el('select');
  const local=data('node',{}).node;
  option(source,'','选择来源电脑');
  if(local)option(source,local.node_id,nodeName(local.node_id));
  for(const peer of data('peers').filter(peer=>peer.status==='trusted'))option(source,peer.card.node_id,peer.card.display_name);
  source.required=profile.required=true;
  profile.placeholder='来源电脑的原生 MCP 配置档 ID';profile.autocomplete='off';
  profile.pattern='[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}';
  option(project,receiver.own_project_id,receiver.own_project_id);
  for(const p of projectOptions)option(project,p.project_id,p.name);
  if([...project.options].some(item=>item.value===receiver.default_project_id))project.value=receiver.default_project_id;
  option(operation,'session','会话');option(operation,'task','任务');
  const save=el('button','button','授权来源');save.type='submit';
  form.append(nativeSettingsField('来源电脑',source),nativeSettingsField('原生配置档 ID',profile),
   nativeSettingsField('项目',project),nativeSettingsField('接单操作',operation),save);
  form.addEventListener('submit',event=>{
   event.preventDefault();
   run(()=>post(route,{enabled:true,source_node:source.value,source_profile:profile.value.trim(),project:project.value,operation:operation.value}));
  });
  content.replaceChildren(status,fields,actions,el('h3','','来源授权'),grantList,form);
  for(const control of content.querySelectorAll('button,input,select'))control.disabled=!canWrite();
 }
 try{await refresh();}catch(error){status.textContent=problem(error);}
}

async function openNativePeerSettings(peer){
 const {dialog,content,status}=nativePanelDialog(peer.card.display_name+' · 发现与连通性');
 const route='/native/discovery/'+peer.card.node_id;
 try{
  const settings=unwrap(await api(route));
  if(!dialog.open||!status.isConnected)return;
  const checked=el('input');checked.type='checkbox';checked.checked=settings.enabled;
  const label=nativeSettingsField('交换原生 Agent 名片',checked);
  const save=button('保存发现设置','button secondary',async()=>{
   save.disabled=checked.disabled=true;
   try{await api(route,{method:'POST',body:JSON.stringify({enabled:checked.checked})});status.textContent='已保存发现设置。';}
   catch(error){status.textContent=problem(error);}
   finally{save.disabled=checked.disabled=!canWrite();}
  });
  save.disabled=checked.disabled=!canWrite();
  const result=el('p','form-note');result.setAttribute('role','status');
  const check=button('检查连接与能力','button secondary',async()=>{
   check.disabled=true;
   try{
    const caps=unwrap(await api('/peers/'+peer.card.node_id+'/capabilities'));
    result.textContent=({advertised:'已通过配对认证，能力协商成功。',legacy:'连接成功，对端需要升级以使用新版委派。',outbound_only:'对端为仅发起节点。'})[caps.status]||caps.status;
   }catch(error){result.textContent='暂时无法核对对端：'+problem(error);}
   finally{check.disabled=false;}
  });
  const cards=el('div','entity-list');
  for(const card of settings.cards||[])cards.append(meta([['Agent',card.label],['配置档 ID',card.profile_id]]));
  status.textContent='双方开启此设置后交换名片。接单权限由执行端另行配置。';
  content.append(label,save,cards,check,result);
 }catch(error){status.textContent=problem(error);}
}

async function openSessionShares(peer){
 const {dialog,content,status}=nativePanelDialog(peer.card.display_name+' · 会话共享');
 const route='/peers/'+peer.card.node_id+'/session-shares';
 try{
  const [shares,sessions]=await Promise.all([api(route).then(unwrap),api('/sessions/summary').then(reply=>unwrap(reply.sessions))]);
  if(!dialog.open||!status.isConnected)return;
  const available=new Map(sessions.sessions.map(session=>[session.session_id,session.title||session.session_id]));
  for(const share of shares)if(!available.has(share.session))available.set(share.session,share.session);
  const choice=el('select');
  for(const [id,title] of available)option(choice,id,title);
  const flags={
   list:'列出会话',read_history:'读取历史',append:'追加消息',use_context:'允许使用原会话上下文',
   read_current_result:'读取自己发起的轮次结果',read_usage:'读取用量'
  };
  const form=el('form','form-grid');
  form.append(nativeSettingsField('本机会话',choice));
  const inputs={};
  for(const [key,label] of Object.entries(flags)){
   const field=el('label','native-profile-discovery'),input=el('input');
   input.type='checkbox';inputs[key]=input;field.append(input,el('span','',label));form.append(field);
  }
  const save=el('button','button','保存共享权限');save.type='submit';form.append(save);
  function update(){
   const share=shares.find(row=>row.session===choice.value);
   for(const [key,input] of Object.entries(inputs))input.checked=Boolean(share?.access?.[key]??share?.[key]);
   save.disabled=!choice.value||!canWrite();
  }
  choice.addEventListener('change',update);
  form.addEventListener('submit',async event=>{
   event.preventDefault();
   if(save.disabled)return;
   const access={list:inputs.list.checked,read_history:inputs.read_history.checked,append:inputs.append.checked};
   if(access.append&&!inputs.use_context.checked){status.textContent='追加消息需要明确允许使用原会话上下文。';return;}
   const session=choice.value;
   const value={peer:peer.card.node_id,session,access,use_context:inputs.use_context.checked,
    read_current_result:inputs.read_current_result.checked,read_usage:inputs.read_usage.checked};
   save.disabled=true;
   try{
    const saved=unwrap(await api(route,{method:'POST',body:JSON.stringify(value)}));
    const index=shares.findIndex(row=>row.session===session);
    if(index>=0)shares.splice(index,1);
    if(saved.shared)shares.push(value);
    status.textContent=saved.shared?'会话共享已保存。':'会话共享已撤回。';
    update();
   }catch(error){status.textContent=problem(error);save.disabled=false;}
  });
  status.textContent=available.size?'先共享会话所属项目，再选择这个配对节点可以访问的内容。':'本机没有可配置的会话。';
  content.append(form);update();
 }catch(error){status.textContent=problem(error);}
}

async function loadStartupSettings(){
 const box=$('#startup-content');
 const status=el('p','form-note','正在读取启动设置…');status.setAttribute('role','status');
 box.replaceChildren(status);
 async function draw(settings){
  if(!status.isConnected)return;
  const onDemand=el('input');onDemand.type='checkbox';onDemand.checked=settings.on_demand;
  const label=nativeSettingsField('MCP 连接时按需启动 Daemon',onDemand);
  const save=button('保存按需启动','button secondary',()=>change({action:'on_demand',enabled:onDemand.checked}));
  const registration=settings.login;
  const install=button(registration.record_exists?'移除登录自启':'启用登录自启','button secondary',async()=>{
   const removing=registration.record_exists;
   if(await confirmAction(install.textContent+'？',removing?'移除当前节点的登录注册。':'下次登录时由当前用户启动这个节点。'))await change({action:removing?'uninstall':'install'});
  });
  onDemand.disabled=save.disabled=!canWrite();
  install.disabled=!canWrite()||!settings.login_supported;
  const stateText=settings.login_supported?(registration.installed?'已启用':registration.record_exists?'需要核对旧的登录注册':'未启用'):'当前平台不支持';
  box.replaceChildren(status,label,save,meta([['登录自启',stateText]]),install);
 }
 async function change(value){
  for(const control of box.querySelectorAll('button,input'))control.disabled=true;
  try{
   const next=unwrap(await api('/startup',{method:'POST',body:JSON.stringify(value)}));
   status.textContent='启动设置已保存。';
   await draw(next);
  }catch(error){
   status.textContent=error.detail||problem(error);
   try{await draw(unwrap(await api('/startup')));}catch{}
  }
 }
 try{
  const settings=unwrap(await api('/startup'));
  status.textContent='';
  await draw(settings);
 }catch(error){status.textContent=problem(error);}
}
