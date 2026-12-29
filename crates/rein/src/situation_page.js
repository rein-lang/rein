// Every value from the log is set with textContent or createElement. Agents write these strings, so none is parsed as
// HTML. The one HTML set is the Mermaid SVG, drawn with securityLevel "strict", as `rein watch` draws it.
const MERMAID_URL = "__MERMAID__";
const GLYPH = { waiting: "◐", done: "✓", stopped: "■", error: "✕", timeout: "◷", alive: "●", ended: "○" };
const $ = (id) => document.getElementById(id);
const railBox = $("rail"), stage = $("stage"), endedBox = $("ended"), countersBox = $("counters");
const clock = $("clock"), sync = $("sync"), syncText = $("sync-text");
let agents = [];
let selAgent = null;
const selRun = new Map(); // agent id -> the earlier run picked in the history; the newest run when none
const openKeys = new Set(); // keys of the collapsibles the reader opened, kept across polls
let mapCache = null; // { text, svg } of the last program map drawn
let mapSeq = 0;
let mermaidPromise = null;

function el(tag, cls, text) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined && text !== null) e.textContent = String(text);
  return e;
}
const short = (v) => (v === null || v === undefined || v === "" ? "-" : typeof v === "string" ? v : JSON.stringify(v));
const chip = (status) => el("span", "chip " + status, (GLYPH[status] || "·") + " " + status);
const folder = (cwd) => (typeof cwd === "string" && cwd.split("/").filter(Boolean).pop()) || "(no folder)";
const relTime = (ms) => (Number.isFinite(ms) ? "+" + (Math.max(0, ms) / 1000).toFixed(1) + "s" : "+?");

function panel(title, cls) {
  const s = el("section", "panel " + cls);
  s.append(el("h3", "label", title));
  return s;
}

function defs(rows) {
  const list = el("dl", "defs");
  for (const [label, value] of rows) list.append(el("dt", null, label), el("dd", null, short(value)));
  return list;
}

// A collapsible whose open state survives each poll.
function fold(key, summary, cls) {
  const d = el("details", cls);
  d.append(el("summary", null, summary));
  d.open = openKeys.has(key);
  d.addEventListener("toggle", () => (d.open ? openKeys.add(key) : openKeys.delete(key)));
  return d;
}

function whoPanel(a) {
  const p = panel("WHO", "who");
  const head = el("div", "who-head");
  head.append(el("h2", null, folder(a.cwd)), el("span", "badge", a.transport || "unknown"), chip(a.alive ? "alive" : "ended"));
  p.append(head, defs([["cwd", a.cwd], ["session", a.session], ["pid", a.pid]]));
  for (const e of a.errors || []) p.append(el("p", "error-line", (e.program ? e.program + ": " : "") + e.message));
  return p;
}

// The functions in program order. A link lights when the trace went between its two neighbours.
function flowPanel(run) {
  const p = panel("FLOW", "flow");
  const head = el("div", "run-head");
  head.append(el("h2", null, run.program || "(no program)"), chip(run.status));
  p.append(head);
  const fns = Array.isArray(run.functions) ? run.functions : [];
  if (!fns.length) {
    p.append(el("p", "meta", "This program lists no functions."));
    return p;
  }
  const trace = Array.isArray(run.trace) ? run.trace : [];
  const pairs = new Set();
  for (let i = 1; i < trace.length; i++) pairs.add(trace[i - 1] + "\n" + trace[i]);
  const live = run.status === "waiting" || run.status === "error";
  const now = live && trace.length ? trace[trace.length - 1] : null;
  const chain = el("div", "chain");
  chain.setAttribute("role", "list");
  fns.forEach((f, i) => {
    if (i > 0) {
      const a = fns[i - 1].name, b = f.name;
      const lit = pairs.has(a + "\n" + b) || pairs.has(b + "\n" + a);
      chain.append(el("span", lit ? "link lit" : "link"));
    }
    const state = f.name === now ? "current" : f.visited ? "visited" : "ahead";
    const node = el("div", "node " + state);
    node.setAttribute("role", "listitem");
    node.append(el("span", "node-mark", state === "visited" ? "✓" : state === "current" ? "◉" : "ahead"), el("span", "node-name", f.name));
    const count = Object.keys(f.answers || {}).length;
    if (count) node.append(el("span", "node-count", count + (count === 1 ? " answer" : " answers")));
    chain.append(node);
  });
  p.append(chain);
  return p;
}

