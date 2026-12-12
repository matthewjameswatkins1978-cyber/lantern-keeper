// Chronological replay. All prices are explicit synthetic probe equivalents.
import assert from 'node:assert/strict';
const hints=[[6,7,5],[4,3,2]];
const ids=[0,1,2,3,4,5,6,7];
const sum=a=>a.reduce((x,y)=>x+y,0);
const plans=[[]];
for (const h of [0,1]) for (let i=1;i<=3;i++) for (let j=0;j<=3;j++)
  plans.push([...hints[h].slice(0,i),...hints[1-h].slice(0,j)]);
assert.equal(plans.length,25);
// Cost of retrieval and verification only for records reached.
function saving(plan,target) {
  const tried=new Set();
  let fee=0;
  for (const id of plan) {
    if (id===6 || id===4) fee+=.2;
    fee+=.12+.08; // fetch + verification
    if (id===target) return target-tried.size-fee;
    tried.add(id);
  }
  return -fee-plan.filter(id=>id>target).length;
}
for (const plan of plans) for (const target of ids) {
  const order=[...new Set([...plan,...ids])];
  const reads=plan.slice(0,order.indexOf(target)+1);
  const fees=.2*(reads.length+reads.filter(x=>x===6||x===4).length);
  assert.ok(Math.abs(saving(plan,target)-(target-order.indexOf(target)-fees))<1e-8);
}
// Precompute once, then charge per score lookup and multiply-add.
const table=plans.map(p=>ids.map(t=>saving(p,t)));
const modes=['threshold','one','two','all','adaptive'];
function decide(mode,history,mult) {
  const counts=ids.map(()=>.5);
  for (const x of history) counts[x]++;
  const p=counts.map(x=>x/sum(counts));
  let fee=mult*(.04+.001*history.length+.002*8); // directory + estimate
  const score=i=>sum(table[i].map((x,t)=>x*p[t]));
  let pick=0, value=0;
  if (mode==='threshold') {
    // A cheap fixed trigger reads the entire stronger hint.
    const h=p[6]+p[7]+p[5]>.6 ? 6 : p[4]+p[3]+p[2]>.6 ? 4 : -1;
    fee+=.006*mult;
    if (h>=0) pick=plans.findIndex(a=>a[0]===h && a.length===3 && a[1]===(h===6?7:3));
    value=score(pick); // diagnostic only, not used by trigger
  } else {
    const depth={one:1,two:2,all:6,adaptive:6}[mode];
    for (let d=1;d<=depth;d++) {
      const level=plans.flatMap((a,i)=>a.length===d?[i]:[]);
      const price=level.length*.024*mult;
      if (mode==='adaptive') {
        // Even clairvoyant choice of a remaining plan cannot save more
        // than the target rank. Tighten using its mandatory first read.
        const bound=sum(p.map((v,t)=>v*Math.max(0,t-.4)));
        fee+=.008*mult;
        if (bound-value<=price) break;
        // Optional heuristic cutoff. Can miss delayed gains.
        if (d>2 && value<.1) break;
      }
      fee+=price;
      for (const i of level) {
        const x=score(i);
        if (x>value) { pick=i; value=x; }
      }
    }
  }
  return {pick,fee,forecast:value-fee};
}
function stream(seed) {
  let s=seed;
  const choose=a=>{ s=(Math.imul(1664525,s)+1013904223)>>>0; return a[Math.floor(s/2**32*a.length)]; };
  return Array.from({length:384},(_,i)=>choose(i<128?[7,7,7,7,7,6,0,1]:
    i<256?[0,0,0,1,1,2,0,1]:[3,3,3,4,4,0,1,2]));
}
function replay(mode,window=32,mult=1,sleep=false) {
  const bins=Array.from({length:4},()=>({pred:0,real:0,fee:0,n:0,awake:0}));
  for (let seed=1;seed<=16;seed++) {
    const log=stream(seed);
    let wake=0;
    for (let i=32;i<log.length;i++) {
      const bin=bins[i<128?0:i<160?1:i<256?2:3];
      bin.n++;
      // Account for one-time directory/table preparation and tracking
      // observations even if the policy sleeps. Full feedback assumed.
      const fixed=mult*(.003+(i===32?(.6+table.length*8*.002):0));
      bin.fee+=fixed; bin.pred-=fixed; bin.real-=fixed;
      if (i<wake) continue;
      bin.awake++;
      const {pick,fee,forecast}=decide(mode,log.slice(Math.max(0,i-window),i),mult);
      bin.pred+=forecast;
      bin.real+=saving(plans[pick],log[i])-fee;
      bin.fee+=fee;
      if (sleep && forecast<=0) wake=i+16;
    }
  }
  return bins.map(b=>[b.pred,b.real,b.fee].map(x=>Number((x/b.n).toFixed(3))));
}
for (const m of modes) console.log(m,JSON.stringify(replay(m)));
console.log('long',JSON.stringify(replay('two',128)));
console.log('sleep',JSON.stringify(replay('two',32,1,true)));
console.log('high overhead',JSON.stringify(replay('all',32,5)));
const result=replay('two');
assert.ok(result[0][1]>0 && result[1][0]>result[1][1]);
assert.ok(result[2][1]<0 && replay('two',32,1,true)[2][1]>result[2][1]);
