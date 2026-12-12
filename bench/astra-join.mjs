// EW6 historical co-occurrence, not a live readiness or authority check.
// Closed question: which of two supplied snapshots contains ALL values?
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
const data=JSON.parse(readFileSync(new URL('../fixtures/ew6-resume/heldout-changed-state.json',import.meta.url)));
const worlds=[data.snapshot_state,data.live_state];
const slots=['target_branch','verified_gate','tool_version','collector_endpoint'];
const active=(s,k)=>s.beliefs.filter(r=>r.state==='Active'&&r.predicate_key===k);
const predicate=(s,k)=>{
  const a=active(s,k);
  assert.equal(a.length,1);
  return a[0].current_value;
};
const wanted=slots.map(k=>worlds.map(s=>predicate(s,k)));
const domain={scope:data.scope,revision:'fixture-v1',epochs:['snapshot','live'],
  kind:'active-value-co-occurrence',holder:'synthetic',rights:7};
function publish(i,value){
  const evidence=[];
  for(const [j,s] of worlds.entries()){
    const matches=active(s,slots[i]).filter(r=>r.current_value===value);
    for(const r of matches) evidence.push({j,ref:r.reference});
  }
  return {i,value,domain,complete:true,bits:evidence.reduce((b,x)=>b|(1<<x.j),0),evidence};
}
// Simulates trusted inputs with intact evidence. Never trust client bits.
// Only actively requested values are compared; binding to a trusted route
// and authorized snapshot handles is assumed, not supplied by JSON.
function join(request,packets){
  if(packets.length!==slots.length||request.length!==slots.length) return null;
  let bits=3;
  for(const [i,p] of packets.entries()){
    if(!p||p.complete!==true||p.i!==i||p.value!==request[i]||
       JSON.stringify(p.domain)!==JSON.stringify(domain)||
       !Number.isInteger(p.bits)||p.bits<0||p.bits>3) return null;
    bits&=p.bits;
  }
  return bits;
}
let independent=0,shared=0,current=0;
for(let code=0;code<16;code++){
  const request=wanted.map((v,i)=>v[(code>>i)&1]);
  const reports=request.map((v,i)=>publish(i,v));
  const answer=join(request,reports);
  const truth=worlds.map(w=>new Set(w.beliefs.filter(r=>r.state==='Active')
    .map(r=>JSON.stringify([r.predicate_key,r.current_value]))))
    .map(values=>request.every((v,i)=>values.has(JSON.stringify([slots[i],v]))));
  assert.deepEqual([!!(answer&1),!!(answer&2)],truth);
  independent+=Number(reports.every(x=>x.bits!==0));
  shared+=Number(answer!==0);
  current+=Number(!!(answer&2));
}
assert.deepEqual([independent,shared,current],[16,2,1]);
console.log('independent, same snapshot, live',independent,shared,current);
const query=wanted.map(pair=>pair[1]), packets=query.map((v,i)=>publish(i,v));
for(const change of [{complete:false},{bits:7},{i:1},{value:'alternate'},
  ...[{scope:data.out_of_scope},{epochs:['live','snapshot']},{holder:'other'},
    {rights:6},{kind:'historical'},{revision:'fixture-v2'}].map(x=>({domain:{...domain,...x}}))])
  assert.equal(join(query,packets.with(0,{...packets[0],...change})),null);
assert.equal(join(query,packets.slice(1)),null);
// Same metadata cannot expose a dishonest or stale producer. Recompute on
// the trusted side or require separately verified origin and freshness.
const mixed=query.with(0,wanted[0][0]);
const input=mixed.map((v,i)=>publish(i,v));
assert.equal(join(mixed,input),0);
assert.equal(join(mixed,input.with(0,{...input[0],bits:2})),2);
// Tiny local alternative. Build an inverse map once over the same fields.
// Compare JSON byte sizes, not transport, prompt tokens or execution time.
const index=worlds.map(w=>slots.map(k=>predicate(w,k)));
const bytes=x=>Buffer.byteLength(JSON.stringify(x));
console.log('bytes: packets, fact matrix, common domain, replies only',
  bytes(packets),bytes(index),bytes(domain),bytes(packets.map(p=>p.bits)));
assert.ok(bytes(packets)>bytes(index));
// Unknown combinations are not logically false beyond the two snapshots.
// A legitimate intermediate state can change the result.
const intermediate=index[1].with(0,index[0][0]);
assert.deepEqual(intermediate,mixed);
assert.ok(!index.some(row=>row.every((v,i)=>v===mixed[i])));
