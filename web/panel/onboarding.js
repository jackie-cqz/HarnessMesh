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

function nativeMcpVerified(profile){
 return !!(profile?.registered_at||profile?.mcp_verified_at);
}
function canVerifyNativeMcp(){
 return state.runtime?.daemon?.api_features?.includes('native-mcp-verify-v1')===true;
}
function verifyNativeMcp(id){
 return guidedRequest(`/native/profiles/${id}/verify-mcp`,{});
}

function nativeProfileCard(profile){
 const card=el('article','entity-card'),heading=el('div','entity-top');
 heading.append(productIcon(profile.harness),el('h4','entity-name',profile.label));
 card.append(heading,meta([
  ['MCP 登记',({online:'在线',disconnected:'已断开',awaiting_connection:'待首次连接',detached:'已解除接入'})[profile.connection_state]||(profile.registered_at?'已连接登记':'待首次连接')],
  ['上次连接',profile.last_connected_at?fullTime(profile.last_connected_at):'未连接'],
  ...(profile.mcp_verified_at?[['本机握手校验',fullTime(profile.mcp_verified_at)]]:[])
 ]));
 const id=el('code','mono native-profile-id',profile.profile_id);
 id.setAttribute('aria-label','配置档 ID');card.append(id);
 if(profile.detached)return card;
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
 if(profile.usage_scope&&['pi','dsh'].includes(profile.harness)){
  const mode=el('select'),actions=el('div','native-profile-fields'),message=el('p','form-note');
  message.setAttribute('role','status');
  for(const [value,label] of [['off','关闭'],['metrics','仅状态与用量'],['content','状态、用量与回复预览']])option(mode,value,label);
  mode.value=profile.usage_scope;mode.disabled=!canWrite();
  const store=button('保存采集范围','button secondary',async()=>{
   store.disabled=true;
   try{
    const reply=unwrap(await api(`/native/profiles/${profile.profile_id}/usage-scope`,{method:'POST',body:JSON.stringify(mode.value)}));
    profile.usage_scope=reply.usage_scope;message.textContent='已保存采集范围。';
   }catch(error){message.textContent=problem(error);}
   finally{store.disabled=!canWrite();}
  });
  store.disabled=!canWrite();actions.append(nativeSettingsField('原生用量采集',mode),store,message);card.append(actions);
 }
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
  if(nativeInstall&&agent.product_path&&agent.mcp==='not_configured'&&['pi','dsh','opencode','codex','claude-code'].includes(agent.harness)&&canWrite()){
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

async function connectInventoryMcp(harness,status=$('#agent-inventory-install-status'),{guided=false,onPreview=()=>{}}={}){
 if(inventoryMcpBusy)return;
 inventoryMcpBusy=true;
 const route=`/agent-inventory/mcp/${harness}`;
 status.hidden=false;status.textContent='正在检查原生客户端配置…';
 try{
  const preview=unwrap(await api(route));
  onPreview(preview);
  if(!preview.confirm){status.textContent=mcpStatus[preview.state];if(!guided)readAgentInventory();return;}
  const detail=el('div');
  const profileIndex=preview.args.indexOf('--profile');
  const profileId=profileIndex>=0?preview.args[profileIndex+1]:null;
  const boundary=profileId
   ?(canVerifyNativeMcp()?'保存后会自动验证 MCP 握手，发起权限默认关闭。':
     '这个 MCP 入口使用独立配置档，委派权限默认关闭。保存后在原生客户端重新载入。')
   :'当前 Daemon 安装的 MCP 入口使用本机 owner 权限。保存后在原生客户端重新载入。';
  detail.append(meta([['客户端',onboardKinds[harness]?.[0]||harness],['配置文件',preview.config]]),el('p','',boundary));
  if(preview.switch_required)detail.append(el('p','','旧配置会失去连接和委派权限，Agent 身份、项目关联和历史会保留。切换后请重新验证并授权。'));
  const command=meta([['启动程序',preview.executable],['启动参数',preview.args.join(' ')]]);
  if(guided){
   const details=el('details','panel-disclosure');
   details.append(el('summary','','高级启动信息'),command);detail.append(details);
  }else detail.append(command);
  if(!await confirmAction(preview.switch_required?'切换接入配置？':'写入 HarnessMesh MCP 配置？',detail)){status.textContent='接入预览已关闭';return;}
  const request={confirm:preview.confirm};
  if(preview.switch_required)request.switch=true;
  const saved=unwrap(await api(route,{method:'POST',body:JSON.stringify(request)}));
  status.textContent=saved.installed?'配置已保存。请在原生客户端重新载入，确认 HarnessMesh 已连接。':mcpStatus[saved.state];
  if(saved.installed&&profileId&&canVerifyNativeMcp()){
   status.textContent='配置已写入，正在验证 MCP 握手…';
   try{
    await verifyNativeMcp(profileId);
    status.textContent='MCP 握手通过，可以设置发起权限。';
   }catch{
    status.textContent='配置已写入。请在「委派与授权」中点「验证 MCP 连接」重试。';
   }
  }
  if(guided)await refreshAgentOnboarding(true);else await Promise.all([readAgentInventory(),readNativeProfiles()]);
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

function openAgentInventory(){
 $('#agent-inventory-install-status').hidden=true;inventoryDialog.showModal();readAgentInventory();readNativeProfiles();
}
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

$('#new-agent').addEventListener('click',toggleAgentPicker);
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
  if(['agents','legacy-agents','settings'].includes(state.view))openOnboarding();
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
 control.setAttribute('aria-label',label);
 field.append(control);
 return field;
}

function openNativeAgentSettings(agent){
 const {content}=nativePanelDialog(agent.name+' · 接单与默认项目');
 const guide=makeGuide(null,agent.harness);
 guide.agent=agent;guide.advanced=true;guide.card.classList.add('agent-guide-advanced');
 content.replaceChildren(guide.card);
 return guideAction(guide,()=>loadGuide(guide));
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
  for(const card of settings.cards||[])cards.append(meta([['Agent',card.label],['状态',card.stale?'暂不可达':card.accepts_delegation?'此电脑有接单权限':'此电脑暂不可派活'],['最后确认',fullTime(card.last_observed_at||card.last_connected_at)]]));
  status.textContent='双方开启此设置后交换名片。接单权限由执行端另行配置。';
  content.append(label,save,cards,check,result);
 }catch(error){status.textContent=problem(error);}
}

async function openSessionShares(peer){
 const {dialog,content,status}=nativePanelDialog(peer.card.display_name+' · 会话共享');
 const route='/peers/'+peer.card.node_id+'/session-shares';
 const handbackAvailable=state.runtime?.daemon?.api_features?.includes('native-history-handback-v1');
 try{
  const [shares,sessions,projects]=await Promise.all([api(route).then(unwrap),api('/sessions/summary').then(reply=>unwrap(reply.sessions)),api('/projects').then(unwrap)]);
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
  const handback=button('交还原生会话','button secondary',async()=>{
   if(!await confirmAction('交还原生会话？','Host 会结束 HarnessMesh 对这段会话的接管。确认释放后，可用原客户端重新打开。'))return;
   try{
    const result=unwrap(await api(`/sessions/${choice.value}/native-handback`,{method:'POST',body:'{}'}));
    const record=sessions.sessions.find(session=>session.session_id===result.session_id);
    if(record)record.status='closed';
    status.textContent='已释放，可在原生客户端打开原会话。会话 ID '+result.agent_session_id;
    update();
   }catch(error){status.textContent=problem(error);}
  });
  handback.type='button';form.append(handback);
  function update(){
   const share=shares.find(row=>row.session===choice.value);
   for(const [key,input] of Object.entries(inputs))input.checked=Boolean(share?.access?.[key]??share?.[key]);
   save.disabled=!choice.value||!canWrite();
   const session=sessions.sessions.find(row=>row.session_id===choice.value);
   handback.hidden=!(handbackAvailable&&session?.agent_session_id&&session.status==='idle'&&session.node_id===localNodeId());
   handback.disabled=!canWrite();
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
  status.textContent=available.size?(deviceGrantsReady()?'选择允许这台电脑使用的已有会话及其权限。':'先共享会话所属项目，再选择这个配对节点可以访问的内容。'):'本机没有可配置的会话。';
  content.append(form);update();
  if(handbackAvailable&&canWrite()){
   const section=el('form','form-grid'),project=el('select'),history=el('select'),note=el('p','form-note full-field');
   const listed=new Map();
   let revision=0;
   option(project,'','选择项目');
   for(const item of projects.filter(item=>!item.hidden&&(peer.device_grant==='enabled'||item.shared)))option(project,item.project_id,item.name);
   const adopt=el('button','button secondary','接管并选择会话');adopt.type='submit';adopt.disabled=true;
   const read=button('列出原生会话','button secondary',async()=>{
    const version=++revision;
    history.replaceChildren();listed.clear();adopt.disabled=true;
    note.textContent='正在从原生 Agent 读取历史…';
    try{
     const result=unwrap(await api(`/projects/${encodeURIComponent(project.value)}/history`,{signal:AbortSignal.timeout(30000)}));
     if(version!==revision||!dialog.open)return;
     for(const agent of result.agents||[])for(const session of agent.sessions||[]){
      const key=`${agent.agent_id}/${session.agent_session_id}`;
      listed.set(key,{agent,session});option(history,key,`${agent.agent_name} · ${session.title||'无标题会话'}`);
     }
     adopt.disabled=!listed.size;
     note.textContent=listed.size?'':'该项目没有可接管的历史，或适配器未开放历史目录。';
    }catch(error){if(version===revision)note.textContent=problem(error);}
   });
   read.disabled=!project.value;
   project.addEventListener('change',()=>{revision++;listed.clear();history.replaceChildren();adopt.disabled=true;read.disabled=!project.value;});
   section.append(nativeSettingsField('项目目录',project),read,nativeSettingsField('原生会话',history),adopt,note);
   section.addEventListener('submit',async event=>{
    event.preventDefault();
    const found=listed.get(history.value),projectId=project.value;
    if(!found||adopt.disabled)return;
    if(!await confirmAction('接管这段原生会话？','请先在原生客户端中关闭这段会话，确认原进程已释放它。接管时会尝试恢复上下文，授权需要另行保存。'))return;
    adopt.disabled=true;
    try{
     const {agent,session}=found;
    const record=unwrap(await api(`/projects/${encodeURIComponent(projectId)}/adopt-native`,{method:'POST',body:JSON.stringify({agent_id:agent.agent_id,agent_session_id:session.agent_session_id,released_by_owner:true}),signal:AbortSignal.timeout(40000)}));
     if(!available.has(record.session_id))option(choice,record.session_id,record.title||record.session_id);
     available.set(record.session_id,record.title||record.session_id);
     sessions.sessions.push(record);choice.value=record.session_id;update();
     note.textContent='已选择会话。请等待恢复确认，再保存该配对电脑的会话权限。';
    }catch(error){note.textContent=problem(error);}
    finally{adopt.disabled=!listed.size;}
   });
   content.append(el('h3','','接管原生会话'),section);
  }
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

// A local profile and its optional execution Agent share this card. The guided
// path reads presence and the selected product. Full scans are available in the CLI.
const agentGuides=new Map();
let guidedProfiles=[],legacyMcpClients=[],guidedProjects=[],guidedPresenceBusy=null,guidedPresenceError=false;
let inspectedGuide=null;

function guidedOnboardingAvailable(){
 return state.runtime?.daemon?.api_features?.includes('guided-agent-onboarding-v1')===true;
}
function guidedRequest(path,value,timeout=40000){
 return api(path,{method:'POST',body:JSON.stringify(value),signal:AbortSignal.timeout(timeout)}).then(unwrap);
}
async function refreshAgentOnboarding(fresh=false){
 if(!guidedOnboardingAvailable())return;
 if(guidedPresenceBusy){
  if(!fresh)return guidedPresenceBusy;
  await guidedPresenceBusy;
 }
 guidedPresenceBusy=(async()=>{
  const legacyAvailable=state.runtime?.daemon?.api_features?.includes('legacy-mcp-detach-v1');
  const [profiles,legacy,projects]=await Promise.allSettled([
   api('/native/profiles').then(unwrap),
   legacyAvailable?api('/agent-inventory/legacy-mcp').then(unwrap):[],
   state.runtime?.capabilities?.project_collaboration?api('/projects').then(unwrap):[]
  ]);
  if(profiles.status==='fulfilled')guidedProfiles=profiles.value;
  if(legacy.status==='fulfilled')legacyMcpClients=legacy.value;
  if(projects.status==='fulfilled')guidedProjects=projects.value;
  guidedPresenceError=profiles.status==='rejected'||legacy.status==='rejected';
 })().finally(()=>{
  guidedPresenceBusy=null;
  renderAgentSidebar();
  if(progressState.agent)renderProgress();
  if(state.view==='agents')renderAgents();
 });
 return guidedPresenceBusy;
}
function makeGuide(key,harness){
 const card=el('article','entity-card agent-guide');
 const name=el('h3','entity-name directory-name');
 const host=el('span','guide-host');
 const connection=el('span','guide-card-state');
 const receiveConnection=el('span','guide-card-state');receiveConnection.hidden=true;
 const labels=el('div');labels.append(name,host);
 const title=el('div','guide-title');title.append(productIcon(harness),labels);
 const states=el('div','guide-connection-states');states.append(connection,receiveConnection);
 const top=el('header','entity-top');top.append(title,states);
 const actions=el('div','guide-capabilities');
 const setup=el('fieldset','guide-controls guide-setup');
 const permissions=el('fieldset','guide-controls guide-device-permissions');
 const observation=el('fieldset','guide-controls guide-observation');
 const execution=el('fieldset','guide-controls guide-execution');
 const checks=el('div','guide-checks');
 const status=el('p','form-note guide-status');status.setAttribute('role','status');status.hidden=true;
 const guide={key,harness,card,name,host,connection,receiveConnection,actions,setup,permissions,observation,execution,checks,status,project:'',busy:false};
 name.tabIndex=-1;
 const firstLoad=el('div','guide-first-load');
 const firstLoadNote=el('p','form-note','正在读取接入设置…');
 firstLoadNote.setAttribute('role','status');
 const firstLoadRetry=button('重新读取','button secondary',()=>inspectGuideSettings(guide));
 firstLoadRetry.hidden=true;
 firstLoad.append(firstLoadNote,firstLoadRetry);
 Object.assign(guide,{firstLoad,firstLoadNote,firstLoadRetry});
 guide.refresh=button('刷新接入状态','text-button guide-refresh',()=>guideAction(guide,async()=>{
  await refreshAgentOnboarding(true);await loadGuide(guide);
 }));
 const feedback=el('div','guide-feedback');feedback.append(status,guide.refresh);
 guide.feedback=feedback;
 guide.legacyNote=el('p','guide-legacy-note','旧版 MCP 条目仍保存在客户端配置中。');
 const foot=el('div','guide-card-footer');
 guide.foot=foot;
 guide.detach=button('解除接入','text-button guide-detach',()=>detachGuide(guide));
 foot.append(guide.detach);
 const id='agent-capabilities-'+crypto.randomUUID();
 const capability=(role,label,direction)=>{
  const row=el('section','guide-capability guide-capability-'+role),fields=el('fieldset','guide-capability-fields');
  const body=el('div','guide-controls'),marks=el('span','guide-capability-icon'),labels=el('div','guide-capability-labels');
  const heading=el('header','guide-capability-heading'),title=el('h4','',label),state=el('span','guide-capability-state');
  const steps=el('ol','guide-capability-steps');steps.setAttribute('role','list');steps.setAttribute('aria-label',label+'步骤');
  const controls=el('div','guide-capability-actions');
  body.id=id+'-'+role;
  title.id=body.id+'-title';
  row.setAttribute('aria-labelledby',title.id);
  marks.append(icon(direction,'sm'));labels.append(title,state);
  heading.append(marks,labels,controls);
  fields.append(heading,steps,body);row.append(fields);actions.append(row);
  return {row,body,fields,state,steps,controls};
 };
 guide.source=capability('source','发起委派','send');
 guide.receive=capability('receive','接收委派','server');
 const tabs=el('div','guide-tabs');tabs.setAttribute('role','tablist');tabs.setAttribute('aria-label','Agent 设置');
 const panels={delegation:el('div'),execution,observation,checks};
 const tabButtons={};
 for(const [tab,label] of Object.entries({delegation:'委派与授权',execution:'执行与目录',observation:'会话上报',checks:'接入检查'})){
  const panel=panels[tab];panel.id=id+'-panel-'+tab;panel.setAttribute('role','tabpanel');
  const control=button(label,'guide-tab',()=>{guide.tab=tab;updateGuideHeader(guide);});
  control.type='button';control.id=id+'-tab-'+tab;control.setAttribute('role','tab');control.setAttribute('aria-controls',panel.id);
  panel.setAttribute('aria-labelledby',control.id);
  control.addEventListener('keydown',event=>{
   const visible=Object.keys(tabButtons).filter(key=>!tabButtons[key].hidden),current=visible.indexOf(tab);
   const index={Home:0,End:visible.length-1,ArrowLeft:(current+visible.length-1)%visible.length,ArrowRight:(current+1)%visible.length}[event.key];
   if(index===undefined)return;
   event.preventDefault();tabButtons[visible[index]].click();tabButtons[visible[index]].focus();
  });
  tabButtons[tab]=control;tabs.append(control);
 }
 Object.assign(guide,{tabs,panels,tabButtons,tab:'delegation'});
 guide.completion=el('p','guide-completion');guide.completion.hidden=true;
 guide.completion.append(icon('check','sm'),'已完成接入 · 可发起委派并接单');
 panels.delegation.append(actions,guide.completion,permissions);
 guide.checkRows=el('div','guide-check-rows');
 guide.checkRefresh=settingsRow('接入状态',guide.refresh);
 checks.append(guide.checkRows,guide.checkRefresh,foot);
 feedback.replaceChildren(status);
 card.append(top,firstLoad,guide.legacyNote,setup,tabs,...Object.values(panels),feedback);
 if(key!==null)agentGuides.set(key,guide);
 return guide;
}
function showAgentGuide(card){
 const guide=card&&state.view==='agents'?agentGuides.get(card.dataset.agentKey):null;
 if(guide===inspectedGuide)return;
 inspectedGuide=guide;
 if(!guide||guide.card!==card||guide.legacyMcp||guide.busy)return;
 inspectGuideSettings(guide);
}
function inspectGuideSettings(guide){
 if(guide.busy)return;
 guide.loadError='';
 void guideAction(guide,async()=>{
  try{
   await loadGuide(guide);
   guideStatus(guide);
  }catch(error){
   if(!guide.loaded)guide.loadError=problem(error);
   throw error;
  }
 });
}
function guidedAgentCards(agents){
 const used=new Set(),visible=[];
 function add(key,harness,agent,profile){
  const current=agentGuides.get(key)||
   [...agentGuides.values()].find(item=>!used.has(item)&&(
    agent&&item.agent?.agent_id===agent.agent_id||
    profile&&item.expectedProfile===profile.profile_id
   ));
  const guide=current||makeGuide(key,harness);
  if(used.has(guide))return;
  if(guide.key!==key){
   const oldKey=guide.key;
   agentGuides.delete(oldKey);
   guide.key=key;
   agentGuides.set(key,guide);
   if(agentSelection.active===oldKey)agentSelection.active=key;
  }
  used.add(guide);
  guide.agent=agent||guide.agent;
  const verifiedNow=nativeMcpVerified(profile)&&!nativeMcpVerified(guide.profile);
  const scopeChanged=profile&&profile.scope!==guide.profile?.scope;
  guide.profile=profile||null;
  if((verifiedNow||scopeChanged)&&guide.loaded&&!guide.busy)drawGuide(guide);
  updateGuideHeader(guide);
  visible.push(guide.card);
 }
 const byId=new Map(agents.map(agent=>[agent.agent_id,agent]));
 const owners=new Set();
 const selections=new Map();
 for(const profile of guidedProfiles){
  const agent=byId.get(profile.receiver_agent_id||profile.profile_id);
  if(profile.needs_selection||profile.connection_state==='needs_selection'){
   if(!selections.has(profile.harness))selections.set(profile.harness,[]);
   selections.get(profile.harness).push(profile);
  }
  if(profile.detached&&!pendingAgentCleanup(profile))continue;
  if(agent)owners.add(agent.agent_id);
  if(profile.selected===false)continue;
  add(profile.profile_id,profile.harness,agent,profile);
 }
 for(const [harness,choices] of selections){
  const key='choose:'+harness;
  const guide=agentGuides.get(key)||makeGuide(key,harness);
  guide.primaryChoices=choices;
  used.add(guide);
  updateGuideHeader(guide);
  visible.push(guide.card);
 }
 for(const agent of agents){
  if(!owners.has(agent.agent_id))add(agent.agent_id,agent.harness,agent,null);
 }
 for(const harness of legacyMcpClients){
  const key='legacy-mcp:'+harness;
  const guide=agentGuides.get(key)||makeGuide(key,harness);
  guide.legacyMcp=true;
  guide.card.dataset.legacyMcp='';
  used.add(guide);
  updateGuideHeader(guide);
  visible.push(guide.card);
 }
 for(const guide of agentGuides.values()){
  if(used.has(guide))continue;
  if(guide.key.startsWith('product:')&&!visible.some(card=>card.dataset.agentKind===guide.harness)){updateGuideHeader(guide);visible.unshift(guide.card);}
  else if(!guide.busy)agentGuides.delete(guide.key);
 }
 const note=$('#agent-connection-note');
 note.hidden=!guidedPresenceError;
 if(guidedPresenceError)note.textContent='暂时读不到 MCP 连接状态。';
 return visible;
}
function pendingAgentCleanup(profile){
 const cleanup=profile?.detach_cleanup;
 return !!cleanup&&['mcp','acp'].some(key=>cleanup[key]?.status!=='complete');
}
function receiverDirectoryReady(guide){
 return !!(guide.receiver?.default_project_id||guide.agent||
  (guide.project?guide.projects?.some(project=>project.project_id===guide.project&&!project.hidden):
   guide.inspection?.has_default_directory));
}
function renderGuideSteps(guide){
 const {agent,profile,entry,receiver}=guide;
 const connected=!guidedPresenceError&&profile?.connection_state==='online';
 const verified=nativeMcpVerified(profile);
 const source=[
  ['写入 MCP 配置',verified||entry?.mcp==='configured'],
  ['验证握手',verified],
  ['客户端连接',connected],
  ['设置委派范围',!!profile&&profile.scope!=='denied'],
 ];
 const runVerified=agent?.probe?.managed_run==='passed';
 const enabled=receiver?.enabled??agent?.capabilities?.includes('native-receiver-enabled');
 const receive=[
  ['选择项目目录',receiverDirectoryReady(guide)],
  ...(entry?.separate_adapter?[['安装 ACP 适配器',!!(entry.adapter_path||agent)]]:[]),
  ['检查并登记 ACP',!!agent],
  ['验证运行',runVerified],
  ['开启接单',enabled],
 ];
 for(const [track,steps] of [[guide.source,source],[guide.receive,receive]]){
  const current=steps.findIndex(([,done])=>!done);
  track.steps.replaceChildren(...steps.map(([label,done],index)=>{
   const row=el('li','guide-capability-step'),mark=el('span','guide-step-mark');
   row.dataset.state=done?'complete':index===current?'current':'pending';
   if(index===current)row.setAttribute('aria-current','step');
   if(done)mark.append(icon('check','sm'));
   mark.setAttribute('aria-hidden','true');
   row.append(mark,el('span','',label));
   if(done)row.append(el('span','sr-only','已完成'));
   return row;
  }));
 }
 guide.completion.hidden=guide.actions.hidden||guide.source.row.hidden||guide.receive.row.hidden||
  ![...source,...receive].every(([,done])=>done);
}
function updateGuideHeader(guide){
 const {agent,profile,harness}=guide;
 const cleaning=pendingAgentCleanup(profile);
 const firstLoad=!guide.loaded&&!guide.advanced&&!guide.legacyMcp&&!cleaning;
 const profileName=profile?.label===harness?productName(harness):profile?.label;
 const title=profileName||agent?.name||productName(harness);
 if(guide.name.dataset.label!==title){
  guide.name.textContent=title;
  guide.name.dataset.label=title;
 }
 const host=data('node',{}).node?.display_name;
 guide.host.textContent=host?host+' · 本机':'本机';
 const connected=!guidedPresenceError&&profile?.connection_state==='online';
 const receiverEnabled=guide.receiver?.enabled??agent?.capabilities?.includes('native-receiver-enabled');
 const verified=agent?.probe?.managed_run==='passed'&&['idle','busy'].includes(agent?.availability);
 const receive=agent?.availability==='disabled'?'已停用':!agent?'未配置':
  !verified?'待验证':receiverEnabled?'已开启':guide.receiver?.configured?'已暂停':'待开启';
 const needsVerification=receive==='待验证'&&agent?.probe?.managed_run!=='passed';
 const waiting=profile&&profile.connection_state!=='not_configured'&&!nativeMcpVerified(profile);
 const draft=!agent&&!profile&&!guide.legacyMcp;
 const mcp=guidedPresenceError?'状态待核对':connected?'已连接':
  profile?.connection_state==='disconnected'?'已断开':
  profile?.mcp_verified_at&&!profile.registered_at?'待首次连接':waiting?'待验证':
  profile&&profile.connection_state!=='not_configured'?'未连接':'未接入';
 const [connection,tone]=cleaning?['解除未完成','attention']:guide.primaryChoices?['待选择主接入','attention']:
  guide.inspection?.current_configuration===false&&profile?['待切换配置','attention']:
  guide.legacyMcp?['旧版 MCP','attention']:
  needsVerification?['运行待验证','attention']:connected?['已连接','ready']:
  waiting?['待连接','attention']:draft?['待接入','']:
  profile?.mcp_verified_at&&!profile.registered_at?['握手通过','ready']:
  profile?[mcp,'']:
  receive==='已停用'?['已停用','']:['已登记 ACP','ready'];
 guide.connection.textContent=connection;
 guide.connection.dataset.tone=tone;
 guide.receiveConnection.hidden=!guide.loaded||guide.advanced||guide.legacyMcp||cleaning||outboundOnly();
 guide.receiveConnection.textContent=verified&&receiverEnabled?'可接单':agent?'ACP 已登记':'ACP 待登记';
 guide.receiveConnection.dataset.tone=verified&&receiverEnabled?'ready':'';
 guide.card.dataset.agentKey=guide.key||'';
 guide.card.dataset.agentName=title;
 guide.card.dataset.agentKind=harness;
 guide.card.dataset.agentStatus=connection;
 guide.card.dataset.agentTone=tone;
 const projectId=guide.receiver?.default_project_id||agent?.project_ids?.[0];
 const project=guide.projects?.find(item=>item.project_id===projectId)||guidedProjects.find(item=>item.project_id===projectId);
 guide.card.dataset.agentSearch=[title,productName(harness),harness,project?.name].filter(Boolean).join(' ');
 if(guide.sourceConnection){
  const {hint,scopeFields,check}=guide.sourceConnection;
  guide.source.state.textContent='MCP '+mcp;
  guide.source.state.dataset.tone=connected?'ready':'';
  hint.hidden=connected||guidedPresenceError;
  const awaitingClient=!profile?.registered_at&&profile?.scope==='denied';
  scopeFields.hidden=awaitingClient;
  check.hidden=!awaitingClient;
 }
 if(agent){
  guide.receive.state.textContent=receive;
  guide.receive.state.dataset.tone=receive==='已开启'?'ready':receive==='待验证'?'attention':'';
 }
 guide.card.dataset.harness=harness;
 if(profile)guide.card.dataset.nativeProfile=profile.profile_id;
 else delete guide.card.dataset.nativeProfile;
 if(agent)guide.card.dataset.agentId=agent.agent_id;
 else delete guide.card.dataset.agentId;
 guide.detach.hidden=guide.advanced||(!profile&&!agent&&!guide.legacyMcp)||(profile&&!state.runtime?.daemon?.api_features?.includes('native-mcp-detach-v1'));
 guide.detach.disabled=guide.busy||!canWrite();
 guide.detach.textContent=cleaning?'重试解除':'解除接入';
 guide.foot.hidden=guide.detach.hidden;
 guide.refresh.disabled=guide.busy;
 guide.checkRefresh.hidden=guide.legacyMcp;
 guide.checkRows.replaceChildren(
  settingsRow('MCP 连接',el('span','settings-switch-value',mcp)),
  settingsRow('ACP 适配器',el('span','settings-switch-value',agent?.probe?.version_supported?'握手通过':'待检查')),
  settingsRow('运行验证',el('span','settings-switch-value',agent?.probe?.managed_run==='passed'?'已通过':'待验证'))
 );
 if(cleaning)guide.checkRows.replaceChildren(agentDetachDetails(profile.detach_cleanup));
 guide.checkRows.hidden=guide.legacyMcp;
 guide.legacyNote.hidden=!guide.legacyMcp;
 const setup=!!guide.primaryChoices||!!(profile&&guide.inspection?.current_configuration===false);
 guide.setup.hidden=cleaning||!setup||!guide.loaded;
 guide.source.row.hidden=guide.advanced||onboardCustom(harness)&&!profile;
 guide.receive.row.hidden=!guide.advanced&&outboundOnly();
 guide.actions.hidden=cleaning||guide.legacyMcp||setup||!guide.loaded||(guide.source.row.hidden&&guide.receive.row.hidden);
 guide.actions.classList.toggle('single',guide.source.row.hidden||guide.receive.row.hidden);
 if(guide.loaded&&!guide.advanced&&!guide.legacyMcp)renderGuideSteps(guide);
 guide.feedback.hidden=guide.legacyMcp||firstLoad;
 guide.firstLoad.hidden=!firstLoad;
 guide.firstLoad.setAttribute('aria-busy',String(firstLoad&&!guide.loadError));
 guide.firstLoadNote.textContent=guide.loadError||'正在读取接入设置…';
 guide.firstLoadRetry.hidden=!guide.loadError;
 guide.permissions.hidden=guide.actions.hidden||guide.receive.row.hidden||!guide.permissions.childElementCount;
 guide.observation.hidden=cleaning||guide.legacyMcp||setup||!profile||!guide.observation.childElementCount;
 const tabbed=!guide.advanced&&!guide.legacyMcp&&!setup&&guide.loaded;
 const available={delegation:!guide.actions.hidden,execution:!cleaning&&!guide.receive.row.hidden&&!!guide.execution.childElementCount,
  observation:!guide.observation.hidden,checks:true};
 guide.tabs.hidden=!tabbed;
 guide.card.classList.toggle('guide-tabbed',tabbed);
 const selected=available[guide.tab]?guide.tab:available.delegation?'delegation':'checks';
 for(const [key,control] of Object.entries(guide.tabButtons)){
  const active=selected===key;
  control.hidden=!available[key];control.tabIndex=active?0:-1;
  control.setAttribute('aria-selected',String(active));
  const panel=guide.panels[key];
  panel.hidden=firstLoad||(tabbed?!active:({delegation:guide.actions.hidden,execution:true,observation:guide.observation.hidden,checks:guide.advanced})[key]);
 }
 for(const fieldset of [guide.setup,guide.permissions,guide.observation,guide.execution,guide.source.fields,guide.receive.fields])fieldset.disabled=guide.busy||!canWrite();
}
function agentDetachDetails(cleanup){
 const list=el('ul','guide-detach-checklist');
 const items=[
  ['mcp','MCP · 发起委派','断开连接并移除客户端中的 HarnessMesh MCP 配置。'],
  ['acp','ACP · 接单执行','注销执行入口，关闭受管会话和进程。仅清理本节点安装、没有其他 Agent 使用的适配器。']
 ];
 for(const [key,name,description] of items){
  const step=cleanup?.[key],item=el('li');
  item.append(el('strong','',name));
  if(step)item.append(el('span','detach-step-state '+step.status,step.status==='complete'?'已清理':step.status==='failed'?'清理失败':'待清理'));
  if(!step||step.status!=='complete')item.append(el('p','form-note',step?.error||description));
  list.append(item);
 }
 return list;
}
function agentDetachResult({name,cleanup,manualMcp}){
 const result=el('div','agent-inspector-empty agent-detach-result');
 const title=el('h2','',name+' 已解除接入');
 const add=button('接入 Agent','button',toggleAgentPicker);add.disabled=!canWrite();
 result.append(icon('check'),title,agentDetachDetails(cleanup));
 if(manualMcp)result.append(el('p','','请在原客户端移除手动添加的 HarnessMesh MCP 条目。'));
 result.append(el('p','','历史回执和会话保留在本机。'),add);
 return result;
}
function guideStatus(guide,message='',error=false){
 guide.status.hidden=!message;
 guide.status.textContent=message;
 guide.status.classList.toggle('error',error);
}
async function guideAction(guide,operation){
 if(guide.busy)return;
 guide.busy=true;
 updateGuideHeader(guide);
 try{await operation();}
 catch(error){guideStatus(guide,problem(error),true);}
 finally{guide.busy=false;updateGuideHeader(guide);}
}
async function detachGuide(guide){
 if(guide.busy||!canWrite())return;
 const name=guide.name.dataset.label;
 const history='该 Agent 的记录会从「运行与进展」移除。历史回执和会话保留在本机。';
 if(!guide.profile&&!guide.legacyMcp&&!state.runtime?.daemon?.api_features?.includes('native-detach-cleanup-v1')){
  await act('agents',guide.agent.agent_id,'retire',`解除 ${name} 的接入？`,`将停用此 Agent 的接单能力。\n${history}`);
  void refreshProgress(true);
  return;
 }
 guide.busy=true;
 updateGuideHeader(guide);
 const release=await claimAction();
 let applying=false;
 try{
  const id=guide.profile?.profile_id||guide.agent?.agent_id;
  const manualMcp=guide.entry?.mcp==='manual'&&!!guide.profile?.registered_at;
  const route=guide.legacyMcp?`/agent-inventory/legacy-mcp/${guide.harness}/detach`:`/native/profiles/${id}/detach`;
  const preview=unwrap(await api(route));
  if(guide.legacyMcp&&!preview.paths.length){
   await refreshAgentOnboarding();
   toast('这条旧版 MCP 配置已变更。');
   return;
  }
  const detail=el('div');
  const retry=pendingAgentCleanup({detach_cleanup:preview.cleanup});
  if(id)detail.append(agentDetachDetails(preview.cleanup));
  if(preview.mcp_problem)detail.append(el('p','form-note',preview.mcp_problem));
  if(preview.paths.length){
   detail.append(el('p','','将从以下客户端配置移除对应的 HarnessMesh MCP 条目。'));
   const paths=el('ul');
   for(const path of preview.paths)paths.append(el('li','mono',path));
   detail.append(paths);
  }else if(manualMcp)detail.append(el('p','','解除会撤销 MCP 连接。请在原客户端移除手动添加的 HarnessMesh 条目。'));
  else if(!id)detail.append(el('p','','本机未找到可移除的 MCP 条目。手动配置在其他位置的条目可从原客户端移除。'));
  if(id)detail.append(el('p','form-note',retry?'只重试未完成的清理项。':history));
  if(!await confirmAction(retry?`继续解除 ${name} 的接入？`:`解除 ${name} 的接入？`,detail,
   id?{accept:retry?'重试解除':'确认解除',danger:true}:undefined))return;
  applying=true;
  const result=await guidedRequest(route,{confirm:preview.confirm});
  if(id&&result.detached===false){
   guide.tab='checks';
   if(guide.profile)guide.profile.detach_cleanup=result.cleanup;
   await refreshAgentOnboarding(true);
   toast('解除未完成，请在接入检查中重试失败项。');
   return;
  }
  if(id)guidedProfiles=guidedProfiles.filter(profile=>profile.profile_id!==id);
  else legacyMcpClients=legacyMcpClients.filter(harness=>harness!==guide.harness);
  agentGuides.delete(guide.key);
  guide.card.remove();
  if(id&&result.cleanup)agentSelection.detachResult={name,cleanup:result.cleanup,manualMcp};
  if(state.view==='agents')renderAgents();
  await refresh();
  void refreshProgress(true);
  toast(id&&!manualMcp?`${name} 已解除接入，MCP 与 ACP 均已清理。`:`${name} 已解除接入。`);
 }catch(error){
  const conflict=applying||guide.legacyMcp?'客户端配置或任务状态发生变化，请重新预览后再试。':'请先处理该 Agent 未结束的任务和会话，再解除接入。';
  toast(error.code==='TASK_CONFLICT'?conflict:error.code==='INVALID_INPUT'?'无法安全修改 MCP 配置，请检查原客户端的配置。':problem(error));
 }finally{
  release();
  guide.busy=false;
  updateGuideHeader(guide);
 }
}
async function loadGuide(guide){
 const selected='/agent-inventory/onboard/'+guide.harness;
 if(guide.primaryChoices){drawGuide(guide);return;}
 const receives=guide.advanced||!outboundOnly();
 const reads=[onboardCustom(guide.harness)&&guide.agent?null:api(selected).then(unwrap),
  receives?api('/projects').then(unwrap):null,
  receives&&guide.agent?api('/native/receivers/'+guide.agent.agent_id).then(unwrap):null];
 const [inspection,projects,receiver]=await Promise.all(reads);
 if(inspection){guide.inspection=inspection;guide.entry=inspection.entry;}
 if(projects)guide.projects=projects;
 if(receiver)guide.receiver=receiver;
 drawGuide(guide);
}
function drawGuide(guide){
 guide.loaded=true;
 for(const container of [guide.setup,guide.permissions,guide.observation,guide.execution,guide.source.body,guide.source.controls,guide.receive.body,guide.receive.controls])container.replaceChildren();
 if(guide.primaryChoices)drawPrimaryChoice(guide);
 else if(guide.profile&&guide.inspection?.current_configuration===false)drawConfigurationSwitch(guide);
 else{
  if(!guide.advanced&&(!onboardCustom(guide.harness)||guide.profile))drawSourceGuide(guide);
  if(guide.advanced||!outboundOnly())drawReceiverGuide(guide);
  drawObservationGuide(guide);
 }
 updateGuideHeader(guide);
}
function drawObservationGuide(guide){
 const {profile,harness,observation}=guide;
 if(!profile?.usage_scope||!['codex','pi','dsh'].includes(harness))return;
 const codex=harness==='codex';
 const mode=el('select');
 mode.setAttribute('aria-label','上报范围');
 option(mode,'off','关闭原生上报');
 option(mode,'metrics',codex?'仅完成状态':'仅状态与用量');
 option(mode,'content',codex?'完成状态与回复预览':'状态、用量与回复预览');
 mode.value=profile.usage_scope;
 const save=button('保存上报范围','button secondary',()=>guideAction(guide,async()=>{
  const setting=await guidedRequest(`/native/profiles/${profile.profile_id}/usage-scope`,mode.value);
  profile.usage_scope=setting.usage_scope;
  if(guide.profile?.profile_id===profile.profile_id)guide.profile.usage_scope=setting.usage_scope;
  mode.value=setting.usage_scope;
  syncSave();
  guideStatus(guide,'已保存会话上报范围。');
  void refreshProgress(true);
 }));
 const syncSave=()=>{save.hidden=mode.value===profile.usage_scope;};
 mode.addEventListener('change',syncSave);syncSave();
 observation.append(settingsRow('上报范围',mode,save),el('p','form-note',codex?
  'Codex 启用结束通知后，从下一轮起按此范围上报。开启预览会在本机保存最后一条回复的片段。':
  '原生采集插件负责上报状态和实际用量。保存回复预览还需要插件启用内容采集。'));
}
function drawPrimaryChoice(guide){
 const choices=el('select');
 option(choices,'','请选择要继续使用的配置');
 for(const profile of guide.primaryChoices){
  option(choices,profile.profile_id,profile.label+' · '+profile.profile_id.slice(0,8));
 }
 const save=button('保留所选接入','button',()=>guideAction(guide,async()=>{
  if(!choices.value)return;
  if(!await confirmAction('保留这个 Agent 接入？',el('p','','其余配置会失去连接和委派权限，已有历史会保留。')))return;
  await guidedRequest('/native/profiles/'+choices.value+'/select',{});
  agentSelection.active=choices.value;
  await refreshAgentOnboarding(true);
 }));
 save.disabled=true;
 choices.addEventListener('change',()=>{save.disabled=!choices.value;});
 guide.setup.append(el('p','form-note','这台电脑检测到同一客户端的多个旧接入，请选一个继续使用。'),
  nativeSettingsField('保留的接入',choices),save);
}
function drawConfigurationSwitch(guide){
 guide.setup.append(el('p','form-note','当前客户端配置与先前接入不同。切换后继续使用此 Agent，并重新验证 MCP 和接单能力。'),
  button('切换接入配置','button',()=>guideAction(guide,async()=>{
   await connectInventoryMcp(guide.harness,guide.status,{guided:true});
   await loadGuide(guide);
  })));
}
function drawSourceGuide(guide){
 const {entry,profile,source}=guide;
 guide.sourceConnection=null;
 if(!nativeMcpVerified(profile)){
  const state=entry?.mcp||'not_configured';
  let status=mcpStatus[state]||'状态待核对',control,hint='';
  if(profile&&state==='configured'&&canVerifyNativeMcp()){
   status='已写入 · 待验证';
   control=button('验证 MCP 连接','button secondary',()=>guideAction(guide,async()=>{
    guideStatus(guide,'正在验证 MCP 握手…');
    await verifyNativeMcp(profile.profile_id);
    await refreshAgentOnboarding(true);
    await loadGuide(guide);
    guideStatus(guide);
   }));
  }else if(!entry?.product_path){
   status='待安装客户端';
  }else if(state==='manual'){
   hint='用 hmesh native create 建立配置档，再在客户端添加 MCP。';
  }else if(state==='not_configured'){
   control=button('接入 MCP','button',()=>guideAction(guide,async()=>{
    await connectInventoryMcp(guide.harness,guide.status,{guided:true,onPreview:preview=>{
     const index=preview.args.indexOf('--profile');
     if(index>=0)guide.expectedProfile=preview.args[index+1];
    }});
    await loadGuide(guide);
    if(nativeMcpVerified(guide.profile))guideStatus(guide);
   }));
  }else if(state==='configured'){
   const current=agentGuides.get(entry?.native_profile_id);
   if(current&&current!==guide){
    status='已配置';
    control=button('查看当前配置档','button secondary',()=>{
     agentSelection.active=current.key;
     renderAgents();
    });
   }else hint=entry?.native_profile_id?
    '请在原生客户端重新载入 MCP，等待首次连接。':
    '此 MCP 条目使用旧版入口，移除后可在这里接入新配置。';
  }
  source.state.textContent=state==='not_configured'&&entry?.product_path?'MCP 未接入':status;
  source.state.dataset.tone='';
  if(control)source.controls.append(control);
  if(hint)source.body.append(el('p','form-note guide-inline-note',hint));
  return;
 }
 const baseline=[profile.profile_id,profile.installation,profile.scope].join('/');
 const draft=guide.sourceDraft?.baseline===baseline?guide.sourceDraft:null;
 const scope=el('select');scope.setAttribute('aria-label','委派范围');
 for(const [value,label]of Object.entries(nativeScopeLabels))option(scope,value,label);
 scope.value=draft?.scope??profile.scope;
 const inspect=button('查看接入','text-button guide-mcp-inspect',()=>{
  guide.tabButtons.checks.click();
  guide.refresh.focus();
 });
 const save=button('保存发起授权','button secondary',()=>guideAction(guide,async()=>{
  const updated=await guidedRequest('/native/profiles/'+profile.profile_id,{scope:scope.value,discoverable:true});
  Object.assign(profile,updated);
  guide.sourceDraft=null;
  guideStatus(guide,'已保存发起授权。');
  await refreshAgentOnboarding(true);
  syncSave();
 }));
 const syncSave=()=>{
  save.hidden=scope.value===profile.scope;
  inspect.hidden=!save.hidden;
  guide.sourceDraft=save.hidden?null:{baseline,scope:scope.value};
 };
 scope.addEventListener('change',syncSave);
 syncSave();
 const clientHint=el('p','form-note guide-inline-note',guide.harness==='dsh'?'运行 dsh web 后会加载 MCP 配置。':
  '打开或重新载入原生客户端以使用 MCP。');
 const check=button('重新检查连接','button secondary',()=>guideAction(guide,async()=>{
  await refreshAgentOnboarding(true);
  guideStatus(guide,guide.profile?.connection_state==='online'?'MCP 已连接。':'还没检测到原生客户端连接。');
 }));
 const action=el('div','guide-source-action');action.append(inspect,save);
 const scopeFields=el('div','guide-scope-fields');scopeFields.append(scope,action);
 guide.sourceConnection={hint:clientHint,scopeFields,check};
 source.controls.append(scopeFields,check);
 source.body.append(clientHint);
}
function guideFolderPicker(guide,label){
 const {agent,receiver}=guide;
 const manual=el('div','guide-manual-folder');manual.hidden=true;
 const path=el('input');path.placeholder='本机已有目录的完整路径';path.autocomplete='off';
 async function addDirectories(folders){
  const paths=[...new Set(folders)];
  if(paths.some(folder=>!isFullPath(folder)))return guideStatus(guide,'请输入本机已有目录的完整路径。',true);
  const saved=[];
  try{
   for(const path of paths){
    saved.push(guide.projects.find(project=>project.path===path)||await guidedRequest('/projects',{path}));
   }
  }finally{
   if(saved.length){
    if(!agent){guide.project=saved[0].project_id;guide.projectSelected=true;}
    await loadGuide(guide);
   }
  }
  guideStatus(guide,saved.length===1?'已添加 '+saved[0].name+'。':'已添加 '+saved.length+' 个项目目录。');
 }
 function showManual(){
  manual.hidden=false;path.focus();
 }
 const add=button(label,'button secondary',async()=>{
  if(!state.runtime?.capabilities?.folder_picker){showManual();return;}
  await guideAction(guide,async()=>{
   guideStatus(guide,'等待系统文件夹选择…');
   const start=guide.projects.find(project=>project.project_id===(guide.project||receiver?.default_project_id))?.path;
   let result;
   try{result=await guidedRequest('/folders/pick',{multiple:true,...(start?{start}:{})},PICK_WAIT);}
   catch(error){
    if(!['FOLDER_PICKER_UNAVAILABLE','FOLDER_PICKER_FAILED'].includes(error.code))throw error;
    guideStatus(guide,'无法打开系统文件夹选择，请输入完整路径。');
    manual.hidden=false;return;
   }
   const folders=result?.paths??(result?.path?[result.path]:[]);
   if(folders.length)await addDirectories(folders);
   else guideStatus(guide);
  });
  if(!manual.hidden)path.focus();
 });
 add.prepend(icon('folder','sm'));
 manual.append(nativeSettingsField('项目目录',path),button('添加目录','button secondary',()=>guideAction(guide,()=>addDirectories([path.value.trim()]))));
 return {add,manual};
}

function drawReceiverGuide(guide){
 const {agent,entry,receiver,receive}=guide,form=receive.body;
 const verified=agent?.probe?.managed_run==='passed';
 form.hidden=false;
 form.classList.toggle('guide-receiver-setup',!agent&&!guide.advanced);
 const directoryOptions=el('select');
 directoryOptions.setAttribute('aria-label','默认会话目录');
 const ownProject=guide.projects?.find(project=>project.project_id===receiver?.own_project_id);
 const hasDefault=agent||guide.inspection?.has_default_directory;
 option(directoryOptions,'',ownProject?.name||(agent?'Agent 自带目录':hasDefault?'HarnessMesh 默认目录':'选择项目目录'));
 for(const project of guide.projects||[]){
  if(!project.hidden&&project.project_id!==receiver?.own_project_id)option(directoryOptions,project.project_id,project.name);
 }
 if(!guide.projectSelected&&receiver)guide.project=receiver.default_project_id===receiver.own_project_id?'':receiver.default_project_id;
 directoryOptions.value=guide.project;
 directoryOptions.addEventListener('change',()=>{guide.project=directoryOptions.value;guide.projectSelected=true;});
 const {add,manual}=guideFolderPicker(guide,'添加项目目录');
 if(guide.advanced)form.append(settingsRow('项目目录',add),manual);
 else drawGuideExecution(guide,add,manual);
 if(!agent){
  let status='ACP 待登记',hint='';
  let control=button('检查 ACP 并登记','button',()=>guideAction(guide,()=>prepareGuideReceiver(guide)));
  if(guide.prepared?.registration==='needs_binding'){
   status='待绑定已有 Agent';
   hint='使用 hmesh agent bind-profile 绑定对应 Agent。';
  }else if(guide.prepared?.registration==='needs_project'){
   status='待选择目录';
  }else if(entry?.separate_adapter&&!entry.product_path){
   status='待安装客户端';
   control=null;
  }else if(entry&&!entry.adapter_path){
   status='缺少 ACP 适配器';
   control=button('安装推荐 ACP 适配器','button secondary',()=>guideAction(guide,()=>installGuideAdapter(guide)));
  }else if(guide.prepared?.acp&&guide.prepared.acp!=='initialize_passed'){
   status=acpStatus[guide.prepared.acp]||status;
  }
  receive.state.textContent=status;
  receive.state.dataset.tone='';
  if(guide.advanced){
   if(control)receive.controls.append(control);
   form.append(settingsRow('默认会话目录',directoryOptions));
  }else{
   const picker=guideFolderPicker(guide,'选择文件夹…');
   form.append(settingsRow('默认会话目录',directoryOptions,picker.add),picker.manual);
   if(control){
    const syncNext=()=>{
     control.disabled=!receiverDirectoryReady(guide);
     renderGuideSteps(guide);
    };
    control.disabled=!receiverDirectoryReady(guide);
    directoryOptions.addEventListener('change',syncNext);
    receive.controls.append(control);
   }
  }
  if(hint)form.append(el('p','form-note guide-inline-note',hint));
  return;
 }
 if(!receiver)return;
 const route='/native/receivers/'+agent.agent_id;
 function savedProject(){return guide.project||receiver.own_project_id;}
 async function saveDefault(){
  if(savedProject()===receiver.default_project_id)return;
  await guidedRequest('/agents/'+agent.agent_id+'/session-default',{project_id:guide.project||null});
 }
 const save=button('保存默认会话目录','button secondary',()=>guideAction(guide,async()=>{
  await saveDefault();await loadGuide(guide);guideStatus(guide,'已保存默认会话项目。');
 }));
 const footer=el('div','guide-receiver-footer');footer.append(save);
 const updateSave=()=>{footer.hidden=savedProject()===receiver.default_project_id;};
 directoryOptions.addEventListener('change',updateSave);updateSave();
 let receiveAction;
 if(!verified){
  receiveAction=button('验证运行','button',()=>guideAction(guide,()=>verifyGuideAgent(guide)));
 }else{
  receiveAction=button(receiver.enabled?'暂停接单':'确认开启接单',receiver.enabled?'button secondary':'button',()=>guideAction(guide,async()=>{
   const enable=!receiver.enabled;
   if(!await confirmAction(enable?'开启此 Agent 的接单能力？':'停用此 Agent 的接单能力？',enable?
    '本机 Agent 和已获设备授权的配对电脑可以向此 Agent 委派。':
    '停用会撤销此入口受管的执行授权。'))return;
   if(enable)await saveDefault();
   await guidedRequest(route,{enabled:enable});
   await loadGuide(guide);guideStatus(guide,enable?'接单已开启。':'接单已停用。');
  }));
 }
 receive.controls.append(receiveAction);
 form.append(settingsRow('默认会话目录',directoryOptions),footer);
 if(deviceGrantsReady()){
  if(receiver.enabled)drawDeviceGrants(guide);
 }
 else if(receiver.enabled||receiver.grants.length)drawGuideGrants(guide,route);
}

function drawGuideExecution(guide,add,manual){
 const {projects,receiver,execution}=guide;
 if(receiver){
  const root=el('span','guide-task-root mono',receiver.own_project_path);root.title=receiver.own_project_path;
  execution.append(settingsRow('任务目录',root));
  if(receiver.workspace)drawGuideWorkspace(guide);
  const peers=data('peers').filter(peer=>peer.status==='trusted'&&Object.hasOwn(peerAccessLabels,peer.access));
  for(const peer of peers)execution.append(settingsRow('远端任务审批',el('span','settings-switch-value',peer.card.display_name),peerApprovalControl(peer)));
 }else{
  const configure=button('配置接收委派','button secondary',()=>{
   guide.tabButtons.delegation.click();
   guide.receive.body.querySelector('select')?.focus();
  });
  execution.append(settingsRow('接单执行',el('span','settings-switch-value','ACP 待登记'),configure));
 }
 const folders=el('section','guide-folders');folders.setAttribute('aria-label','项目目录');
 folders.append(settingsRow('项目目录',add),manual);
 for(const project of projects||[]){
  const identity=el('div','guide-folder-identity'),name=el('strong','',project.name);
  const detail=el('div');detail.append(name);
  if(project.project_id===receiver?.default_project_id)detail.append(el('span','guide-folder-tag','默认'));
  if(project.hidden)detail.append(el('span','guide-folder-tag','已隐藏'));
  const path=el('span','guide-folder-path mono',project.path);path.title=project.path;
  identity.append(icon('folder','sm'),detail,path);
  const edit=button('编辑','button secondary',()=>openGuideFolder(guide,project));
  edit.setAttribute('aria-label','编辑 '+project.name);
  const row=settingsRow('',edit);row.firstElementChild.replaceWith(identity);folders.append(row);
 }
 execution.append(folders);
}

function drawGuideWorkspace(guide){
 const {execution,receiver,agent}=guide;
 const settings=receiver.workspace;
 const mode=el('select');mode.setAttribute('aria-label','工作区模式');
 option(mode,'shared','共享目录');option(mode,'git-worktree','独立 Git worktree');mode.value=settings.workspace_mode;
 const git=el('input');git.value=settings.git_executable||'';git.placeholder='Git 可执行文件的完整路径';git.setAttribute('aria-label','Git 可执行文件');
 const paths=el('input');paths.value=settings.required_checkout_paths.join(', ');paths.placeholder='例如 package.json';paths.setAttribute('aria-label','检出前必需路径');
 const fields=el('div');fields.append(settingsRow('Git 可执行文件',git),settingsRow('检出前必需路径',paths));
 function values(){
  return {workspace_mode:mode.value,git_executable:git.value.trim()||null,
   required_checkout_paths:paths.value.split(',').map(value=>value.trim()).filter(Boolean)};
 }
 const save=button('保存工作区','button secondary',()=>guideAction(guide,async()=>{
  if(mode.value==='git-worktree'&&!isFullPath(git.value.trim())){
   guideStatus(guide,'请输入 Git 可执行文件的完整路径。',true);git.focus();return;
  }
  const current=await guidedRequest('/agents/'+agent.agent_id+'/workspace',values());
  Object.assign(settings,current);sync();guideStatus(guide,'已保存工作区设置。');
 }));
 function sync(){
  fields.hidden=mode.value!=='git-worktree';
  const draft=values();
  save.hidden=draft.workspace_mode===settings.workspace_mode&&draft.git_executable===settings.git_executable&&
   JSON.stringify(draft.required_checkout_paths)===JSON.stringify(settings.required_checkout_paths);
 }
 mode.addEventListener('change',sync);git.addEventListener('input',sync);paths.addEventListener('input',sync);
 sync();execution.append(settingsRow('工作区模式',mode,save),fields);
}

function openGuideFolder(guide,project){
 const {dialog,content,status}=nativePanelDialog('编辑项目目录');
 status.textContent='';
 const name=el('input');name.value=project.name;name.required=true;
 const visibility=el('input');visibility.type='checkbox';visibility.checked=project.hidden;
 const path=el('input');path.value=project.path;path.readOnly=true;
 const form=el('form','form-grid');
 const save=el('button','button','保存目录');save.type='submit';
 const actions=el('div','full-field settings-actions');actions.append(save);
 const route='/projects/'+encodeURIComponent(project.project_id);
 const cancel=button('取消','button secondary',()=>dialog.close());cancel.type='button';actions.prepend(cancel);
 async function update(change,route){
  for(const control of form.elements)control.disabled=true;
  try{await guidedRequest(route,change);dialog.close();await loadGuide(guide);}
  catch(error){status.textContent=problem(error);}
  finally{for(const control of form.elements)control.disabled=!canWrite();}
 }
 if(project.source==='added'&&!(project.agent_ids||[]).length){
  const remove=button('移除目录','button secondary',async()=>{
   if(await confirmAction('移除 '+project.name+'？','会移除项目登记，原文件保留在本机。'))await update({},route+'/remove');
  });
  remove.type='button';actions.prepend(remove);
 }
 form.append(nativeSettingsField('目录名称',name),nativeSettingsField('目录路径',path),nativeSettingsField('隐藏目录',visibility),actions);
 form.addEventListener('submit',event=>{event.preventDefault();void update({name:name.value.trim(),hidden:visibility.checked},route);});
 content.prepend(form);
}
async function installGuideAdapter(guide){
 const offers=unwrap(await api('/agents/install'));
 const offer=offers.find(item=>item.harness===guide.harness);
 if(!offer){guideStatus(guide,'此 Agent 使用原生 ACP。请先安装或更新客户端，再刷新。');return;}
 if(!await confirmAction('安装推荐 ACP 适配器？',installDetails(offer)))return;
 guideStatus(guide,'正在安装 ACP 适配器…');
 const installed=await guidedRequest('/agents/install',{harness:guide.harness},((offer.timeout_s||120)+50)*1000);
 if(installed.protocol_probe!=='acp_initialize_passed')throw Error('适配器没有通过 ACP 握手。');
 await loadGuide(guide);
 guideStatus(guide,'ACP 适配器已安装，可以检查并登记。');
}
async function prepareGuideReceiver(guide){
 guideStatus(guide,'正在检查 ACP 握手和项目目录…');
 let entry;
 try{
  entry=await guidedRequest('/agent-inventory/onboard/'+guide.harness,{
   profile_id:nativeMcpVerified(guide.profile)?guide.profile.profile_id:null,project_id:guide.project||null
  });
 }catch(error){
  const messages={
   cleanup_pending:'上次解除接入还没清理完。请到「接入检查」重试解除，再登记 ACP。',
   select_primary:'请先选择保留这一种 Agent 的哪个接入配置。',
   configuration_changed:'当前客户端配置已变更。请刷新接入状态并确认切换到当前配置。',
   mcp_profile_changed:'MCP 配置档已变更。请刷新接入状态后重试 ACP 登记。',
   detached_receiver:'这个 Daemon 仍要求恢复 MCP 才能重新登记 ACP，请更新 Daemon。',
   directory_unavailable:'这个项目目录已不可用，请重新选择一个本机文件夹。'
  };
  const hint=messages[error.onboarding_reason]||(error.code==='PROJECT_NOT_FOUND'?messages.directory_unavailable:null);
  if(!hint)throw error;
  guideStatus(guide,hint+(error.trace_id?' · trace '+error.trace_id:''),true);
  return;
 }
 guide.prepared=entry;guide.entry=entry;
 if(!entry.agent_id){
  drawGuide(guide);
  guideStatus(guide,inventoryStatus[entry.registration]&&entry.acp==='initialize_passed'?
   inventoryStatus[entry.registration]:acpStatus[entry.acp],true);
  return;
 }
 const overview=await api('/overview');
 guide.agent=unwrap(overview.agents).find(agent=>agent.agent_id===entry.agent_id);
 if(!guide.agent)throw Error('Agent 已登记，列表正在刷新。');
 await loadGuide(guide);
 await refresh();
 guideStatus(guide,'ACP 检查已通过。');
}
async function verifyGuideAgent(guide){
 const id=guide.agent.agent_id;
 const key='hmesh.panel.verify-agent.'+id;
 let taskId;
 try{taskId=sessionStorage.getItem(key);}catch{}
 let existing;
 if(taskId){
  try{existing=unwrap(await api('/tasks/'+taskId+'/observation')).task;}
  catch(error){if(error.code!=='TASK_UNKNOWN')throw error;}
 }
 if(!existing){
  if(!await confirmAction('调用一次模型验证此 Agent？','验证请求会使用该 Agent 现有的登录和模型。'))return;
  taskId??=crypto.randomUUID();
  sessionStorage.setItem(key,taskId);
  await guidedRequest('/agents/'+id+'/verify',{request_id:taskId,allow_model:true,prompt:'Reply with HMESH_OK. Do not call tools or modify files.'});
 }
 guideStatus(guide,'正在等待运行验证完成…');
 const until=Date.now()+650000;
 while(Date.now()<until){
  const {task}=unwrap(await api('/tasks/'+taskId+'/observation'));
  if(terminal.has(task.status)){
   try{sessionStorage.removeItem(key);}catch{}
   if(task.status!=='SUCCEEDED'){
    guideStatus(guide,'验证未通过。请在任务记录中查看原回执，再检查原生客户端登录。',true);
    const receipt=button('查看验证回执','text-button',()=>openTask({...task,_direction:'local'}));
    guide.status.append(' ',receipt);
    return;
   }
   const overview=await api('/overview');
   guide.agent=unwrap(overview.agents).find(agent=>agent.agent_id===id)||guide.agent;
   await refresh();
   await loadGuide(guide);
   guideStatus(guide,'运行验证已通过。');
   return;
  }
  await new Promise(resolve=>setTimeout(resolve,1500));
 }
 guideStatus(guide,'仍在等待原验证结果。再次点击「验证运行」可继续查看。');
}
function drawDeviceGrants(guide){
 const peers=data('peers').filter(peer=>peer.status==='trusted');
 if(!peers.length)return;
 const list=el('section','device-grants');list.setAttribute('aria-label','设备授权');
 peers.forEach((peer,index)=>{
  const row=settingsRow(index===0?'设备授权':'',el('span','settings-device-name',peer.card.display_name),peerGrantControl(peer));
  row.classList.add('device-grant');list.append(row);
 });
 guide.permissions.append(list);
}
function drawGuideGrants(guide,route){
 const {receiver}=guide,form=guide.permissions,fieldset=el('div','guide-grants');
 const local=data('node',{}).node?.node_id;
 const sources=new Map(receiver.sources.map(row=>[row.node_id,row.cards]));
 const reasons={peer_project_denied:'电脑的项目权限已停用',receiver_disabled:'接单已停用',project_changed:'项目目录已变化',agent_unverified:'运行验证待完成'};
 fieldset.append(el('h4','','来源授权'));
 for(const grant of receiver.grants){
  const card=sources.get(grant.source_node)?.find(card=>card.profile_id===grant.source_profile);
  const row=el('div','guide-grant');
  const source=el('div','guide-grant-source');
  const name=card?.label||(guide.advanced?grant.source_profile:'已保存的来源');
  const project=guide.projects.find(p=>p.project_id===grant.project)?.name||grant.project;
  source.append(el('strong','',name),el('span','',[
   nodeName(grant.source_node),project,grant.operation==='task'?'任务':'会话'
  ].join(' · ')));
  const state=el('span','guide-card-state',reasons[grant.blocked_by]||'已授权');
  state.dataset.tone=grant.blocked_by?'attention':'ready';
  row.append(source,state,button('撤回','text-button',()=>guideAction(guide,async()=>{
   if(!await confirmAction('撤回这项来源授权？','撤回后，该来源在这个项目上的对应操作会被拦截。'))return;
   const {source_node,source_profile,project,operation}=grant;
   await guidedRequest(route,{enabled:false,source_node,source_profile,project,operation});
   await loadGuide(guide);
  })));
  fieldset.append(row);
 }
 const source=el('select'),project=el('select'),operation=el('select');
 const manualNode=el('select'),manualProfile=el('input');
 const manual=el('div','form-grid');manual.hidden=true;
 let count=0;
 option(source,'','选择来源 Agent');
 for(const [node,cards] of sources){
  for(const card of cards){option(source,node+'/'+card.profile_id,card.label+' · '+nodeName(node));count++;}
 }
 if(!receiver.enabled){form.append(fieldset);return;}
 if(!count&&!guide.advanced){
  fieldset.append(el('p','form-note','暂无可选来源。请在来源 Agent 连上 MCP，并在「电脑与授权」为两端开启双向发现。'));
  form.append(fieldset);
  return;
 }
 if(guide.advanced){
  option(source,'manual','手动指定配置档');
  option(manualNode,'','选择来源电脑');
  if(local)option(manualNode,local,nodeName(local));
  for(const peer of data('peers').filter(peer=>peer.status==='trusted'))option(manualNode,peer.card.node_id,peer.card.display_name);
  manualProfile.autocomplete='off';
  manualProfile.pattern='[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}';
  manual.append(nativeSettingsField('来源电脑',manualNode),nativeSettingsField('来源配置档 ID',manualProfile));
 }
 source.value=guide.sourceChoice||'';
 manual.hidden=source.value!=='manual';
 source.addEventListener('change',()=>{
  guide.sourceChoice=source.value;
  manual.hidden=source.value!=='manual';save.disabled=!source.value;
 });
 option(project,receiver.own_project_id,guide.projects.find(p=>p.project_id===receiver.own_project_id)?.name||'Agent 自带目录');
 for(const p of guide.projects){
  if(p.project_id!==receiver.own_project_id)option(project,p.project_id,p.name);
 }
 project.value=guide.grantProject||receiver.default_project_id;
 project.addEventListener('change',()=>{guide.grantProject=project.value;});
 option(operation,'session','会话');option(operation,'task','任务');
 operation.value=guide.operation||'session';
 operation.addEventListener('change',()=>{guide.operation=operation.value;});
 const save=button('授权来源','button',()=>guideAction(guide,async()=>{
  const [node,profile]=source.value==='manual'?[manualNode.value,manualProfile.value.trim()]:source.value.split('/');
  const validManual=manual.hidden||new RegExp('^'+manualProfile.pattern+'$').test(profile);
  if(!node||!profile||!project.value||!validManual){
   guideStatus(guide,'请选择来源 Agent 和项目，或填写有效的来源配置档 ID。',true);
   return;
  }
  const explanation=node===local?'允许选中的本机 Agent 在所选项目派活。':
   '保存这一项来源授权，并为对应的配对电脑开放此 Agent 和项目的使用权。当前接单审批方式继续生效。';
  if(!await confirmAction('授权所选来源？',explanation))return;
  await guidedRequest(route,{enabled:true,source_node:node,source_profile:profile,project:project.value,operation:operation.value});
  try{
   if(node!==local)await guidedRequest('/peers/'+node+'/agent-access',{agent_id:guide.agent.agent_id,project_id:project.value,mode:'use'});
  }finally{await loadGuide(guide);}
  guideStatus(guide,'来源授权已保存。');
 }));
 save.disabled=!source.value;
 const fields=el('div','guide-grant-fields');
 fields.append(nativeSettingsField('来源 Agent',source),nativeSettingsField('授权项目',project),
  nativeSettingsField('接单操作',operation));
 const saveLine=el('div','guide-action-bar');saveLine.append(save);
 fieldset.append(fields,manual,saveLine);
 form.append(fieldset);
}
function toggleAgentPicker(){
 const picker=$('#agent-picker'),choices=$('#agent-picker-products');
 if(picker.open)return;
 choices.replaceChildren();
 const priority=['dsh','pi','codex','opencode','claude-code'];
 const rank=kind=>priority.includes(kind)?priority.indexOf(kind):priority.length;
 const products=agentCatalog.filter(product=>!product.custom&&product.command)
  .sort((a,b)=>rank(a.kind)-rank(b.kind));
 for(const product of products){
  const attached=guidedProfiles.some(profile=>profile.harness===product.kind&&(!profile.detached||pendingAgentCleanup(profile)))||
   [...agentGuides.values()].some(guide=>guide.harness===product.kind&&(guide.agent||guide.legacyMcp));
  const choose=button(product.label,'button secondary',()=>{
   const key='product:'+product.kind;
   const guide=[...agentGuides.values()].find(item=>item.harness===product.kind&&
    (item.profile||item.primaryChoices||item.agent||item.legacyMcp))||agentGuides.get(key)||makeGuide(key,product.kind);
   state.agentFilter='active';state.agentPeer='';
   agentSelection.detachResult=null;
   agentSelection.active=guide.key;
   $('#agent-search').value='';
   picker.close();
   renderAgents();guide.card.scrollIntoView({block:'nearest'});
   (guide.legacyMcp?guide.detach:guide.name).focus();
  });
  choose.replaceChildren(productIcon(product.kind),el('strong','agent-picker-name',product.label));
  choose.setAttribute('aria-label',product.label);
  if(attached)choose.append(el('span','agent-picker-state','已添加'));
  choices.append(choose);
 }
 picker.showModal();
 choices.querySelector('button')?.focus();
}
