// Maximum simultaneously supportable claims. One irreversible transition
// per field. Goal values: 1 already changed, 0 still old, 2 indifferent.
import assert from 'node:assert/strict';
const range=n=>Array.from({length:n},(_,i)=>i);
function prepare(n,edges){
  const ids=range(n), path=ids.map(()=>new Map());
  for(const [a,b] of edges) path[a].set(b,[a,b]);
  for(const k of ids) for(const i of ids) if(path[i].has(k))
    for(const [j,suffix] of path[k]) if(!path[i].has(j))
      path[i].set(j,path[i].get(k).concat(suffix.slice(1)));
  if(ids.some(i=>path[i].has(i))) throw Error('cyclic');
  return path;
}
function solve(path,q){
  const ids=range(q.length),old=ids.filter(i=>q[i]===0),fresh=ids.filter(i=>q[i]===1);
  const owner=new Map();
  function augment(a,seen){
    for(const b of fresh){
      if(!path[a].has(b)||seen.has(b)) continue;
      seen.add(b);
      if(!owner.has(b)||augment(owner.get(b),seen)){
        owner.set(b,a);return true;
      }
    }
    return false;
  }
  for(const a of old) augment(a,new Set());
  // Alternating forest from unmatched old requests.
  const reached=new Set(old.filter(a=>![...owner.values()].includes(a)));
  const blocked=new Set();
  for(const a of reached) for(const b of fresh) if(path[a].has(b)){
    blocked.add(b); reached.add(owner.get(b));
  }
  const chosen=fresh.filter(b=>!blocked.has(b));
  const cut=ids.filter(i=>chosen.some(j=>i===j||path[i].has(j)));
  return {cut,paths:[...owner].map(([b,a])=>path[a].get(b))};
}
function verify(n,edges,q,packet){
  // Trusted complete DAG, trusted query and exact same event numbering.
  const valid=x=>Number.isInteger(x)&&x>=0&&x<n;
  if(!packet||!Array.isArray(packet.cut)||!Array.isArray(packet.paths)||
      packet.cut.length>n||packet.paths.length>n/2||!packet.cut.every(valid)) return null;
  const cut=new Set(packet.cut),ends=new Set(),arcs=new Set(edges.map(([i,j])=>i*n+j));
  for(const [i,j] of edges) if(cut.has(j)&&!cut.has(i)) return null;
  for(const p of packet.paths){
    if(!Array.isArray(p)||p.length<2||p.length>n||!p.every(valid)) return null;
    const a=p[0],b=p.at(-1);
    if(q[a]!==0||q[b]!==1||ends.has(a)||ends.has(b)) return null;
    ends.add(a);ends.add(b);
    for(let j=1;j<p.length;j++) if(!arcs.has(p[j-1]*n+p[j])) return null;
  }
  const missed=q.filter((x,i)=>x!==2&&x!==Number(cut.has(i))).length;
  return missed===packet.paths.length?missed:null;
}
// Local alternative: unit flow from new requests up reversed precedences
// to old requests. An internal arc can carry multiple conflicts.
function local(edges,q){
  const n=q.length,s=n,t=n+1,adj=range(n+2).map(()=>[]);
  function link(i,j,c){
    const a={to:j,c},b={to:i,c:0};
    a.back=b;b.back=a;adj[i].push(a);adj[j].push(b);
  }
  for(const [i,j] of edges) link(j,i,n+1);
  for(const i of range(n)){
    if(q[i]===0) link(i,t,1);
    if(q[i]===1) link(s,i,1);
  }
  let value=0;
  while(true){
    const visited=new Set();
    function send(i){
      if(i===t) return true;
      visited.add(i);
      for(const arc of adj[i]) if(arc.c&&!visited.has(arc.to)&&send(arc.to)){
        arc.c--;arc.back.c++;return true;
      }
      return false;
    }
    if(!send(s)) return value;
    value++;
  }
}
function brute(edges,q){
  const n=q.length,bit=(m,i)=>(m>>i)&1;
  let best=n;
  for(let m=0;m<2**n;m++){
    if(edges.some(([i,j])=>bit(m,j)>bit(m,i))) continue;
    best=Math.min(best,q.filter((v,i)=>v!==2&&bit(m,i)!==v).length);
  }
  return best;
}
const arcs=range(4).flatMap(i=>range(4).filter(j=>i!==j).map(j=>[i,j]));
let checks=0;
for(let m=0;m<4096;m++){
  const e=arcs.filter((_,j)=>m&(1<<j));
  let p;
  try{p=prepare(4,e);}catch(err){assert.equal(err.message,'cyclic');continue;}
  for(let i=0;i<81;i++){
    const q=range(4).map(j=>Math.floor(i/3**j)%3);
    const expected=brute(e,q);
    assert.equal(verify(4,e,q,solve(p,q)),expected);
    assert.equal(checkFlow(e,q,aggregate(e,solve(p,q))),expected);
    assert.equal(local(e,q),expected);
    checks++;
  }
}
assert.equal(checks,43983);
console.log('four-event exact comparisons',checks);
// Pathological shared corridor. Disjoint endpoints may share every
// internal dependency. Rejecting such overlap gives a loose lower bound.
function corridor(k){
  const n=3*k, edges=[];
  for(let i=0;i<k;i++) edges.push([i,k],[2*k-1,2*k+i]);
  for(let i=k;i<2*k-1;i++) edges.push([i,i+1]);
  const q=range(n).map(i=>i<k?0:i<2*k?2:1);
  return {n,edges,q};
}
function aggregate(edges,p){
  const loads=edges.map(()=>0);
  const id=new Map(edges.map(([a,b],i)=>[a+','+b,i]));
  for(const path of p.paths) for(let j=1;j<path.length;j++)
    loads[id.get(path[j-1]+','+path[j])]++;
  return {cut:p.cut,loads};
}
function checkFlow(edges,q,p){
  const n=q.length;
  if(!p||!Array.isArray(p.loads)||p.loads.length!==edges.length||
     !Array.isArray(p.cut)||p.cut.length>n||
     p.cut.some(x=>!Number.isInteger(x)||x<0||x>=n)) return null;
  const cut=new Set(p.cut),bal=q.map(()=>0);
  for(const [j,[a,b]] of edges.entries()){
    const v=p.loads[j];
    if(!Number.isSafeInteger(v)||v<0||v>n||cut.has(b)&&!cut.has(a)) return null;
    bal[a]+=v;bal[b]-=v;
  }
  let lower=0,miss=0;
  for(const [i,v] of bal.entries()){
    if(v!==0&&!(v===1&&q[i]===0)&&!(v===-1&&q[i]===1)) return null;
    if(v===1) lower++;
    if(q[i]!==2&&Number(cut.has(i))!==q[i]) miss++;
  }
  return lower===miss?miss:null;
}
const bytes=p=>JSON.stringify(p).length;
for(const k of [2,8,32,64]){
  const {n,edges,q}=corridor(k);
  const p=solve(prepare(n,edges),q),f=aggregate(edges,p);
  assert.equal(local(edges,q),k);
  assert.equal(verify(n,edges,q,p),k);
  assert.equal(checkFlow(edges,q,f),k);
  console.log('events, misses, path bytes, flow bytes',n,k,bytes(p),bytes(f));
  assert.equal(verify(n,edges,q,{...p,paths:p.paths.with(0,p.paths[1])}),null);
  assert.equal(checkFlow(edges,q,{...f,loads:f.loads.with(0,0)}),null);
  assert.equal(checkFlow(edges,q,{...f,cut:[n-1]}),null);
}
// Bounded incomplete provenance. All completions lie between known and
// possible arcs. The two extremes must themselves be valid DAGs.
function envelope(edges,q,required,possible){
  const solveAt=mask=>{
    const graph=edges.filter((_,i)=>mask&(1<<i));
    const proof=aggregate(graph,solve(prepare(q.length,graph),q));
    let j=0;
    return {cost:checkFlow(graph,q,proof),cut:proof.cut,
      loads:edges.map((_,i)=>mask&(1<<i)?proof.loads[j++]:0)};
  };
  const low=solveAt(required),high=solveAt(possible);
  if(low.cost===high.cost){
    // Same proof works across ALL completions. Its positive flow is
    // present even at the lower extreme. Its cut respects the upper.
    return {proof:{cut:high.cut,loads:low.loads},cost:low.cost};
  }
  // Upper flow has more units than the lower cut's disagreements can
  // explain. At least one used arc crosses that cut in the wrong direction.
  const cut=new Set(low.cut);
  const ask=edges.findIndex(([a,b],i)=>high.loads[i]>0&&!cut.has(a)&&cut.has(b));
  assert.ok(ask>=0&&!(required&(1<<ask))&&(possible&(1<<ask)));
  return {ask};
}
const universe=arcs.filter(([i,j])=>i<j);
const graphs=range(64).map(mask=>universe.filter((_,i)=>mask&(1<<i)));
let settled=0,uncertain=0,verified=0;
for(let i=0;i<81;i++){
  const q=range(4).map(j=>Math.floor(i/3**j)%3);
  const truth=graphs.map(e=>brute(e,q));
  for(let lo=0;lo<64;lo++) for(let hi=lo;hi<64;hi++){
    if((lo&hi)!==lo) continue;
    const r=envelope(universe,q,lo,hi);
    if(r.proof){
      if(lo!==hi) settled++;
      for(let m=lo;m<=hi;m++) if((m&lo)===lo&&(m&hi)===m){
        const loads=r.proof.loads.filter((_,j)=>m&(1<<j));
        assert.equal(checkFlow(graphs[m],q,{cut:r.proof.cut,loads}),truth[m]);
        assert.equal(r.cost,truth[m]);
        verified++;
      }
    } else {
      assert.notEqual(truth[lo],truth[hi]); uncertain++;
    }
  }
}
console.log('incomplete: determined, uncertain, proof replays incl complete',settled,uncertain,verified);
// Full six-arc uncertainty, independent fair existence bits, unit query
// price, exact answer required. Offline optimum by decision-tree DP.
function policy(q,mode){
  const cache=new Map();
  function visit(lo,hi){
    const key=lo*64+hi;
    if(cache.has(key)) return cache.get(key);
    const r=envelope(universe,q,lo,hi);
    if(r.proof) return 0;
    const open=range(6).filter(i=>(hi^lo)&(1<<i));
    // Stronger local ordering: directly incompatible endpoints first,
    // then only arcs on a potential path between such endpoints.
    const relevant=open.filter(i=>{
      const [a,b]=universe[i];
      return q.slice(0,a+1).includes(0)&&q.slice(b).includes(1);
    });
    const direct=relevant.find(i=>q[universe[i][0]]===0&&q[universe[i][1]]===1);
    const choices=mode==='optimal'?open:[mode==='fixed'?open[0]:
      mode==='direct'?(direct??relevant[0]):r.ask];
    const cost=1+Math.min(...choices.map(i=>
      (visit(lo|(1<<i),hi)+visit(lo,hi^(1<<i)))/2));
    cache.set(key,cost);
    return cost;
  }
  return visit(0,63);
}
const results=[];
for(let i=0;i<81;i++){
  const q=range(4).map(j=>Math.floor(i/3**j)%3);
  const [fixed,conflict,optimal]=['fixed','conflict','optimal'].map(m=>policy(q,m));
  assert.ok(optimal<=conflict&&optimal<=fixed);
  const direct=policy(q,'direct');
  assert.ok(optimal<=direct);
  if(optimal) results.push({q,fixed,direct,conflict,optimal});
}
console.log('nontrivial policies',results.length);
for(const k of ['fixed','direct','conflict','optimal'])
  console.log(k,results.reduce((n,x)=>n+x[k],0)/results.length);
console.log('largest excess',results.sort((a,b)=>
  (b.conflict-b.optimal)-(a.conflict-a.optimal))[0]);
