import assert from "node:assert/strict";
import {test} from "node:test";
import {RemoteDialogs, type DialogResult} from "../src/remote-ui.ts";
import {normalizeQuestions,validateFormAnswer} from "../src/interaction.ts";
import {pendingShellQuestion,replyShellQuestion} from "../src/shell-questions.ts";

const input = [{title:"Choose one",options:["A","B"],multi:false,custom:true},{title:"Choose many",options:["C","D"],multi:true,custom:true}];
const good = {answers:[{options:[1]},{options:[1,0],text:"extra"}]};
test("validates whole forms atomically and rejects malformed picks",()=>{
  const q=normalizeQuestions(input)!;
  assert.deepEqual(validateFormAnswer(good,q),{answers:[{options:[1]},{options:[0,1],text:"extra"}]});
  for(const value of [{answers:[{options:[1]}]},{answers:[{options:[0,1]},{options:[]}]},{answers:[{options:[0]},{options:[1,1]}]},{answers:[{options:[9]},{options:[]}]},{answers:[{options:[],text:" "},{options:[]}]}]) assert.equal(validateFormAnswer(value,q),undefined);
  assert.equal(normalizeQuestions([{title:"bad",options:[],multi:false,custom:false}]),undefined);
});
test("cooperative form is atomic, retains invalid requests, and cannot be answered twice",()=>{
  const replies:DialogResult[]=[];
  const dialogs=new RemoteDialogs(()=>true);
  dialogs.request({kind:"form",title:"Form",questions:input,complete:(r:DialogResult)=>replies.push(r)});
  const id=dialogs.pending!.id;
  assert.equal(dialogs.answer(JSON.stringify({id:"stale",value:good})),false);
  assert.equal(dialogs.answer(JSON.stringify({id,value:{answers:[]}})),false);
  assert.equal(dialogs.pending?.id,id);
  assert.equal(dialogs.answer(JSON.stringify({id,value:good})),true);
  assert.equal(dialogs.answer(JSON.stringify({id,value:good})),false);
  assert.equal(replies.length,1);
});
test("form abort cancels once",()=>{
  const replies:DialogResult[]=[]; const controller=new AbortController();
  const dialogs=new RemoteDialogs(()=>true);
  dialogs.request({kind:"form",title:"Form",questions:input,signal:controller.signal,complete:(r:DialogResult)=>replies.push(r)});
  controller.abort(); dialogs.cancel();
  assert.deepEqual(replies,[{status:"cancelled"}]);
});
test("first-party forms require explicit owner admission and a live extended handle",()=>{
  const value={kind:"questionnaire",tool:"ask_user_question",toolCallId:"c",openedAt:"2026-12-03T12:00:00Z",terminalOnly:true,questions:input.map(q=>({question:q.title,multi:q.multi,custom:q.custom,options:q.options.map(label=>({label}))}))};
  let done=false;
  const get=()=>({handle:{toolCallId:"c",answer:()=>false,answerQuestionnaire:()=>{done=true;return true;}},finished:()=>done});
  assert.equal(pendingShellQuestion(value,get),undefined);
  const safe={...value,bridgeAnswerable:true};
  const id=pendingShellQuestion(safe,get)!.id;
  assert.equal(replyShellQuestion(safe,JSON.stringify({id,value:good}),get),true);
  assert.equal(pendingShellQuestion(safe,get),undefined);
});

test("form descriptors respect transport budget",()=>{
  assert.equal(normalizeQuestions(Array.from({length:8},()=>({title:"x".repeat(4000),options:["a"],multi:false,custom:false}))),undefined);
});
