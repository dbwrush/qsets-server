// Page values arrive as data attributes on <body>; the CSP does not allow inline scripts.
window.QSETS_CSRF = document.body.dataset.csrf;

// API helper with CSRF support
async function api(url, options = {}) {
  const headers = Object.assign({}, options.headers || {});
  if (window.QSETS_CSRF) {
    headers["x-csrf-token"] = window.QSETS_CSRF;
  }
  const res = await fetch(url, Object.assign({}, options, { headers }));
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.error || data.message || "Request failed");
  return data;
}

// Matches MAX_SETS_PER_REQUEST on the server and the numSets input's max.
const MAX_SETS = 20;

// State
let selectedPoolId = null;
let availablePools = [];
let availableBooks = [];
let generatedSets = [];
let generatedRoundNames = [];
let lastSelectedBookFilters = [];
let generatedPool = null;
let customValid = false;
let customAvailable = null;
let validationVersion = 0;
let validationTimer;
let generating = false;
// A question set kept on this device is chosen instead of a server pool; it is read, checked and
// turned into sets here in the browser, with no request to the server.
let localPoolData = null;
const localModules = () => Promise.all([
  import("/static/generator-core.mjs?v=local-1"),
  import("/static/local-store.mjs?v=local-1"),
]);

// One-letter question type codes; shared by the on-screen sets and the RTF export.
const TYPE_ABBREV = { "According-To": "A", General: "G", "In-What-Book-and-Chapter": "I", Quote: "Q", Reference: "R", Situation: "S", Context: "X", Verse: "V" };

function typeCode(type) {
  return TYPE_ABBREV[type] || "G";
}

// Wizard navigation
const STEP_ORDER = ["step-1", "step-2", "step-3", "results"];

function showStep(id) {
  document.querySelectorAll(".wizard-step").forEach(el => el.classList.remove("active"));
  const target = document.getElementById(id);
  if (target) target.classList.add("active");

  // Mark earlier steps done and this one current in the progress indicator.
  const current = STEP_ORDER.indexOf(id);
  document.querySelectorAll(".stepper li").forEach(li => {
    const index = STEP_ORDER.indexOf(li.dataset.step);
    li.classList.toggle("done", index < current);
    if (index === current) li.setAttribute("aria-current", "step");
    else li.removeAttribute("aria-current");
  });
}

// Init
async function initializeGenerator() {
  document.getElementById("printSets")?.addEventListener("click", () => window.print());
  document.getElementById("downloadRTF")?.addEventListener("click", downloadRTF);
  document.getElementById("downloadCSV")?.addEventListener("click", downloadCSV);
  document.getElementById("downloadJSON")?.addEventListener("click", downloadJSON);
  document.getElementById("showAnswers")?.addEventListener("change", toggleAnswers);

  document.getElementById("backToStep1")?.addEventListener("click", () => showStep("step-1"));
  document.getElementById("nextToStep3")?.addEventListener("click", () => {
    showStep("step-3");
    syncCustomMode();
  });
  document.getElementById("backToStep2")?.addEventListener("click", () => showStep("step-2"));
  document.getElementById("backToStep3")?.addEventListener("click", () => showStep("step-3"));
  document.getElementById("startOver")?.addEventListener("click", () => {
    window.scrollTo({ top: 0 });
    document.querySelector('input[name="questionType"][value="situation"]').checked = true;
    applyPoolTypes();
    syncCustomMode();
    showStep("step-1");
  });

  document.querySelector('input[name="questionType"][value="situation"]').checked = true;
  document.getElementById("customCounts").addEventListener("input", updateCustomTotal);
  document.getElementById("bookSelection").addEventListener("input", invalidateCustomSelection);
  document.getElementById("bookSelection").addEventListener("change", invalidateCustomSelection);
  document.querySelectorAll('input[name="questionType"]').forEach(input => {
    input.addEventListener("change", syncCustomMode);
  });
  syncCustomMode();

  await loadPools();
}

if (document.readyState === "loading") {
  document.addEventListener("DOMContentLoaded", initializeGenerator);
} else {
  void initializeGenerator();
}

