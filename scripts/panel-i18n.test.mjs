// Walk source literals, not rendered pages. A new branch or dialog must have a
// translation before the code reaches a browser, even when it is rarely opened.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync,readdirSync} from 'node:fs';
import vm from 'node:vm';
import {parse} from 'acorn';

const folder = new URL('../web/panel/',import.meta.url);
const read = file => readFileSync(new URL(file,folder),'utf8');
const english = vm.runInNewContext(read('en.js')+'\nenglish');
const han = /\p{Script=Han}/u;
const keys = new Set();
const gaps = new Set();
function collect(value, file, marked) {
  if (!han.test(value)) return;
  if (!marked || !Object.hasOwn(english,value) || !english[value].trim()) {
    gaps.add(file+' · '+value);
  }
  keys.add(value);
}
function scan(node, parent, file) {
  if (!node || typeof node !== 'object') return;
  if (node.type === 'Literal' && typeof node.value === 'string') {
    collect(node.value,file,parent.type === 'CallExpression' && parent.callee.name === 'ui');
  }
  if (node.type === 'TemplateLiteral') {
    collect(node.quasis.map(q=>q.value.cooked).join('{}'),file,parent.tag?.name === 'ui');
  }
  for (const value of Object.values(node)) {
    if (Array.isArray(value)) value.forEach(child=>scan(child,node,file));
    else if (value?.type) scan(value,node,file);
  }
}
test('panel messages and interpolations have complete English translations',()=>{
  for (const file of readdirSync(folder)) {
    if (file.endsWith('.js') && file !== 'en.js') {
      scan(parse(read(file),{ecmaVersion:'latest'}),null,file);
    }
    if (file.endsWith('.html')) {
      for (const m of read(file).matchAll(/>([^<>]+)<|(?:placeholder|title|aria-label|alt)="([^"]+)"/g)) {
        collect((m[1]||m[2]).trim(),file,true);
      }
    }
  }
  assert.deepEqual([...gaps],[]);
  for (const key of keys) {
    assert.equal(english[key].split('{}').length,key.split('{}').length,key);
    if (key !== '简体中文') assert.doesNotMatch(english[key],han);
  }
  assert.deepEqual(Object.keys(english).filter(k=>!keys.has(k)),[],'Remove stale translations');
});
