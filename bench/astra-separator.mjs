// Exact one-way protocol for independent private variables conditional
// on a finite set of shared worlds. 0 impossible, 1 mixed, 2 certain.
// Every table is realizable using one private bit local to each sender.
import assert from 'node:assert/strict';
const tables=m=>Array.from({length:3**m},(_,i)=>
  Array.from({length:m},(_,j)=>Math.floor(i/3**j)%3));
const mask=a=>a.reduce((s,x,i)=>s+(x?1<<i:0),0);
const certain=a=>a.every(x=>x===2);
function pack(a){return certain(a)?2**a.length:mask(a);}
function read(code,b){
  if(code===2**b.length) return certain(b)?2:mask(b)?1:0;
  return code&mask(b)?1:0;
}
function oracle(a,b,only=-1){
  let yes=false,no=false;
  for(let i=0;i<a.length;i++){
    if(only>=0 && i!==only) continue;
    for(const x of [0,1]) for(const y of [0,1]){
      if(a[i]>x && b[i]>y) yes=true; else no=true;
    }
  }
  return yes?no?1:2:0;
}
for(const m of [1,2,3,4,5]){
  const cases=tables(m), signatures=new Set(), refined=new Set(), sent=new Set();
  let comparisons=0;
  for(const a of cases){
    const code=pack(a);
    sent.add(code);
    const outcomes=[];
    for(const b of cases){
      const actual=oracle(a,b);
      assert.equal(read(code,b),actual);
      outcomes.push(actual); comparisons++;
    }
    signatures.add(outcomes.join(''));
    const all=a.map(()=>2);
    refined.add(a.map((_,i)=>oracle(a,all,i)).join(''));
  }
  assert.equal(sent.size,2**m+1);
  assert.equal(signatures.size,sent.size);
  assert.equal(refined.size,3**m);
  console.log('worlds, pairs, now, refinable',m,comparisons,signatures.size,refined.size);
}
const equal=[2,0,0,2], opposite=[0,2,2,0];
const marginal=a=>[0,1].map(j=>new Set(a.flatMap((v,i)=>v?[i>>j&1]:[])));
assert.deepEqual(marginal(equal),marginal(opposite));
assert.equal(read(pack(equal),opposite),0);
assert.equal(read(pack(equal),equal),1);
// A full possible mask need not be universally true.
assert.notEqual(pack([1,2]),pack([2,2]));
// Lost future distinctions.
assert.equal(pack([1,2]),pack([2,1]));
assert.notEqual(oracle([1,2],[2,2],0),oracle([2,1],[2,2],0));
// Hidden common variable invalidates the product of private worlds.
// Left requires x, right requires NOT x. Treating x as two private
// variables admits a fictitious satisfying assignment.
assert.equal(read(pack([1]),[1]),1);
assert.equal(read(pack([0,2]),[2,0]),0);
// A future query may narrow to a member of a declared family, including
// overlapping groups. The whole set is always one permitted question.
function summary(a,family){
  return [mask(a),...family.map(s=>s.every(i=>a[i]===2))];
}
function compose(a,b){
  return [a[0]&b[0],...a.slice(1).map((v,i)=>v&&b[i+1])];
}
const cases=tables(4);
for(const f of [[[0,1,2,3]],[[0,1,2,3],[0,1],[2,3]],
  [[0,1,2,3],[0,1],[1,2]],[[0,1,2,3],[0],[1],[2],[3]]]){
  const signatures=new Set(),messages=new Set();
  for(const a of cases){
    const sent=summary(a,f);
    messages.add(JSON.stringify(sent));
    const signature=[];
    for(const b of cases){
      const c=compose(sent,summary(b,f));
      for(const [j,s] of f.entries()){
        const y=oracle(s.map(i=>a[i]),s.map(i=>b[i]));
        assert.equal(c[j+1]?2:s.some(i=>c[0]&(1<<i))?1:0,y);
        signature.push(y);
      }
    }
    signatures.add(signature.join(''));
  }
  assert.equal(messages.size,signatures.size);
  console.log('family',JSON.stringify(f),'minimal messages',messages.size);
}
// Same message is NOT sufficient when the downstream operator changes.
const neg=a=>a.map(x=>2-x);
assert.equal(pack([0,1]),pack([0,2]));
assert.notEqual(pack(neg([0,1])),pack(neg([0,2])));
