// Capacity allocation. Two clients, one seat, every order preserving
// each client's program order. Oracle counts issued tickets independently.
import assert from 'node:assert/strict';

function schedules(a,b) {
  if (!a.length || !b.length) return [[...a,...b]];
  return [...schedules(a.slice(1),b).map(s=>[a[0],...s]),
          ...schedules(a,b.slice(1)).map(s=>[b[0],...s])];
}
function oversells(program) {
  const client=id=>program.map(op=>[id,op]);
  const orders=schedules(client(0),client(1));
  const failures=orders.filter(order=>{
    let free=1, tickets=0;
    const cache=[false,false], reserved=[false,false];
    for (const [id,op] of order) {
      if (op==='read') cache[id]=free>0;
      if (op==='issueCached' && cache[id]) { free--; tickets++; }
      if (op==='issueLive' && free>0) { free--; tickets++; }
      if (op==='reserve' && free>0) { free--; reserved[id]=true; }
      if (op==='redeem' && reserved[id]) { tickets++; reserved[id]=false; }
    }
    assert.ok(tickets>=1);
    return tickets>1;
  });
  return [failures.length,orders.length];
}
assert.deepEqual(oversells(['read','issueCached']),[4,6]);
assert.deepEqual(oversells(['issueLive']),[0,2]);
assert.deepEqual(oversells(['reserve','redeem']),[0,6]);
assert.deepEqual(oversells(['read','issueLive']),[0,6]);

// Exhaust all hidden targets. Compare priority with alternating discovery.
// One oracle call per distinct candidate. No pruning.
const plain=Array.from({length:256},(_,i)=>i);
const hinted=plain.filter(x=>(x&240)===240);
const unique=xs=>[...new Set(xs)];
const priority=unique([...hinted,...plain]);
const mixed=unique(plain.flatMap((x,i)=>i<hinted.length?[hinted[i],x]:[x]));
for (const order of [plain,priority,mixed]) {
  assert.equal(order.length,256);
  const calls=plain.map(x=>order.indexOf(x)+1);
  const mean=xs=>xs.reduce((a,b)=>a+b,0)/xs.length;
  const penalties=calls.map((n,i)=>n-i-1);
  assert.equal(mean(calls),128.5);
  console.log('valid mean, invalid mean, worst penalty',
    mean(calls.slice(240)),mean(calls.slice(0,240)),Math.max(...penalties));
}
