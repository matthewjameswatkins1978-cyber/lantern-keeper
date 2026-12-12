// Observation-table learner with a finite simulator as equivalence teacher.
// No state identifiers enter membership answers or the deployed table.
import assert from 'node:assert/strict';
const alphabet=[...'GCSRXN']; // grant, cancel, suspend, resume, use, unrelated
// One immutable entitlement. Grant replays cannot mint a new entitlement.
// Global suspension survives grant. Cancellation is allowed while frozen.
function eligible(history) {
  let grants=0, consumed=false, suspended=false;
  for (const event of history) {
    if (event==='G') grants++;
    if (event==='S') suspended=true;
    if (event==='R') suspended=false;
    if (grants && (event==='C'||(event==='X'&&!suspended))) consumed=true;
  }
  return grants>0 && !consumed && !suspended;
}
// Separate reachable-state reference for equivalence checking.
// Lowercase means suspended. d is terminal.
// Build the audited transition table explicitly in alphabet order.
const spec={A:'BAaAAA',a:'baaAaa',B:'BDbBDB',b:'bDbBbb',D:'DDDDDD'};
function step(state,event) { return spec[state][alphabet.indexOf(event)]; }
function compare(machine) {
  const queue=[['A',0,'']], seen=new Set();
  for (const [real,q,w] of queue) {
    const id=real+q;
    if (seen.has(id)) continue;
    seen.add(id);
    assert.equal(eligible(w),real==='B');
    if (machine[q].yes!==(real==='B')) return {w};
    for (const e of alphabet) queue.push([step(real,e),machine[q].next[e],w+e]);
  }
  return {pairs:seen.size};
}
const prefixes=new Set(['']), suffixes=new Set(['']), answers=new Map();
function ask(w) {
  if (!answers.has(w)) answers.set(w,Number(eligible(w)));
  return answers.get(w);
}
const row=p=>[...suffixes].map(s=>ask(p+s)).join('');
function build() {
  const reps=new Map();
  for (const p of prefixes) {
    const other=reps.get(row(p));
    if (other===undefined) reps.set(row(p),p);
    else for (const e of alphabet) for (const s of suffixes) {
      if (ask(p+e+s)!==ask(other+e+s)) {
        suffixes.add(e+s);
        return;
      }
    }
  }
  for (const p of prefixes) for (const e of alphabet) {
    if (!reps.has(row(p+e))) { prefixes.add(p+e); return; }
  }
  const keys=[...reps.keys()];
  return [...reps.values()].map(p=>({yes:!!ask(p),
    next:Object.fromEntries(alphabet.map(e=>[e,keys.indexOf(row(p+e))]))}));
}
let machine;
for (let round=0;round<100;round++) {
  const candidate=build();
  if (!candidate) continue;
  const result=compare(candidate);
  console.log('states',candidate.length,result);
  if (result.w===undefined) { machine=candidate; break; }
  for (let i=0;i<=result.w.length;i++) prefixes.add(result.w.slice(0,i));
}
assert.ok(machine);
console.log('questions',answers.size,'distinguishing futures',[...suffixes]);
assert.equal(machine.length,5);
function run(events,q=0) {
  for (const e of events) {
    q=machine[q].next[e];
    if (q===undefined) return undefined;
  }
  return q;
}
// Minimality witnesses: every pair differs on a learned future.
const rows=machine.map((_,q)=>[...suffixes].map(s=>Number(machine[run(s,q)].yes)).join(''));
assert.equal(new Set(rows).size,machine.length);
assert.equal(run('G?'),undefined);
for (const n of [1,16,1024,65536]) {
  const tail='N'.repeat(n);
  const x='GS'+tail, y='GC'+tail;
  assert.equal(x.slice(-n),y.slice(-n));
  assert.equal(machine[run(x)].yes,machine[run(y)].yes);
  assert.notEqual(machine[run(x+'R')].yes,machine[run(y+'R')].yes);
}
// With missing history, propagate all reachable alternatives. Distinguish
// a gap of exactly one event from an unfamiliar event outside the model.
function project(events) {
  let states=new Set([0]);
  for (const e of events) {
    const symbols=e==='?'?alphabet:[e];
    if (symbols.some(x=>!alphabet.includes(x))) return undefined;
    states=new Set([...states].flatMap(q=>symbols.map(x=>machine[q].next[x])));
  }
  const outcomes=new Set([...states].map(q=>machine[q].yes));
  return outcomes.size===1?[...outcomes][0]:undefined;
}
assert.equal(project('G?'),undefined);
assert.equal(project('G?C'),false);
assert.equal(project('G!C'),undefined);
// A challenge from another domain: one-shot result publication under
// a global pause. Restarting a job with a fresh attempt changes the law.
assert.equal(project('GXG'),false);
const attempts=[{id:1,published:true},{id:2,published:false}];
assert.equal(!attempts.at(-1).published,true);
