// Learn which comparisons decide whether a mixed snapshot ever existed.
// The oracle scans a trace. Learner sees typed events and final labels only.
import assert from 'node:assert/strict';
function* orders(xs){
  if(!xs.length) yield [];
  for(const x of xs) for(const t of orders(xs.filter(y=>x!==y))) yield [x,...t];
}
const kind=x=>x[0];
function oracle(sequence){
  const state=new Set();
  for(const x of sequence){
    state.add(x);
    if(sequence.every(y=>kind(y)==='I'||state.has(y)===(kind(y)==='N'))) return true;
  }
  return sequence.every(y=>kind(y)!=='N');
}
const pairs=xs=>xs.flatMap(a=>xs.filter(b=>b!==a).map(b=>[a,b]));
const prior=(s,[a,b])=>s.indexOf(a)<s.indexOf(b);
const match=(s,rule)=>rule.every(p=>prior(s,p));
const edges=['N1','N2','O1','O2','I1'];
const training=[...orders(edges)].map(s=>({s,y:oracle(s)}));
// Conjunction learner: a positive counterexample eliminates every atom
// it violates. A negative satisfying all surviving atoms refutes grammar.
function infer(examples,features,test){
  const alive=features.filter(p=>examples.every(e=>!e.y||test(e.s,p)));
  if(examples.some(e=>!e.y&&alive.every(p=>test(e.s,p)))) return null;
  return alive;
}
const concrete=infer(training,pairs(edges),prior);
const kinds=['N','O','I'];
const grammar=kinds.flatMap(a=>kinds.map(b=>[a,b]));
function typed(s,[a,b]){
  return s.every((x,i)=>kind(x)!==b||s.slice(i+1).every(y=>kind(y)!==a));
}
const provisional=infer(training,grammar,typed);
console.log('before counterexample',provisional);
const challenge=['I1','I2'];
assert.ok(oracle(challenge)&&!provisional.every(p=>typed(challenge,p)));
const abstract=infer([...training,{s:challenge,y:oracle(challenge)}],grammar,typed);
assert.deepEqual(abstract,[['N','O']]);
console.log('ground atoms, learned constraints, schema',pairs(edges).length,concrete,abstract);
// A one-example trap: the missing same-role pair looks universally true.
const sparse=training.filter(e=>e.s.indexOf('N1')<e.s.indexOf('N2'));
const bad=infer(sparse,pairs(edges),prior);
assert.ok(training.some(e=>e.y&&!match(e.s,bad)));
// Adversary supplies adjacent exchanges demonstrating necessity.
for(const p of concrete){
  const rest=concrete.filter(x=>x!==p);
  const w=training.find(e=>!e.y&&match(e.s,rest)&&!prior(e.s,p));
  assert.ok(w);
}
function fast(s,rule){
  const first=new Map(),last=new Map();
  for(let i=0;i<s.length;i++){
    const k=kind(s[i]);
    if(!first.has(k)) first.set(k,i);
    last.set(k,i);
  }
  return rule.every(([a,b])=>!last.has(a)||!first.has(b)||last.get(a)<=first.get(b));
}
let tested=0;
for(let n=0;n<=8;n++) for(let i=0;i<3**n;i++){
  const s=Array.from({length:n},(_,j)=>kinds[Math.floor(i/3**j)%3]+j);
  assert.equal(fast(s,abstract),oracle(s));
  tested++;
}
console.log('held type words',tested);
// A harder objective. At least two of three new values must coexist
// with at least two of three old ones. Direct pair conjunctions fail.
const cohort=['N1','N2','N3','O1','O2','O3'];
function enough(s,n,o){
  let active=0,old=s.filter(x=>kind(x)==='O').length;
  for(const x of s){
    if(kind(x)==='N') active++;
    if(kind(x)==='O') old--;
    if(active>=n&&old>=o) return true;
  }
  return false;
}
const tasks=[...orders(cohort)].map(s=>({s,y:enough(s,2,2)}));
assert.equal(infer(tasks,pairs(cohort),prior),null);
assert.equal(infer(tasks,grammar,typed),null);
// Reuse the earlier boundary comparison on candidate order statistics.
function positions(s,k){return s.flatMap((x,i)=>kind(x)===k?[i]:[]);}
const pool=[1,2,3].flatMap(a=>[1,2,3].map(b=>[a,b]));
const fits=pool.filter(([a,b])=>tasks.every(({s,y})=>
  (positions(s,'N')[a-1]<positions(s,'O').at(-b))===y));
assert.deepEqual(fits,[[2,2]]);
console.log('typed rank pair',fits);
// The balanced example cannot tell absolute rank from a majority rule.
const shifted=['N1','N2','O1','O2','O3','O4','N3','N4'];
assert.ok(enough(shifted,2,2)&&!enough(shifted,3,3));
// Deliberately supply a contract for larger cases; a learner cannot
// choose the intended threshold without discriminating evidence.
let checks=0;
for(let n=1;n<=5;n++) for(let o=1;o<=5;o++){
  for(let code=0;code<2**(n+o);code++){
    const s=Array.from({length:n+o},(_,j)=>((code>>j)&1?'N':'O')+j);
    const ns=positions(s,'N'),os=positions(s,'O');
    if(ns.length!==n) continue;
    for(let a=1;a<=n;a++) for(let b=1;b<=o;b++){
      assert.equal(ns[a-1]<os.at(-b),enough(s,a,b));
      checks++;
    }
  }
}
console.log('all bounded quorum checks',checks);
