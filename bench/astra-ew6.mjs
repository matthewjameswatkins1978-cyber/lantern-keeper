// Query-specific reuse on EW6. Input already scoped by the fixture.
// No authorization logic inferred from identifiers or text.
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
const f=JSON.parse(readFileSync(new URL('../fixtures/ew6-resume/heldout-changed-state.json',import.meta.url)));
const old=f.snapshot_state.beliefs, live=f.live_state.beliefs;
const key=r=>JSON.stringify([r.subject_key,r.predicate_key]);
const active=r=>r.state==='Active';
const keys=[...new Set(live.map(key))];
// Single-valued answers. A new conflicting row matters even when all
// previously returned IDs are untouched. Same-value support changes proof.
function reference(rows,k){
  const hits=rows.filter(r=>active(r)&&key(r)===k);
  const values=new Set(hits.map(r=>r.current_value));
  return {answer:values.size===1?hits[0].current_value:null,
    refs:hits.map(r=>r.reference).sort()};
}
function materialize(rows,k){
  const group=new Map();
  for(const r of rows) if(active(r)&&key(r)===k) group.set(r.reference,r.current_value);
  const refs=[...group.keys()].sort(), first=group.get(refs[0]);
  return {answer:refs.length&&refs.every(id=>group.get(id)===first)?first:null,refs};
}
const equal=(a,b)=>JSON.stringify(a)===JSON.stringify(b);
const cached=keys.map(k=>materialize(old,k));
const changed=keys.map((k,i)=>[JSON.parse(k)[1],
  cached[i].answer!==reference(live,k).answer,
  !equal(cached[i].refs,reference(live,k).refs)]);
console.log('changed value, changed evidence',changed);
assert.equal(changed.filter(x=>x[1]).length,5);
assert.equal(changed.filter(x=>x[2]).length,6);
for(const term of f.expect.corrected_values_in_live_state)
  assert.ok(keys.some(k=>reference(live,k).answer?.includes(term)));
// A frozen decision can become invalid while its positive inputs remain.
// Shadow index receives atomic before/after pairs from a complete stream.
const contract={scope:f.scope.project,actor:'fixture-reader',rights:3,rule:1,from:9};
function refresh(base,batch,query,stamp){
  if(!equal(stamp,contract)||!batch.complete||batch.from!==stamp.from) return undefined;
  // Bind the stream to this exact starting snapshot in the simulator.
  if(base!==live) return undefined;
  const touched=new Set();
  for(const [before,after] of batch.edits) for(const r of [before,after]){
    if(!r) continue;
    if(!['Active','Superseded'].includes(r.state)) return undefined;
    if(active(r)) touched.add(key(r));
  }
  return query.filter(k=>touched.has(k));
}
const baseValues=keys.map(k=>materialize(live,k));
const counters={cases:0,full:0,scope:0,keys:0,idsMiss:0,afterMiss:0};
function check(edits){
  const batch={edits,complete:true,from:9};
  const rows=live.filter(r=>!edits.some(([b])=>b?.reference===r.reference))
    .concat(edits.map(e=>e[1]).filter(Boolean));
  assert.equal(new Set(rows.map(r=>r.reference)).size,rows.length);
  const dirty=refresh(live,batch,keys,contract);
  const index=new Map();
  for(const row of rows) {
    const k=key(row);
    if(!index.has(k)) index.set(k,[]);
    index.get(k).push(row);
  }
  counters.indexRows=(counters.indexRows??0)+rows.length;
  counters.deltaRows=(counters.deltaRows??0)+edits.flat().filter(Boolean).length;
  counters.reread=(counters.reread??0)+dirty.reduce((n,k)=>n+(index.get(k)?.length??0),0);
  const named=new Set(edits.flat().filter(Boolean).map(r=>r.reference));
  const after=new Set(edits.map(e=>e[1]).filter(Boolean).map(key));
  for(const n of [1,3,6,9]) rankedCheck(rows,edits,n);
  counters.cases++;
  for(const [i,k] of keys.entries()){
    const answer=reference(rows,k), prior=baseValues[i];
    const delta=!equal(answer,prior);
    if(delta&&!prior.refs.some(x=>named.has(x))) counters.idsMiss++;
    if(delta&&!after.has(k)) counters.afterMiss++;
    const next=dirty.includes(k)?materialize(rows,k):prior;
    // Compare to a strong local alternative: build one shared grouping
    // once per batch, then use exact-key lookups for all queries.
    assert.deepEqual(materialize(index.get(k)??[],k),answer);
    assert.deepEqual(next,answer);
    counters.keys+=Number(dirty.includes(k));
    counters.full++; counters.scope+=Number(edits.length>0);
  }
}
const totals={tested:0,rebuilds:0,falseReuse:0,missedByIds:0,avoidable:0};
const order=(a,b)=>b.current_value.length-a.current_value.length ||
  (a.reference<b.reference?-1:a.reference>b.reference?1:0);
