// Reuse the first-party ask tools' own completion handles. Never synthesize
// terminal keystrokes, relay provider consent, or answer arbitrary custom UI.
import { isObject } from "./protocol.ts";
import type { PendingDialog } from "./remote-ui.ts";
import { normalizeQuestions, validateFormAnswer, type FormAnswer } from "./interaction.ts";

const REGISTRY = Symbol.for("gentle-pi.desktop.ask-answer-handles/v1");
type Pick = {option:number} | {text:string};
type Entry = {handle:{toolCallId:string; answer(pick:Pick):boolean; answerQuestionnaire?(answer:FormAnswer):boolean}; finished():boolean};
type Lookup = (id:string) => Entry | undefined;
function lookup(id:string): Entry | undefined {
  const map = (globalThis as unknown as Record<symbol,unknown>)[REGISTRY];
  if (!(map instanceof Map)) return undefined;
  return map.get(id) as Entry | undefined;
}
function openHandle(id:string, get:Lookup): Entry | undefined {
  try {
    const entry = get(id);
    return entry && entry.handle.toolCallId === id && typeof entry.handle.answer === "function"
      && typeof entry.finished === "function" && !entry.finished() ? entry : undefined;
  } catch { return undefined; }
}
function resolve(value:unknown, get:Lookup): {dialog:PendingDialog;entry:Entry} | undefined {
  if (!isObject(value) || value.terminalOnly !== false || value.multi !== false ||
      !["choice","questionnaire"].includes(String(value.kind)) ||
      (value.kind === "choice" ? value.tool !== "ask_user_choice" : value.tool !== "ask_user_question") ||
      typeof value.toolCallId !== "string" || !value.toolCallId || value.toolCallId.length > 256 ||
      typeof value.openedAt !== "string" || !Number.isFinite(Date.parse(value.openedAt)) ||
      typeof value.question !== "string" || !value.question.trim() || value.question.length > 4000 ||
      !Array.isArray(value.questions) || value.questions.length !== 1 ||
      !Array.isArray(value.options) || value.options.length < 2 || value.options.length > 4) return undefined;
  const first = value.questions[0];
  if (!isObject(first) || first.multi !== false) return undefined;
  const options:string[] = [], descriptions:string[] = [];
  for (const option of value.options) {
    if (!isObject(option) || typeof option.label !== "string" || !option.label.trim() ||
        option.label.length > 1000 || /^(granted|declined)$/i.test(option.label.trim())) return undefined;
    options.push(option.label);
    descriptions.push(typeof option.description === "string" ? option.description.slice(0,2000) : "");
  }
  const entry = openHandle(value.toolCallId,get);
  if (!entry) return undefined;
  return {entry,dialog:{id:"ask:"+value.toolCallId+":"+value.openedAt,kind:"ask",title:value.question,
    message:"",options,descriptions,custom:value.custom === true && first.custom === true,cancellable:false}};
}
// Only a newer owner may explicitly admit an extended questionnaire. Never infer
// authorization from terminalOnly: it also covers provider consent.
function extended(value:unknown, get:Lookup): {dialog:PendingDialog;entry:Entry} | undefined {
  if (!isObject(value) || value.bridgeAnswerable !== true || value.kind !== "questionnaire" ||
      value.tool !== "ask_user_question" || typeof value.toolCallId !== "string" || !value.toolCallId ||
      value.toolCallId.length > 256 || typeof value.openedAt !== "string" ||
      !Number.isFinite(Date.parse(value.openedAt)) || !Array.isArray(value.questions)) return undefined;
  const entry = openHandle(value.toolCallId,get);
  if (!entry || typeof entry.handle.answerQuestionnaire !== "function") return undefined;
  const questions = normalizeQuestions(value.questions.map(q => {
    if (!isObject(q) || !Array.isArray(q.options)) return null;
    return {title:q.question, multi:q.multi, custom:q.custom,
      options:q.options.map(o=>isObject(o)?o.label:null),
      descriptions:q.options.map(o=>isObject(o)&&typeof o.description==="string"?o.description:"")};
  }));
  if (!questions || questions.some(q=>q.options.some(o=>/^(granted|declined)$/i.test(o.trim())))) return undefined;
  return {entry,dialog:{id:"ask:"+value.toolCallId+":"+value.openedAt,kind:"form",
    title:"Questionnaire",message:"",options:[],questions,cancellable:false}};
}
export function pendingShellQuestion(value:unknown,get:Lookup=lookup): PendingDialog | undefined {
  return resolve(value,get)?.dialog ?? extended(value,get)?.dialog;
}
export function replyShellQuestion(value:unknown,raw:string,get:Lookup=lookup): boolean {
  try {
    const pending = resolve(value,get);
    const request:unknown = JSON.parse(raw);
    if (!pending) {
      const form = extended(value,get);
      if (!form || !isObject(request) || request.id !== form.dialog.id || request.cancel !== undefined || !form.dialog.questions) return false;
      const answer = validateFormAnswer(request.value,form.dialog.questions);
      if (!answer || answer.answers.some(p=>p.text && /^(granted|declined)$/i.test(p.text.trim()))) return false;
      return form.entry.handle.answerQuestionnaire?.(answer) === true;
    }
    if (!pending || !isObject(request) || request.id !== pending.dialog.id || request.cancel !== undefined || !isObject(request.value)) return false;
    const pick = request.value;
    if (Object.keys(pick).length !== 1) return false;
    let answer:Pick;
    if (typeof pick.option === "number" && Number.isInteger(pick.option) && pick.option >= 0 && pick.option < pending.dialog.options.length) {
      answer = {option:pick.option};
    } else if (pending.dialog.custom && typeof pick.text === "string" && pick.text.trim() && pick.text.length <= 1500 &&
        !/^(granted|declined)$/i.test(pick.text.trim())) {
      answer = {text:pick.text};
    } else return false;
    return pending.entry.handle.answer(answer) === true;
  } catch { return false; }
}
