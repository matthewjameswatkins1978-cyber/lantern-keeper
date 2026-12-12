// Consumer only knows the compiled question and the last six events.
// A peer already has the exact boundary state. Fixed-bit witness earned
// from the certified horizon-six study. Neither actor can execute an effect.
import assert from 'node:assert/strict';
const rows={A:'BAaAAA',a:'baaAaa',B:'BAbBDB',b:'babBbb',D:'DDDDDD'};
const alphabet='GCSRXN', states=Object.keys(rows);
const run=(q,w)=>[...w].reduce((s,e)=>rows[s][alphabet.indexOf(e)],q)==='B';
const sample=[];
let words=[''];
for(let i=0;i<6;i++) words=words.flatMap(w=>[...alphabet].map(e=>w+e));
const dictionary=new Set();
for(const w of words){
  const yes=states.filter(q=>run(q,w));
  const question=yes.join('');
  if(!question) continue; // free common suffix result
  dictionary.add(question);
  for(const q of states){
    const fixed=q==='D'?[q]:states.slice(0,4);
    const bitAnswer=fixed.every(x=>yes.includes(x))?true:
      fixed.every(x=>!yes.includes(x))?false:undefined;
    const reply=question.includes(q);
    assert.equal(reply,run(q,w));
    if(bitAnswer!==undefined) assert.equal(bitAnswer,reply);
    sample.push({bitAnswer,reply});
  }
}
const N=words.length*states.length;
const need=sample.length/N;
const remain=sample.filter(x=>x.bitAnswer===undefined).length/N;
assert.equal(N*(1-remain),215564);
console.log('questions, unresolved fractions',dictionary.size,need,remain);
// Same accurate answer required at the deadline. Charge marginal work
// beyond common suffix evaluation. All fallback paths really resolve.
// Peer is already computing the result. A timeout preserves time to replay.
function compare(uses,{delay=5,wait=3,success=.8,ready=.9,build=6}={}){
  const independent=18, test=8, fallback=Math.min(independent,test);
  const feedback=delay; // known exact result from ordinary work
  const peer=1+wait+(1-success)*fallback;
  const best=Math.min(independent,test,feedback,peer);
  // One validation per reader. Reuse requires the same boundary identity.
  // A cheap bit can be read only after the common suffix test fails.
  const costs={
    // A shared reader can defer exact preparation to the first miss.
    // Independent uniform suffixes at one immutable historical boundary.
    lazyState:(build+3)*(1-(1-need)**uses)/uses+need*.75,
    independent:need*independent,experiment:need*test,feedback:need*feedback,
    peer:need*peer,localBest:need*best,
    oneBit:build/uses+need*.25+remain*best,
    exactState:(build+3)/uses+need*.75,
    opportunistic:need*(.1+ready*.5+(1-ready)*best)
  };
  const winner=Object.keys(costs).sort((a,b)=>costs[a]-costs[b])[0];
  console.log(uses,winner,Object.values(costs).map(x=>x.toFixed(3)).join(' '));
  return costs;
}
console.log('uses winner lazyState independent experiment feedback peer localBest oneBit exactState opportunistic');
for(const uses of [1,16,128,1024]) compare(uses);
const fast=compare(128,{delay:.1});
assert.ok(fast.feedback<fast.oneBit);
const slow=compare(128,{delay:50,wait:20,ready:0});
assert.ok(slow.experiment<slow.peer);
const shared=compare(128,{delay:10,wait:.1,success:.99});
assert.ok(shared.peer<shared.feedback);
// One cached, universally valid peer bit per boundary is impossible.
// There is no common partition into two answer-equivalent blocks.
const signatures=states.map(q=>[...dictionary].map(k=>Number(k.includes(q))).join(''));
assert.equal(new Set(signatures).size,5);
