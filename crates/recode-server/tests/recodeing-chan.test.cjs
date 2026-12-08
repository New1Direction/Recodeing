const test = require("node:test");
const assert = require("node:assert/strict");
const {fresh,observe,status,snapshot,clean} = require("../ui/recodeing-chan.js");
const event = (subtype, fields={}) => ({type:"system",subtype,...fields});
const tool = (id,name) => event("tool_started",{tool_use_id:id,name});
const result = (id,is_error=false) => ({type:"user",message:{content:[{type:"tool_result",tool_use_id:id,is_error,content:"private output"}]}});
test("real lifecycle, parallel tools and known context",()=>{
  const s=fresh(0);
  observe(s,event("init"),1);
  observe(s,tool("a","read_file"),2); observe(s,tool("b","edit_file"),3);
  assert.equal(snapshot(s,3).pose,"coding");
  observe(s,result("b"),4); assert.equal(snapshot(s,4).pose,"reading");
  observe(s,result("a"),5); assert.equal(snapshot(s,5).pose,"thinking");
  observe(s,event("meter",{context_used:4000,context_window:8000,total_cost_usd:0.012}),6);
  assert.deepEqual(snapshot(s,6),{pose:"thinking",used:4000,window:8000,cost:0.012});
  observe(s,event("turn_finished",{stop_reason:"end_turn"}),7);
  observe(s,event("idle"),8); status(s,"Ready",9); assert.equal(snapshot(s,9).pose,"done");
  assert.equal(snapshot(s,5008).pose,"idle"); assert.equal(snapshot(s,95009).pose,"sleep");
});
test("unknown meter never becomes zero; nested events do not settle main turn",()=>{
  const s=fresh(0); observe(s,event("init"),0);
  observe(s,event("meter",{context_used:42,context_window:100,total_cost_usd:0}),1);
  observe(s,event("meter",{context_used:null,context_window:null,total_cost_usd:null}),2);
  observe(s,event("turn_failed",{parent_tool_use_id:"helper"}),3);
  assert.deepEqual(snapshot(s,3),{pose:"thinking",used:null,window:null,cost:null});
  assert.deepEqual(clean({pose:"<script>",used:-1,window:Infinity,cost:NaN,secret:"x"}),{pose:"offline",used:null,window:null,cost:null});
});
test("approval is not granted by a tool event, stale closure is ignored",()=>{
  const s=fresh(0);observe(s,event("init"),0);observe(s,event("ask",{id:"ask1"}),1);
  observe(s,tool("parallel","read_file"),2);assert.equal(snapshot(s,2).pose,"waiting");
  observe(s,event("ask_closed",{id:"stale"}),3);assert.equal(snapshot(s,3).pose,"waiting");
  observe(s,event("ask_closed",{id:"ask1"}),4);assert.equal(snapshot(s,4).pose,"reading");
});
test("blocked or failed tool is a temporary reaction, cancellation is not success",()=>{
  const s=fresh(0);observe(s,event("init"),0);observe(s,tool("a","execute_command"),1);
  observe(s,result("a",true),2);assert.equal(snapshot(s,2).pose,"error");
  assert.equal(snapshot(s,2203).pose,"thinking");
  observe(s,event("turn_finished",{stop_reason:"cancelled"}),3000);
  assert.equal(snapshot(s,3000).pose,"stopped");
  status(s,"Disconnected",3001);assert.equal(snapshot(s,8001).pose,"offline");
});
test("new session clears prior spend and terminal reaction; no empty-run celebration",()=>{
  const s=fresh(0);observe(s,event("init"),0);observe(s,event("meter",{context_used:12,context_window:100,total_cost_usd:2}),1);
  observe(s,event("turn_failed"),2);status(s,"Starting new session",3);
  assert.deepEqual(snapshot(s,3),{pose:"offline",used:null,window:null,cost:null});
  observe(s,{type:"result",is_error:false,subtype:"success"},4);assert.equal(snapshot(s,4).pose,"offline");
});
test("IDs and raw message contents never appear in the desktop snapshot",()=>{
  const s=fresh(0);observe(s,event("init"),0);
  observe(s,event("tool_started",{tool_use_id:"private-id",name:"unknown-tool",input:{secret:"secret"}}),1);
  assert.deepEqual(snapshot(s,1),{pose:"running",used:null,window:null,cost:null});
});
test("opening mid-approval preserves waiting until the agent resumes",()=>{
  const s=fresh(0);status(s,"Needs attention",1);assert.equal(snapshot(s,1).pose,"waiting");
  observe(s,event("ask_closed",{id:"previously unseen"}),2);assert.equal(snapshot(s,2).pose,"thinking");
  status(s,"Needs attention",3);status(s,"Working",4);assert.equal(snapshot(s,4).pose,"thinking");
});
