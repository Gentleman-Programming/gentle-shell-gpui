import { isObject } from "./protocol.ts";

/** A portable, declarative interaction. No executable UI or terminal keys cross the bridge. */
export interface FormQuestion {
  title: string;
  options: string[];
  descriptions: string[];
  multi: boolean;
  custom: boolean;
}
export interface FormPick { options: number[]; text?: string }
export interface FormAnswer { answers: FormPick[] }

function validText(v: unknown, max: number): v is string {
  return typeof v === "string" && v.trim().length > 0 && v.length <= max && !v.includes("\0");
}
export function normalizeQuestions(raw: unknown): FormQuestion[] | undefined {
  if (!Array.isArray(raw) || raw.length < 1 || raw.length > 8) return undefined;
  const questions: FormQuestion[] = [];
  for (const q of raw) {
    if (!isObject(q) || !validText(q.title, 4000) || !Array.isArray(q.options) ||
        q.options.length > 30 || !q.options.every(o => validText(o, 1000)) ||
        typeof q.multi !== "boolean" || typeof q.custom !== "boolean" ||
        (!q.options.length && (!q.custom || q.multi))) return undefined;
    const descriptions = q.descriptions === undefined ? [] : q.descriptions;
    if (!Array.isArray(descriptions) || descriptions.length > q.options.length ||
        !descriptions.every(d => typeof d === "string" && d.length <= 2000 && !d.includes("\0"))) return undefined;
    questions.push({title:q.title, options:[...q.options] as string[], descriptions:[...descriptions] as string[], multi:q.multi, custom:q.custom});
  }
  return Buffer.byteLength(JSON.stringify(questions)) <= 16000 ? questions : undefined;
}
export function validateFormAnswer(raw: unknown, questions: readonly FormQuestion[]): FormAnswer | undefined {
  if (!isObject(raw) || Object.keys(raw).length !== 1 || !Array.isArray(raw.answers) ||
      raw.answers.length !== questions.length) return undefined;
  const answers: FormPick[] = [];
  for (const [index, q] of questions.entries()) {
    const p = raw.answers[index];
    if (!isObject(p) || Object.keys(p).some(k => k !== "options" && k !== "text") ||
        !Array.isArray(p.options) || p.options.length > q.options.length ||
        !p.options.every(n => typeof n === "number" && Number.isInteger(n) && n >= 0 && n < q.options.length) ||
        new Set(p.options).size !== p.options.length) return undefined;
    if (p.text !== undefined && (!q.custom || !validText(p.text, 1500))) return undefined;
    if (!q.multi && p.options.length + Number(p.text !== undefined) !== 1) return undefined;
    answers.push({options:[...p.options].sort((a,b)=>a-b) as number[], ...(typeof p.text === "string" ? {text:p.text} : {})});
  }
  return Buffer.byteLength(JSON.stringify({answers})) <= 24000 ? {answers} : undefined;
}
