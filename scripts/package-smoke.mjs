// Execute an extracted native package without Cargo/Node on the child's PATH.
import{spawn,spawnSync}from'node:child_process';
import{mkdtempSync,readdirSync,readFileSync,mkdirSync}from'node:fs';
import{tmpdir}from'node:os';
import{join,resolve}from'node:path';
import{createHash}from'node:crypto';
import{createInterface}from'node:readline';
import{once}from'node:events';
import{flags,assert}from'./acceptance/common.mjs';
const f=flags(process.argv.slice(2),['--archive','--archive-dir']);
if(!f['--archive']&&f['--archive-dir']){const dir=resolve(f['--archive-dir']),files=readdirSync(dir).filter(n=>n.endsWith('.zip')||n.endsWith('.tar.gz'));assert(files.length===1,'Expected one archive');f['--archive']=join(dir,files[0]);}
assert(f['--archive'],'Expected --archive FILE or --archive-dir DIR');
const root=mkdtempSync(join(tmpdir(),'hmesh-package-')),unpack=join(root,'unpacked');mkdirSync(unpack);
const win=process.platform==='win32';
const extracted=win?spawnSync('powershell.exe',['-NoProfile','-NonInteractive','-File',resolve('scripts/package-windows.ps1'),'-Mode','extract','-Source',resolve(f['--archive']),'-Destination',unpack],{encoding:'utf8'}):spawnSync('tar',['-xzf',resolve(f['--archive']),'-C',unpack],{encoding:'utf8'});
if(extracted.status!==0){
 // Extraction runs before any Node identity, credential or panel URL exists.
 // Preserve the tool's actual failure instead of guessing at a runtime defect.
 const bounded=value=>String(value||'').replace(/#access=[^\s"']+/g,'#access=[REDACTED]').slice(-4000);
 throw Error('Archive extraction failed: '+JSON.stringify({status:extracted.status,signal:extracted.signal,error_code:extracted.error?.code,stderr:bounded(extracted.stderr),stdout:bounded(extracted.stdout)}));
}
const dirs=readdirSync(unpack);assert(dirs.length===1,'Unexpected archive entries');const dir=join(unpack,dirs[0]),manifest=JSON.parse(readFileSync(join(dir,'manifest.json')));
for(const[name,digest]of Object.entries(manifest.files)){assert(/^[A-Za-z0-9._-]+$/.test(name),'Unexpected bundle filename');assert(createHash('sha256').update(readFileSync(join(dir,name))).digest('hex')===digest,'Bundle hash mismatch');}
assert(readdirSync(dir).length===Object.keys(manifest.files).length+2,'Unexpected runtime data in package');
const childEnv={...process.env};for(const key of Object.keys(childEnv))if(key.toLowerCase()==='path')delete childEnv[key];childEnv.PATH=win?join(process.env.SystemRoot||'C:\\Windows','System32'):'/usr/bin:/bin';
const binary=join(dir,'hmesh'+(win?'.exe':'')),version=spawnSync(binary,['--version'],{encoding:'utf8',env:childEnv});assert(version.status===0&&version.stdout.trim()===manifest.version,'Standalone CLI did not run');
const preflight=spawnSync(binary,['--json','upgrade','check','--bundle',dir],{encoding:'utf8',env:childEnv});assert(preflight.status===0&&JSON.parse(preflight.stdout).passed===true,'Packaged upgrade preflight failed');
// Keep failed startup actionable without publishing the panel capability URL.
const redact=text=>text.replace(/#access=[^\s"']+/g,'#access=[REDACTED]').slice(-6000);
async function checkStartup(command,args,dataDir,label){
console.error('Testing '+label);
let child,origin,headers;try{
 let output='';
 child=spawn(command,args,{stdio:['ignore','pipe','pipe'],env:childEnv,windowsHide:true});
 child.stdout.on('data',data=>{output=(output+data.toString()).slice(-12000);});
 child.stderr.on('data',data=>{output=(output+data.toString()).slice(-12000);});
 const lines=createInterface({input:child.stdout});
 const url=await Promise.race([new Promise((resolve,reject)=>{lines.on('line',line=>{const match=line.match(/http:\/\/127\.0\.0\.1:\d+\/#access=[a-f0-9]+/);if(match)resolve(match[0]);});child.once('error',reject);child.once('close',(code,signal)=>reject(Error(label+' exited before readiness (code='+code+', signal='+signal+'): '+redact(output))));}),new Promise((_,reject)=>{const t=setTimeout(()=>reject(Error(label+' startup timeout: '+redact(output))),30000);t.unref();})]);lines.close();
 console.error(label+' published a private monitor URL');
 const u=new URL(url),token=new URLSearchParams(u.hash.slice(1)).get('access');origin=u.origin;headers={Authorization:'Bearer '+token};
 const snapshot=await fetch(origin+'/api/monitor',{headers}).then(r=>r.json());
 assert(Array.isArray(snapshot.rows)&&snapshot.computers?.length===1,'Fresh monitor snapshot invalid');
 assert((await fetch(origin+'/api/overview',{headers})).status===404,'Unexpected management route');
 assert((await fetch(origin+'/api/panel/stop',{method:'POST',headers:{...headers,origin}})).status===403,'Unexpected write access');
 const status=()=>spawnSync(binary,['--json','--data-dir',dataDir,'daemon','status'],{encoding:'utf8',env:childEnv,timeout:15000});
 const pid=JSON.parse(status().stdout).pid;
 const exit=once(child,'exit');
 if(win&&command!==binary){
    // PowerShell is the parent of the monitor. The daemon is detached.
    const stopMonitor=spawnSync(command,['-NoProfile','-NonInteractive','-Command',
      "$ErrorActionPreference='Stop'; Get-CimInstance Win32_Process -Filter 'ParentProcessId = "+child.pid+"' | Where-Object Name -eq 'hmesh.exe' | ForEach-Object { Stop-Process -Id $_.ProcessId }"],{timeout:15000});
    assert(stopMonitor.status===0,'could not stop the monitor');
 }else child.kill();
 await Promise.race([exit,new Promise((_,reject)=>{setTimeout(()=>reject(Error('Monitor shutdown deadline')),20000).unref();})]);
 assert(JSON.parse(status().stdout).pid===pid,'Closing the monitor interrupted daemon');
}finally{
 if(child&&child.exitCode===null&&child.signalCode===null)child.kill();
 child?.stdout?.destroy();
 child?.stderr?.destroy();
 spawnSync(binary,['--data-dir',dataDir,'daemon','stop'],{env:childEnv,timeout:15000});
}
}
const direct=join(root,'direct instance');
// Check both process exit and EOF. A blocking spawnSync cannot diagnose a
// pipe retained by an already detached grandchild on Windows.
console.error('Checking that daemon ensure returns and closes its pipes');
const ensure=spawn(binary,['--data-dir',direct,'--json','daemon','ensure','--init'],{env:childEnv,windowsHide:true});
let diagnostic='';
ensure.stdin.end();
ensure.stdout.resume();
ensure.stderr.on('data',chunk=>{diagnostic=(diagnostic+chunk).slice(-2000);});
try{
 const [code]=await Promise.race([
   once(ensure,'close'),
   new Promise((_,reject)=>setTimeout(()=>reject(Error('Daemon startup deadline, exit='+ensure.exitCode)),35000).unref())
 ]);
 assert(code===0,'Background daemon startup failed: '+redact(diagnostic));
}catch(error){
 if(ensure.exitCode===null&&ensure.signalCode===null)ensure.kill();
 ensure.stdout.destroy();
 ensure.stderr.destroy();
 spawnSync(binary,['--data-dir',direct,'daemon','stop'],{env:childEnv,timeout:15000});
 throw error;
}
console.error('Background daemon ready and startup pipes closed');
await checkStartup(binary,['--data-dir',direct,'panel','--port','0'],direct,'Standalone panel');
 const launcher=win?join(process.env.SystemRoot||'C:\\Windows','System32','WindowsPowerShell','v1.0','powershell.exe'):'/bin/sh';
 const args=win?['-NoProfile','-NonInteractive','-File',join(dir,'start-windows.ps1'),'-DataDir',join(root,'fresh instance'),'-Port','0']:[join(dir,process.platform==='darwin'?'start-mac.command':'start.sh'),join(root,'fresh instance'),'0'];
await checkStartup(launcher,args,join(root,'fresh instance'),'Packaged launcher');
console.log(JSON.stringify({passed:true,platform:process.platform,arch:process.arch,model_calls:0,checks:['archive-extraction','manifest-hashes','no-instance-material','standalone-cli','standalone-panel','upgrade-preflight','actual-launcher','fresh-panel-and-daemon','authenticated-snapshot','daemon-isolation']}));
