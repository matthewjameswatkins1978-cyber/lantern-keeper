// A passive monitor for ONE frozen two-record hint [6,7] on an eight-way search.
// Tenths of a probe. Opening 2, fetch+verification 2 per reached record.
// Realized marginal gain over baseline if the target is known afterwards.
import assert from 'node:assert/strict';
const gain=[-26,-26,-26,-26,-26,-26,56,54];
for (const [i,g] of gain.entries()) {
  const rank=[6,7,0,1,2,3,4,5].indexOf(i);
  assert.equal(g,10*(i-rank)-2-2*(i===6?1:2));
}
// Offline optimal profit ending dormant/active, with activation penalty h.
// An active path may end immediately. Keep only the clipped difference.
function optimal(log,h) {
  let off=0,on=-h;
  for (const t of log) {
    const next=Math.max(on,off-h)+gain[t];
    off=Math.max(off,next);
    on=next;
  }
  return off;
}
function compact(log,h) {
  let score=0,total=0;
  for (const t of log) {
    const x=score+gain[t];
    total+=Math.max(0,x-h);
    score=Math.max(0,Math.min(h,x));
  }
  return total;
}
function brute(log,h,active=false,i=0) {
  if (i===log.length) return 0;
  return Math.max(brute(log,h,false,i+1),gain[log[i]]-(active?0:h)+brute(log,h,true,i+1));
}
for (let n=0;n<3**7;n++) {
  const log=Array.from({length:7},(_,i)=>[0,6,7][Math.floor(n/3**i)%3]);
  const target=brute(log,80);
  assert.equal(optimal(log,80),target);
  assert.equal(compact(log,80),target);
}
// Online choices are made BEFORE the next outcome. Monitoring costs .02
// per event plus .6 construction, activation costs 1. Continuous scoring
// of a rolling 8-outcome forecast costs .12 per evaluation.
function replay(log,mode,{h=80,meter=.2,visible=()=>true}={}) {
  let score=0, active=false, previous=false, income=0, starts=0, next=0;
  const recent=[];
  let expense=mode==='never'?0:6;
  for (let i=0;i<log.length;i++) {
    if (mode==='always') active=true;
    if (mode==='window'||mode==='sleep') {
      if (i>=next) {
        expense+=1.2;
        active=recent.length>0 && recent.reduce((a,b)=>a+b,0)>0;
        if (!active && mode==='sleep') next=i+16;
      }
    }
    if (active && !previous) { starts++; expense+=10; }
    previous=active;
    const x=gain[log[i]];
    if (active) income+=x;
    if (['never','always'].includes(mode)) continue;
    expense+=meter;
    if (!visible(i)) { score=0; active=false; recent.length=0; continue; }
    if (mode==='monitor') {
      score=Math.min(h,Math.max(0,score+x));
      if (score===h) active=true;
      if (score===0) active=false;
    } else {
      recent.push(x);
      if (recent.length>8) recent.shift();
    }
  }
  return {net:Number(((income-expense)/10).toFixed(3)),starts};
}
const repeat=(n,x)=>Array(n).fill(x);
const modes=['never','always','window','sleep','monitor'];
const samples={
  absent:repeat(96,0),
  burst:[...repeat(17,0),...repeat(12,7),...repeat(67,0)],
  long:[...repeat(24,0),...repeat(48,7),...repeat(24,0)],
  trap:Array.from({length:16},()=>[7,7,0,0,0,0]).flat(),
  mixed:Array.from({length:16},()=>[6,0,0,6,0,7]).flat()
};
for (const [name,log] of Object.entries(samples)) {
  const net=modes.map(m=>replay(log,m).net);
  console.log(name,net,'offline upper',optimal(log,10)/10);
  assert.ok(net.every(v=>v<=optimal(log,10)/10+1e-9));
}
// The first scheduled evaluation after the burst activates too late.
assert.equal(replay(samples.burst,'sleep').starts,1);
assert.ok(replay(samples.burst,'sleep').net<0);
assert.equal(replay(samples.burst,'monitor').starts,1);
assert.equal(replay(samples.trap,'monitor').starts,16);
assert.equal(replay(samples.trap,'monitor').net,-184.92);
assert.ok(replay(samples.trap,'monitor').net<replay(samples.trap,'never').net);
assert.equal(replay(samples.long,'monitor',{visible:()=>false}).starts,0);
// Sweep burst onset, length and feedback price without tuning the threshold.
for (const len of [2,4,8,12,24]) {
  let wins=0,min=Infinity,max=-Infinity;
  for (let i=16;i<32;i++) {
    const log=[...repeat(i,0),...repeat(len,7),...repeat(96-i-len,0)];
    const net=replay(log,'monitor').net;
    if (net>replay(log,'sleep').net) wins++;
    min=Math.min(min,net); max=Math.max(max,net);
  }
  console.log('burst',len,'wins vs sleep',wins,'range',min,max);
}
console.log('meter sensitivity', [.2,1,5,10].map(meter=>replay(samples.burst,'monitor',{meter}).net));
