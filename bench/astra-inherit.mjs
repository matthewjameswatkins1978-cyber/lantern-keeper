// Consumer and compiler are deliberately different algorithms.
// Nonempty term sets, positive integer weights, lower ID wins a tie.
import assert from 'node:assert/strict';
const subset=(a,b)=>(a&b)===a;
function compile(rows){
  const frontier=[], witness=[];
  let tests=0;
  for(const [i,m] of rows.entries()){
    const j=frontier.findIndex(k=>{tests++;return subset(m,rows[k]);});
    if(j!==-1){witness[i]=frontier[j];continue;}
    for(let p=frontier.length-1;p>=0;p--){
      const id=frontier[p];
      tests++;
      if(subset(rows[id],m)){
        frontier.splice(p,1); witness[id]=i;
      }
    }
    frontier.push(i); witness[i]=i;
  }
  // A parent may subsequently have been removed.
  let hops=0;
  for(let i=rows.length-1;i>=0;i--){
    let p=witness[i];
    while(witness[p]!==p){p=witness[p];hops++;}
    witness[i]=p;
  }
  return {frontier,witness,tests,hops};
}
function verify(rows,{frontier,witness}){
  const kept=new Set(frontier);
  if(kept.size!==frontier.length||witness.length!==rows.length||
     frontier.some(i=>!Number.isInteger(i)||i<0||i>=rows.length)) return false;
  for(const [i,m] of rows.entries()){
    const j=witness[i];
    if(!kept.has(j)||!subset(m,rows[j])||(m===rows[j]&&j>i)) return false;
  }
  return true;
}
// Exact local alternative with no proof: discard only duplicate masks.
function local(rows){
  const first=new Map();
  rows.forEach((m,i)=>{if(!first.has(m)) first.set(m,i);});
  return [...first.values()];
}
function score(m,w){
  let v=0;
  for(const [j,x] of w.entries()) if(m&(1<<j)) v+=x;
  return v;
}
function winner(rows,ids,w){
  let best=-1,value=-Infinity;
  for(const i of ids){
    const s=score(rows[i],w);
    if(s>value||s===value&&i<best){best=i;value=s;}
  }
  return best;
}
const all=Array.from({length:255},(_,i)=>i+1);
const sets={
  duplicates:all.map(x=>1<<(x%8)),
  increasing:all,
  decreasing:all.slice().reverse(),
  middle:all.filter(m=>m.toString(2).split('1').length===5)
};
for(const [name,rows] of Object.entries(sets)){
  const proof=compile(rows), exact=local(rows);
  assert.ok(verify(rows,proof));
  const {tests,hops,frontier}=proof;
  console.log(name,{tests,hops,verify:rows.length,unique:exact.length,kept:frontier.length,
    witnessBytes:JSON.stringify({frontier,witness:proof.witness}).length});
  for(let i=0;i<256;i++){
    const weights=Array.from({length:8},(_,j)=>1+((i>>j)&1));
    assert.equal(winner(rows,frontier,weights),winner(rows,exact,weights));
  }
}
// Retaining all rows proves soundness but earns no performance claim.
const sample=[1,3,2], self=sample.map((_,i)=>i);
assert.ok(verify(sample,{frontier:self,witness:self}));
assert.ok(!verify(sample,{frontier:[0],witness:[0,0,0]}));
assert.ok(!verify([1,1],{frontier:[1],witness:[1,1]}));
const p=compile(sample);
assert.ok(verify(sample,p));
assert.ok(!verify([1,1,2],p));
assert.equal(winner(sample,p.frontier,[1,0]),1);
assert.equal(winner(sample,self,[1,0]),0); // tie after zero-weight drift
// Strong local alternative for short queries: one superset transform.
// Propagate the existence of a strict superset across the Boolean cube.
function transform(rows,d){
  const present=new Uint8Array(1<<d);
  for(const m of rows) present[m]=1;
  for(let bit=1;bit<present.length;bit*=2)
    for(let m=0;m<present.length;m++) if(!(m&bit)&&present[m|bit]) present[m]=2;
  return local(rows).filter(i=>present[rows[i]]===1);
}
for(const rows of Object.values(sets))
  assert.deepEqual(transform(rows,8),compile(rows).frontier);
// A set of examples is weaker than an implication witness. Both masks
// tie or favor the first on equal weights. An unseen direction reverses it.
assert.equal(winner([1,2],[0,1],[1,1]),0);
assert.equal(winner([1,2],[0,1],[1,2]),1);
