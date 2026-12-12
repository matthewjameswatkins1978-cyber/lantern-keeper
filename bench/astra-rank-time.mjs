// Warm CPU timings for repeated top-one under fixed positive score semantics.
// Inputs are already trusted 8-bit masks. Lower row ID wins a tie.
import assert from 'node:assert/strict';
import {performance} from 'node:perf_hooks';
const all=Array.from({length:255},(_,i)=>i+1);
const groups={
  repeat:all.map(m=>1<<(m%8)),
  ascending:all,
  noMaximum:all.slice(0,-1),
  descending:all.slice().reverse(),
  layer:all.filter(m=>m.toString(2).split('1').length===5)
};
function distinct(ms){
  const seen=new Uint8Array(256),ids=[];
  for(let i=0;i<ms.length;i++) if(!seen[ms[i]]){seen[ms[i]]=1;ids.push(i);}
  return ids;
}
function rebuild(ms){
  const ids=distinct(ms), out=[];
  for(const i of ids){
    let ok=true;
    for(const j of ids) if(i!==j && (ms[i]&ms[j])===ms[i]){ok=false;break;}
    if(ok) out.push(i);
  }
  return out;
}
// Alternative local reconstruction with a bounded, dense token space.
function dense(ms){
  const seen=new Uint8Array(256);
  for(const m of ms) seen[m]=1;
  for(let b=1;b<256;b*=2) for(let i=0;i<256;i++)
    if(!(i&b)&&seen[i|b]) seen[i]=2;
  return distinct(ms).filter(i=>seen[ms[i]]===1);
}
// Includes JSON decode and proof verification. The trusted consumer
// checks coverage against the complete ordered local source.
function inherit(ms,wire){
  const [ids,proof]=JSON.parse(wire);
  if(!Array.isArray(ids)||!Array.isArray(proof)||ids.length>ms.length||proof.length!==ms.length)
    throw Error('shape');
  const kept=new Uint8Array(ms.length);
  for(const i of ids){
    if(!Number.isInteger(i)||i<0||i>=ms.length||kept[i]) throw Error('index');
    kept[i]=1;
  }
  for(let i=0;i<ms.length;i++){
    const j=proof[i];
    if(!Number.isInteger(j)||kept[j]!==1||(ms[i]&ms[j])!==ms[i]||
       (ms[i]===ms[j]&&j>i)) throw Error('uncovered');
  }
  return ids;
}
const weights=Array.from({length:64},(_,i)=>Array.from({length:8},(_,j)=>1+((i*37+j*11+i*j)%23)));
function solve(ms,ids,n){
  let total=0;
  for(let t=0;t<n;t++){
    const w=weights[t%64];
    let best=-1,id=-1;
    for(const i of ids){
      let mask=ms[i],score=0;
      while(mask){
        score+=w[31-Math.clz32(mask&-mask)];
        mask&=mask-1;
      }
      if(score>best || score===best&&i<id){id=i;best=score;}
    }
    total+=id;
  }
  return total;
}
function easy(ms){
  let union=0;
  for(const m of ms) union|=m;
  const i=ms.indexOf(union);
  return i<0?distinct(ms):[i];
}
console.log('microseconds per batch: full unique pairwise dense inherited union-or-unique');
for(const [name,ms] of Object.entries(groups)){
  const allIds=ms.map((_,i)=>i);
  const retained=rebuild(ms);
  const wire=JSON.stringify([retained,ms.map(m=>retained.find(j=>(ms[j]&m)===m))]);
  const methods=[()=>allIds,()=>distinct(ms),()=>rebuild(ms),()=>dense(ms),
    ()=>inherit(ms,wire),()=>easy(ms)];
  for(const fn of methods) for(let n=1;n<=64;n++)
    assert.equal(solve(ms,fn(),n),solve(ms,allIds,n));
  for(const n of [1,64]){
    const samples=methods.map(()=>[]);
    const repeat=n===1?100:12;
    const expected=solve(ms,allIds,n)*repeat;
    for(let round=0;round<13;round++) for(let j=0;j<methods.length;j++){
      const i=(j+round)%methods.length,fn=methods[i];
      let sum=0;
      const start=performance.now();
      for(let r=0;r<repeat;r++) sum+=solve(ms,fn(),n);
      const cost=(performance.now()-start)*1000/repeat;
      assert.equal(sum,expected);
      if(round>=4) samples[i].push(cost);
    }
    console.log(name,n,samples.map(s=>s.sort((a,b)=>a-b)[4].toFixed(2)).join(' '));
  }
}
