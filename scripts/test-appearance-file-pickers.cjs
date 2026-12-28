// Exercise the shipped Preferences › Appearance file pickers: what the browser hands the app
// for a theme or colour scheme file that is cancelled, read, too large or unreadable.
const {test}=require('node:test');
const assert=require('node:assert/strict');
const {readFileSync}=require('node:fs');
const vm=require('node:vm');
const path=require('node:path');
const KIB=1024;
const pickers=[
 {name:'theme',source:'theme_import.rs',pick:'pickThemeFile',limit:256*KIB},
 {name:'colour scheme',source:'canvas_scheme_files.rs',pick:'pickSchemeFile',limit:64*KIB},
];
// Run one picker's inline browser module against a stand-in file input that answers its click.
function pick({source,pick,limit},files,cancelled=false){
 const js=readFileSync(path.join(__dirname,'../crates/app/src',source),'utf8').split('inline_js = "')[1].split('")]')[0].replaceAll('export function','function');
 const input={files,click(){queueMicrotask(()=>cancelled?this.oncancel():this.onchange());}};
 const context={document:{createElement:()=>input},Promise};
 vm.runInNewContext(js,context);
 return context[pick](limit).then(answer=>({answer,input}));
}
function file(size,read){
 return {size,reads:0,arrayBuffer(){this.reads+=1;return read?read():Promise.resolve(new Uint8Array(size).buffer);}};
}
for(const picker of pickers){
 test(`${picker.name}: a file within the limit is handed over whole`,async()=>{
  const chosen=file(picker.limit);
  const {answer,input}=await pick(picker,[chosen]);
  assert.equal(answer.byteLength,picker.limit);
  assert.equal(input.accept,'.json,application/json');
 });
 test(`${picker.name}: an oversized file is answered with its size and never read`,async()=>{
  const chosen=file(picker.limit+1);
  const {answer}=await pick(picker,[chosen]);
  assert.equal(answer,picker.limit+1);
  assert.equal(chosen.reads,0);
 });
 test(`${picker.name}: a cancelled or empty choice is answered with null`,async()=>{
  assert.equal((await pick(picker,[],true)).answer,null);
  assert.equal((await pick(picker,[])).answer,null);
 });
 test(`${picker.name}: a file the browser cannot read rejects with the browser's error`,async()=>{
  await assert.rejects(pick(picker,[file(8,()=>Promise.reject(new Error('The file could not be read.')))]),/could not be read/);
 });
}