// ── Pool Selection (table) ──
async function loadPools() {
  const section = document.getElementById("pool-section");
  let html = "";
  try {
    const data = await api("/api/pools");
    availablePools = data.pools || [];
    if (availablePools.length === 0) {
      html += '<p class="msg-info">No pools available.</p>';
    } else {
      html += `<table class="data-table">
      <thead><tr><th>Pool Name</th><th>Tier</th></tr></thead><tbody>`;
      availablePools.forEach(pool => {
        html += `<tr class="clickable" data-pool-id="${pool.id}">
        <td>${escapeHtml(pool.name)}</td>
        <td>${escapeHtml(pool.tier_name)}</td>
      </tr>`;
      });
      html += "</tbody></table>";
    }
  } catch (err) {
    html += `<p class="msg-error">Failed to load pools: ${escapeHtml(err.message)}</p>`;
  }

  let own = [];
  try {
    const [, store] = await localModules();
    own = await store.createStore().list();
  } catch { /* storage unavailable: only server pools are offered */ }
  if (own.length) {
    html += `<h3 class="local-heading">On this device</h3>
      <p class="msg-info">Question sets you added yourself. They stay in this browser.</p>
      <table class="data-table"><thead><tr><th>Name</th><th>Questions</th></tr></thead><tbody>`;
    own.forEach(set => {
      html += `<tr class="clickable" data-local-id="${escapeHtml(set.id)}">
        <td>${escapeHtml(set.name)}</td><td>${set.questions}</td></tr>`;
    });
    html += "</tbody></table>";
  }
  html += '<p class="msg-info local-link"><a href="/files">Add your own question sets</a></p>';
  section.innerHTML = html;
  section.querySelectorAll("tr.clickable").forEach(row => {
    row.addEventListener("click", () => selectPool(row));
  });
}

function selectPool(row) {
  document.querySelectorAll("#pool-section tr").forEach(r => r.classList.remove("row-selected"));
  row.classList.add("row-selected");
  const localId = row.dataset.localId;
  selectedPoolId = localId ? null : parseInt(row.dataset.poolId);
  localPoolData = null;
  customAvailable = null;
  customValid = false;
  validationVersion++;
  if (localId) { void selectLocalPool(localId); return; }
  applyPoolTypes();
  updateGenerateButton();
  void loadPoolBooks(selectedPoolId);
}

async function selectLocalPool(id) {
  const container = document.getElementById("bookSelection");
  container.innerHTML = '<p class="msg-info">Loading books…</p>';
  try {
    const [, store] = await localModules();
    localPoolData = await store.createStore().pool(id);
    availableBooks = localPoolData.books;
    applyPoolTypes();
    updateGenerateButton();
    if (!availableBooks.length) {
      container.innerHTML = '<p class="msg-info">No references found in this question set.</p>';
      return;
    }
    renderBookSelection(availableBooks);
    showStep("step-2");
  } catch (err) {
    container.innerHTML = `<p class="msg-error">Failed to load books: ${escapeHtml(err.message)}</p>`;
  }
}

// ── Book Selection (table) ──
async function loadPoolBooks(poolId) {
  const container = document.getElementById("bookSelection");
  container.innerHTML = '<p class="msg-info">Loading books…</p>';
  try {
    const data = await api(`/api/pools/${poolId}/books`);
    availableBooks = data.books || [];

    if (availableBooks.length === 0) {
      container.innerHTML = '<p class="msg-info">No references found in this pool.</p>';
      return;
    }

    renderBookSelection(availableBooks);
    showStep("step-2");
  } catch (err) {
    container.innerHTML = `<p class="msg-error">Failed to load books: ${escapeHtml(err.message)}</p>`;
  }
}

