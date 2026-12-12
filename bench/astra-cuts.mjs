// EW6 supplies endpoints only. Intermediate events and dependencies are synthetic.
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
const f=JSON.parse(readFileSync(new URL('../fixtures/ew6-resume/heldout-changed-state.json',import.meta.url)));
const keys=['target_branch','verified_gate','tool_version','collector_endpoint'];
const value=(state,k)=>state.beliefs.find(r=>r.predicate_key===k&&r.state==='Active').current_value;
const versions=keys.map(k=>[value(f.snapshot_state,k),value(f.live_state,k)]);
const ids=[0,1,2,3];
function* permutations(xs){
  if(!xs.length) yield [];
  for(const x of xs) for(const rest of permutations(xs.filter(y=>x!==y))) yield [x,...rest];
}
const orders=[...permutations(ids)];
function closure(edges){
  const m=ids.map(()=>ids.map(()=>false));
  for(const [a,b] of edges) m[a][b]=true;
  for(const k of ids) for(const i of ids) for(const j of ids)
    m[i][j] ||= m[i][k]&&m[k][j];
  if(ids.some(i=>m[i][i])) return null;
  return m;
}
// Complete one-write-per-field model. Ask for historical co-occurrence.
// All requested new-value writes must precede all requested old-value
// retirements. No ordering is required WITHIN either set.
function certify(m,q){
  if(!m) return 'invalid';
  const start=ids.filter(i=>q[i]===1),end=ids.filter(i=>q[i]===0);
  let possibleOnly=false;
  for(const i of start) for(const j of end){
    if(m[j][i]) return 'impossible';
    if(!m[i][j]) possibleOnly=true;
  }
  return possibleOnly?'possible':'forced';
}
const queries=Array.from({length:81},(_,i)=>ids.map(j=>Math.floor(i/3**j)%3));
function oracle(order,q){
  const current=versions.map(v=>v[0]);
  const matches=()=>q.every((a,i)=>a===2||current[i]===versions[i][a]);
  if(matches()) return true;
  for(const i of order){
    current[i]=versions[i][1];
    if(matches()) return true;
  }
  return false;
}
const truth=orders.map(order=>queries.map(q=>oracle(order,q)));
function verify(edges){
  const valid=orders.flatMap((o,i)=>edges.every(([a,b])=>o.indexOf(a)<o.indexOf(b))?[i]:[]);
  const m=closure(edges);
  assert.equal(!m,!valid.length);
  if(!valid.length) return;
  const totals={forced:0,possible:0,impossible:0};
  queries.forEach((q,j)=>{
    const n=valid.filter(i=>truth[i][j]).length;
    const label=n===0?'impossible':n===valid.length?'forced':'possible';
    assert.equal(certify(m,q),label);
    if(!q.includes(2)) totals[label]++;
  });
  return totals;
}
const arcs=ids.flatMap(i=>ids.filter(j=>i!==j).map(j=>[i,j]));
let graphs=0;
for(let mask=0;mask<4096;mask++)
  if(verify(arcs.filter((_,i)=>mask&(1<<i)))) graphs++;
assert.equal(graphs,543);
console.log('DAGs and queries',graphs,graphs*queries.length);
const chain=[[0,2],[2,1],[1,3]];
for(const edges of [[],[[0,1],[2,1]],chain]) console.log(edges,verify(edges));
assert.equal(certify(closure(chain),[1,0,1,0]),'forced');
// Co-occurrence alone is weaker than applicability. The old gate is
// still listed after branch movement but certifies a different head.
const head=s=>s.split(' ').at(-1);
assert.notEqual(head(versions[0][1]),head(versions[1][0]));
// Even with wildcards, a missing BEFORE relation can convert proof to ambiguity.
assert.equal(certify(closure(chain.slice(1)),[1,0,1,0]),'possible');
// One earliest witness exists by taking the downward closure of required writes.
// Unknown events invalidate the model, regardless of apparent order.
function witness(edges,q,complete){
  const m=closure(edges);
  if(!complete||!m||certify(m,q)==='impossible') return null;
  return ids.filter(i=>q[i]===1||ids.some(j=>q[j]===1&&m[i][j]));
}
assert.deepEqual(witness(chain,[2,0,1,0],true),[0,2]);
assert.equal(witness(chain,[2,0,1,0],false),null);
// Pairwise overlap is insufficient once a value can recur. These are
// sets of snapshot indices supporting a requested value on each stream.
const periods=[[0,1],[1,2],[0,2]];
assert.ok(periods.every(a=>periods.every(b=>a.some(x=>b.includes(x)))));
assert.ok(!periods[0].some(x=>periods.every(p=>p.includes(x))));