const top=(rows,n)=>rows.filter(active).sort(order).slice(0,n);
function rankedCheck(rows,edits,n){
  const before=top(live,n);
  const watch=new Set(before.map(r=>r.reference));
  const touched=edits.some(([b])=>b&&watch.has(b.reference));
  const crosses=edits.some(([,a])=>a&&active(a)&&
    (before.length<n||order(a,before.at(-1))<0));
  // This is the sole decision that sees the cache and the delta only.
  const invalid=touched||crosses;
  const changed=!equal(before,top(rows,n));
  totals.tested++;
  totals.rebuilds+=Number(invalid);
  totals.falseReuse+=Number(changed&&!invalid);
  totals.avoidable+=Number(!changed&&invalid);
  totals.missedByIds+=Number(changed&&!touched);
}
check([]);
for(const r of live){
  check([[r,null]]);
  check([[r,{...r,state:active(r)?'Superseded':'Active'}]]);
  check([[r,{...r,current_value:'changed'}]]);
  check([[null,{...r,reference:'new'}]]);
  check([[null,{...r,reference:'new',current_value:'incompatible'}]]);
  for(const k of keys){
    const [subject_key,predicate_key]=JSON.parse(k);
    check([[r,{...r,subject_key,predicate_key}]]);
  }
}
for(const a of live) for(const b of live) if(a!==b)
  check([[a,null],[b,{...b,state:'Active'}]]);
console.log(counters);
console.log(totals);
assert.equal(totals.falseReuse,0);
assert.ok(totals.missedByIds>0);
assert.ok(counters.idsMiss>0 && counters.afterMiss>0);
const empty={from:9,complete:true,edits:[]};
for(const delta of [{actor:'other'},{rights:4},{scope:'other'},{rule:2},{from:8}])
  assert.equal(refresh(live,empty,keys,{...contract,...delta}),undefined);
for(const delta of [{complete:false},{from:10},{edits:[[null,{state:'unknown'}]]}])
  assert.equal(refresh(live,{...empty,...delta},keys,contract),undefined);
// Same stamp with a dishonest completeness signal is indistinguishable.
const hidden=live.concat({...live[0],reference:'unseen',current_value:'other'});
assert.deepEqual(refresh(live,empty,keys,contract),[]);
assert.notDeepEqual(reference(hidden,keys[0]),baseValues[0]);
// A top-one ranking has a wider dependency set than its winning key.
const score=r=>r.current_value.length;
const winner=rs=>rs.filter(active).sort((a,b)=>score(b)-score(a))[0];
const challenger={...live[0],predicate_key:'new',reference:'new',current_value:'x'.repeat(256)};
assert.deepEqual(refresh(live,{...empty,edits:[[null,challenger]]},[key(winner(live))],contract),[]);
assert.notEqual(winner(live).reference,winner([...live,challenger]).reference);
// Corpus-dependent tie-breaking invalidates the old threshold even if
// a new record cannot win. Prefer rarer categories at equal base score.
const toy=[{id:'a',cat:'red',score:2},{id:'b',cat:'blue',score:2}];
function rare(rows){
  const count=x=>rows.filter(y=>y.cat===x.cat).length;
  return rows.slice().sort((a,b)=>b.score-a.score||count(a)-count(b))[0].id;
}
assert.equal(rare(toy),'a');
assert.equal(rare([...toy,{id:'z',cat:'red',score:0}]),'b');