function renderBookSelection(books) {
  const container = document.getElementById("bookSelection");
  let html = `<table class="data-table">
    <thead><tr><th></th><th>Book</th><th>Available</th><th>From</th><th>To</th></tr></thead><tbody>`;

  books.forEach((book, idx) => {
    html += `<tr data-book-index="${idx}">
      <td><input type="checkbox" class="book-enabled" checked /></td>
      <td>${escapeHtml(book.name)}</td>
      <td>${book.min_chapter}–${book.max_chapter}</td>
      <td><input type="number" class="chapter-start" min="${book.min_chapter}" max="${book.max_chapter}" value="${book.min_chapter}" /></td>
      <td><input type="number" class="chapter-end" min="${book.min_chapter}" max="${book.max_chapter}" value="${book.max_chapter}" /></td>
    </tr>`;
  });

  html += "</tbody></table>";
  container.innerHTML = html;

  container.querySelectorAll("tbody tr").forEach(row => {
    const enabled = row.querySelector(".book-enabled");
    const start = row.querySelector(".chapter-start");
    const end = row.querySelector(".chapter-end");
    if (!enabled || !start || !end) return;

    const syncDisabled = () => { start.disabled = end.disabled = !enabled.checked; };
    const syncBounds = () => { if (Number(start.value) > Number(end.value)) end.value = start.value; };

    enabled.addEventListener("change", syncDisabled);
    start.addEventListener("change", syncBounds);
    end.addEventListener("change", syncBounds);
    syncDisabled();
  });
}

function selectedBookFilters() {
  const rows = document.querySelectorAll("#bookSelection tbody tr");
  const filters = [];
  rows.forEach(row => {
    const enabled = row.querySelector(".book-enabled");
    if (!enabled?.checked) return;
    const idx = Number(row.dataset.bookIndex);
    const book = availableBooks[idx];
    if (!book) return;
    const s = Number(row.querySelector(".chapter-start")?.value);
    const e = Number(row.querySelector(".chapter-end")?.value);
    if (!s || !e) return;
    filters.push({ name: book.name, start_chapter: Math.min(s, e), end_chapter: Math.max(s, e) });
  });
  return filters;
}

// ── Question types the selected pool offers ──
// The server keeps a count per type for each pool. A pool with no record (an empty object)
// is treated as offering everything, so nothing is grayed out on a guess.
function selectedPoolTypes() {
  const counts = localPoolData ? localPoolData.type_counts
    : availablePools.find(pool => pool.id === selectedPoolId)?.type_counts;
  return counts && Object.keys(counts).length ? counts : null;
}

function setModeAvailable(value, available, reason) {
  const input = document.querySelector(`input[name="questionType"][value="${value}"]`);
  input.disabled = !available;
  const label = input.closest("label");
  label.classList.toggle("unavailable", !available);
  label.title = available ? "" : reason;
}

// Standard sets open with one Situation or one In-What-Book-and-Chapter question, depending on the
// year. Offer whichever the pool has, pick it for the user, and gray out the other. Custom is
// always available, but types the pool lacks are grayed out there.
function applyPoolTypes() {
  const counts = selectedPoolTypes();
  const has = type => !counts || (counts[type] || 0) > 0;
  const situation = has("Situation");
  const inWhatBook = has("In-What-Book-and-Chapter");
  setModeAvailable("situation", situation, "This pool has no Situation questions.");
  setModeAvailable("inWhatBook", inWhatBook, "This pool has no In What Book & Chapter questions.");
  const checked = document.querySelector('input[name="questionType"]:checked');
  if (!checked || checked.disabled) {
    const fallback = situation ? "situation" : inWhatBook ? "inWhatBook" : "custom";
    document.querySelector(`input[name="questionType"][value="${fallback}"]`).checked = true;
  }
  document.querySelectorAll("#customCounts input").forEach(input => {
    const unavailable = !has(input.dataset.questionType);
    input.disabled = unavailable;
    if (unavailable) input.value = "0";
    const group = input.closest(".form-group");
    group.classList.toggle("unavailable", unavailable);
    group.title = unavailable ? "This pool has no questions of this type." : "";
  });
  syncCustomMode();
}

// ── Generation ──
function syncCustomMode() {
  const custom = document.querySelector('input[name="questionType"]:checked')?.value === "custom";
  const options = document.getElementById("customOptions");
  options.hidden = !custom;
  options.disabled = !custom;
  document.getElementById("generateStatus").textContent = "";
  if (custom) updateCustomTotal();
  else {
    validationVersion++;
    clearTimeout(validationTimer);
    updateGenerateButton();
  }
}

