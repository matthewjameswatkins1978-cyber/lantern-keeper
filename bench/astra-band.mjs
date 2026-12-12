// Future top-k recovery with bounded removal and uncertain positive weights.
import assert from 'node:assert/strict';
const range=n=>Array.from({length:n},(_,i)=>i);
const flags=range(4).map(i=>1<<i);
const score=(m,w)=>flags.reduce((s,b,i)=>s+((m&b)?w[i]:0),0);
const cube=(lo,hi)=>range(16).map(m=>flags.map(b=>m&b?hi:lo));
function ahead(a,b,lo,hi){
  // Minimum score difference over a box. ID is the final tie breaker.
  const gap=score(a.mask&~b.mask,flags.map(()=>lo))-score(b.mask&~a.mask,flags.map(()=>hi));
  return gap>0||gap===0&&a.id<b.id;
}
function unique(rows){
  const byId=new Map();
  for(const r of rows){
    if(byId.has(r.id)&&byId.get(r.id).mask!==r.mask) throw Error('conflicting copies');
    byId.set(r.id,r);
  }
  return [...byId.values()];
}
function band(rows,h,lo=1,hi=8){
  const pool=unique(rows);
  return pool.filter(b=>pool.filter(a=>ahead(a,b,lo,hi)).length<h);
}
function top(rows,k,w){
  return unique(rows).sort((a,b)=>score(b.mask,w)-score(a.mask,w)||a.id-b.id)
    .slice(0,k).map(r=>r.id);
}
const full=range(15).map(id=>({id,mask:id+1}));
const shards=[full.filter(x=>x.id%2),full.filter(x=>x.id%2===0)];
const without=(rows,gone)=>rows.filter(r=>!gone.includes(r.id));
const deletes=[[],...full.map(x=>[x.id]),...full.flatMap(x=>full.filter(y=>x.id<y.id).map(y=>[x.id,y.id]))];
for(const hi of [2,8]){
  const h=4, kept=band(full,h,1,hi);
  const merged=band(shards.flatMap(rs=>band(rs,h,1,hi)),h,1,hi);
  assert.deepEqual(merged.map(x=>x.id).sort(),kept.map(x=>x.id).sort());
  const weights=cube(1,hi).concat(range(64).map(n=>flags.map((_,i)=>1+((n*13+i*7+n*i)%hi))));
  let tests=0;
  for(const gone of deletes) for(const w of weights){
    const truth=top(without(full,gone),2,w);
    assert.deepEqual(top(without(merged,gone),2,w),truth);
    tests++;
  }
  console.log('upper, retained at depths 1..4, comparisons',hi,[1,2,3,4].map(k=>band(full,k,1,hi).length),tests);
}
// Deleting a witness can expose a previously unnecessary answer.
const chain=[{id:0,mask:7},{id:1,mask:3},{id:2,mask:1}];
assert.deepEqual(without(band(chain,2),[0,1]),[]);
assert.deepEqual(without(band(chain,3),[0,1]),[chain[2]]);
// Duplicate physical evidence cannot fill two distinct winning slots.
const overlap=[chain[0],chain[0],chain[1]];
assert.equal(overlap.filter(x=>ahead(x,chain[1],1,8)).length,2);
assert.deepEqual(band(overlap,2),chain.slice(0,2));
assert.throws(()=>band([chain[0],{id:0,mask:1}],2));
// For binary features the same corner minimizes every rival's advantage.
// Thus pruning is exact, including possible deletions. Verify necessity
// by constructing a legal future for EACH retained row.
function certify(rows,k,r,lo,hi){
  const keep=band(rows,k+r,lo,hi);
  for(const b of keep){
    const w=flags.map(bit=>b.mask&bit?hi:lo);
    const order=top(rows,rows.length,w);
    const removed=order.slice(0,Math.max(0,order.indexOf(b.id)-k+1));
    assert.ok(removed.length<=r);
    const result=top(without(rows,removed),k,w);
    assert.ok(result.includes(b.id));
    assert.ok(!top(without(keep.filter(x=>x.id!==b.id),removed),k,w).includes(b.id));
  }
  return keep;
}
for(const hi of [2,4,8]){
  for(const limit of range(15)){
    const pool=full.slice(0,limit+1);
    const actual=certify(pool,2,2,1,hi).map(x=>x.id);
    const union=new Set(cube(1,hi).flatMap(w=>top(pool,4,w)));
    assert.deepEqual(new Set(actual),union);
  }
}
// Objective drift: the box excludes a new extreme weight.
const tight=certify(full,2,2,1,2);
const omitted=band(full,4,1,8).find(x=>!tight.includes(x));
const extreme=flags.map(b=>omitted.mask&b?8:1);
const remove=top(full,2,extreme);
assert.ok(top(without(full,remove),2,extreme).includes(omitted.id));
assert.ok(!top(without(tight,remove),2,extreme).includes(omitted.id));
// Counts defeat simultaneous minimization. B ties both adjacent rivals
// only at x=y. Put B last in the tie order: always beaten by someone,
// but neither rival dominates it over the whole positive box.
const counts=[[2,0],[0,2],[1,1]];
const wins=(i,x,y)=>counts[i][0]*x+counts[i][1]*y;
for(const x of [1,2,3]) for(const y of [1,2,3])
  assert.ok(Math.max(wins(0,x,y),wins(1,x,y))>=wins(2,x,y));
assert.ok(wins(2,1,3)>wins(0,1,3)&&wins(2,3,1)>wins(1,3,1));
