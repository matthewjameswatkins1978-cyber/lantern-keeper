// LK-ASTRA-001. Pure finite models, no external effects.
import assert from 'node:assert/strict';

function subsets(xs) {
  return xs.reduce((sets,x) => sets.concat(sets.map(s => [...s,x])), [[]]);
}

// Each operator emits atomic events. A rival changes revision and payload.
// Independent safety oracle: after rival commits, its payload must survive.
function trace(events, gap) {
  let revision = 0, payload = 'base', running = true;
  for (let i=0; i<=events.length; i++) {
    if (gap===i) { revision++; payload='rival'; }
    if (!running || i===events.length) continue;
    const {guard, write} = events[i];
    if (guard && guard(revision,payload)!==0) running=false;
    else if (write) { payload='mine'; revision++; }
  }
  return payload;
}
const current = r=>r, cached = ()=>0;
const cas = {guard:current,write:true}, put = {write:true};
const split = [{guard:current},put];
const training = [
  ['ref',[cas]], ['ref',split], ['entity',[{},cas]], ['entity',[put]]
];
// Synthesize shortest conjunction consistent with source traces.
const features = [
  es=>es.some(e=>e.guard),
  es=>es.every(e=>!e.write || e.guard),
  es=>es.some(e=>e.guard===current),
  es=>es.length===1
];
const safe = es=>trace(es,-1)==='mine' &&
  es.every((_,i)=>trace(es,i)==='rival');
const matches = (rule,es)=>rule.every(f=>f(es));
const rules = subsets(features).filter(rule=>training.every(([,es])=>
  matches(rule,es)===safe(es))).sort((a,b)=>a.length-b.length);
const held = [
  ['row conditional update',[cas],true],
  ['row read then update',split,false],
  ['atomic rename over path',[put],false],
  ['cached token at commit',[{guard:cached,write:true}],false],
  ['check unrelated key',[{guard:current},{guard:cached,write:true}],false],
  ['reservation enforced at commit',[{},cas,{}],true]
];
const errors = test=>held.filter(([,es,y])=>Boolean(test(es))!==y).map(([name])=>name);
const strict = es=>es.some(e=>e.write) && es.every(e=>!e.write || e.guard===current);
assert.deepEqual(errors(safe),[]);
assert.deepEqual(errors(strict),[]);
assert.ok(errors(es=>matches(rules[0],es)).includes('cached token at commit'));
console.log('transfer errors', {check:errors(features[0]), learned:errors(es=>matches(rules[0],es)), typed:errors(strict)});

// OR of ANDs. Recompute from fresh roots. Explicit conflicting nodes
// are quarantined before closure. No partial publication on exhaustion.
function prove(roots, groups, conflicts=[], budget=1000) {
  const known = new Set(roots.filter(x=>!conflicts.includes(x)));
  let size;
  do {
    size = known.size;
    for (const [x, alternatives] of Object.entries(groups)) {
      if (known.has(x) || conflicts.includes(x)) continue;
      for (const deps of alternatives) {
        if ((budget-=1+deps.length)<0) return null;
        if (deps.length && deps.every(d=>known.has(d))) { known.add(x); break; }
      }
    }
  } while (known.size!==size);
  return known;
}
const graph={lesson:[['A'],['B']], other:[['A']], x:[['y']], y:[['x']],
  next:[['lesson','version','decision']]};
assert.deepEqual([...prove(['B'],graph)],['B','lesson']);
assert.equal(prove([],graph).size,0);
assert.equal(prove(['A'],graph,['A']).size,0);
assert.equal(prove(['A'],graph,[],1),null);
assert.ok(prove(['A'],graph).has('other'));
assert.ok(!prove(['A','decision'],graph).has('next'));

// Cheapest sufficient positive verification set, not expected value.
function probe(roots, costs) {
  const plans=subsets(Object.keys(costs)).filter(s=>prove([...roots,...s],graph)?.has('next'));
  const cost=s=>s.reduce((v,x)=>v+costs[x],0);
  return plans.sort((a,b)=>cost(a)-cost(b))[0];
}
assert.deepEqual(probe(['decision'],{A:8,B:2,version:1}),['B','version']);
assert.equal(probe(['A'],{version:1}),undefined);
const reconsider = blockers=>blockers.length>0 && blockers.every(x=>x==='cleared');
assert.ok(!reconsider(['cleared','unknown']) && reconsider(['cleared']));

// Unit record budget. All arms share the same candidate pool and reader.
const records=[
  ['note','E17 build slow test'], ['hint','build test'], ['lesson','E17 build'],
  ['proof','trace'], ['version','runtime'], ['decision','policy'], ['fallback','slow']
];
const needs={lesson:['proof','version','decision'],note:['proof']};
const utility=s=>s.includes('lesson') && needs.lesson.every(x=>s.includes(x)) ? 9 :
  s.includes('fallback') ? 2 : 0;
function compare(query,k) {
  const score=([,t])=>t.split(' ').reduce((a,x)=>a+(query.includes(x)?(x==='E17'?10:1):0),0);
  const order=records.slice().sort((a,b)=>score(b)-score(a)).map(([id])=>id);
  function pack(edges) {
    let s=[];
    for (const id of order) {
      const next=[...new Set([...s,id,...(edges[id]??[])])];
      if (next.length<=k) s=next;
    }
    return s;
  }
  const candidates=subsets(order).filter(s=>s.length<=k);
  const best=candidates.sort((a,b)=>utility(b)-utility(a)||a.length-b.length)[0];
  return [pack({}),pack({lesson:['proof'],note:['proof']}),pack(needs),best].map(utility);
}
for (const k of [1,3,4,5,7]) console.log('budget',k,compare(['E17','build','test'],k));
assert.deepEqual(compare(['E17','build','test'],4),[0,0,0,9]);
assert.deepEqual(compare(['E17'],7),[9,9,9,9]);

// Controlled interventions. Two incomparable passing minima.
const passes=s=>s.includes('C') || (s.includes('A') && s.includes('B'));
const trials=subsets(['A','B','C']).filter(passes);
const minima=trials.filter(s=>s.every(x=>!passes(s.filter(y=>x!==y))));
assert.deepEqual(minima,[['A','B'],['C']]);
assert.ok(!['A','B','C'].some(x=>trials.every(s=>s.includes(x))));
const classify=results=>new Set(results).size===1 ? results[0] : 'unstable';
assert.equal(classify([true,false,true]),'unstable');

// Search effort after compiling a known feasible prefix.
// Retain every other candidate, including an unanticipated solution.
const space=subsets(['a','b','c','d','e','f','g','h']);
const preferred=space.filter(s=>['e','f','g','h'].every(x=>s.includes(x)));
const guided=preferred.concat(space.filter(s=>!preferred.includes(s)));
assert.equal(new Set(guided).size,space.length);
for (const goal of [preferred[0],space[0]]) {
  console.log('oracle calls plain/guided',space.indexOf(goal)+1,guided.indexOf(goal)+1);
}
