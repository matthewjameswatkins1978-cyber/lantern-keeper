// Three binary procedures, symmetric truth. All numbers are exact counts.
// One error bit for each of the three procedures. 1000 cases per truth.
import assert from 'node:assert/strict';
const bits=n=>[n&1,(n>>1)&1,(n>>2)&1];
const add=a=>a.reduce((s,x)=>s+x,0);
const count=m=>add(bits(m));
const ids=Array.from({length:8},(_,i)=>i);
function world(t){
  // Each mechanism errs on 20 cases. Every pair jointly errs on 10.
  const freq=[970-t,t,10-t,t];
  return ids.flatMap(m=>[0,1].map(y=>({
    m,y,v:y?7^m:m,n:freq[count(m)]
  })));
}
function total(w,p){return add(w.filter(p).map(r=>r.n));}
function publicView(w){
  return [
    ids.map(x=>total(w,r=>r.v===x)),
    [1,2,4,3,5,6].map(x=>total(w,r=>(r.m&x)===x))
  ];
}
const majority=r=>count(r.v)>=2?1:0;
const split=r=>![0,7].includes(r.v);
const wrong=r=>majority(r)!==r.y;
for(let t=0;t<=10;t++){
  const w=world(t);
  assert.deepEqual(publicView(w),publicView(world(0)));
  assert.equal(total(w,r=>r.n>=0),2000);
  assert.equal(total(w,split),60);
  assert.equal(total(w,wrong),2*(30-2*t));
  assert.equal(total(w,r=>split(r)&&wrong(r)),6*(10-t));
  assert.equal(total(w,r=>!split(r)&&wrong(r)),2*t);
}
console.log('identical vote histograms and marginal/pair errors',publicView(world(0)));
console.log('t, majority errors, wrong split, wrong consensus');
for(const t of [0,5,10]){
  const w=world(t);
  console.log(t,total(w,wrong),total(w,r=>split(r)&&wrong(r)),total(w,r=>!split(r)&&wrong(r)));
}
// Worst-case expected cost per 2000 cases. Errors cost 100, oracle 5.
// Enumerate every deterministic decision table over all eight patterns.
// Digits map to output 0, output 1 or independent verification.
const loss=(r,a)=>a===2?5:a===r.y?0:100;
function cost(w,policy){return add(w.map(r=>r.n*loss(r,policy[r.v])));}
const policies=Array.from({length:3**8},(_,i)=>ids.map(j=>Math.floor(i/3**j)%3));
const ends=[world(0),world(10)];
function robust(choices){
  let best=Infinity,policy;
  for(const p of choices){
    const worst=Math.max(...ends.map(w=>cost(w,p)));
    if(worst<best){best=worst;policy=p;}
  }
  return {best,policy};
}
const direct=robust(policies.filter(p=>!p.includes(2)));
const checked=robust(policies);
console.log('direct, with review',direct,checked);
assert.equal(direct.best,4000);
assert.equal(checked.best,2200);
const reviewAll=[0,2,2,2,2,2,2,1];
assert.equal(robust([reviewAll]).best,2300);
// Least favorable mixture: 95% world 10. Every split costs at least
// five even with randomized decisions. Every consensus costs >= 950
// summed over the respective pattern. This proves the minimax value.
const mixed=world(9.5);
const lower=add(ids.map(x=>Math.min(...[0,1,2].map(a=>
  add(mixed.filter(r=>r.v===x).map(r=>r.n*loss(r,a)))))));
assert.equal(lower,2200);
for(let t=0;t<=10;t++){
  const w=world(t);
  assert.equal(cost(w,checked.policy),2200);
  // Symmetric counterpart: independently review 2/3 of disagreements.
  const vote=ids.map(v=>majority({v}));
  assert.equal(2*cost(w,reviewAll)+cost(w,vote),6600);
}
// If conditional risk matters, minimax aggregate loss can be unacceptable.
// For every automatically settled split there is a world with 100% error.
function acceptable(p){
  return ends.every(w=>ids.every(i=>p[i]===2||
    50*total(w,r=>r.v===i && p[i]!==r.y)<=total(w,r=>r.v===i)));
}
const bounded=robust(policies.filter(acceptable));
assert.deepEqual(bounded.policy,reviewAll);
console.log('per-pattern error cap 2%',bounded);
// A fourth reviewer has the same 2% aggregate error in both cases.
// Assign its 40 errors either outside the escalation set, or inside.
// This preserves all original votes and the reviewer's overall accuracy.
const sample=world(10).flatMap(r=>Array(r.n).fill(r));
for(const inside of [false,true]){
  const faults=new Set(sample.flatMap((r,i)=>split(r)===inside?[i]:[]).slice(0,40));
  const failures=sample.filter((r,i)=>split(r)?faults.has(i):wrong(r)).length;
  assert.equal(faults.size,40);
  assert.equal(failures,inside?60:20);
  console.log('review errors concentrated on splits?',inside,'composed failures',failures);
}
// Duplicate evidence cannot count as an independent vote.
const one={id:'S',value:0},other={id:'T',value:1};
const inputs=[one,{...one},other];
assert.equal(majority({v:4}),0);
assert.equal(new Map(inputs.map(x=>[x.id,x.value])).size,2);
