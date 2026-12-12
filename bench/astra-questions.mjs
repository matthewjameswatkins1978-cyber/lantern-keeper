// Compile adaptive questions once. At runtime follow a small table.
import assert from 'node:assert/strict';
const prices=[1,2,5,7]; // region, local counter, unique receipt, complete event suffix
const unknown='?';
const sum=xs=>xs.reduce((x,y)=>x+y,0);
const covered=(row,answers)=>answers.every((v,i)=>v===unknown || v===row[i]);
const key=x=>x.join('');
const values=[0,1,unknown];
const product=n=>n===0?[[]]:product(n-1).flatMap(a=>values.map(x=>[...a,x]));
// Learn logical possibilities from event traces, separately from traffic.
// Missing information cannot certify an answer.
function observation(events,request) {
  const current=events.at(-1);
  return [Number(request.zone===current.zone),Number(request.seq===current.seq),
    Number(request.serial===current.serial),Number(events.slice(events.indexOf(request)+1).length===0)];
}
const support=new Map();
for (let z=0;z<3;z++) for (let s=0;s<3;s++) {
  const old={zone:0,seq:0,serial:81}, now={zone:z,seq:s,serial:93};
  for (const token of [old,now]) {
    const x=observation([old,now],token);
    support.set(key(x),{x,y:token===now?1:0});
  }
}
const worlds=[...support.values()];
function certificate(answers) {
  const possible=new Set(worlds.filter(w=>covered(w.x,answers)).map(w=>w.y));
  return possible.size===1?[...possible][0]:unknown;
}
// Complete all availability masks. Train ordering on one distribution only.
const rows=worlds.flatMap(({x,y})=>product(4).filter(a=>covered(x,a)).map(a=>({
  a,y,weight:(y?4:1)*a.reduce((p,v)=>p*(v===unknown?1:4),1)
})));
function compile(training) {
  const memo=new Map();
  function solve(path) {
    const id=key(path);
    if (memo.has(id)) return memo.get(id);
    const pool=training.filter(r=>path.every((v,i)=>v==='-' || v===r.a[i]));
    const label=certificate(path.map(x=>x==='-'?unknown:x));
    if (!pool.length || label!==unknown || !path.includes('-'))
      return {answer:pool.length?label:unknown,cost:0};
    const total=sum(pool.map(r=>r.weight));
    let best={cost:Infinity};
    for (let i=0;i<4;i++) {
      if (path[i]!=='-') continue;
      const branches=values.map(v=>solve(path.with(i,v)));
      const cost=prices[i]+sum(branches.map((b,j)=>b.cost*
        sum(pool.filter(r=>r.a[i]===values[j]).map(r=>r.weight))/total));
      if (cost<best.cost) best={i,branches,cost};
    }
    memo.set(id,best);
    return best;
  }
  const root=solve(Array(4).fill('-'));
  // Serialize only reachable nodes. Leaves carry no training instances.
  const table=[], ids=new Map();
  function emit(n) {
    const children=n.branches?.map(emit);
    const record=children?[n.i,...children]:[n.answer];
    const k=JSON.stringify(record);
    if (!ids.has(k)) { ids.set(k,table.length); table.push(record); }
    return ids.get(k);
  }
  return {entry:emit(root),table,cost:root.cost,states:memo.size};
}
function execute({entry,table},a) {
  let row=table[entry], cost=0;
  const seen=new Set();
  while (row.length>1) {
    const i=row[0];
    assert.ok(!seen.has(i));
    seen.add(i);
    cost+=prices[i];
    row=table[row[1+values.indexOf(a[i])]];
  }
  return {answer:row[0],cost};
}
const policy=compile(rows);
function fixed(a,order) {
  const seen=Array(4).fill(unknown);
  let cost=0;
  for (const i of order) {
    cost+=prices[i]; seen[i]=a[i];
    if (certificate(seen)!==unknown) break;
  }
  return {answer:certificate(seen),cost};
}
const perms=xs=>!xs.length?[[]]:xs.flatMap(x=>perms(xs.filter(y=>x!==y)).map(p=>[x,...p]));
function compare(data, active=policy) {
  const average=fn=>sum(data.map(r=>fn(r.a).cost*r.weight))/sum(data.map(r=>r.weight));
  const scores=perms([0,1,2,3]).map(p=>average(a=>fixed(a,p)));
  const adaptive=average(a=>execute(active,a));
  console.log('compiled, cheapest-first, best fixed',adaptive,scores[0],Math.min(...scores));
  assert.ok(adaptive>=0);
  return {adaptive,fixed:Math.min(...scores)};
}
console.log('compile states, deployed records, first field',policy.states,policy.table.length,
  policy.table[policy.entry][0]);
const ordinary=compare(rows);
assert.ok(Math.abs(ordinary.adaptive-policy.cost)<1e-8);
assert.ok(Math.abs(ordinary.fixed-policy.cost)<1e-8);
// Exploratory stress test after observing the independent-mask tie.
// Metadata outages affect both cheap fields. The alternate source has
// complementary availability. Reweight the same support, never the labels.
const correlated=rows.map(r=>{
  const [zone,counter,receipt]=r.a;
  const outage=zone===unknown ? counter===unknown && receipt!==unknown : receipt===unknown;
  return {...r,weight:r.weight*(outage?50:1)};
});
const adapted=compile(correlated);
const stress=compare(correlated,adapted);
assert.ok(stress.adaptive<stress.fixed);
console.log('outage policy records',adapted.table.length);
for (const {a} of rows) assert.equal(execute(adapted,a).answer,certificate(a));
compare(rows.map(r=>({...r,weight:r.y?100:1})));
compare(rows.map(r=>({...r,weight:r.y?1:100})));
for (const {a,y} of rows) {
  const {answer}=execute(policy,a);
  assert.equal(answer,certificate(a));
  if (answer!==unknown) assert.equal(answer,y);
}
// Independent history generator. Old jobs can have identical version pairs.
// Target: eligibility to publish a job result for the CURRENT run only.
let cases=0, deferred=0;
for (let length=1;length<=12;length++) {
  const jobs=Array.from({length},(_,i)=>({zone:Math.floor(i/2)%2,seq:i%2,serial:500+i}));
  for (const job of jobs) {
    const actual=observation(jobs,job);
    for (const a of product(4).filter(x=>covered(actual,x))) {
      const {answer}=execute(policy,a);
      if (answer===unknown) deferred++;
      else assert.equal(answer,Number(job===jobs.at(-1)));
      cases++;
    }
  }
}
console.log('run checks, deferred',cases,deferred);
// Different objective: identical source may be reusable after a later run.
// A stale publication decision is not a cache-validity decision.
const jobs=[{zone:0,seq:0,serial:1,source:'same'},{zone:1,seq:1,serial:2,source:'same'}];
const reused=execute(policy,observation(jobs,jobs[0])).answer;
assert.equal(reused,0);
assert.equal(jobs[0].source,jobs[1].source);
