// Only the 60 disagreements. A review resolves one historical case AND
// provides a label. Remaining cases receive no feedback if automated.
import assert from 'node:assert/strict';
const N=60;
const range=n=>Array.from({length:n+1},(_,i)=>i);
const coarse=range(10).map(i=>6*i), dense=range(N);
function choose(n,k){
  if(k<0||k>n) return 0;
  let x=1;
  for(let i=1;i<=k;i++) x*= (n+1-i)/i;
  return x;
}
// T is number of wrong majority decisions. Observe a uniform permutation.
// Bellman recursion over the whole unresolved suffix, no subgroup labels.
function compile(domain,cap){
  const table=new Map();
  function solve(n,x){
    const id=n*100+x;
    if(table.has(id)) return table.get(id).value;
    if(n===N) return 0;
    const left=N-n;
    let mass=0,sum=0,low=1,high=0;
    for(const t of domain){
      const w=choose(t,x)*choose(N-t,n-x);
      if(!w) continue;
      const p=(t-x)/left;
      low=Math.min(low,p); high=Math.max(high,p);
      mass+=w; sum+=w*p;
    }
    if(!mass) return 0;
    const p=sum/mass;
    const options=[
      ['review',5+(1-p)*solve(n+1,x)+p*solve(n+1,x+1)],
      ['majority',high<=cap?100*left*p:Infinity],
      ['minority',1-low<=cap+1e-12?100*left*(1-p):Infinity]
    ].sort((a,b)=>a[1]-b[1]);
    const [action,value]=options[0];
    table.set(id,{action,value});
    return value;
  }
  return {mean:solve(0,0),table};
}
// Independent forward replay. Unknown states fail closed to review.
function replay(policy,t){
  let a=[1],reviews=0,wrong=0,maxRate=0,stopped=0;
  for(let n=0;n<N;n++){
    const next=range(n+1).fill(0);
    for(let x=0;x<=n;x++) if(a[x]>0){
      const left=N-n, p=(t-x)/left;
      const action=policy.table.get(n*100+x)?.action??'review';
      if(action==='review'){
        reviews+=a[x];
        next[x]+=a[x]*(1-p); next[x+1]+=a[x]*p;
      } else {
        const rate=action==='majority'?p:1-p;
        wrong+=a[x]*left*rate;
        maxRate=Math.max(maxRate,rate);
        stopped+=a[x];
      }
    }
    a=next;
  }
  assert.ok(Math.abs(stopped+a.reduce((s,x)=>s+x,0)-1)<1e-8);
  return {reviews,wrong,maxRate,cost:reviews*5+wrong*100};
}
function summarize(domain,cap){
  const p=compile(domain,cap);
  const results=domain.map(t=>replay(p,t));
  const mean=results.reduce((s,x)=>s+x.cost,0)/domain.length;
  assert.ok(Math.abs(mean-p.mean)<1e-8);
  const risk=Math.max(...results.map(r=>r.maxRate));
  assert.ok(risk<=cap+1e-9);
  console.log('prior size, cap, mean, worst, max residual rate',domain.length,cap,
    mean,Math.max(...results.map(r=>r.cost)),risk);
  console.log('expected reviews at 0,6,30,60',[0,6,30,60].map(t=>replay(p,t).reviews));
  return p;
}
const limited=summarize(coarse,.02);
summarize(coarse,1);
const robust=summarize(dense,.02);
summarize(dense,1);
console.log('one exception outside coarse support',replay(limited,1));
assert.ok(replay(limited,1).maxRate>.02);
assert.equal(replay(robust,0).reviews,60);
// Extra assumption from the exact symmetric construction: each of six
// vote patterns has TEN cases with the SAME error count. Label one
// full cell, then stop in each other cell once either quota is reached.
function cell(k){
  const cost=(n,x)=>{
    if(x===k||n-x===10-k) return 0;
    const p=(k-x)/(10-n);
    return 1+p*cost(n+1,x+1)+(1-p)*cost(n+1,x);
  };
  return cost(0,0);
}
const structured=range(10).map(k=>10+5*cell(k));
console.log('equal cells, mean reviews, worst',structured.reduce((a,b)=>a+b,0)/11,
  Math.max(...structured));
assert.equal(structured[0],10);
assert.equal(structured[10],10);
// Exhaust all 1024 answer orders independently to check expected cost.
for(const k of range(10)){
  const data=range(1023).map(i=>range(9).map(j=>(i>>j)&1))
    .filter(v=>v.reduce((a,b)=>a+b,0)===k);
  let count=0;
  for(const v of data){
    let i=0,x=0;
    while(x<k&&i-x<10-k){x+=v[i++];}
    count+=i;
    for(const remaining of v.slice(i)) assert.equal(remaining,Number(x<k));
  }
  assert.ok(Math.abs(count/data.length-cell(k))<1e-8);
}
// Same aggregate T=6, concentrated in one subgroup. Perfectly auditing
// the first all-correct group incorrectly extrapolates its zero quota.
const concentrated=[0,6,0,0,0,0];
assert.equal(concentrated.reduce((a,b)=>a+b,0),6);
assert.equal(concentrated[0],0);
