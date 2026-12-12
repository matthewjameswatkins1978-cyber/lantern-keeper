// Can an old summary initialize a new reader without replay?
import assert from 'node:assert/strict';
const alphabet='GCSRXN';
const v1={A:'BAaAAA',a:'baaAaa',B:'BDbBDB',b:'bDbBbb',D:'DDDDDD'};
// New grant after cancellation is permitted, after use is not.
// A means no live grant, D means permanently spent.
const v2={...v1,B:'BAbBDB',b:'babBbb'};
const step=(m,q,e)=>m[q][alphabet.indexOf(e)];
const run=(m,w,q='A')=>[...w].reduce((s,e)=>step(m,s,e),q);
const yes=q=>q==='B';
function pairs(m,n,a='A',b='A'){
  const seen=new Set(),queue=[[a,b,'']],result=[];
  for(const [x,y,w] of queue){
    if(seen.has(x+y)) continue;
    seen.add(x+y); result.push({x,y,w});
    for(const e of alphabet) queue.push([step(m,x,e),step(n,y,e),w+e]);
  }
  return result;
}
// Distinguish by the shortest future, including empty.
const witness=(m,a,b)=>pairs(m,m,a,b).find(p=>yes(p.x)!==yes(p.y))?.w;
function analyze(m,n){
  const reachable=pairs(m,n), costs={};
  let states=0;
  for(const x of new Set(reachable.map(p=>p.x))){
    const reps=[];
    for(const {y,w} of reachable.filter(p=>p.x===x)){
      if(reps.some(p=>witness(n,p.y,y)===undefined)) continue;
      reps.push({y,w});
    }
    states+=reps.length;
    costs[x]=reps;
  }
  return {states,costs};
}
const both=analyze(v1,v2);
console.log('joint states, new residuals per old state',both);
console.log('ambiguous histories',both.costs.D);
assert.equal(analyze(v1,v1).states,5);
// The first terminal transition has three possible successors. Later
// events hidden by the absorbing state expand that to all five.
assert.equal(both.costs.D.length,5);
assert.equal(both.states,9);
assert.equal(run(v1,'GC'),run(v1,'GX'));
assert.equal(yes(run(v2,'GC')),yes(run(v2,'GX')));
assert.equal(witness(v2,run(v2,'GC'),run(v2,'GX')),'G');
// The sufficient refinement also needs to distinguish suspended cancellation.
assert.notEqual(yes(run(v2,'GCG')),yes(run(v2,'GSCG')));
for(const n of [0,16,1024]){
  const suffix='N'.repeat(n);
  assert.notEqual(yes(run(v2,'GC'+suffix+'G')),yes(run(v2,'GX'+suffix+'G')));
}
// Exact set-valued fallback. Keep old state for old queries. Advance the
// new reader in parallel from every compatible state until agreement.
function response(old,future){
  let states=both.costs[old].map(p=>p.y);
  for(const e of future){
    if(!alphabet.includes(e)) return undefined;
    states=states.map(q=>step(v2,q,e));
  }
  const labels=new Set(states.map(yes));
  return labels.size===1?yes(states[0]):undefined;
}
assert.equal(response('D',''),undefined);
assert.equal(response('D','G'),undefined);
assert.equal(response('D','GX'),false);
assert.equal(response('D','?'),undefined);
console.log('D after G, GX, GXR',...[ 'G','GX','GXR'].map(w=>response('D',w)));
// An answer can be known before the state is identified. Automatically
// find synchronizing suffixes in recorded evidence. Never execute them.
function scan(m,word,states=Object.keys(m)){
  let s=new Set(states);
  for(const e of word) s=new Set([...s].map(q=>step(m,q,e)));
  return s;
}
const all=Object.keys(v2);
const firstD=new Set();
for(const {x,y} of pairs(v1,v2)) for(const e of alphabet){
  if(x!=='D' && step(v1,x,e)==='D') firstD.add(step(v2,y,e));
}
assert.equal(firstD.size,3);
assert.ok([...firstD].every(q=>!yes(q)));
let words=[''],sync;
for(let n=1;n<=6;n++){
  words=words.flatMap(w=>[...alphabet].map(e=>w+e));
  let known=0,exact=0;
  for(const word of words){
    const image=scan(v2,word);
    const label=response('D',word);
    assert.equal(label!==undefined,new Set([...image].map(yes)).size===1);
    if(label!==undefined) known++;
    if(image.size===1){ exact++; sync??=word; }
  }
  console.log(n,words.length,known,exact);
}
console.log('first synchronizing word',sync);
assert.equal(sync.length,3);
assert.deepEqual([...scan(v2,'RGX')],['D']);
// Direct lower bound for any deterministic combined summary: each pair
// differs on at least one observer for some future.
const joint=pairs(v1,v2);
for(const [i,a] of joint.entries()) for(const b of joint.slice(i+1)){
  assert.ok(witness(v1,a.x,b.x)!==undefined || witness(v2,a.y,b.y)!==undefined);
}
