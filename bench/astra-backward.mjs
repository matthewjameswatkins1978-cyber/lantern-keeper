// Compile backward questions over the checkpoint 6 observer.
import assert from 'node:assert/strict';
const events='GCSRXN', states='AaBbD';
const rows=['BAaAAA','baaAaa','BAbBDB','babBbb','DDDDDD'];
const step=(i,e)=>states.indexOf(rows[i][events.indexOf(e)]);
const bit=i=>1<<i;
const all=31, initial=bit(2);
let ops=0;
function pre(mask,e) {
  let p=0;
  for(let i=0;i<5;i++){
    ops++;
    if(mask & bit(step(i,e))) p|=bit(i);
  }
  return p;
}
function compile(){
  const masks=new Set([initial]), table=new Map();
  for(const m of masks){
    if(!m||m===all) continue;
    const row={};
    for(const e of events){ row[e]=pre(m,e); masks.add(row[e]); }
    table.set(m,row);
  }
  return table;
}
const table=compile(), setup=ops;
console.log('nonterminal masks, compilation transitions',table.size,setup);
// Unknown prefix. A gap cannot be crossed. A conclusive suffix still
// stands when an earlier portion is unavailable. Inputs are scoped to
// a fixed entity, rule version and complete ordered tail.
function backward(log,lookup){
  let m=initial,reads=0;
  for(let i=log.length-1;i>=0;i--){
    reads++;
    if(!events.includes(log[i])) break;
    m=lookup(m,log[i]);
    if(m===0||m===all) return {answer:m===all,reads};
  }
  return {answer:undefined,reads};
}
const compiled=(m,e)=>table.get(m)[e];
function forward(log){
  const possibilities=[0,1,2,3,4].map(q=>{
    for(const e of log) q=step(q,e);
    return q;
  });
  const labels=new Set(possibilities.map(q=>q===2));
  return {answer:labels.size===1?possibilities[0]===2:undefined,
    reusable:new Set(possibilities).size===1};
}
assert.equal(backward('?S',compiled).answer,false);
assert.equal(backward('S?',compiled).answer,undefined);
const counters=new Map();
function lazy(m,e){
  const id=m+':'+e;
  if(!counters.has(id)) counters.set(id,pre(m,e));
  return counters.get(id);
}
ops=0;
let words=[''];
for(let i=1;i<=6;i++) words=words.flatMap(w=>[...events].map(e=>w+e));
let reads=0,known=0,reusable=0;
const groups=new Map();
for(const w of words){
  const ref=forward(w), r=backward(w,compiled);
  assert.equal(ref.answer,r.answer);
  assert.deepEqual(backward(w,lazy),r);
  // Check minimal read depth against every shorter suffix.
  for(let n=0;n<r.reads;n++)
    assert.equal(forward(w.slice(w.length-n)).answer,undefined);
  reads+=r.reads;
  known+=Number(r.answer!==undefined);
  reusable+=Number(ref.reusable);
  const k=r.reads;
  groups.set(k,(groups.get(k)??0)+1);
}
console.log({reads,known,reusable,lazyOps:ops,full:words.length*6},groups);
assert.equal(known,37421);
assert.equal(reusable,3390);
assert.ok(ops<=setup);
// The absorbing spent state blocks every positive answer! A trusted
// prefix witness excluding that state changes the value of the suffix.
assert.ok([...table.values()].every(r=>Object.values(r).every(m=>!(m&bit(4)))));
function anchored(log,allowed) {
  let m=initial;
  for(let i=log.length-1;i>=0 && m;i--) m=compiled(m,log[i]);
  if(!allowed || allowed & ~all) return undefined;
  if(!(m&allowed)) return false;
  return (m&allowed)===allowed?true:undefined;
}
const byWitness=[];
for(const allowed of [31,15,3,1]){
  const counts=[0,0,0];
  for(const w of words){
    const result=anchored(w,allowed);
    const labels=new Set();
    for(let i=0;i<5;i++) if(allowed&bit(i)){
      let q=i;
      for(const e of w) q=step(q,e);
      labels.add(q===2);
    }
    assert.equal(result,labels.size===1?[...labels][0]:undefined);
    counts[result===undefined?2:Number(result)]++;
  }
  byWitness.push(counts);
}
console.log('negative, positive, unresolved',byWitness);
// Exact applicability of one-bit witness. Staleness permits false positives.
assert.equal(anchored('RG',15),true);
assert.equal(anchored('RG',16),false);
// Offline bottleneck: one fixed question before future evidence arrives.
// Enumerate all 15 unordered nontrivial partitions. Uniform starting
// state and uniform suffixes. Weight a missed positive separately.
function learnBits(length){
  let histogram=new Map([[initial,1]]);
  for(let n=0;n<length;n++){
    const next=new Map();
    for(const [m,count] of histogram) for(const e of events){
      const p=m?compiled(m,e):0;
      next.set(p,(next.get(p)??0)+count);
    }
    histogram=next;
  }
  const scores=[];
  for(let mask=1;mask<=15;mask++){
    let pos=0,neg=0;
    for(const [m,count] of histogram) for(let q=0;q<5;q++){
      const set=mask&bit(q)?mask:all^mask;
      if(!(set&m)) neg+=count;
      if((set&m)===set) pos+=count;
    }
    scores.push({mask,pos,neg,total:pos+neg});
  }
  return scores;
}
for(const n of [0,1,2,6,12]){
  const scores=learnBits(n);
  const maximize=k=>scores.slice().sort((a,b)=>b[k]-a[k])[0];
  console.log('horizon, best coverage, best positive',n,maximize('total'),maximize('pos'));
}
// Independent raw enumeration for all fixed partitions at depth six.
for(const {mask,total} of learnBits(6)){
  let hit=0;
  for(const w of words) for(const set of [mask,all^mask]){
    if(anchored(w,set)!==undefined) hit+=set.toString(2).split('1').length-1;
  }
  assert.equal(hit,total);
}