function updateGenerateButton() {
  const custom = document.querySelector('input[name="questionType"]:checked')?.value === "custom";
  document.getElementById("generateBtn").disabled = generating || (custom && !customValid);
}

function showGenerationError(message) {
  document.getElementById("generationErrorMessage").textContent = message;
  const dialog = document.getElementById("generationError");
  if (!dialog.open) dialog.showModal();
}

function invalidateCustomSelection() {
  customAvailable = null;
  customValid = false;
  validationVersion++;
  updateCustomTotal();
}

function renderCustomAvailability() {
  document.querySelectorAll("#customCounts input").forEach(input => {
    const requested = Number(input.value);
    const available = customAvailable?.[input.dataset.questionType];
    const invalid = input.value === "" || !Number.isSafeInteger(requested) || requested < 0;
    const tooMany = available !== undefined && requested > available;
    const warning = document.getElementById(input.getAttribute("aria-describedby"));
    input.setAttribute("aria-invalid", String(invalid || tooMany));
    warning.classList.toggle("over-limit", invalid || tooMany);
    warning.textContent = invalid ? "Enter a whole number of 0 or more."
      : `${requested} requested / ${available === undefined ? "checking availability" : `${available} available`}${tooMany ? " - not enough questions" : ""}`;
  });
}

function selectedCustomCounts() {
  const counts = {};
  let total = 0;
  document.querySelectorAll("#customCounts input").forEach(input => {
    const count = Number(input.value);
    if (input.value === "" || !Number.isSafeInteger(count) || count < 0) {
      throw new Error(`${input.dataset.questionType.replace(/-/g, " ")} count must be a whole number of 0 or more.`);
    }
    counts[input.dataset.questionType] = count;
    total += count;
  });
  if (!Number.isSafeInteger(total)) throw new Error("Custom question total is too large.");
  return { counts, total };
}

function updateCustomTotal() {
  const validation = document.getElementById("customValidation");
  const version = ++validationVersion;
  clearTimeout(validationTimer);
  customValid = false;
  updateGenerateButton();
  renderCustomAvailability();
  if (document.querySelector('input[name="questionType"]:checked')?.value !== "custom") return;
  try {
    const { counts, total } = selectedCustomCounts();
    const books = selectedBookFilters();
    if ((!selectedPoolId && !localPoolData) || !books.length) throw new Error("Select at least one book.");
    validation.textContent = "Checking counts and chapter limits...";
    validationTimer = setTimeout(async () => {
      try {
        const data = localPoolData
          ? (await localModules())[0].validateCustom(localPoolData.questions, counts, books)
          : await api("/api/generate/validate", {
            method: "POST",
            headers: { "content-type": "application/json" },
            body: JSON.stringify({
              pool_id: selectedPoolId, question_type: "custom", count: total,
              custom_counts: counts, books,
            }),
          });
        if (version !== validationVersion) return;
        customAvailable = data.available;
        customValid = data.valid === true;
        renderCustomAvailability();
        validation.textContent = total === 0 ? "" : customValid ? "This configuration can be generated." : data.error;
        updateGenerateButton();
      } catch (err) {
        if (version !== validationVersion) return;
        validation.textContent = `Unable to check availability: ${err.message}`;
        showGenerationError(validation.textContent);
        updateGenerateButton();
      }
    }, 200);
  } catch (err) {
    validation.textContent = err.message;
  }
}

