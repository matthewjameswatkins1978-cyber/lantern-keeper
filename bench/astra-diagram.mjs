// Reduced ordered Boolean decision diagrams. A variable denotes one
// proposition at a fixed entity, version and scope. No inference by spelling.
import assert from 'node:assert/strict';
function compile(order,cap=50000){
  const nodes=[null,null], intern=new Map(), memo=new Map();
  const index=new Map(order.map((v,i)=>[v,i]));
  if(index.size!==order.length) throw Error('ambiguous');
  function make(i,l,h){
    if(l===h) return l;
    const k=[i,l,h].join();
    if(intern.has(k)) return intern.get(k);
    if(nodes.length>=cap) throw RangeError('budget');
    const id=nodes.push({i,l,h})-1;
    intern.set(k,id);
    return id;
  }
  function variable(v,positive=true){
    if(!index.has(v)) throw Error('unbound');
    return make(index.get(v),Number(!positive),Number(positive));
  }
  function apply(op,a,b){
    const k=[op,a,b].join();
    if(memo.has(k)) return memo.get(k);
    if(a<2&&b<2) return op==='and'?a&b:a|b;
    const i=Math.min(nodes[a]?.i??Infinity,nodes[b]?.i??Infinity);
    const side=(n,s)=>nodes[n]?.i===i?nodes[n][s]:n;
    const branch=s=>apply(op,side(a,s),side(b,s));
    const id=make(i,branch('l'),branch('h'));
    memo.set(k,id);
    return id;
  }
  function evaluate(root,observed,limit=Infinity){
    const seen=new Map();
    function visit(id){
      if(id<2) return id;
      if(seen.has(id)) return seen.get(id);
      if(--limit<0) return null;
      const {i,l,h}=nodes[id], x=observed[order[i]];
      let result;
      if(x===0||x===1) result=visit(x?h:l);
      else {
        const a=visit(l);
        result=a!==null&&a===visit(h)?a:null;
      }
      seen.set(id,result);
      return result;
    }
    return visit(root);
  }
  function size(root){
    const seen=new Set();
    function walk(id){
      if(id<2||seen.has(id)) return;
      seen.add(id);
      walk(nodes[id].l); walk(nodes[id].h);
    }
    walk(root); return seen.size;
  }
  return {variable,evaluate,size,nodes,and:(a,b)=>apply('and',a,b),or:(a,b)=>apply('or',a,b)};
}
const d=compile(['premise','left','right']);
const {variable:v,and,or}=d;
const a=v('premise'),b=v('premise',false),x=v('left'),y=v('right');
const first=or(a,x),second=or(b,y);
const joint=and(first,second);
assert.equal(and(a,b),0);
assert.equal(or(and(a,x),and(b,x)),x);
assert.equal(d.evaluate(joint,{left:0,right:0}),0);
assert.equal(d.evaluate(joint,{left:1,right:1},0),null);
assert.equal(d.evaluate(joint,{left:1,right:1}),1);
assert.throws(()=>v('external'));
// Exhaust all partial assignments versus an independent truth oracle.
const domain=[0,1,null], expand=x=>x===null?[0,1]:[x];
let missed=0;
for(const premise of domain) for(const left of domain) for(const right of domain){
  const facts={premise,left,right}, truth=new Set();
  for(const p of expand(premise)) for(const l of expand(left)) for(const r of expand(right))
    truth.add(p?r:l);
  const expected=truth.size===1?[...truth][0]:null;
  assert.equal(d.evaluate(joint,facts),expected);
  const outputs=[first,second].map(n=>d.evaluate(n,facts));
  const local=outputs.includes(0)?0:outputs.includes(null)?null:1;
  if(local!==expected) missed++;
}
console.log('lost conclusions from isolated summaries',missed);
assert.equal(missed,1);
// A conflicting observation is not Boolean uncertainty for trust purposes.
// Conservative gate on original dependencies BEFORE simplification.
function guarded(root,pairs){
  const facts=Object.create(null);
  for(const [k,val] of pairs){
    if(!['premise','left','right'].includes(k)||![0,1].includes(val)) return 'invalid';
    if(k in facts && facts[k]!==val) return 'conflict';
    facts[k]=val;
  }
  return d.evaluate(root,facts);
}
assert.equal(guarded(or(a,b),[['premise',0],['premise',1]]),'conflict');
// Different versions must not collapse, even when names coincide.
const separate=compile(['p@1','p@2']);
const z=separate.or(separate.variable('p@1'),separate.variable('p@2',false));
assert.equal(separate.evaluate(z,{}),null);
assert.equal(separate.evaluate(z,{'p@1':0,'p@2':1}),0);

function pairs(n,grouped,cap){
  const names=Array.from({length:n},(_,i)=>['x'+i,'y'+i]);
  const order=grouped?names.flat().sort():names.flat();
  const g=compile(order,cap);
  let root=1;
  for(const [u,v] of names.slice().reverse())
    root=g.and(root,g.or(g.variable(u),g.variable(v)));
  return {nodes:g.size(root),allocated:g.nodes.length-2};
}
for(const n of [4,8,12]){
  const interleaved=pairs(n,false), grouped=pairs(n,true);
  console.log('pairs, explicit minimal proofs, interleaved, grouped',n,2**n,interleaved,grouped);
  assert.equal(interleaved.nodes,2*n);
  assert.equal(grouped.nodes,2*(2**n-1));
}
assert.throws(()=>pairs(12,true,100),RangeError);
assert.equal(pairs(12,false,100).nodes,24);
