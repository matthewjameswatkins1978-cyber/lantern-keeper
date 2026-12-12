// LK-14 fixture study, not an alternative implementation of assess().
// Project only bounded, fresh lesson inputs with known tool name and
// validated outcome. Treat every other case as outside the experiment.
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
const f=JSON.parse(readFileSync(new URL('../fixtures/adaptive-lesson/lesson-applicability-v1.json',import.meta.url)));
const a=f.lessons[0].applicability;
const fields=['version','facts','failure','cue'];
const prices=[8,2,1,1]; // assumed new observation costs, not stored-field reads
function project(c) {
  const tokens=c.cue.toLowerCase().split(/[^a-z0-9]+/);
  const n=a.trigger_cues.filter(t=>tokens.includes(t)).length;
  assert.equal(c.tool[0],a.tool_requirement.name);
  return [
    c.tool[1]===null?'ToolVersionUnknown':c.tool[1]!==a.tool_requirement.version?'ToolVersionMismatch':'',
    a.exceptions.some(x=>c.facts.includes(x))?'ExceptionHit':
      a.prerequisites.every(x=>c.facts.includes(x))?'':'UnmetPrerequisite',
    !c.observed_failure?'MissingObservedFailure':c.observed_failure!==a.required_failure?'ObservedFailureMismatch':'',
    n===0?'NoCueMatch':n<a.trigger_cues.length?'PartialCueMatch':''
  ];
}
const trials=f.trial_cases.map(t=>({x:project(t.context),y:t.expected.match(/\((.+)\)/)?.[1]??t.expected}));
const reason=x=>x.find(Boolean)??'Applicable'; // source priority in this subdomain
for (const {x,y} of trials) assert.equal(reason(x),y);
const combinations=fields.reduce((xs,_,i)=>xs.flatMap(x=>
  [...new Set(trials.map(t=>t.x[i]))].map(v=>[...x,v])),[[]]);
const expanded=combinations.map(x=>({x,y:reason(x)}));
const compound=expanded.filter(t=>t.x.filter(Boolean).length>1);
assert.equal(compound.length,72);
const perms=xs=>xs.length?xs.flatMap(i=>perms(xs.filter(j=>j!==i)).map(p=>[i,...p])):[[]];
const orders=perms([0,1,2,3]);
function evaluate(data,order,universe,output) {
  let cost=0, errors=0, falseOffers=0, unresolved=0;
  for (const {x,y} of data) {
    let pool=universe, prediction;
    for (const i of order) {
      cost+=prices[i];
      pool=pool.filter(t=>t.x[i]===x[i]);
      const labels=new Set(pool.map(t=>output(t.y)));
      if (labels.size===1) { prediction=[...labels][0]; break; }
    }
    if (prediction===undefined) unresolved++;
    else if (prediction!==output(y)) {
      errors++;
      if (prediction===output('Applicable')) falseOffers++;
    }
  }
  return {cost,errors,falseOffers,unresolved};
}
const exact=y=>y, offer=y=>y==='Applicable';
function optimize(universe,output) {
  const fit=order=>evaluate(trials,order,universe,output).cost;
  return orders.slice().sort((a,b)=>fit(a)-fit(b))[0];
}
for (const [name,u,out] of [['empirical',trials,exact],['reason',expanded,exact],['offer',expanded,offer]]) {
  const order=optimize(u,out);
  const fit=evaluate(trials,order,u,out);
  const test=evaluate(compound,order,u,out);
  console.log(name,order.map(i=>fields[i]),fit,test);
  assert.equal(fit.errors+fit.unresolved+test.falseOffers,0);
  if (name==='empirical') assert.ok(test.errors>0);
  else assert.equal(test.errors+test.unresolved,0);
}
// Acquisition dilemma. A version probe can enable an offer only when
// all other conditions already hold. Unknown must never become a match.
const unknown=expanded.filter(t=>t.x[0]==='ToolVersionUnknown');
const useful=unknown.filter(t=>offer(reason(t.x.with(0,''))));
assert.equal(unknown.length,27);
assert.equal(useful.length,1);
console.log('version-sensitive contexts',useful.length,'of',unknown.length);

// Can the learner recover reason priority by asking fewer questions?
// Hypothesis class: one fixed order of the four groups. Each answer
// reports only the winning reason for a compound input.
const predict=(order,x)=>reason(order.map(i=>x[i]));
const initial=orders.filter(p=>trials.every(t=>predict(p,t.x)===t.y));
assert.equal(initial.length,24);
const pairs=compound.filter(t=>t.x.filter(Boolean).length===2);
function identify(teacher) {
  let pool=initial, queries=0;
  while (pool.length>1) {
    let best, worst=pool.length;
    for (const {x} of pairs) {
      const counts=new Map();
      for (const p of pool) {
        const answer=predict(p,x);
        counts.set(answer,(counts.get(answer)??0)+1);
      }
      const n=Math.max(...counts.values());
      if (n<worst) { best=x; worst=n; }
    }
    assert.ok(best);
    const observed=teacher(best);
    pool=pool.filter(p=>predict(p,best)===observed);
    queries++;
  }
  return {order:pool[0],queries};
}
const learned=identify(reason);
assert.ok(compound.every(t=>predict(learned.order,t.x)===t.y));
const worst=Math.max(...orders.map(p=>identify(x=>predict(p,x)).queries));
console.log('priority candidates, queries, worst',initial.length,learned.queries,worst);
// An interaction outside the order class agrees on every pair.
const alternate=x=>x.filter(Boolean).length>=3?x.filter(Boolean).at(-1):reason(x);
const fooled=identify(alternate);
const errors=compound.filter(t=>predict(fooled.order,t.x)!==alternate(t.x));
console.log('missed higher-order interactions',errors.length);
assert.equal(errors.length,48);
