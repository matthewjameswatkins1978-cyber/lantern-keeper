// Minimax expected net saving across a small declared set of possible worlds.
import assert from 'node:assert/strict';
const sum=xs=>xs.reduce((a,b)=>a+b,0);
const base=Array.from({length:12},(_,i)=>i);
const hints=[[10,11,8,9],[5,6,7,8]];
const uniform=base.map(()=>1/12);
const mass=(...weights)=>base.map(i=>weights[i]??0);
const mix=(p,q,t)=>p.map((x,i)=>x*(1-t)+q[i]*t);
const recent=mass(0,0,0,0,0,.1,.1,0,0,0,.5,.3);
const shifted=mass(.4,.3,.1,0,0,.1,.1);
const both=mass(0,0,0,0,0,.3,.2,0,0,0,.3,.2);
const world=(p,live=true)=>({p,live});
const defaults={order:base,fail:base.map(()=>1),open:.6,read:.25,test:.3};
// A hint directory supplies prefix membership estimates before payload reads.
// Validation passes 90% of live and 10% of stale cases. Exact integration.
function evaluate(plan,{p,live},cfg) {
  const {order,fail,open,read,test}=cfg;
  function cost(actions,target) {
    const i=actions.indexOf(target);
    assert.ok(i>=0);
    return sum(actions.slice(0,i).map(x=>fail[x]));
  }
  return sum(p.map((weight,target)=>{
    const plain=cost(order,target);
    let prefix=[], fees=0;
    for (const [h,k] of plan.steps) {
      fees+=open;
      for (const id of hints[h].slice(0,k)) {
        fees+=read;
        if (!prefix.includes(id)) prefix.push(id);
        if (target===id) break;
      }
      if (prefix.includes(target)) break;
    }
    const actions=[...new Set([...prefix,...order])];
    const gain=plain-cost(actions,target)-fees;
    return weight*(plan.validate?(live?.9:.1)*gain-test:gain);
  }));
}
const plans=[{steps:[],validate:false}];
for (const validate of [false,true]) for (const h of [0,1])
  for (let k=1;k<=4;k++) for (let j=0;j<=4;j++)
    plans.push({validate,steps:j?[[h,k],[1-h,j]]:[[h,k]]});
function choose(name,worlds,options={}) {
  const cfg={...defaults,...options};
  for (const {p} of worlds) assert.ok(Math.abs(sum(p)-1)<1e-9);
  const score=plan=>Math.min(...worlds.map(w=>evaluate(plan,w,cfg)));
  const plan=plans.reduce((a,b)=>score(b)>score(a)+1e-9?b:a);
  const gain=score(plan);
  assert.ok(gain>=0);
  console.log(name,JSON.stringify(plan),gain.toFixed(3));
  return plan;
}
const live=world(recent), stale=world(shifted,false);
const strong=choose('strong baseline',[live],{order:[10,11,...base.slice(0,10)]});
assert.equal(strong.steps.length,0);
assert.equal(choose('uniform',[world(uniform)]).steps.length,0);
assert.equal(choose('two useful hints',[world(both)]).steps.length,2);
assert.equal(choose('high retrieval cost',[live],{open:15}).steps.length,0);
const direct=choose('recent',[live]);
assert.ok(evaluate(direct,stale,defaults)<0);
console.log('recent policy after drift',evaluate(direct,stale,defaults).toFixed(3));
choose('expensive mistakes',[live],{fail:base.map(i=>i===10?60:1)});
choose('distribution uncertainty',[live,world(mix(recent,uniform,.6))]);
choose('unbounded drift',[live,stale]);
// A mixture of regimes with unknown stale fraction. Evaluate endpoints;
// expectation is affine in this fraction for each fixed policy.
function regime(lo,hi,test) {
  const score=q=>Math.min(...[lo,hi].map(t=>
    (1-t)*evaluate(q,live,{...defaults,test})+t*evaluate(q,stale,{...defaults,test})));
  const q=plans.reduce((a,b)=>score(b)>score(a)+1e-9?b:a);
  console.log('stale interval',lo,hi,'validation fee',test,JSON.stringify(q),score(q).toFixed(3));
  return q;
}
assert.ok(regime(.2,.8,.1).validate);
assert.equal(regime(.2,.8,3).steps.length,0);

// Online one-step gate. Condition on misses, compare moving one action
// ahead of the remaining baseline with resuming that baseline immediately.
function gate(p,remaining,id,fee,fail=defaults.fail) {
  const i=remaining.indexOf(id);
  assert.ok(i>=0);
  const before=remaining.slice(0,i);
  const mass=sum(remaining.map(j=>p[j]));
  if (!mass) return -Infinity;
  return (p[id]*sum(before.map(j=>fail[j]))-fail[id]*sum(before.map(j=>p[j])))/mass-fee;
}
const fragile=mass(.35,0,0,0,0,0,0,0,0,0,.63,.02);
const after=base.filter(x=>x!==10);
const first=gate(fragile,base,10,.85), next=gate(fragile,after,11,.25);
console.log('one-step gain before and after miss',first.toFixed(3),next.toFixed(3));
assert.ok(first>0 && next<0);
const prefix=k=>({steps:[[0,k]],validate:false});
assert.ok(Math.abs(evaluate(prefix(1),world(fragile),defaults)-first)<1e-9);
assert.ok(Math.abs(evaluate(prefix(2),world(fragile),defaults)-first-.37*next)<1e-9);
// Myopic refusal can hide a valuable second record behind a weak first.
const delayed=mass(.1,0,0,0,0,0,0,0,0,0,0,.9);
assert.ok(gate(delayed,base,10,.85)<0);
assert.ok(evaluate(prefix(2),world(delayed),defaults)>0);
console.log('missed two-step saving',evaluate(prefix(2),world(delayed),defaults).toFixed(3));

// Analytic control: a random permutation gives each target mean rank
// (N+1)/2. A random hint block first gives ranks (K+1)/2 or (N+K+1)/2.
for (const p of [0,.0625,.5,1])
  assert.equal(128.5-(p*8.5+(1-p)*136.5),128*p-8);
