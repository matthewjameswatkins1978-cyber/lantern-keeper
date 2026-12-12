// Compile the sign test directly. Count exact probability terms, not time.
import assert from 'node:assert/strict';
const looks=[4,8,16,32], M=80;
function choose(n,k) {
  if (k<0||k>n) return 0n;
  let a=1n;
  for(let i=1;i<=Math.min(k,n-k);i++) a=a*BigInt(n+1-i)/BigInt(i);
  return a;
}
let terms=0;
function tail(n,x,k,right) {
  let sum=0n;
  for(let j=right?x:0;j<=(right?n:x);j++){
    terms++;
    sum+=choose(k,j)*choose(M-k,n-j);
  }
  return sum*80n<=choose(M,n);
}
// Nonintegral break-even hidden count in (k,k+1).
function direct(n,x,k) {
  if(tail(n,x,k,true)) return 1;
  if(tail(n,x,k+1,false)) return -1;
  return 0;
}
function first(n,f) {
  let l=0,r=n+1;
  while(l<r){
    const m=(l+r)>>1;
    if(f(m)) r=m; else l=m+1;
  }
  return l;
}
function compile(k) {
  return looks.map(n=>[
    first(n,x=>tail(n,x,k,true)),
    first(n,x=>!tail(n,x,k+1,false))-1
  ]);
}
const table=compile(16), prep=terms;
assert.deepEqual(table,[[4,-1],[5,-1],[8,-1],[11,2]]);
function read(t,i,x) {
  const [yes,no]=t[i];
  return x>=yes?1:x<=no?-1:0;
}
const agree=[];
for(let k=0;k<M;k++){
  const local=compile(k);
  if(JSON.stringify(local)===JSON.stringify(table)) agree.push(k);
  for(const [i,n] of looks.entries()) for(let x=0;x<=n;x++)
    assert.equal(read(local,i,x),direct(n,x,k));
}
console.log('identical tables',agree,'preparation terms',prep);
// Validation at each use. Fixed sampling protocol is an external precondition.
function evaluate({gain,loss,hits,total,protocol},trace) {
  if(protocol!=='uniform-without-replacement-v1'||total!==100||
    ![gain,loss,hits].every(Number.isSafeInteger)||gain<=0||loss<=0||
    hits<0||hits>20||!Array.isArray(trace)||!trace.length||trace.length>4) return null;
  const d=BigInt(gain)+BigInt(loss), z=100n*BigInt(loss)-BigInt(hits)*d;
  if(z<=16n*d||z>=17n*d) return null;
  let last=0,v=0;
  for(const [i,x] of trace.entries()){
    if(v||!Number.isInteger(x)||x<last||x-last>looks[i]-(looks[i-1]??0)) return null;
    v=read(table,i,x); last=x;
  }
  return v;
}
const base={gain:54,loss:26,hits:16,total:100,protocol:'uniform-without-replacement-v1'};
assert.equal(evaluate(base,[3,5]),1);
assert.equal(evaluate({...base,gain:67,loss:33,hits:16},[4]),null);
assert.equal(evaluate({...base,gain:133,loss:67,hits:17},[4]),1);
assert.equal(evaluate({...base,protocol:'selected'},[4]),null);
for(const t of [[4,5],[2,7],[2,1],[],[null],[1.5]]) assert.equal(evaluate(base,t),null);
for(const count of [1,4,16,64,256]){
  for(const varied of [false,true]){
    terms=0;
    const cache=new Map();
    for(let j=0;j<count;j++){
      const i=varied?j%4:0,n=looks[i],x=varied?Math.floor(j/4)%(n+1):0;
      const id=n*100+x;
      if(!cache.has(id)) cache.set(id,direct(n,x,16));
      assert.equal(cache.get(id),read(table,i,x));
    }
    console.log(count,varied,cache.size,terms);
  }
}
