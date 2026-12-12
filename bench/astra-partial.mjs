// Finite-population audit of a FIXED historical cohort. No live actions.
// n records are sampled uniformly without replacement ONCE from the hidden
// stratum. Outcomes are binary, action independent and independently recoverable.
import assert from 'node:assert/strict';
const N=100, seen=20, hits=16, M=N-seen;
// Gain in tenths on each record if a fixed hint replaces local enumeration.
const score=h=>54*h-26*(N-h);
const label=(lo,hi)=>score(lo)>0?'use':score(hi)<0?'avoid':'unknown';
assert.equal(label(hits,hits+M),'unknown');
console.log('visible mean, possible population means',
  (54*hits-26*(seen-hits))/(10*seen),score(hits)/1000,score(hits+M)/1000);
const range=n=>Array.from({length:n+1},(_,i)=>i);
function choose(n,k) {
  if (k<0||k>n) return 0n;
  let r=1n;
  for (let i=1;i<=Math.min(k,n-k);i++) r=r*BigInt(n+1-i)/BigInt(i);
  return r;
}
// Enumerate exact hypergeometric probabilities as integer counts, invert
// equal-tail tests. No asymptotic approximation or optional stopping.
function audit(n,divisor=40n) {
  const total=choose(M,n);
  const ways=range(M).map(k=>range(n).map(x=>choose(k,x)*choose(M-k,n-x)));
  const sum=a=>a.reduce((x,y)=>x+y,0n);
  const intervals=range(n).map(x=>{
    const plausible=range(M).filter(k=>divisor*sum(ways[k].slice(x))>total &&
      divisor*sum(ways[k].slice(0,x+1))>total);
    return [hits+plausible[0],hits+plausible.at(-1)];
  });
  let min=1;
  const results=range(M).map(k=>{
    assert.equal(sum(ways[k]),total);
    const covered=sum(ways[k].filter((_,x)=>{
      const [l,h]=intervals[x];
      return l<=hits+k && hits+k<=h;
    }));
    assert.ok(covered*20n>=total*19n);
    min=Math.min(min,Number(covered)/Number(total));
    const decision=intervals.map(([l,h])=>label(l,h));
    const chance=d=>Number(sum(ways[k].filter((_,x)=>decision[x]===d)))/Number(total);
    const use=chance('use');
    const avoid=chance('avoid');
    const wrong=score(hits+k)>0?avoid:use;
    assert.ok(wrong<=.025000001);
    // Conditional planning scenario: one future cohort with identical
    // composition. An audit costs two units per resolved outcome.
    return {k,use,avoid,net:use*score(hits+k)/10-2*n};
  });
  return {min,intervals,results};
}
for (const n of [0,4,8,16,32,80]) {
  const {min,results,intervals}=audit(n);
  console.log('sample, minimum coverage, all hits interval',n,min.toFixed(4),intervals[n]);
  for (const k of [0,16,17,40,64]) {
    const {use,avoid,net}=results[k];
    console.log(k,...[use,avoid,net].map(v=>v.toFixed(3)));
  }
}
// If each selected case is recoverable, this interval is always valid
// without random sampling. Contrast cherry-picking 8 visible successes
// among 8 total hidden hits with treating them as an independent sample.
const biased=audit(8).intervals[8];
assert.equal(label(...biased),'use');
assert.equal(label(hits+8,hits+M),'unknown');
assert.ok(score(hits+8)<0);
// Even a census of the past cannot resolve arbitrary future change.
assert.equal(label(...audit(80).intervals[64]),'use');
assert.ok(score(hits)<0);

// Repeated inspection. Weight each stopped path by the number of
// compatible unseen suffixes. Charge only for observations actually read.
function staged(looks,adjust,divisor=adjust?40n*BigInt(looks.length):40n) {
  const cuts=new Map(looks.map(n=>[n,audit(n,divisor).intervals]));
  const horizon=looks.at(-1);
  const stats=range(M).map(k=>{
    const all=choose(M,k);
    let active=[1n],use=0n,avoid=0n,reads=0n,stopped=0n;
    for (let n=1;n<=horizon;n++) {
      const prev=active;
      active=range(n).map(x=>(prev[x]??0n)+(prev[x-1]??0n));
      if (!cuts.has(n)) continue;
      for (const x of range(n)) {
        const verdict=label(...cuts.get(n)[x]);
        if (verdict==='unknown' && n<horizon) continue;
        const weight=active[x]*choose(M-n,k-x);
        active[x]=0n;
        stopped+=weight;
        reads+=BigInt(n)*weight;
        if (verdict==='use') use+=weight;
        if (verdict==='avoid') avoid+=weight;
      }
    }
    assert.equal(stopped,all);
    const bad=score(hits+k)>0?avoid:use;
    if (adjust) assert.ok(bad*40n<=all);
    const ratio=x=>Number(x)/Number(all);
    return {k,error:ratio(bad),reads:ratio(reads),net:ratio(use)*score(hits+k)/10-2*ratio(reads)};
  });
  console.log('adjusted, max wrong direction, reads/net at K=0,16,40,64',
    adjust,Math.max(...stats.map(x=>x.error)),[0,16,40,64].map(k=>
      [stats[k].reads.toFixed(2),stats[k].net.toFixed(2)]));
  return stats;
}
const looks=[4,8,16,32];
const repeated=staged(looks,false);
assert.ok(repeated.some(x=>x.error>.025));
const split=staged(looks,true);
// Post-hoc finite-design calibration. Verify all 81 populations again.
// The relaxed cutoff is valid only for this exact cohort and look schedule.
const calibrated=staged(looks,true,80n);
assert.ok(calibrated[40].reads<split[40].reads);

// Four rows suffice at decision time. Refuse out-of-design counts.
const thresholds=new Map([[4,4],[8,5],[16,8],[32,11]]);
function lookup(n,x) {
  if (!thresholds.has(n) || !Number.isInteger(x) || x<0 || x>n) return 'unknown';
  if (x>=thresholds.get(n)) return 'use';
  return n===32 && x<=2?'avoid':'unknown';
}
for (const n of looks) {
  const {intervals}=audit(n,80n);
  for (const x of range(n)) assert.equal(lookup(n,x),label(...intervals[x]));
}
assert.equal(lookup(7,7),'unknown');
assert.equal(lookup(8,9),'unknown');