document.getElementById("generateBtn")?.addEventListener("click", async () => {
  if (!selectedPoolId && !localPoolData) { showGenerationError("Select a pool first."); return; }

  const books = selectedBookFilters();
  if (books.length === 0) { showGenerationError("Select at least one book."); return; }

  const numSets = Math.min(MAX_SETS, Math.max(1, parseInt(document.getElementById("numSets").value) || 1));
  const mode = document.querySelector('input[name="questionType"]:checked')?.value;
  const seedInput = document.getElementById("seedInput").value;
  const seed = seedInput ? Number(seedInput) : null;
  if (seed !== null && !(Number.isSafeInteger(seed) && seed >= 0)) {
    showGenerationError("Seed must be a whole number of 0 or more.");
    return;
  }

  const status = document.getElementById("generateStatus");
  if (!(await window.qsetsPoolNotice(availablePools.find(p => p.id === selectedPoolId)))) return;
  generating = true;
  updateGenerateButton();
  status.textContent = "Generating…";

  try {
    let count = 20;
    let customCounts;
    if (mode === "custom") {
      if (!customValid) throw new Error("Check the custom counts and chapter limits before generating.");
      const custom = selectedCustomCounts();
      if (custom.total === 0) throw new Error("Custom mode requires at least one question.");
      customCounts = custom.counts;
      count = custom.total;
    }
    const prefix = document.getElementById("setNamePrefix")?.value || "SET #";

    // One request for every set; the server derives set i's seed as seed + i. A question set kept
    // on this device is turned into sets right here instead.
    const data = localPoolData
      ? {
        sets: (await localModules())[0].generateSets(localPoolData.questions, {
          mode: mode === "custom" ? "custom" : "standard",
          situation: mode === "situation", counts: customCounts, seed, sets: numSets, books,
        }),
        pool: { name: localPoolData.name, label: `${localPoolData.name} (this device)`, print_message: "" },
      }
      : await api("/api/generate", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          pool_id: selectedPoolId,
          question_type: mode === "custom" ? "custom" : "standard",
          count,
          situation: mode === "situation",
          custom_counts: customCounts,
          seed,
          books,
          sets: numSets,
        }),
      });
    const sets = data.sets || [];
    const names = sets.map((_, i) => `${prefix}${i + 1}`);
    if (data.pool) generatedPool = data.pool;

    generatedSets = sets;
    generatedRoundNames = names;
    lastSelectedBookFilters = books;
    displayResults(sets, prefix);
    status.textContent = "";
  } catch (err) {
    status.textContent = "";
    showGenerationError(err.message);
  } finally {
    generating = false;
    updateGenerateButton();
  }
});

function poolSourceLabel() {
  if (!generatedPool) return "";
  return generatedPool.label || `${generatedPool.name} (${generatedPool.tier_name} tier)`;
}

function displayResults(sets, prefix) {
  const container = document.getElementById("setResults");
  const source = poolSourceLabel();
  const passages = generateSectionTag(lastSelectedBookFilters);
  const html = sets.map((set, si) => {
    const label = `${prefix}${si + 1}`;
    const qs = set.map((q, qi) => {
      const type = q.type || q.qtype || "General";
      return `
      <li class="question-item">
        <span class="question-num">${qi + 1}</span>
        <span class="question-type" title="${escapeHtml(type)}">${typeCode(type)}</span>
        <div class="question-text">
          <p class="question-body">${escapeHtml(q.question)}</p>
          <p class="question-answer">${escapeHtml(q.answer || "")} <span class="question-ref">${escapeHtml(q.reference || "")}</span></p>
        </div>
      </li>`;
    }).join("");
    return `<article class="question-set">
        <header class="set-heading">
          <h3>${escapeHtml(label)}</h3>
          <span class="set-count">${set.length} questions</span>
        </header>
        <ol class="question-list">${qs}</ol>
      </article>`;
  }).join("");

  const legend = Object.entries(TYPE_ABBREV)
    .map(([name, code]) => `<span><b>${code}</b> ${escapeHtml(name.replace(/-/g, " "))}</span>`)
    .join("");
  const note = generatedPool?.print_message || "";
  const sourceHtml = (source ? `<p class="set-source">${escapeHtml(passages || source)}</p>` : "")
    + (note ? `<p class="set-note">${escapeHtml(note)}</p>` : "");
  container.innerHTML = `${sourceHtml}<div class="type-legend" aria-label="Question type codes">${legend}</div>${html}`;
  showStep("results");

  const cb = document.getElementById("showAnswers");
  if (cb) cb.checked = false;
  container.classList.remove("answers-visible");
}

function toggleAnswers() {
  const show = document.getElementById("showAnswers")?.checked;
  document.getElementById("setResults")?.classList.toggle("answers-visible", show);
}

