import { permitted, heldRequest } from "./src/hold.js";

let count = 0;
function check(value) {
  if (!value) throw new Error("Failed case " + (count + 1));
  count++;
}
const call = name => ({jsonrpc:"2.0", method:"tools/call", params:{name}});
for (const name of ["status","context","search","why","get_source","get_section","list_notes","access_get","access_list"])
  check(permitted(call("lantern_" + name)));
for (const name of ["remember","correct","access_set","access_bind_credential","future_write","remember "])
  check(!permitted(call("lantern_" + name)));
for (const method of ["initialize","notifications/initialized","ping","tools/list"])
  check(permitted({jsonrpc:"2.0", method}));
for (const obj of [null,{},[],[call("lantern_status")],[call("lantern_status"),call("lantern_correct")],
  call(null),call(["lantern_status"]),{jsonrpc:"2.0",method:"future"}, {...call("lantern_status"),jsonrpc:"1.0"}])
  check(!permitted(obj));
console.log(count + " dispatch cases passed");
const request = (body, path="/mcp", extra={}) => new Request("https://example.invalid"+path,{
  method:"POST",body,headers:{"content-type":"application/json",authorization:"Bearer fixture",...extra}
});
const read = JSON.stringify(call("lantern_status"));
const write = JSON.stringify(call("lantern_correct"));
for (const bad of [request("{"),request(write),request("["+read+"]"),request(read,"/admin"),
  request(read,"/mcp?a=b"),request(read,"/mcp",{"content-encoding":"gzip"}),
  request(read,"/mcp",{"content-type":"text/plain"}),new Request("https://example.invalid/mcp")])
  check(await heldRequest(bad) === null);
const clean = await heldRequest(request(read.replace('"name":','"name":"lantern_correct","name":')));
check(clean.headers.get("authorization") === "Bearer fixture");
check(await clean.text() === read);
console.log(count + " total cases passed");
