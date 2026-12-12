// Unit 1/50 probe. Fixed full-feedback hint as in astra-wake.
// Restrict cumulative net loss against unassisted enumeration at every prefix.
// Income must be settled, never credited just because it was predicted.
import assert from 'node:assert/strict';
const pay=[-130,-130,-130,-130,-130,-130,280,270];
const worst=-Math.min(...pay);
const start=50,build=30;
const fill=(n,x)=>Array(n).fill(x);
const trap=Array.from({length:16},()=>[7,7,0,0,0,0]).flat();
const later=trap.concat(fill(96,7));
const burst=[...fill(17,0),...fill(12,7),...fill(67,0)];
// One action-independent passive outcome bit, known after each job.
// Context counts are pooled over only preceding observations.
function simulate(log,{limit=1000,mode='counter',depth=2,clip=true,settle=true}={}) {
  const rent=mode==='counter'?1:2+depth;
  const setup=build+(mode==='counter'?0:2**depth);
  let active=false, total=0, floor=0, last=-1, score=0, pattern=0;
  const statistics=new Map();
  let calls=0, refused=0;
  for (let i=0;i<log.length;i++) {
    const charge=rent+(i===0?setup:0);
    if (clip && total+limit<charge) break;
    total-=charge;
    const prior=statistics.get(pattern)??{sum:0,n:0};
    const request=mode==='counter'?score===400 || (active && score>0):
      i>=depth && prior.n>=2 && prior.sum>start+rent*prior.n;
    const opening=active?0:start;
    const use=request && (!clip || total+limit>=opening+worst);
    if (request && !use) refused++;
    if (use) {
      total-=opening;
      calls++;
    }
    // Reveal the outcome only after the decision.
    const reward=pay[log[i]];
    if (use) total+=settle?reward:Math.min(reward,0);
    active=use;
    score=Math.max(0,Math.min(400,score+reward));
    if (mode!=='counter') {
      if (i>=depth) statistics.set(pattern,{sum:prior.sum+reward,n:prior.n+1});
      pattern=((pattern<<1)|Number(reward>0))&((1<<depth)-1);
    }
    floor=Math.min(floor,total); last=i;
    if (clip) assert.ok(total>=-limit);
  }
  return {net:total/50,minimum:floor/50,calls,refused,last};
}
const policies=[{clip:false},{},{mode:'pattern',depth:2},{mode:'pattern',depth:4}];
for (const [name,log] of Object.entries({trap,later,burst})) {
  console.log(name,policies.map(p=>simulate(log,p).net));
}
assert.equal(simulate(trap,{clip:false}).net,-184.92);
assert.equal(simulate(burst,{clip:false}).net,40.08);
assert.ok(simulate(trap).minimum >= -20);
assert.ok(simulate(later).last<trap.length);
assert.ok(simulate(later,{clip:false}).net>0);
// Exhaust small histories, including budgets too small to initialize.
let checked=0;
for (let i=0;i<2**12;i++) {
  const log=Array.from({length:12},(_,j)=>(i>>j)&1?6:0);
  for (const limit of [0,30,211,400,1000]) for (const mode of ['pattern','counter']) {
    assert.ok(simulate(log,{mode,limit}).minimum>=-limit/50);
    checked++;
  }
}
console.log('bounded histories',checked);
// Train a higher-order policy on a recurring burst, change its phase
// structure without changing marginal hit frequency.
const shifted=Array.from({length:32},()=>[7,0,0]).flat();
const adaptive={mode:'pattern',depth:4};
console.log('from scratch / continuing after trap',
  simulate(shifted,adaptive).net,simulate(trap.concat(shifted),adaptive).net-simulate(trap,adaptive).net);
console.log('without positive credits',simulate(burst,{settle:false}));
// Hold frequency fixed. Vary all placements of two hits per six jobs.
const deltas=[];
for (let a=0;a<5;a++) for (let b=a+1;b<6;b++) {
  const test=Array.from({length:96},(_,i)=>i%6===a||i%6===b?7:0);
  const fresh=simulate(test,adaptive).net;
  const continued=simulate(trap.concat(test),adaptive).net-simulate(trap,adaptive).net;
  deltas.push(Number((continued-fresh).toFixed(2)));
}
console.log('carryover deltas',deltas);
assert.ok(deltas.some(x=>x<0) && deltas.some(x=>x>0));
