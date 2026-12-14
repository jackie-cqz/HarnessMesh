// Start disposable nodes with a private native-client home and copied ACP fixture executables.
import { spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, join, resolve } from 'node:path';
import { Mesh, assert, until } from './acceptance/common.mjs';

const root = mkdtempSync(join(tmpdir(), 'hmesh-inventory-'));
const suffix = process.platform === 'win32' ? '.exe' : '';
const binary = resolve('target/debug/hmesh' + suffix);
const fixture = resolve('target/debug/hmesh-fixture' + suffix);
const nodes = [];
const home = join(root, 'home');
const bin = join(root, 'bin');
const alternate = join(root, 'alternate');
const project = join(root, 'project');
const otherProject = join(root, 'other-project');
const local = join(root, 'inventory-node');
const second = join(root, 'peer-node');
const outbound = join(root, 'outbound-node');
for (const directory of [home, bin, alternate, project, otherProject, local, second, outbound]) mkdirSync(directory);

function executable(name, directory = bin) {
  const destination = join(directory, name + suffix);
  copyFileSync(fixture, destination);
  chmodSync(destination, 0o755);
  return destination;
}

const piAdapter = executable('pi-acp');
executable('pi');
executable('codex');
executable('claude');
executable('dsh');
const openCode = executable('opencode');
const profiles = {
  pi: join(home, '.pi', 'agent'),
  dsh: join(home, '.dsh'),
  opencode: join(home, '.config', 'opencode'),
  codex: join(home, '.codex'),
};
for (const directory of [...Object.values(profiles), join(profiles.dsh, 'profiles', 'web')]) mkdirSync(directory, { recursive:true });
const argv = ['mcp', '--data-dir', local];
writeFileSync(join(profiles.pi, 'mcp.json'), JSON.stringify({mcpServers:{harnessmesh:{command:binary,args:argv,env:{PRIVATE_VALUE:'fixture-private-data'}}}}));
writeFileSync(join(profiles.dsh, 'profiles', 'web', 'cordis.patch.yml'),
  `- id: mcp-harnessmesh\n  name: '@deepseek-ai/dsh-mcp-client'\n  config:\n    serverName: harnessmesh\n    transport: stdio\n    command: ${JSON.stringify(binary)}\n    args: ${JSON.stringify(argv)}\n`);
const openConfig = node => {
  writeFileSync(join(profiles.opencode, 'opencode.jsonc'), `{// preserve JSONC\n"mcp":{"harnessmesh":{"type":"local","command":${JSON.stringify([binary,'mcp','--data-dir',node])},},},}`);
};
openConfig(second);
writeFileSync(join(profiles.codex,'config.toml'),'[mcp_servers.harnessmesh');

const env = {...process.env, HOME:home, USERPROFILE:home, CODEX_HOME:profiles.codex, DSH_HOME:profiles.dsh,
  PI_CODING_AGENT_DIR:profiles.pi, XDG_CONFIG_HOME:join(home,'.config'), CLAUDE_CONFIG_DIR:home,
  OPENCODE_CONFIG:'', OPENCODE_CONFIG_CONTENT:'', PATH:[bin,alternate].join(delimiter)};

async function start(mesh, daemonEnv=env) {
  const child = spawn(binary, ['--data-dir',mesh.nodeDir,'daemon','start'], {env:daemonEnv,stdio:'ignore',windowsHide:true});
  nodes.push(child);
  await until(() => {try{return mesh.call(['daemon','status']);}catch{return null;}});
  return child;
}
const ready = mesh => until(() => {
  const report=mesh.call(['agent','inventory']);
  return report.scanned_at&&!report.scanning&&report;
},30);
const kind = (report, name) => report.entries.find(row=>row.harness===name);
const localMesh = new Mesh(binary, local);
const peer = new Mesh(binary, second);

