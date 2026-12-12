// Discover guards from outcomes. No guard identifiers or domain labels as features.
import assert from 'node:assert/strict';

function* weave(a,b,p=[]) {
  if (!a && !b) yield p;
  if (a) yield* weave(a-1,b,[...p,0]);
  if (b) yield* weave(a,b-1,[...p,1]);
}
const schedules=[...weave(3,3)];
// Three events per invocation: inspect, publish, audit. A failed guard
// halts this invocation only. An audit cannot retract an emitted result.
function check(rule,{state,ops,order,allowed}) {
  const x=state.slice(), phase=[0,0], stopped=[false,false], log=[];
  for (const i of order) {
    const t=phase[i]++, op=ops[i];
    if (stopped[i]) continue;
    if (rule.some(([site,j])=>site===t && x[j]<=0)) stopped[i]=true;
    if (t!==1 || stopped[i]) continue;
    if (!allowed(log,op)) return 'unsafe';
    log.push(op);
    op.delta.forEach((d,j)=>x[j]+=d);
  }
  // Require every declined call to have been impossible at publication.
  // Reconstruct independently from the successful calls in schedule order.
  return log;
}
function verdict(rule,c) {
  const got=check(rule,c);
  if (got==='unsafe') return got;
  const counts=[0,0], expected=[];
  for (const i of c.order) {
    if (++counts[i]===2 && c.allowed(expected,c.ops[i])) expected.push(c.ops[i]);
  }
  return got.length===expected.length && got.every((x,i)=>x===expected[i]) ? 'ok':'stalled';
}
function cases(states,op,allowed) {
  return states.flatMap(state=>schedules.map(order=>({
    state,order,ops:[op,op],allowed:log=>allowed(state,log)
  })));
}
const bits=n=>Array.from({length:2**n},(_,i)=>Array.from({length:n},(_,j)=>(i>>j)&1));
function discover(pool) {
  const n=pool[0].state.length;
  const atoms=[0,1,2].flatMap(t=>Array.from({length:n},(_,j)=>[t,j]));
  const rules=[[],...atoms.map(a=>[a]),...atoms.flatMap((a,i)=>atoms.slice(i+1).map(b=>[a,b]))];
  const witnesses=[];
  for (const r of rules) {
    if (witnesses.some(c=>verdict(r,c)!=='ok')) continue;
    const bad=pool.find(c=>verdict(r,c)!=='ok');
    if (!bad) return {rule:r,witnesses};
    witnesses.push(bad);
  }
  throw Error('no repair in grammar');
}
// Decoy instrumentation tracks stock in ordinary single-client traces.
const take={delta:[0,-1,1]};
const stock=cases(bits(3),take,([,initial],log)=>log.length<initial);
const biased=stock.filter(c=>c.state[0]===c.state[1] && c.order.join('')==='000111')
  .map(c=>({...c,order:[0,0,0]}));
const pair={delta:[-1,1,-1,0]};
const binary=cases(bits(4),pair,([a,,b],log)=>log.length<Math.min(a,b));
// Binary capacities conceal a misplaced first check because the second
// bottleneck serializes both calls. Break the tie with unequal capacities.
console.log('binary-only',JSON.stringify(discover(binary).rule));
const combined=binary.concat(cases([[2,0,1,0],[1,0,2,0]],pair,
  ([a,,b],log)=>log.length<Math.min(a,b)));
const incidental=discover(biased), one=discover(stock), two=discover(combined);
const errors=(r,pool)=>['unsafe','stalled'].map(y=>pool.filter(c=>verdict(r,c)===y).length);
for (const result of [incidental,one,two]) {
  console.log('rule, counterexamples',JSON.stringify(result.rule),result.witnesses.length);
}
console.log('biased rule on stock',errors(incidental.rule,stock));
assert.ok(errors(incidental.rule,stock).every(n=>n>0));
assert.deepEqual(errors([[1,0]],binary),[binary.filter(c=>c.state[0]&&!c.state[2]).length,0]);
assert.deepEqual(errors([[1,0],[1,2],[1,3]],combined).map(Boolean),[false,true]);

// Fit a shared relation from the two synthesized masks. Neither the
// sign nor event index is fixed by the learner.
const hypotheses=[];
for (const site of [0,1,2]) for (const signs of bits(3)) {
  const project=op=>op.delta.flatMap((d,j)=>signs[Math.sign(d)+1]?[[site,j]]:[]);
  if ([[take,one],[pair,two]].every(([op,r])=>JSON.stringify(project(op))===JSON.stringify(r.rule)))
    hypotheses.push(project);
}
assert.equal(hypotheses.length,1);
const project=hypotheses[0];
// Held-out lifecycle oracle uses event history, not register arithmetic.
// 0 issued, 1 free, 2 pending. One initial seat or one initial booking.
const book={delta:[0,-1,1]}, redeem={delta:[1,0,-1]}, cancel={delta:[0,1,-1]};
let tested=0;
for (const initial of ['free','pending','issued']) {
  for (const a of [book,redeem,cancel]) for (const b of [book,redeem,cancel]) {
    for (const order of schedules) {
      const ops=[a,b], state=['issued','free','pending'].map(x=>Number(x===initial));
      const allowed=(log,op)=>{
        const last=log.at(-1);
        const status=!last?initial:last===book?'pending':last===cancel?'free':'issued';
        return op===book?status==='free':status==='pending';
      };
      // Insert per-invocation inferred predicates by expanding the schedule
      // into individual publication decisions.
      const x=state.slice(), log=[], phase=[0,0];
      for (const i of order) {
        const op=ops[i], t=phase[i]++;
        const guards=project(op);
        assert.ok(guards.every(([site])=>site===1));
        if (t!==1) continue;
        const accept=guards.every(([,j])=>x[j]>0);
        assert.equal(accept,allowed(log,op));
        if (accept) {
          log.push(op);
          op.delta.forEach((d,j)=>x[j]+=d);
        }
      }
      tested++;
    }
  }
}
console.log('lifecycle schedules',tested);
// Counterexample outside the grammar: a stale ticket for a previous
// generation sees a positive pending count after cancellation and rebook.
const rebooked=[0,0,1];
let owner='old';
for (const op of [cancel,book]) {
  assert.ok(project(op).every(([,j])=>rebooked[j]>0));
  op.delta.forEach((d,j)=>rebooked[j]+=d);
  owner=op===cancel?null:'new';
}
const accepts=id=>project(redeem).every(([,j])=>rebooked[j]>0);
const mismatches=['old','new'].filter(id=>accepts(id)!==(owner===id));
assert.deepEqual(mismatches,['old']);
console.log('false accepts after rebooking',mismatches);

// A fork/join dataflow machine. Independent oracle enumerates complete
// legal firing prefixes, including either ordering of the branches.
const machine={F:[-1,1,1,0,0],L:[0,-1,0,1,0],R:[0,0,-1,0,1],J:[0,0,0,-1,-1]};
const legal=['FLRJ','FRLJ'];
let checks=0;
function replay(x,prefix,depth) {
  if (!depth) return;
  for (const [name,delta] of Object.entries(machine)) {
    const fires=project({delta}).every(([,j])=>x[j]>0);
    assert.equal(fires,legal.some(word=>word.startsWith(prefix+name)));
    checks++;
    replay(fires?x.map((v,j)=>v+delta[j]):x,fires?prefix+name:prefix,depth-1);
  }
}
replay([1,0,0,0,0],'',6);
console.log('fork/join decisions',checks);
