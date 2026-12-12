// Shadow a clean learner to measure the marginal value of retained history.
// Units 1/50 probe. Both start with the SAME empty suffix, idle and budget.
// All targets revealed after selection. Histories are exogenous.
import assert from 'node:assert/strict';
const gains=[-130,270], start=50, worst=270;
const patterns=[];
for (let a=0;a<5;a++) for (let b=a+1;b<6;b++)
  patterns.push(Array.from({length:96},(_,i)=>Number(i%6===a||i%6===b)));
function learn(stats,key,x) {
  const [n,s]=stats.get(key)??[0,0];
  stats.set(key,[n+1,s+gains[x]]);
}
function train(log) {
  const stats=new Map();
  for (let i=4;i<log.length;i++) learn(stats,log.slice(i-4,i).join(''),log[i]);
  return stats;
}
const action=(n,s)=>n>=2 && s>start+6*n;
function run(prior,log,{cap=Infinity,budget=Infinity,extra=1,gate=false,localOnly=false}={}) {
  budget*=50; // caller supplies probe equivalents
  const local=new Map();
  let carry=false, fresh=false, delta=0, minimum=0, disagreements=0, refused=0;
  // Common learner overhead cancels. Pay for prior access and comparison.
  for (let i=4;i<log.length;i++) {
    const k=log.slice(i-4,i).join('');
    const [n,s]=local.get(k)??[0,0];
    const baseline=action(n,s);
    const oldBase=fresh;
    const feeBase=baseline&&!fresh?start:0;
    const reserve=carry===fresh?0:start;
    let next=baseline;
    // If funds cannot cover another comparison and any resync, follow
    // the clean learner until there is enough credit.
    if ((!gate || (n===1 && s>0)) && delta+budget>=extra+reserve) {
      delta-=extra;
      const [m,r]=localOnly?[0,0]:(prior.get(k)??[0,0]);
      const count=Math.min(m,cap);
      const proposed=gate?(localOnly || r>0):action(n+count,s+(m?count*r/m:0));
      if (proposed!==baseline) {
        // Price this disagreement and reserve one possible restart
        // if we must resume the baseline on the very next step.
        const loss=proposed?-gains[0]:worst;
        const need=loss+(proposed&&!carry?start:0)-feeBase+start;
        if (delta+budget>=need) { next=proposed; disagreements++; }
        else refused++;
      }
    }
    const outcome=log[i];
    const profit=(on,prev)=>on?gains[outcome]-(prev?0:start):0;
    delta+=profit(next,carry)-profit(baseline,oldBase);
    fresh=baseline; carry=next;
    learn(local,k,outcome);
    minimum=Math.min(delta,minimum);
    assert.ok(delta+budget>=(carry===fresh?0:start));
  }
  return {delta:delta/50,minimum:minimum/50,disagreements,refused};
}
function table(sources,targets,options) {
  const cells=sources.flatMap(x=>targets.map(y=>run(train(x),y,options)));
  const d=cells.map(c=>c.delta);
  const result={pairs:d.length,mean:Number((d.reduce((a,b)=>a+b,0)/d.length).toFixed(3)),
    worst:Math.min(...d),best:Math.max(...d),negative:d.filter(x=>x<0).length,
    floor:Math.min(...cells.map(x=>x.minimum))};
  console.log(options,result);
  return result;
}
const full=table(patterns,patterns,{extra:0});
assert.ok(full.worst<0 && full.best>0);
const capped=table(patterns,patterns,{cap:2});
const guarded=table(patterns,patterns,{cap:2,budget:10});
assert.ok(guarded.floor>=-10);
assert.equal(table(patterns,patterns,{budget:0}).worst,0);
// Independent longer period and aperiodic controls. These are stress
// distributions, not frequencies from real service traffic.
const unseen=Array.from({length:9},(_,j)=>Array.from({length:96},(_,i)=>
  Number([0,1,5].includes((i+j)%9))));
let seed=42;
const noisy=Array.from({length:32},()=>Array.from({length:96},()=>{
  seed=(Math.imul(seed,1664525)+1013904223)>>>0;
  return Number(seed<2**32/3);
}));
for (const test of [unseen,noisy]) {
  table(patterns,test,{cap:2});
  table(patterns,test,{cap:2,budget:10});
}
// Exploratory post-hoc control. After one local hit, is consulting the
// retained history more valuable than relaxing the local threshold alone?
for (const test of [patterns,unseen,noisy]) {
  table(patterns,test,{gate:true,budget:10});
  table(patterns,test,{gate:true,localOnly:true,budget:10,extra:0});
}
// Exhaust all short binary streams with several budgets. Check the
// prefix bound even when the shadow chooses to open and we skip it.
for (let i=0;i<4096;i++) {
  const xs=Array.from({length:12},(_,j)=>(i>>j)&1);
  for (const budget of [0,3,5,7,10]) run(train(patterns[i%15]),xs,{budget});
}