// ── Downloads ──
// RTF is read as 8-bit cp1252, so anything outside ASCII (curly quotes, dashes, accents) must be
// written as \uN with N the signed 16-bit UTF-16 code unit. Astral characters become two \u
// escapes for their surrogate pair, which RTF readers recombine. The "?" is the fallback that
// \uc1 in the header tells readers to skip.
function escapeRtf(text) {
  let out = "";
  const s = String(text);
  for (let i = 0; i < s.length; i++) {
    const ch = s[i];
    const code = s.charCodeAt(i);
    if (ch === "\\" || ch === "{" || ch === "}") out += "\\" + ch;
    else if (ch === "\n") out += "\\line ";
    else if (ch === "\r") continue;
    else if (code > 127) out += `\\u${code > 32767 ? code - 65536 : code}?`;
    else out += ch;
  }
  return out;
}

function triggerDownload(filename, content, mimeType) {
  const blob = new Blob([content], { type: mimeType });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  URL.revokeObjectURL(url);
}

function generateSectionTag(filters) {
  const source = poolSourceLabel();
  if (!filters || filters.length === 0) return source || "Generated Set";
  const range = filters.map(f => f.start_chapter === f.end_chapter ? `${f.name} ${f.start_chapter}` : `${f.name} ${f.start_chapter}-${f.end_chapter}`).join(", ");
  return source ? `${source} \u2014 ${range}` : range;
}

function buildRtf(roundNames, sets, sectionTag) {
  const header = `{\\rtf1\\ansi\\ansicpg1252\\deff0{\\fonttbl{\\f0\\fswiss Arial;}{\\f1\\froman Times New Roman;}}{\\header \\pard\\plain\\qr \\fs16 ${escapeRtf(sectionTag)}\\par}{\\footer \\pard\\plain\\ql \\fs14 ${escapeRtf(sectionTag)}\\par}\\viewkind4\\uc1\\pard\\f0\\fs22 `;
  const body = sets.map((set, si) => {
    const name = roundNames[si] || `SET #${si + 1}`;
    const note = generatedPool?.print_message
      ? `\\pard\\qc\\i\\fs20 ${escapeRtf(generatedPool.print_message)}\\i0\\fs22\\par\\par`
      : "";
    const h = `\\pard\\qc\\b\\fs28 ${escapeRtf(name)}\\b0\\fs22\\par\\par${note}`;
    const qs = set.map((q, qi) => {
      const t = typeCode(q.type || q.qtype || "General");
      return `\\pard\\fi-360\\li360\\fs22 ${t}\\tab ${qi + 1}. ${escapeRtf(q.question || "")}\\par\\tab A. ${escapeRtf(q.answer || "")} (${escapeRtf(q.reference || "")})\\par\\par`;
    }).join("");
    return `${h}${qs}`;
  }).join("\\par\\page\\par");
  return `${header}${body}}`;
}

function buildQset(roundNames, sets) {
  const out = {};
  sets.forEach((set, i) => {
    const name = roundNames[i] || `SET #${i + 1}`;
    out[name] = {
      round: name,
      pool: generatedPool ? generatedPool.name : undefined,
      tier: generatedPool ? generatedPool.tier_name : undefined,
      questions: set.map((q, qi) => ({ number: qi + 1, type: q.type, reference: q.reference })),
    };
  });
  return JSON.stringify(out, null, 2);
}

function downloadRTF() {
  if (!generatedSets.length) { alert("Generate sets first."); return; }
  triggerDownload("qsets_generated.rtf", buildRtf(generatedRoundNames, generatedSets, generateSectionTag(lastSelectedBookFilters)), "application/rtf");
}

async function downloadCSV() {
  if (!generatedSets.length) { alert("Generate sets first."); return; }
  const { formatQuestionCsv } = await import("/static/csv-import.mjs?v=local-2");
  triggerDownload("qsets_generated.csv", formatQuestionCsv(generatedSets), "text/csv;charset=utf-8");
}

function downloadJSON() {
  if (!generatedSets.length) { alert("Generate sets first."); return; }
  triggerDownload("qsets_generated.qset", buildQset(generatedRoundNames, generatedSets), "application/json");
}

function escapeHtml(text) {
  const map = { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#039;" };
  return String(text).replace(/[&<>"']/g, m => map[m]);
}
