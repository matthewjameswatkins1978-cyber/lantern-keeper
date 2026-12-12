// Consumer-side verifier. No imports from the supplier or reference audit.
// The first argument of a row is the minimum positive count. The second
// is the maximum negative count. n is implicit in the frozen protocol.
import assert from 'node:assert/strict';
const looks=[4,8,16,32], rows=[[4,-1],[5,-1],[8,-1],[11,2]];
// Pascal table for the independent verifier.
const C=[[1n]];
for(let n=1;n<=80;n++) C.push(Array.from({length:n+1},(_,j)=>
  (C[n-1][j-1]??0n)+(C[n-1][j]??0n)));
const choose=(n,k)=>C[n][k]??0n;
let terms=0;
function local(i) {
  const n=looks[i], den=choose(80,n);
  let a=0n,b=0n,yes=n+1,no=-1;
  for(let x=0;x<=n;x++){
    if((den-a)*80n<=den) yes=Math.min(yes,x);
    a+=choose(16,x)*choose(64,n-x);
    b+=choose(17,x)*choose(63,n-x);
    if(b*80n<=den) no=x;
    terms+=2;
  }
  return [yes,no];
}
const rebuilt=looks.map((_,i)=>local(i));
assert.deepEqual(rebuilt,rows);
console.log('local terms',terms);
// Evaluate crossing mass using a sequential urn, no hypergeometric tails.
// Scale all probabilities by the falling factorial at the current step.
function crossing(t,K) {
  let active=[1n], den=1n, pos=0n, neg=0n;
  for(let n=1;n<=32;n++){
    const prev=active, left=BigInt(81-n);
    den*=left; pos*=left; neg*=left;
    active=Array.from({length:n+1},(_,x)=>
      (prev[x-1]??0n)*BigInt(K-x+1)+(prev[x]??0n)*BigInt(80-K-(n-1-x)));
    const i=looks.indexOf(n);
    if(i<0) continue;
    const [a,b]=t[i];
    for(let x=0;x<=n;x++){
      if(x>=a) pos+=active[x]; else if(x<=b) neg+=active[x]; else continue;
      active[x]=0n;
    }
    assert.equal(active.reduce((a,b)=>a+b,0n)+pos+neg,den);
  }
  return {pos,neg,den};
}
function sound(t,parts=1){
  if(!Array.isArray(t)||t.length!==4||!Number.isSafeInteger(parts)||parts<1) return false;
  for(let i=0;i<4;i++){
    const r=t[i];
    if(!Array.isArray(r)||r.length!==2||!r.every(Number.isInteger)||
      r[0]<=r[1]||r[1]<-1||r[0]>looks[i]+1) return false;
  }
  const l=crossing(t,16),h=crossing(t,17);
  return l.pos*40n*BigInt(parts)<=l.den && h.neg*40n*BigInt(parts)<=h.den;
}
assert.ok(sound(rows));
assert.ok(!sound(rows,2));
assert.ok(!sound([[1,-1],...rows.slice(1)]));
const silent=looks.map(n=>[n+1,-1]);
assert.ok(sound(silent));
assert.notDeepEqual(silent,rebuilt); // soundness alone admits total abstention
const probabilities=Array.from({length:81},(_,k)=>crossing(rows,k));
for(let i=1;i<=80;i++){
  assert.ok(probabilities[i].pos>=probabilities[i-1].pos);
  assert.ok(probabilities[i].neg<=probabilities[i-1].neg);
}
const rate=Math.max(...probabilities.map((r,k)=>Number(k<=16?r.pos:r.neg)/Number(r.den)));
console.log('single, independent pair, shared duplicate',rate,1-(1-rate)**2,rate);
assert.ok(rate<.025 && 1-(1-rate)**2>.025);
// Price only a small neighborhood of the existing thresholds. Preserve
// polarity at representative alternatives, and split a family budget
// conservatively without assuming independence.
const candidates=[];
for(let mask=0;mask<32;mask++){
  const t=rows.map(([a,b],i)=>[a+((mask>>i)&1),b-(i===3?(mask>>4):0)]);
  if(!sound(t,2)) continue;
  const alt=crossing(t,40), low=crossing(t,0);
  if(low.neg!==low.den || alt.pos*10n<9n*alt.den) continue;
  candidates.push({t,p:alt.pos});
}
assert.ok(candidates.length);
candidates.sort((a,b)=>a.p>b.p?-1:a.p<b.p?1:0);
const pair=candidates[0].t;
console.log('feasible, selected, P(use | 40)',candidates.length,pair,
  Number(candidates[0].p)/Number(probabilities[40].den));
for(let k=0;k<=80;k++){
  const r=crossing(pair,k);
  assert.ok((k<=16?r.pos:r.neg)*80n<=r.den);
}
// Same decision duplicated vs multiple distinct decisions is consequential.
// The frozen protocol assumptions must still be checked outside this model.
