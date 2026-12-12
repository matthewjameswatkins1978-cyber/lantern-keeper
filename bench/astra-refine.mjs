// Local refinement of a pending-count collision. Node standard library only.
import assert from 'node:assert/strict';

// Truth is object membership in a live set. The learner sees serialized
// observations only. A resynchronization resets the local issue counter.
function histories(seed, length, resets) {
  const live=new Set(), events=[], issued=[], rows=[];
  let tick=0, zone=seed;
  for (let i=0;i<length;i++) {
    if (live.size) {
      events.push({kind:i%2?'cancel':'consume',value:issued.at(-1)});
      live.clear();
    }
    if (resets && i%2===0) { zone++; tick=0; }
    const item={person:(i+seed)%3,clock:tick++,region:zone,receipt:seed*1000+i};
    issued.push(item);
    live.add(item);
    events.push({kind:'grant',value:item});
    for (const ticket of issued) {
      const tail=events.slice(issued.indexOf(ticket)*2+1);
      rows.push({y:live.has(ticket), obs:structuredClone({
        ticket, snapshot:item, tail, count:live.size, trace:seed*10000+rows.length
      })});
    }
  }
  return rows;
}
const fields=Object.keys(histories(1,1,false)[0].obs.ticket);
const features=[];
for (const a of fields) for (const b of fields) {
  // Same primitive type, no constants, training IDs or label access.
  features.push({name:a+'='+b,cost:({person:1,clock:2,region:1,receipt:5})[b],
    get:o=>o.ticket?.[a]==null || o.snapshot?.[b]==null ? undefined :
      o.ticket[a]===o.snapshot[b]});
}
for (const kind of ['grant','consume','cancel']) {
  features.push({name:'since:'+kind,cost:7,get:o=>o.tail?.some(e=>e.kind===kind)});
}
const key=(fs,o)=>{
  const v=fs.map(f=>f.get(o));
  return v.includes(undefined)?undefined:JSON.stringify(v);
};
function fit(rows,fs) {
  const map=new Map();
  for (const {obs,y} of rows) {
    const k=key(fs,obs);
    if (k===undefined || (map.has(k) && map.get(k)!==y)) return null;
    map.set(k,y);
  }
  return {names:fs.map(f=>f.name),cost:fs.reduce((n,f)=>n+f.cost,0),
    predict:o=>map.get(key(fs,o))};
}
// Bounded minimum-cost separating set, up to two predicates.
function refine(rows,available=features) {
  const choices=[[],...available.map(f=>[f]),
    ...available.flatMap((f,i)=>available.slice(i+1).map(g=>[f,g]))];
  return choices.map(fs=>fit(rows,fs)).filter(Boolean).sort((a,b)=>a.cost-b.cost)[0];
}
function assess(model,rows) {
  const tally={wrong:0,unknown:0,correct:0};
  for (const {obs,y} of rows) {
    const v=model?.predict(obs);
    tally[v===undefined?'unknown':v===y?'correct':'wrong']++;
  }
  console.log(model?.names,model?.cost,tally);
  return tally;
}
const ordinary=histories(10,6,false);
const challenge=histories(31,7,true);
const held=[...histories(71,9,true),...histories(90,11,false)];
assert.equal(fit(ordinary,[]),null);
const naive=refine(ordinary);
assert.ok(assess(naive,challenge).wrong>0);
const calibration=ordinary.concat(challenge);
const best=refine(calibration);
const tests=[best,refine(calibration,features.filter(f=>f.cost>=5)),
  refine(calibration,features.filter(f=>f.name.startsWith('since:')))];
for (const model of tests) assert.equal(assess(model,held).correct,held.length);
assert.equal(best.cost,3);
// Withheld channels: use the next validated view only where necessary.
const partial=structuredClone(held);
for (const r of partial) delete r.obs.snapshot;
assert.equal(assess(best,partial).unknown,held.length);
assert.equal(assess(tests[2],partial).correct,held.length);
const blind=held.map(({y})=>({y,obs:{count:1}}));
assert.equal(refine(blind),undefined);
assert.equal(assess(best,blind).unknown,held.length);
// A constant prediction fits each unique trace but cannot serve a new one.
const lookup=new Map(calibration.map(r=>[r.obs.trace,r.y]));
assert.equal(assess({predict:o=>lookup.get(o.trace)},held).unknown,held.length);
// Another environment silently wraps both local counters. Cheapest rule
// breaks; receipt and complete history still distinguish the instances.
const wrap=structuredClone(held);
for (const {obs} of wrap) for (const v of [obs.ticket,obs.snapshot]) v.region%=2;
assert.ok(assess(best,wrap).wrong>0);
assert.equal(assess(tests[1],wrap).correct,held.length);
assert.equal(assess(tests[2],wrap).correct,held.length);
// Prospective stress pricing, after the original holdout is retired.
// One fixed 12-unit compilation fee per view, amortized over n uses.
// Loss is a diagnostic; known unsound views are excluded for hard gates.
function select(n,defer,loss,hard) {
  const candidates=tests.map(m=>{
    const errors=wrap.filter(r=>m.predict(r.obs)!==r.y).length;
    const risk=hard && errors ? Infinity : loss*errors/wrap.length;
    return {view:m.names.join('+'),cost:12/n+m.cost+risk};
  });
  candidates.push({view:'defer',cost:defer});
  return candidates.sort((a,b)=>a.cost-b.cost)[0].view;
}
assert.equal(select(1,8,100,true),'defer');
assert.equal(select(100,8,100,true),'receipt=receipt');
assert.equal(select(100,8,1,false),best.names.join('+'));
assert.equal(select(100,8,100,false),'receipt=receipt');
