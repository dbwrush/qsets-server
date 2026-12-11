// The admin "Server" tab: graphs of the samples from /api/admin/stats. Charts are plain SVG
// built through the DOM, because the CSP blocks CDN libraries and inline style attributes.

const SVG = "http://www.w3.org/2000/svg";
const WIDTH = 600;
const HEIGHT = 140;
const HOURS = { "24h": 24, "7d": 168, "30d": 720 };
const BUCKET_MS = { "24h": 5 * 60e3, "7d": 30 * 60e3, "30d": 120 * 60e3 };
const REFRESH_MS = 60e3;
const GB = 1024 ** 3;
const MB = 1024 ** 2;

// Small percentages keep a second decimal: QSets uses a sliver of a big server.
const percent = value => `${value.toFixed(value < 1 ? 2 : 1)}%`;
const gigabytes = value => `${(value / GB).toFixed(1)} GiB`;
const megabytes = value => `${(value / MB).toFixed(1)} MiB`;
const count = value => String(Math.round(value * 10) / 10);

const BUCKET_NAME = { "24h": "5 minutes", "7d": "30 minutes", "30d": "2 hours" };

// Each chart draws `lines` and lists one figure per line in its legend. A line is
// [label, value of one graph point, figure over the whole range taken from the summary].
// Graph points are averages or peaks of one-minute samples, so the graph and legend agree
// whatever the range. `max` fixes the top of the graph at a capacity; without it the top follows
// the data.
export const CHARTS = [
  { title: () => "Active visitors per minute", format: count, lines: [
    ["Peak", p => p.visitors_max, s => s.visitors_max],
    ["Average", p => p.visitors_avg, s => s.visitors_avg],
    ["Now", null, s => s.visitors_now]] },
  { title: () => "Requests per minute", format: count, lines: [
    ["Peak", p => p.requests_max, s => s.requests_max],
    ["Average", p => p.requests_avg, s => s.requests_avg]],
    note: s => `${s.requests_total.toLocaleString()} in this period` },
  { title: range => `Server errors per ${BUCKET_NAME[range]}`, format: count, lines: [
    ["Errors", p => p.server_errors, s => s.server_errors_total]],
    legendSuffix: " in this period" },
  { title: () => "CPU (whole server)", format: percent, lines: [
    ["Peak", p => p.cpu_max, s => s.cpu_max],
    ["Average", p => p.cpu_avg, s => s.cpu_avg],
    ["Now", null, s => s.cpu_now]] },
  { title: () => "CPU used by QSets (share of whole server)", format: percent, lines: [
    ["Peak", p => p.app_cpu_max, s => s.app_cpu_max],
    ["Average", p => p.app_cpu_avg, s => s.app_cpu_avg],
    ["Now", null, s => s.app_cpu_now]] },
  { title: () => "Server memory", format: gigabytes, max: p => p.mem_total_bytes, lines: [
    ["Peak", p => p.mem_used_max, s => s.mem_used_max],
    ["Average", p => p.mem_used_avg, s => s.mem_used_avg],
    ["Now", null, s => s.mem_used_now]] },
  { title: () => "QSets memory", format: megabytes, unit: MB, lines: [
    ["Peak", p => p.app_mem_max, s => s.app_mem_max],
    ["Average", p => p.app_mem_avg, s => s.app_mem_avg],
    ["Now", null, s => s.app_mem_now]] },
  { title: () => "Disk used", format: gigabytes, max: p => p.disk_total_bytes, lines: [
    ["Used", p => p.disk_used_bytes, s => s.disk_used_now]],
    note: s => `of ${gigabytes(s.disk_total_now)}` },
  { title: () => "Database size", format: megabytes, unit: MB, lines: [
    ["Database", p => p.db_size_bytes, s => s.db_size_now]] },
];

// A round number at or above `value`, for the top of a graph.
export function niceCeiling(value) {
  if (!(value > 0)) return 1;
  const unit = 10 ** Math.floor(Math.log10(value));
  return [1, 2, 5, 10].map(step => step * unit).find(top => top >= value);
}