try {
  localMesh.call(['init','--name','inventory-node','--port','0']);
  peer.call(['init','--name','inventory-peer','--port','0']);
  let daemon = await start(localMesh);
  await start(peer);
  const unloaded=localMesh.call(['agent','inventory']);
  assert(!unloaded.scanned_at&&!unloaded.scanning,'Daemon startup unexpectedly ran a native/ACP scan');
  localMesh.call(['agent','scan']);
  const first = await ready(localMesh);
  assert(kind(first,'pi').mcp==='configured'&&kind(first,'pi').acp==='initialize_passed'&&kind(first,'pi').registration==='needs_project','Explicit scan did not identify the native Pi profile');
  assert(kind(first,'dsh').mcp==='configured'&&kind(first,'dsh').acp==='initialize_passed','DSH YAML connection was not identified');
  assert(kind(first,'opencode').mcp==='other_node'&&kind(first,'codex').mcp==='unresolved','Other-node and invalid configurations were not distinguished');
  assert(!JSON.stringify(first).includes('fixture-private-data'),'Inventory exposed configuration contents');
  const otherNode = localMesh.call(['agent','connect-mcp','opencode']);
  assert(otherNode.state==='other_node'&&!otherNode.confirm,'Installation offered to overwrite an existing target');

  const registered = localMesh.call(['agent','scan','--project',project]);
  const pi=kind(registered,'pi'), dsh=kind(registered,'dsh');
  assert(pi.registration==='local'&&dsh.registration==='local'&&pi.agent_id&&dsh.agent_id&&pi.agent_id!==dsh.agent_id,'Scan did not privately register both ready profiles');
  assert(!kind(registered,'opencode').agent_id,'A configuration for another node was automatically registered here');
  const changed = executable('pi-acp', alternate);
  renameSync(piAdapter,piAdapter+'.previous');
  const fingerprint = localMesh.call(['agent','summary',pi.agent_id]).configuration_sha256;
  const repeat = localMesh.call(['agent','scan','--project',otherProject]);
  assert(kind(repeat,'pi').agent_id===pi.agent_id&&kind(repeat,'pi').adapter_path===changed&&
    localMesh.call(['agent','summary',pi.agent_id]).configuration_sha256===fingerprint,'Rescan changed existing configuration or failed to observe the new executable');

  const localCard = localMesh.call(['node','show']);
  const peerCard = peer.call(['node','show']);
  const pairing = peer.call(['pair','request','--peer',localCard.endpoint,'--expect-fingerprint',localCard.fingerprint]);
  localMesh.call(['pair','approve',pairing.request_id,'--expect-fingerprint',peerCard.fingerprint]);
  peer.call(['pair','approve',pairing.request_id,'--expect-fingerprint',localCard.fingerprint]);
  const remote = () => peer.call(['agents','list','--all']).find(node=>node.name==='inventory-node').agents;
  assert(!remote().some(agent=>agent.agent_id===pi.agent_id||agent.agent_id===dsh.agent_id),'Automatic registration opened peer discovery');
  localMesh.call(['peers','agent-access',peerCard.node_id,'--agent',dsh.agent_id,'--project',dsh.project_id,'discover']);
  assert(remote().some(agent=>agent.agent_id===dsh.agent_id),'Explicit owner grant could not expose the Agent');
  assert(kind(localMesh.call(['agent','inventory']),'dsh').registration==='shared','Inventory did not reflect current owner grants');
  localMesh.call(['agent','disable',pi.agent_id]);
  localMesh.call(['agent','retire',dsh.agent_id]);

  const agents = ['existing-first','existing-second'].map(name => {
    const config=join(root,name+'.toml');
    writeFileSync(config,['[agent]',`name=${JSON.stringify(name)}`,'harness="opencode"',`project_id=${JSON.stringify(name)}`,
      '[project]',`root=${JSON.stringify(project)}`,'allowed_tools=["read"]','[adapter]',`executable=${JSON.stringify(openCode)}`].join('\n'));
    return localMesh.call(['agent','register','--config',config]);
  });
  openConfig(local);
  const ambiguous=kind(localMesh.call(['agent','scan']),'opencode');
  assert(ambiguous.registration==='needs_binding'&&!ambiguous.agent_id,'Scan selected between existing registrations without owner confirmation');
  localMesh.call(['agent','bind-profile',ambiguous.profile_id,agents[0].agent_id]);
  const stopped = once(daemon,'exit');
  localMesh.call(['daemon','stop']);
  await stopped;
  daemon = await start(localMesh);
  const afterRestart = await ready(localMesh);
  assert(kind(afterRestart,'opencode').agent_id===agents[0].agent_id,'Profile association did not survive restart');
  assert(kind(afterRestart,'dsh').agent_id===dsh.agent_id&&kind(afterRestart,'dsh').registration==='retired','Retired Agent was replaced or reactivated');
  assert(kind(afterRestart,'pi').agent_id===pi.agent_id&&kind(afterRestart,'pi').registration==='disabled','Disabled Agent was replaced or reactivated');
  assert(localMesh.call(['task','list']).executions.length===0,'Scanning started a managed task');
  const outboundMesh = new Mesh(binary, outbound);
  openConfig(outbound);
  outboundMesh.call(['init','--name','outbound-node','--port','0','--network','direct','--outbound-only']);
  await start(outboundMesh);
  const outboundScan = kind(outboundMesh.call(['agent','scan','--project',project]),'opencode');
  assert(outboundScan.mcp==='configured'&&outboundScan.acp==='initialize_passed'&&!outboundScan.agent_id&&outboundScan.registration==='not_registered','An MCP-only node unexpectedly registered an Agent');
  const fixtures = [
    ['pi', join(profiles.pi,'mcp.json'), '\uFEFF{\n  "mcpServers": {"existing": {"url": "https://existing.invalid", "env": {"KEY": "fixture-secret"}}}\n}\n'],
    ['dsh', join(profiles.dsh,'profiles','web','cordis.patch.yml'), "---\n# existing DSH client\n- id: other-server\n  name: '@deepseek-ai/dsh-mcp-client'\n  config:\n    serverName: fixture\n    transport: stdio\n    command: fixture-elsewhere\n    env:\n      KEY: !!js process.env.UNRELATED_TEST_KEY\n...\n"],
    ['opencode', join(profiles.opencode,'opencode.jsonc'), '{\r\n  // custom OpenCode configuration\r\n  "mcp": {"existing": {"type": "remote", "url": "https://existing.invalid"},},\r\n}\r\n'],
    ['codex', join(profiles.codex,'config.toml'), '# existing Codex service\n[mcp_servers.existing]\nurl="https://existing.invalid"\n'],
    ['claude-code',join(home,'.claude.json'),'{"mcpServers":{"existing":{"type":"http","url":"https://existing.invalid"}}}\n'],
  ];
  const expectedIds={pi:pi.agent_id,dsh:dsh.agent_id,opencode:agents[0].agent_id};
  for(const [name,path,initial] of fixtures){
    writeFileSync(path,initial);
    const preview=localMesh.call(['agent','connect-mcp',name]);
    assert(preview.state==='not_configured'&&preview.confirm&&readFileSync(path,'utf8')===initial,'Preview created or modified configuration');
    assert(!JSON.stringify(preview).includes('fixture-secret')&&!JSON.stringify(preview).includes('UNRELATED_TEST_KEY'),'Preview included unrelated config values');
    const updated=initial+'\n';
    writeFileSync(path,updated);
    let rejected=false;
    try{localMesh.call(['agent','connect-mcp',name,'--confirm',preview.confirm]);}catch(error){rejected=String(error).includes('TASK_CONFLICT');}
    assert(rejected&&readFileSync(path,'utf8')===updated,'A stale preview changed the user profile');
    const current=localMesh.call(['agent','connect-mcp',name]);
    const applied=localMesh.call(['agent','connect-mcp',name,'--confirm',current.confirm]);
    assert(applied.installed&&applied.state==='configured','Native entry did not install for '+name);
    const profileIndex=applied.args.indexOf('--profile');
    assert(profileIndex>=0,'The MCP install did not bind a native identity');
    const profileId=applied.args[profileIndex+1];
    assert(!expectedIds[name]||profileId===expectedIds[name],'Native installation did not keep the existing Agent identity');
    const before=localMesh.call(['native','profiles']).find(profile=>profile.profile_id===profileId);
    assert(before?.scope==='denied'&&before.registered_at===null,'Install must have no delegation and no invented connection');
    const connected=spawnSync(binary,applied.args,{encoding:'utf8',input:JSON.stringify({jsonrpc:'2.0',id:1,
      method:'initialize',params:{protocolVersion:'2025-06-18',clientInfo:{name:'fixture'}}})+'\n',timeout:5000});
    assert(connected.status===0&&JSON.parse(connected.stdout).result?.serverInfo?.name==='harnessmesh',
      'Configured native stdio entry failed to authenticate for '+name);
    const registered=localMesh.call(['native','profiles']).find(profile=>profile.profile_id===profileId);
    assert(registered?.registered_at&&registered.scope==='denied'&&registered.connection_state==='disconnected','Actual MCP connection did not register the native profile');
    const report=spawnSync(binary,['--data-dir',local,'--json','doctor','--as',name],
      {env,encoding:'utf8',windowsHide:true,timeout:15000});
    assert(report.status===0,'Caller doctor failed for '+name);
    const diagnosis=JSON.parse(report.stdout);
    assert(!diagnosis.ok && diagnosis.scope==='denied' && diagnosis.connection==='disconnected'
      && diagnosis.checks.some(row=>row.code==='binding' && row.state==='ok')
      && diagnosis.checks.some(row=>row.code==='configured_build' && row.state==='ok'),
      'Caller doctor lost client identity, binary or scope for '+name);
    assert(!report.stdout.includes('fixture-secret') && !report.stdout.includes('UNRELATED_TEST_KEY')
      && !report.stdout.includes('existing.invalid') && !report.stdout.includes(home),'Doctor exposed client configuration');
    const saved=readFileSync(path,'utf8');
    assert(saved.includes('harnessmesh')&&saved.includes(name==='dsh'?'!!js process.env.UNRELATED_TEST_KEY':'https://existing.invalid'),'An existing config entry was lost');
    if(name==='opencode')assert(saved.includes('// custom OpenCode configuration\r\n'),'JSONC comments or line endings changed');
    if(name==='pi')assert(saved.charCodeAt(0)===0xfeff&&JSON.parse(saved.slice(1)).mcpServers.existing.env.KEY==='fixture-secret','Pi entry or BOM was not preserved');
    if(name==='codex')assert(saved.startsWith('notify = [')&&saved.includes('"codex-notify"'),'Codex onboarding did not install completion notifications');
    const replay=localMesh.call(['agent','connect-mcp',name,'--confirm',current.confirm]);
    assert(!replay.installed&&replay.state==='configured'&&readFileSync(path,'utf8')===saved,'Retry changed the applied configuration');
  }
  const identities=localMesh.call(['agent','scan']);
  for(const [name,id] of Object.entries(expectedIds)){
    const row=kind(identities,name);
    assert(row.agent_id===id&&row.native_profile_id===id,'MCP and ACP did not resolve to the same existing identity');
  }
  const [,,unmodifiedPi] = fixtures[0];
  const piFile=join(profiles.pi,'mcp.json');
  writeFileSync(piFile,unmodifiedPi);
  const initiatorPreview=peer.call(['agent','connect-mcp','pi']);
  const initiator=peer.call(['agent','connect-mcp','pi','--confirm',initiatorPreview.confirm]);
  const initiatorId=initiator.args[initiator.args.indexOf('--profile')+1];
  const initialized=spawnSync(binary,initiator.args,{encoding:'utf8',input:JSON.stringify({jsonrpc:'2.0',id:1,
    method:'initialize',params:{protocolVersion:'2025-06-18',clientInfo:{name:'initiator-fixture'}}})+'\n',timeout:5000});
  assert(initialized.status===0&&JSON.parse(initialized.stdout).result?.serverInfo,'An initiator could not register over MCP');
  peer.call(['native','scope',initiatorId,'local']);
  const upgraded=kind(peer.call(['agent','scan','--project',project]),'pi');
  assert(upgraded.agent_id===initiatorId&&upgraded.registration==='local'&&
    peer.call(['native','profiles']).find(profile=>profile.profile_id===initiatorId)?.scope==='local',
    'Adding an ACP receiver changed the initiating profile identity or authorization');
  writeFileSync(piFile,unmodifiedPi);
  const proposals=[localMesh,peer].map(node=>[node,node.call(['agent','connect-mcp','pi']).confirm]);
  const outcomes=await Promise.all(proposals.map(async ([node,confirmation])=>{
    const attempt=spawn(binary,['--json','--data-dir',node.nodeDir,'agent','connect-mcp','pi','--confirm',confirmation],{stdio:'ignore',windowsHide:true});
    const [status]=await once(attempt,'exit');
    return status;
  }));
  assert(outcomes.filter(status=>status===0).length===1,'Concurrent confirmations from two running nodes did not select exactly one target');
  const connectedPi=JSON.parse(readFileSync(piFile,'utf8').slice(1)).mcpServers;
  const winningNode=proposals[outcomes.indexOf(0)][0];
  const configuredNode=new Mesh(binary,connectedPi.harnessmesh.args[2]);
  assert(configuredNode.call(['node','show']).node_id===winningNode.call(['node','show']).node_id&&
    connectedPi.existing.env.KEY==='fixture-secret','Concurrent installation overwrote the winning target or an existing server');

  const switchDir=join(root,'switch-node');
  mkdirSync(switchDir);
  const switchNode=new Mesh(binary,switchDir);
  switchNode.call(['init','--name','switch-node','--port','0']);
  const oldConfig=join(root,'first-pi-config'),newConfig=join(root,'second-pi-config');
  const oldDaemon=await start(switchNode,{...env,PI_CODING_AGENT_DIR:oldConfig});
  const install=switchNode.call(['agent','connect-mcp','pi']);
  const original=switchNode.call(['agent','connect-mcp','pi','--confirm',install.confirm]);
  const originalFile=readFileSync(join(oldConfig,'mcp.json'),'utf8');
  const initialize=JSON.stringify({jsonrpc:'2.0',id:1,method:'initialize',
    params:{protocolVersion:'2025-06-18',clientInfo:{name:'switch-fixture'}}})+'\n';
  const runMcp=args=>spawnSync(binary,args,{encoding:'utf8',input:initialize,timeout:5000});
  assert(runMcp(original.args).status===0,'The old configuration could not connect');
  const originalId=original.args[original.args.indexOf('--profile')+1];
  switchNode.call(['native','scope',originalId,'local']);
  const oldDaemonExited=once(oldDaemon,'exit');
  switchNode.call(['daemon','stop']);
  await oldDaemonExited;
  await start(switchNode,{...env,PI_CODING_AGENT_DIR:newConfig});
  const move=switchNode.call(['agent','connect-mcp','pi']);
  assert(move.switch_required,'A different native config directory did not require owner confirmation');
  const moved=switchNode.call(['agent','connect-mcp','pi','--confirm',move.confirm,'--switch']);
  const [active]=switchNode.call(['native','profiles']);
  assert(moved.installed&&active.profile_id===originalId&&active.scope==='denied'&&
    !active.mcp_verified_at&&!active.registered_at,'The new config changed identity or inherited old authority');
  assert(readFileSync(join(oldConfig,'mcp.json'),'utf8')===originalFile&&runMcp(original.args).status!==0,
    'The inactive installation was modified or retained a usable credential');
  assert(runMcp(moved.args).status===0,'The new configuration could not connect');
  console.log(JSON.stringify({passed:true,checks:['no-startup-scan','native-connection-registration','native-configured-target','invalid-config','configuration-secrets-omitted','private-registration','stable-rescan','owner-grants','explicit-binding','lifecycle-preserved-after-restart','outbound-only-preserved','native-install-pi-dsh-opencode-codex-claude','shared-native-acp-identity','initiator-upgrade-preserves-id-and-permissions','stale-native-preview','preserved-configuration','no-override-other-node','idempotent-native-retry','concurrent-native-confirmations','switch-native-config-directory'],real_model_calls:0}));
} finally {
  for (const child of nodes.reverse()) {
    if (child.exitCode===null&&child.signalCode===null) {
      const stopped=once(child,'exit');
      child.kill('SIGINT');
      const timeout=setTimeout(()=>child.kill('SIGKILL'),5000);
      await stopped;
      clearTimeout(timeout);
    }
  }
}
