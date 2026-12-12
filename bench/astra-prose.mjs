// Controlled language only. Supplied tokenization is part of the contract.
import assert from 'node:assert/strict';
import {performance} from 'node:perf_hooks';
const source=[
  'When grant occurs and status is empty then set status to pending.',
  'When cancel occurs and status is pending then set status to empty.',
  'When use occurs and status is pending and mode is open then set status to spent.',
  'When pause occurs then set mode to paused.',
  'When resume occurs then set mode to open.',
  'When note occurs then do nothing.'
];
const events=['grant','cancel','pause','resume','use','note'];
const values={status:['empty','pending','spent'],mode:['open','paused']};
function parse(lines){
  const rules=new Map();
  for(const line of lines){
    const m=/^When (\w+) occurs((?: and \w+ is \w+)*) then (?:set (\w+) to (\w+)|do nothing)\.$/.exec(line);
    if(!m || !events.includes(m[1]) || rules.has(m[1])) throw Error('unsupported');
    const tests=Array.from(m[2].matchAll(/ and (\w+) is (\w+)/g),x=>[x[1],x[2]]);
    const write=m[3]?[m[3],m[4]]:null;
    for(const [k,v] of [...tests,...(write?[write]:[])])
      if(!Object.hasOwn(values,k)||!values[k].includes(v)) throw Error('type');
    rules.set(m[1],{tests,write});
  }
  if(rules.size!==events.length) throw Error('missing');
  return rules;
}
const initial=()=>({status:'empty',mode:'open'});
function execute(s,r){
  if(r.write && r.tests.every(([k,v])=>s[k]===v)) s[r.write[0]]=r.write[1];
  return s;
}
const permits=s=>s.status==='pending'&&s.mode==='open';
function compile(rules){
  const states=[initial()],edges=[];
  for(const s of states){
    edges.push(events.map(e=>{
      const t=execute({...s},rules.get(e));
      const i=states.findIndex(u=>u.status===t.status&&u.mode===t.mode);
      return i<0?states.push(t)-1:i;
    }));
  }
  return {edges,yes:states.map(permits)};
}
const rules=parse(source), machine=compile(rules);
assert.throws(()=>parse(source.with(1,source[1]+' Unless explicitly reopened.')));
assert.throws(()=>parse(source.slice(1)));
function native(log){
  let pending=false,spent=false,open=true;
  for(const e of log){
    if(e===0 && !spent) pending=true;
    if(e===1) pending=false;
    if(e===2) open=false;
    if(e===3) open=true;
    if(e===4 && open && pending){spent=true; pending=false;}
  }
  return pending&&open;
}
function interpret(log,r=rules){
  const s=initial();
  for(const e of log) execute(s,r.get(events[e]));
  return permits(s);
}
function lookup(log,m=machine){
  let q=0;
  for(const e of log) q=m.edges[q][e];
  return m.yes[q];
}
const logs=Array.from({length:6**6},(_,n)=>Array.from({length:6},(_,j)=>Math.floor(n/6**j)%6));
for(const l of logs){
  assert.equal(interpret(l),native(l));
  assert.equal(lookup(l),native(l));
}
const changed=compile(parse(source.with(1,source[1].replace('to empty','to spent'))));
console.log('stale mismatches',logs.filter(l=>lookup(l)!==lookup(l,changed)).length);
assert.notEqual(lookup([0,1,0]),lookup([0,1,0],changed));
// Independent consumer: compare the delivered artifact to the current
// local interpretation, including all reachable future observations.
function accept(input,local){
  if(!input || !Array.isArray(input.edges)||!Array.isArray(input.yes)||
      !Array.isArray(input.symbols)||input.symbols.length!==events.length||
      input.symbols.some((x,i)=>x!==events[i])||
      input.edges.length<1||input.edges.length>36||
      input.edges.length!==input.yes.length) return {reason:'shape'};
  for(let i=0;i<input.edges.length;i++){
    const row=input.edges[i];
    if(!Array.isArray(row)||row.length!==events.length||typeof input.yes[i]!=='boolean'||
       !Array.from(row).every(x=>Number.isInteger(x)&&x>=0&&x<input.edges.length))
      return {reason:'shape'};
  }
  const queue=[[initial(),0,[]]], seen=new Set();
  for(const [s,q,path] of queue){
    const id=[s.status,s.mode,q].join('/');
    if(seen.has(id)) continue;
    seen.add(id);
    if(input.yes[q]!==permits(s)) return {reason:'meaning',path};
    for(const [i,e] of events.entries())
      queue.push([execute({...s},local.get(e)),input.edges[q][i],[...path,e]]);
  }
  return {reason:'equal',pairs:seen.size};
}
const packet=JSON.parse(JSON.stringify({...machine,symbols:events}));
assert.equal(accept(packet,parse(source.slice().reverse())).reason,'equal');
const drift=parse(source.with(1,source[1].replace('to empty','to spent')));
assert.deepEqual(accept(packet,drift).path,['grant','cancel','grant']);
assert.equal(accept({...packet,symbols:events.slice().reverse()},rules).reason,'shape');
assert.equal(accept({...packet,yes:[]},rules).reason,'shape');
let differing=0,equivalent=0;
for(let q=0;q<packet.edges.length;q++) for(let e=0;e<6;e++)
  for(let r=0;r<packet.edges.length;r++){
    if(packet.edges[q][e]===r) continue;
    const other=structuredClone(packet);
    other.edges[q][e]=r;
    const result=accept(other,rules);
    if(result.reason==='equal') equivalent++;
    else {
      differing++;
      const log=result.path.map(x=>events.indexOf(x));
      assert.notEqual(lookup(log,other),native(log));
    }
  }
console.log('single-edge mutations differing / equivalent',differing,equivalent);
const wire=JSON.stringify(packet);
const times=[];
for(let round=0;round<9;round++){
  const t=performance.now();
  for(let i=0;i<1000;i++){
    const candidate=JSON.parse(wire);
    assert.equal(accept(candidate,parse(source)).reason,'equal');
  }
  if(round>=2) times.push(performance.now()-t);
}
console.log('bytes, median us to decode, parse and verify',wire.length,times.sort((a,b)=>a-b)[3]);
// End-to-end batches. Warm process, fresh per-batch preparation. Event
// encoding and external validation are shared and excluded. Synthetic CPU only.
const arms={
  native:n=>sum(n,native),
  cached:n=>{const r=parse(source);return sum(n,l=>interpret(l,r));},
  compiled:n=>{const m=compile(parse(source));return sum(n,l=>lookup(l,m));},
  reused:n=>sum(n,lookup)
};
function sum(n,fn){
  let count=0;
  for(let i=0;i<n;i++) count+=Number(fn(logs[i*137%logs.length]));
  return count;
}
for(const n of [1,32,256,4096]){
  const order=Object.keys(arms),samples=order.map(()=>[]);
  const repeats=Math.max(4,Math.floor(8192/n));
  const expected=arms.native(n)*repeats;
  for(let r=0;r<10;r++) for(let j=0;j<4;j++){
    const i=(r+j)%4,fn=arms[order[i]];
    let checksum=0;
    const t=performance.now();
    for(let k=0;k<repeats;k++) checksum+=fn(n);
    const us=1000*(performance.now()-t)/repeats;
    assert.equal(checksum,expected);
    if(r>=3) samples[i].push(us);
  }
  console.log(n,'median us per batch native cached compiled reused',
    samples.map(s=>s.sort((a,b)=>a-b)[3].toFixed(3)));
}
