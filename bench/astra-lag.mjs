// Can an invariant of histories transfer where carrying raw counts failed?
// Same chronological, action-independent one-bit feedback as astra-shield.
// Costs in 1/50 of a probe. All choices precede the current label.
import assert from 'node:assert/strict';
const repeat=(p,n)=>Array.from({length:n},(_,i)=>p[i%p.length]);
const family=[];
for (let i=0;i<5;i++) for (let j=i+1;j<6;j++)
  family.push(Array.from({length:6},(_,k)=>Number(i===k||j===k)));
const rotationClass=p=>Math.min(...p.flatMap((x,i)=>x?
  [p.slice(i+1).concat(p.slice(0,i)).indexOf(1)+1]:[]));
// Entire spacing classes held out, not merely rotations.
const training=family.filter(p=>rotationClass(p)===1).map(p=>repeat(p,36));
const testing=family.filter(p=>rotationClass(p)!==1).map(p=>repeat(p,96));
const lags=Array.from({length:12},(_,i)=>i+1);
function consistent(log,k) {
  return log.length>=2*k && log.slice(k).every((v,i)=>v===log[i]);
}
const rules=lags.filter(k=>training.every(log=>consistent(log,k)));
assert.deepEqual(rules,[6,12]);
const lag=rules[0];
console.log('training, held out, supported delays',training.length,testing.length,rules);
assert.ok(testing.every(log=>consistent(log,lag)));
// The compressed rule consumes local outcomes only. No cross-run cache of
// particular winners. A contradiction permanently retires it for this run.
function simulate(log,mode,{setup=50,score=2}={}) {
  const informed=mode==='transfer'||mode==='hybrid';
  const past=[], cells=new Map();
  let on=false, retired=false, balance=informed?-setup:0;
  let violations=0, extra=0;
  for (const actual of log) {
    let use=false;
    const key=past.slice(-4).join('');
    const [count,profit]=cells.get(key)??[0,0];
    if (mode==='fresh') {
      use=past.length>=4 && count>0 && profit>50+count*6;
      balance-=6;
    }
    if (mode==='induce' || (mode==='hybrid' && (retired || past.length<lag))) {
      // Give the local competitor free period discovery computation.
      const k=lags.find(d=>consistent(past,d));
      use=Boolean(k && past.at(-k));
    }
    if (mode==='early') {
      const k=lags.find(d=>past.length>d && past.slice(d).every((v,i)=>v===past[i]));
      use=Boolean(k && past.at(-k));
    }
    if (mode==='always') use=true;
    if (informed && !retired) {
      balance-=score;
      if (past.length>=lag) use=Boolean(past.at(-lag));
    }
    if (use) balance+=(actual?270:-130)-(on?0:50);
    if (informed && !retired && past.length>=lag && past.at(-lag)!==actual) {
      retired=true; violations++;
    } else if (retired && use && mode==='transfer') extra++;
    on=use;
    if (past.length>=4) cells.set(key,[count+1,profit+(actual?270:-130)]);
    past.push(actual);
  }
  assert.equal(extra,0);
  return {net:balance/50,violations};
}
const modes=['never','always','fresh','induce','transfer','hybrid','early'];
function report(name,data) {
  const mean=mode=>data.reduce((s,x)=>s+simulate(x,mode).net,0)/data.length;
  const scores=modes.map(m=>Number(mean(m).toFixed(3)));
  console.log(name,scores);
  return scores;
}
report('all held out',testing);
for (const k of [2,3]) {
  const group=testing.filter(x=>rotationClass(x.slice(0,6))===k);
  report('spacing '+k,group);
}
// A local period learner needs no prior if a shorter rule fits immediately.
// No amount of positive training proves the future cannot change.
const changed=testing.map(x=>x.map((v,i)=>i<24?v:1-v));
report('invert at 24',changed);
assert.ok(changed.every(x=>simulate(x,'transfer').violations===1));
const foreign=Array.from({length:9},(_,i)=>repeat(Array.from({length:9},(_,j)=>
  Number([0,1,5].includes((i+j)%9))),96));
report('period nine',foreign);
// Unseen nonperiodic first blocks. Future copies are identical in one
// world and complemented in the other. No prefix-only detector can tell.
const normal=[],flip=[];
for (let i=0;i<64;i++) {
  const x=Array.from({length:6},(_,j)=>(i>>j)&1);
  normal.push([...x,...x]);
  flip.push([...x,...x.map(v=>1-v)]);
}
report('copy',normal);
report('complement',flip);
assert.ok(normal.every((x,i)=>x.slice(0,6).every((v,j)=>v===flip[i][j])));
