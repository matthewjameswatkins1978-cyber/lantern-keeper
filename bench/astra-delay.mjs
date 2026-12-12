// A deliberately paired experiment. Same six observed bits, opposite hidden
// transformations. No identifier is available to the decision procedure.
// Unit = one failed search probe. Optimize expected net gain exactly.
import assert from 'node:assert/strict';
const good=5.4,bad=-2.6;
const reward=p=>good*p+bad*(1-p);
const decide=p=>reward(p)>0;
const sum=xs=>xs.reduce((x,y)=>x+y,0);
const histories=Array.from({length:64},(_,i)=>Array.from({length:6},(_,j)=>(i>>j)&1));
// Labels are supplied by an independent historical trial. Discover
// which of the two transformations fits. Conflicts yield uncertainty.
function learn(log) {
  const consistent=[0,1].filter(b=>log.every(([x,y])=>(x^b)===y));
  return consistent.length===1?consistent[0]:undefined;
}
assert.equal(learn([[0,0],[0,1]]),undefined);
assert.equal(learn([]),undefined);
function outcome(action,hit) { return action?(hit?good:bad):0; }
// The first d decisions are made before any fresh outcome. Subsequently
// one revealed label identifies the transformation exactly. Full feedback.
function trial(d,persist,fee=2,testFee=3,estimate=persist) {
  const totals={local:0,memory:0,test:0,chosen:0,perfect:0};
  // Under the balanced prior the optimal memoryless action maximizes
  // each term independently. A randomized mixture cannot improve it.
  const base=d*Math.max(0,reward(.5));
  const withMemory=d*(Math.max(0,reward(estimate))+Math.max(0,reward(1-estimate)))/2-fee;
  const withTest=d*good/2-testFee;
  const options={local:base,memory:withMemory,test:withTest};
  const chosen=Object.keys(options).sort((a,b)=>options[b]-options[a])[0];
  let count=0;
  for (const prefix of histories) for (const previous of [0,1]) {
    const rule=learn(prefix.map(x=>[x,x^previous]));
    for (const changed of [0,1]) {
      const weight=(changed?1-persist:persist)/128;
      const actual=prefix.map(x=>x^previous^changed);
      const inferred=learn([[prefix[0],actual[0]]]);
      const local=[], memory=[];
      for (let i=0;i<6;i++) {
        const known=i>=d;
        const current=known?prefix[i]^inferred:undefined;
        const hitChance=(prefix[i]^rule)?estimate:1-estimate;
        local.push(outcome(known?current:decide(.5),actual[i]));
        memory.push(outcome(known?current:decide(hitChance),actual[i]));
      }
      const perfect=sum(actual)*good;
      const results={local:sum(local),memory:sum(memory)-fee,test:perfect-testFee,perfect};
      results.chosen=results[chosen];
      for (const k of Object.keys(totals)) totals[k]+=weight*results[k];
      count+=weight;
    }
  }
  assert.ok(Math.abs(count-1)<1e-8);
  const tail=(6-d)*good/2;
  assert.ok(Math.abs(totals.local-base-tail)<1e-8);
  if (estimate===persist) assert.ok(Math.abs(totals.chosen-options[chosen]-tail)<1e-8);
  const relative=Object.fromEntries(Object.entries(totals).map(([k,v])=>[k,Number((v-totals.local).toFixed(3))]));
  console.log({d,persist,estimate,chosen},relative);
  return {chosen,relative};
}
assert.equal(trial(1,.98).chosen,'local');
assert.equal(trial(3,.98).chosen,'memory');
assert.equal(trial(6,.98).chosen,'memory');
assert.equal(trial(6,.8).chosen,'test');
assert.equal(trial(6,.5,2,20).chosen,'local');
const surprise=trial(6,.5,2,3,.98);
assert.ok(surprise.relative.chosen<0);
trial(6,0,2,3,.98);
trial(6,0,2,3,0);
// If concurrency is optional, send one ordinary job and wait for its
// feedback. The first job earns the local optimum. Each remaining job
// gets perfect information. Price the extra wait as a single fee.
function race(d,p,waitFee) {
  const {relative}=trial(d,p);
  const wait=1.3*(d-1)-waitFee;
  return wait>relative.chosen?'wait':'immediate';
}
assert.equal(race(6,.98,0),'wait');
assert.equal(race(6,.98,2),'immediate');
// Uncertain persistence interval. Compare a fixed polarity against the
// local policy; if the interval straddles chance, its worst case at
// chance alone suffices to reject paying for the old rule.
const lower=(d,p)=>d*(4*p-2.7)-2;
assert.ok(lower(6,.95)<4.8 && lower(6,.98)>4.8);
assert.ok(Math.abs(lower(6,.98)-5.32)<1e-9);