// Splits points wherever samples are missing, so downtime shows as a gap and not a straight line.
export function segments(points, bucketMs) {
  const result = [];
  let previous = -Infinity;
  for (const point of points) {
    const time = Date.parse(point.at);
    if (time - previous > bucketMs * 1.5) result.push([]);
    result.at(-1).push(point);
    previous = time;
  }
  return result;
}

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function svg(tag, attrs) {
  const node = document.createElementNS(SVG, tag);
  for (const [key, value] of Object.entries(attrs)) node.setAttribute(key, value);
  return node;
}

function chart({ title, format, unit = 1, max, lines, note, legendSuffix = "" }, points, summary, range, now) {
  const start = now - HOURS[range] * 3600e3;
  // "Now" lines have no graph points of their own: they only appear in the legend.
  const drawn = lines.filter(([, value]) => value);
  const top = max
    ? Math.max(...points.map(max), 1)
    // Rounded in the unit shown, so a memory graph tops out at 50 MB rather than 47.7 MB.
    : niceCeiling(Math.max(...points.flatMap(p => drawn.map(([, value]) => value(p)))) / unit) * unit;
  const x = p => ((Date.parse(p.at) - start) / (now - start)) * WIDTH;
  const y = v => HEIGHT - (v / top) * HEIGHT;

  const graph = svg("svg", { class: "stat-chart", viewBox: `0 0 ${WIDTH} ${HEIGHT}`, preserveAspectRatio: "none", role: "img", "aria-label": `${title} graph` });
  graph.append(svg("path", { class: "stat-grid-line", d: `M0 0H${WIDTH}M0 ${HEIGHT / 2}H${WIDTH}M0 ${HEIGHT}H${WIDTH}` }));
  drawn.forEach(([, value], index) => {
    const d = segments(points, BUCKET_MS[range]).map(part => part
      .map((p, i) => `${i ? "L" : "M"}${x(p).toFixed(1)} ${y(value(p)).toFixed(1)}`)
      // A lone sample still needs some length to be visible.
      .join("") + (part.length === 1 ? "h1" : "")).join("");
    graph.append(svg("path", { class: `stat-line stat-series-${index + 1}`, d }));
  });

  const legend = el("ul", "stat-legend");
  let series = 0;
  lines.forEach(([name, value, overall]) => {
    // Figures for the whole range, from the individual samples: not the last graph point.
    const item = el("li", value ? `stat-series-${++series}` : "stat-plain", `${name}: ${format(overall(summary))}${legendSuffix}`);
    legend.append(item);
  });
  if (note) legend.append(el("li", "stat-plain", note(summary)));

  const label = time => new Date(time).toLocaleString([], range === "24h"
    ? { weekday: "short", hour: "numeric", minute: "2-digit" }
    : { month: "short", day: "numeric" });
  const axis = el("div", "stat-axis");
  axis.append(el("span", "", label(start)), el("span", "", label(now)));

  const card = el("figure", "stat-card");
  card.append(el("figcaption", "", title(range)), legend, el("div", "stat-top", format(top)), graph, axis);
  return card;
}

export function renderStats(container, { points, summary }, range, now = Date.now()) {
  if (!points.length || !summary) {
    container.replaceChildren(el("p", "msg-info", "No samples yet. The first one arrives about a minute after the server starts."));
    return;
  }
  container.replaceChildren(...CHARTS.map(spec => chart(spec, points, summary, range, now)));
}

function start() {
  const section = document.getElementById("tab-stats");
  if (!section) return;
  const picker = document.getElementById("stats-range");
  const container = document.getElementById("stats-charts");
  const status = document.getElementById("stats-status");

  async function load() {
    const range = picker.value;
    try {
      const response = await fetch(`/api/admin/stats?range=${range}`);
      const data = await response.json().catch(() => ({}));
      if (!response.ok) throw new Error(data.error || "Request failed");
      // A slower, older request must not overwrite a newer choice.
      if (range !== picker.value) return;
      renderStats(container, data, range);
      status.textContent = "";
    } catch (error) {
      status.textContent = `Could not load stats: ${error.message}`;
    }
  }

  const visible = () => section.classList.contains("active") && !document.hidden;
  document.querySelector('[data-tab="tab-stats"]').addEventListener("click", load);
  picker.addEventListener("change", load);
  setInterval(() => { if (visible()) load(); }, REFRESH_MS);
}

if (typeof document !== "undefined") start();