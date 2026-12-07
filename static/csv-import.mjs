// Reads a user's own pool CSV (the Question,Type,Reference,Answer format that pool uploads use)
// into pool records. Runs in the browser only.
import { TYPE_BY_LETTER, convertAlternatives } from "./rtf-import.mjs";
import { parseReference } from "./study-core.mjs";

const TYPES = new Map(Object.values(TYPE_BY_LETTER).map(type => [type.toLowerCase(), type]));
const COLUMNS = ["question", "type", "reference", "answer"];

// Excel often saves CSV as Windows-1252, so that is the fallback for bytes that are not UTF-8.
export function decodeCsv(buffer) {
  try {
    return new TextDecoder("utf-8", { fatal: true }).decode(buffer);
  } catch {
    return new TextDecoder("windows-1252").decode(buffer);
  }
}

// Splits CSV text into rows of fields; quoted fields may hold commas, newlines and "" quotes.
export function csvRows(text) {
  const rows = [];
  let row = [];
  let field = "";
  let quoted = false;
  const endRow = () => {
    row.push(field);
    if (row.length > 1 || row[0]) rows.push(row);
    row = [];
    field = "";
  };
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (quoted) {
      if (ch !== '"') field += ch;
      else if (text[i + 1] === '"') { field += '"'; i++; }
      else quoted = false;
    } else if (ch === '"' && !field) quoted = true;
    else if (ch === ",") { row.push(field); field = ""; }
    else if (ch === "\n" || ch === "\r") {
      if (ch === "\r" && text[i + 1] === "\n") i++;
      endRow();
    } else field += ch;
  }
  if (quoted) throw new Error("a quoted field is never closed.");
  if (field || row.length) endRow();
  return rows;
}

// Returns { questions, warnings } for the text of one file.
export function parseQuestionCsv(text) {
  const [header = [], ...rows] = csvRows(String(text).replace(/^﻿/u, ""));
  const names = header.map(name => name.trim().toLowerCase());
  const indexes = COLUMNS.map(name => names.indexOf(name));
  const missing = COLUMNS.filter((_, i) => indexes[i] === -1);
  if (missing.length) throw new Error(`missing CSV column: ${missing.join(", ")}.`);

  const questions = [];
  const warnings = [];
  rows.forEach((row, i) => {
    const [question, rawType, reference, answer] = indexes.map(index => (row[index] ?? "").trim());
    if (question.startsWith("LICENSE")) return;
    const type = TYPES.get(rawType.toLowerCase());
    if (!question || !reference || !answer) warnings.push(`Row ${i + 2}: empty field`);
    else if (!type) warnings.push(`Row ${i + 2}: unknown question type "${rawType}"`);
    else if (!parseReference(reference)) warnings.push(`Row ${i + 2}: unreadable reference "${reference}"`);
    else questions.push({ question, type, reference, answer: convertAlternatives(answer) });
  });
  return { questions, warnings };
}

function csvField(value) {
  const text = String(value ?? "");
  return /[",\r\n]/.test(text) ? `"${text.replace(/"/g, '""')}"` : text;
}

// The inverse of parseQuestionCsv: question sets as text in the pool upload layout, one row per
// question, in set order. Rows are CRLF-separated and the text starts with a byte order mark so
// Excel opens it as UTF-8.
export function formatQuestionCsv(sets) {
  const rows = [COLUMNS.map(name => name[0].toUpperCase() + name.slice(1)).join(",")];
  for (const set of sets) {
    for (const q of set) {
      rows.push([q.question, q.type || q.qtype || "General", q.reference, q.answer].map(csvField).join(","));
    }
  }
  return "\uFEFF" + rows.join("\r\n") + "\r\n";
}
