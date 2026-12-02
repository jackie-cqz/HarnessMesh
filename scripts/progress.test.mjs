// The 进展 page's rules, without a browser, a daemon or a model.
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';
import {test} from 'node:test';

const source=readFileSync(new URL('../web/panel/progress.js',import.meta.url),'utf8');
function context(){
 const ctx=vm.createContext({Date,Map,Set,URL,Promise,document:{querySelector:()=>null},access:'',
  state:{view:'sessions',runtime:{capabilities:{progress:true}}},
  data:(key,fallback)=>key==='node'?{node:{node_id:'here',display_name:'studio'}}:fallback??[],
  nodeName:id=>`node ${id}`,time:at=>`t${at}`,fullTime:at=>`full ${at}`,short:id=>String(id).slice(0,8),
  el:(tag,cls,text)=>({tag,className:cls,textContent:text===undefined?'':String(text)})});
 vm.runInContext(source,ctx);
 return ctx;
}
const plain=value=>JSON.parse(JSON.stringify(value));
const thread=(id,extra={})=>({thread_id:id,node_id:'here',source:'session',agent:'fixture',title:id,state:'done',summary:'ok',updated_at:100,detail:{},...extra});

test('threads are grouped by computer, then project, with what needs you first',()=>{
 const ctx=context();
 const board={node_id:'here',peers:[{node_id:'peer',name:'laptop',status:'ok'}],threads:[
  thread('a',{project:'shop',updated_at:300}),
  thread('b',{project:'shop',state:'blocked',updated_at:100,source:'report'}),
  thread('c',{project:'api',state:'working',updated_at:500}),
  thread('d',{node_id:'peer',project:'shop',updated_at:900}),
  thread('e',{project:'shop',state:'closed',updated_at:999}),
  thread('f',{project:null,updated_at:50}),
  thread('g',{project:'shop',state:'done',updated_at:200,reported:{state:'waiting',summary:'needs a decision'}}),
 ]};
 const groups=plain(ctx.groupProgress(board,'all'));
 assert.deepEqual(groups.map(g=>[g.name,g.local]),[['studio',true],['laptop',false]],'this computer first');
 assert.deepEqual(groups[0].projects.map(p=>p.name),['api','shop',null],'most recently updated project first');
 assert.deepEqual(groups[0].projects[1].threads.map(t=>t.thread_id),['g','b','a'],'needs you, then the rest; closed left out of 全部');
 assert.deepEqual(plain(ctx.groupProgress(board,'attention')).flatMap(g=>g.projects.flatMap(p=>p.threads.map(t=>t.thread_id))),['g','b']);
 assert.deepEqual(plain(ctx.groupProgress(board,'closed')).flatMap(g=>g.projects.flatMap(p=>p.threads.map(t=>t.thread_id))),['e']);
});

test('a report that has said nothing for half an hour may have stopped; a session never is called that',()=>{
 const ctx=context(),now=10000;
 assert.equal(ctx.progressStale(thread('r',{source:'report',state:'working',updated_at:now-31*60}),now),true);
 assert.equal(ctx.progressStale(thread('r',{source:'report',state:'working',updated_at:now-29*60}),now),false);
 assert.equal(ctx.progressStale(thread('r',{source:'report',state:'waiting',updated_at:0}),now),false);
 assert.equal(ctx.progressStale(thread('s',{source:'session',state:'working',updated_at:0}),now),false);
});

test('the summary does not repeat the title or the state',()=>{
 const ctx=context();
 assert.equal(ctx.progressSummaryText(thread('x',{title:'Fix the build',summary:'正在处理：Fix the build'})),'');
 assert.equal(ctx.progressSummaryText(thread('x',{title:'Fix the build',summary:'等待工具授权：Fix the build'})),'等待工具授权');
 assert.equal(ctx.progressSummaryText(thread('x',{title:'Fix the build',summary:'Fix the build'})),'');
 assert.equal(ctx.progressSummaryText(thread('x',{title:'Fix the build',summary:'Built and tested.'})),'Built and tested.');
});

test('only plain web links become links',()=>{
 const ctx=context();
 const link=ctx.progressLink({label:'PR',url:'https://example.com/pr/1'});
 assert.equal(link.href,'https://example.com/pr/1');assert.equal(link.rel,'noopener noreferrer');assert.equal(link.textContent,'PR');
 for(const url of ['javascript:alert(1)','data:text/html,x','file:///etc/passwd','https://user:pw@example.com/','not a url'])assert.equal(ctx.progressLink({label:'x',url}),null,url);
});

test('工作待办 gets recent reports that wait or are stuck, not sessions or old ones',()=>{
 const ctx=context(),now=Date.now()/1000;
 vm.runInContext('progressState',ctx).board={node_id:'here',peers:[],threads:[
  thread('w',{source:'report',state:'waiting',updated_at:now-60}),
  thread('b',{source:'report',state:'blocked',updated_at:now-3600,node_id:'peer'}),
  thread('old',{source:'report',state:'blocked',updated_at:now-25*3600}),
  thread('done',{source:'report',state:'done',updated_at:now}),
  thread('s',{source:'session',state:'blocked',updated_at:now}),
 ]};
 assert.deepEqual(plain(ctx.progressInboxThreads(now)).map(t=>t.thread_id),['w','b']);
});
