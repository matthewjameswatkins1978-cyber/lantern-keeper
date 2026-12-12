// Differential experiment. Keep the candidate set fixed while changing
// document frequencies in an already authorized reference corpus.
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
const read=p=>readFileSync(new URL('../'+p,import.meta.url),'utf8');
const f=JSON.parse(read('fixtures/adaptive-lesson/lesson-corpus-v1.json'));
const stop=new Set([...read('crates/lighting-core/src/lexical.rs')
  .split('fn is_lexical_stopword')[1].split('#[cfg')[0].matchAll(/"([a-z]+)"/g)].map(x=>x[1]));
assert.ok(stop.has('the')&&!stop.has('target'));
const corpus=f.lessons.filter(l=>!l.archived);
const tasks=f.tasks.map(t=>{
  const words=t.query.toLowerCase().split(/[^a-z0-9]+/).filter(x=>x.length>=2&&!stop.has(x));
  const masks=corpus.map(l=>words.reduce((m,x,i)=>m+(l.content.toLowerCase().includes(x)?1<<i:0),0));
  return {words,masks};
});
const sum=a=>a.reduce((x,y)=>x+y,0);
function score(m,w){return sum(w.map((v,i)=>m&(1<<i)?v:0));}
const weight=n=>Math.max(1,Math.floor(120/(1+n)));
function experiment(masks,d,k){
  const df=Array.from({length:d},(_,j)=>masks.filter(m=>m&(1<<j)).length);
  // Three additional reference documents initially contain all tokens.
  for(let j=0;j<d;j++) df[j]+=3;
  const w=df.map(weight);
  const docs=masks.map((m,id)=>({id,m,s:score(m,w)})).filter(x=>x.m);
  docs.sort((a,b)=>b.s-a.s||a.id-b.id);
  const top=docs.slice(0,k), tail=docs.slice(k);
  // Remove dominated supports. Strictly positive weights imply that a
  // proper subset cannot beat its superset, even with an earlier ID.
  const frontier=[];
  for(const x of tail) if(!frontier.some(y=>(x.m&y.m)===x.m)) frontier.push(x);
  const union=tail.reduce((m,x)=>m|x.m,0);
  const old=top.map(x=>x.id).join(',');
  const stats={tests:0,changed:0,order:0,margin:0,union:0,frontier:0};
  function test(increments){
    const next=df.map((n,i)=>weight(n+increments[i]));
    const delta=next.map((v,i)=>v-w[i]);
    const current=top.map(x=>({...x,s:score(x.m,next)}));
    const cut=current.at(-1);
    const better=(x,y)=>x.s>y.s||x.s===y.s&&x.id<y.id;
    const ordered=current.every((x,i)=>!i||better(current[i-1],x));
    const bound=mask=>!tail.length||cut.s>tail[0].s+
      sum(delta.map((v,i)=>mask&(1<<i)?Math.max(0,v):0));
    const exact=ordered&&frontier.every(x=>better(cut,{...x,s:score(x.m,next)}));
    const checks={margin:ordered&&bound(-1),union:ordered&&bound(union),frontier:exact};
    // Independent full rebuild, tie order follows the original ID order.
    const rebuilt=masks.map((m,id)=>{
      let value=0;
      for(let i=0;i<d;i++) if((m>>i)%2) value+=next[i];
      return {id,value};
    }).filter(x=>x.value).sort((x,y)=>y.value-x.value).slice(0,k);
    const same=old===rebuilt.map(x=>x.id).join(',');
    assert.equal(exact,same);
    for(const [key,valid] of Object.entries(checks)){
      if(valid) assert.ok(same);
      stats[key]+=Number(valid);
    }
    stats.tests++; stats.changed+=Number(!same); stats.order+=Number(!ordered);
  }
  return {stats,test,tail:tail.length,frontier:frontier.length};
}
function batch(name,sets){
  const totals={tail:0,frontierSize:0};
  for(const {words,masks} of sets) for(const k of [1,2]){
    const e=experiment(masks,words.length,k);
    for(let code=0;code<3**words.length;code++){
      const diff=words.map((_,i)=>3*((Math.floor(code/3**i)%3)-1));
      e.test(diff);
    }
    totals.tail+=e.tail; totals.frontierSize+=e.frontier;
    for(const [k,v] of Object.entries(e.stats)) totals[k]=(totals[k]??0)+v;
  }
  console.log(name,totals);
}
console.log('fixture token masks',tasks.map(t=>t.masks));
batch('fixture',tasks);
const stress=tasks.map(({words,masks})=>({words,masks:masks.concat(
  words.flatMap((_,i)=>[1<<i,1<<i,(1<<i)|(1<<((i+1)%words.length))]))}));
batch('added singletons and pairs',stress);
// Antichain of equally sized supports defeats dominance pruning.
const middle=Array.from({length:256},(_,i)=>i).filter(m=>m.toString(2).split('1').length===5);
const e=experiment(middle,8,1);
assert.equal(e.frontier,69);
for(let i=0;i<256;i++) e.test(Array.from({length:8},(_,j)=>i&(1<<j)?3:-3));
console.log('antichain',e.tail,e.frontier,e.stats);
