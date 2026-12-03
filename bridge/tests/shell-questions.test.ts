import assert from "node:assert/strict";
import { test } from "node:test";
import {pendingShellQuestion,replyShellQuestion} from "../src/shell-questions.ts";
function fixture() {
  const options=[{label:"First",description:"One"},{label:"Second",description:"Two"}];
  const question={kind:"choice",tool:"ask_user_choice",toolCallId:"call-1",openedAt:"2026-12-03T12:00:00Z",question:"Choose",options,questions:[{multi:false,custom:true}],multi:false,custom:true,terminalOnly:false};
  let done=false; const picks:unknown[]=[];
  const get=(id:string)=>id==="call-1"?{handle:{toolCallId:id,answer(pick:unknown){if(done)return false; done=true;picks.push(pick);return true;}},finished:()=>done}:undefined;
  const dialog=pendingShellQuestion(question,get)!;
  const reply=(value:unknown,id=dialog.id)=>replyShellQuestion(question,JSON.stringify({id,value}),get);
  return {question,get,dialog,reply,picks};
}
test("answers the live list once by index, preserving labels and descriptions",()=>{
  const f=fixture(); assert.deepEqual(f.dialog.options,["First","Second"]); assert.deepEqual(f.dialog.descriptions,["One","Two"]);
  assert.equal(f.reply({option:1}),true); assert.deepEqual(f.picks,[{option:1}]); assert.equal(f.reply({option:0}),false);
  assert.equal(pendingShellQuestion(f.question,f.get),undefined);
});
test("rejects stale, malformed, terminal-only, multi and consent requests",()=>{
  const f=fixture(); assert.equal(f.reply({option:0},"old"),false); assert.equal(f.reply({option:3}),false);
  assert.equal(f.reply({option:0,text:"x"}),false); assert.equal(f.reply({text:"granted"}),false);
  assert.equal(pendingShellQuestion({...f.question,terminalOnly:true},f.get),undefined);
  assert.equal(pendingShellQuestion({...f.question,multi:true},f.get),undefined);
  assert.equal(pendingShellQuestion({...f.question,questions:[{},{}]},f.get),undefined);
  assert.equal(pendingShellQuestion(f.question,()=>undefined),undefined);
  assert.equal(f.reply({text:"My answer"}),true);
});
test("does not invent free-text support",()=>{
  const f=fixture(); const q={...f.question,custom:false}; assert.equal(pendingShellQuestion(q,f.get)?.custom,false);
  assert.equal(replyShellQuestion(q,JSON.stringify({id:f.dialog.id,value:{text:"custom"}}),f.get),false);
});