function movesPanel(run) {
  const p = panel("NEXT MOVES", "moves");
  const step = run.step || {};
  if (run.error) p.append(el("p", "error-line", run.error));
  if (run.status === "done") {
    p.append(el("div", "banner ok", "✓ FLOW COMPLETE"), el("p", "outcome", step.instruction || "The flow reached its end."));
  } else if (step.kind === "question") {
    p.append(el("p", "question", step.description || "(no text)"));
    if (step.key) p.append(el("p", "meta", "key " + step.key));
    const fan = el("div", "branches");
    for (const option of Array.isArray(step.options) ? step.options : []) fan.append(el("span", "branch", short(option)));
    p.append(fan);
  } else if (step.kind === "request") {
    p.append(el("p", "instruction", step.instruction || "(no text)"));
  } else if (!run.error) {
    p.append(el("p", "meta", "No step yet."));
  }
  if (run.status === "stopped") p.append(el("div", "banner stop", "■ STOPPED"));
  if (run.status === "timeout") p.append(el("div", "banner stop", "◷ TIMED OUT"));
  return p;
}

function telemetryPanel(run) {
  const p = panel("TELEMETRY", "telemetry");
  const answers = run.functions.flatMap((f) => Object.entries(f.answers || {}).map(([k, v]) => [f.name + "." + k, v]));
  const feed = el("ol", "feed");
  feed.setAttribute("aria-label", "Answers");
  for (const [key, value] of answers) {
    const li = el("li");
    li.append(el("span", "k", key), el("span", "eq", "="), el("span", "v", short(value)));
    feed.append(li);
  }
  if (!answers.length) feed.append(el("li", "meta", "No answers yet."));
  p.append(el("h4", "sub-h", "Answers"), feed);
  const inputs = Object.entries(run.inputs || {});
  if (inputs.length) p.append(el("h4", "sub-h", "Inputs"), defs(inputs));
  const timeline = fold(run.run + "|timeline", "Timeline (" + run.events.length + ")", "timeline-fold");
  const list = el("ol", "timeline");
  for (const ev of run.events) {
    const what = [ev.event, ev.key, ev.step && ev.step.kind].filter((x) => typeof x === "string").join(" · ");
    const li = el("li");
    li.append(el("time", null, relTime(Number(ev.ts) - run.started_ts)), el("span", null, what || "event"));
    list.append(li);
  }
  timeline.append(list);
  p.append(timeline);
  return p;
}

// The program map is drawn only when its fold is open. The last drawing is kept, so a poll does not redraw it.
function mapPanel(run) {
  const d = fold(run.run + "|map", "Program map", "panel map-panel");
  const box = el("div", "map-box");
  d.append(box);
  if (!run.mermaid_full) {
    box.textContent = run.program_changed ? "The program changed since this run, so no map is shown." : "No program map for this run.";
  } else {
    const draw = () => drawMap(box, run.mermaid_full);
    d.addEventListener("toggle", () => d.open && draw());
    if (d.open) draw();
  }
  return d;
}

function loadMermaid() {
  if (!mermaidPromise) {
    mermaidPromise = import(MERMAID_URL)
      .then((m) => {
        m.default.initialize({
          startOnLoad: false,
          securityLevel: "strict",
          theme: "dark",
          themeVariables: {
            fontFamily: "ui-monospace, Menlo, Consolas, monospace",
            primaryColor: "#12304a",
            primaryBorderColor: "#22d3ee",
            primaryTextColor: "#e2e8f0",
            lineColor: "#7dd3fc",
            clusterBkg: "#0c1f36",
            clusterBorder: "#2a4f7a",
            edgeLabelBackground: "#0a1424",
          },
        });
        return m.default;
      })
      .catch((e) => {
        mermaidPromise = null;
        throw e;
      });
  }
  return mermaidPromise;
}

async function drawMap(box, text) {
  const seq = ++mapSeq;
  try {
    if (!mapCache || mapCache.text !== text) {
      box.textContent = "Drawing the map…";
      const mermaid = await loadMermaid();
      const { svg } = await mermaid.render("map" + seq, text);
      mapCache = { text, svg };
    }
    if (seq === mapSeq) box.innerHTML = mapCache.svg;
  } catch (e) {
    if (seq === mapSeq) box.textContent = "The map cannot be drawn here (the Mermaid script did not load, or the program changed).";
  }
}

// The other runs of the agent. Picking one shows it in the stage.
function historyPanel(a, current) {
  const others = a.runs.filter((r) => r !== current);
  if (!others.length) return null;
  const nav = el("nav", "panel history");
  nav.setAttribute("aria-label", "Earlier runs");
  nav.append(el("h3", "label", "Earlier runs"));
  for (const r of others) {
    const b = el("button", "run-chip");
    b.type = "button";
    b.append(el("span", "run-name", r.program || "(no program)"), chip(r.status));
    b.addEventListener("click", () => {
      selRun.set(a.id, r.run);
      render();
    });
    nav.append(b);
  }
  return nav;
}

function emptyRadar() {
  const s = el("section", "empty");
  const r = el("div", "radar big");
  r.append(el("span", "sweep"));
  s.append(r, el("h2", null, "No agents online — all quiet"), el("p", "meta", "When a rein program runs, its agent and flow show here."));
  return s;
}

function renderStage(list) {
  const a = list.find((x) => x.id === selAgent);
  if (!a) return [emptyRadar()];
  const run = a.runs.find((r) => r.run === selRun.get(a.id)) || a.runs[0];
  if (!run) return [whoPanel(a), el("p", "meta", "This agent has no runs yet.")];
  return [whoPanel(a), flowPanel(run), movesPanel(run), telemetryPanel(run), mapPanel(run), historyPanel(a, run)].filter(Boolean);
}

function tile(a) {
  const on = a.id === selAgent;
  const b = el("button", "tile" + (a.alive ? "" : " ended") + (on ? " on" : ""));
  b.type = "button";
  b.setAttribute("aria-pressed", String(on));
  const top = el("span", "tile-top");
  top.append(el("span", "pulse" + (a.alive ? " alive" : "")), el("strong", "tile-name", folder(a.cwd)), el("span", "badge", a.transport || "unknown"));
  const meta = [a.session && "session " + a.session, a.pid && "pid " + a.pid].filter(Boolean);
  b.append(top, el("span", "tile-meta", meta.join(" · ") || "no session"));
  const newest = a.runs[0];
  if (newest) b.append(tileRun(newest));
  else b.append(el("span", "tile-meta", "no runs yet"));
  b.addEventListener("click", () => {
    selAgent = a.id;
    render();
  });
  return b;
}

function tileRun(run) {
  const line = el("span", "tile-run");
  line.append(el("span", "tile-prog", run.program || "(no program)"), chip(run.status));
  return line;
}

function counters(list) {
  const runs = list.map((a) => a.runs[0]).filter(Boolean);
  const count = (status) => runs.filter((r) => r.status === status).length;
  const items = [
    ["online", list.filter((a) => a.alive).length, "alive"],
    ["waiting", count("waiting"), "waiting"],
    ["done", count("done"), "done"],
    ["errors", count("error"), "error"],
  ];
  return items.map(([label, n, cls]) => {
    const c = el("div", "counter " + cls);
    c.append(el("strong", null, n), el("span", "label", label));
    return c;
  });
}

// Rebuilds the page from the last poll. The selected agent stays selected while it is in the list.
function render() {
  const shown = agents.filter((a) => endedBox.checked || a.alive);
  if (!agents.some((a) => a.id === selAgent)) selAgent = shown.length ? shown[0].id : null;
  countersBox.replaceChildren(...counters(agents));
  railBox.replaceChildren(...(shown.length ? shown.map(tile) : [el("p", "meta", "All quiet. No agent is online.")]));
  stage.replaceChildren(...renderStage(agents));
}

function setSync(ok, text) {
  sync.className = "sync " + (ok ? "ok" : "err");
  syncText.textContent = text;
}

async function poll() {
  try {
    const res = await fetch("/api/agents", { cache: "no-store" });
    if (!res.ok) throw new Error("HTTP " + res.status);
    agents = await res.json();
    render();
    setSync(true, "synced " + new Date().toLocaleTimeString());
  } catch (e) {
    setSync(false, "link lost, retrying");
  }
}

function tick() {
  clock.textContent = new Date().toISOString().slice(11, 19) + " UTC";
}

endedBox.addEventListener("change", render);
tick();
setInterval(tick, 1000);
poll();
setInterval(poll, 2000);
