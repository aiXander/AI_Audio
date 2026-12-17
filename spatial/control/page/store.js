// The page's one connection to spatial-control: the session document (`S.doc`, kept in step with
// the server's `state` frames), the latest telemetry (`S.tele`, ~20 Hz), and the calls that write:
// patch (JSON merge patch), cmd (a command), put (whole values at dotted paths, one commit).
// Views subscribe with on("doc" | "tele" | "conn", fn).

// Telemetry arrives as merge-patch diffs of the previous frame (`seq` orders them; a whole frame on
// connect). `S.teleStruct` is true when a frame changed more than the fast-moving fields (position,
// levels, clock, a running measurement), so views rebuild only then. `S.teleAt` = when it arrived.
export const S = { doc: null, tele: null, devices: [], bt: [], up: false, teleStruct: true, teleAt: 0 };
const FAST = new Set(["seq", "pos_heard_s", "mic", "measure"]);
const FAST_OUT = new Set(["peak_db", "clock_ppm", "clock_residual_ms"]);
const structural = (p) => Object.entries(p).some(([k, v]) => k === "outputs"
  ? Object.values(v || {}).some((o) => !o || Object.keys(o).some((f) => !FAST_OUT.has(f)))
  : !FAST.has(k));
const subs = { doc: new Set(), tele: new Set(), conn: new Set() };
export const on = (kind, fn) => subs[kind].add(fn);
const emit = (kind) => subs[kind].forEach((fn) => { try { fn(); } catch (e) { console.error(e); } });

// RFC 7386, the same as the server's merge_patch.
function mergePatch(target, patch) {
  if (patch === null || typeof patch !== "object" || Array.isArray(patch)) return patch;
  if (target === null || typeof target !== "object" || Array.isArray(target)) target = {};
  for (const [k, v] of Object.entries(patch)) {
    if (v === null) delete target[k];
    else target[k] = mergePatch(target[k], v);
  }
  return target;
}

let ws = null, nextId = 1;
const pending = new Map();

export function connect() {
  ws = new WebSocket(`ws://${location.host}/ws`);
  ws.onopen = () => { S.up = true; emit("conn"); };
  ws.onclose = () => {
    S.up = false; emit("conn");
    for (const p of pending.values()) p.rej(new Error("disconnected"));
    pending.clear();
    setTimeout(connect, 1000);
  };
  ws.onmessage = (e) => {
    const m = JSON.parse(e.data);
    if (m.channel === "state") {
      if (m.doc) S.doc = m.doc; else S.doc = mergePatch(S.doc, m.patch);
      emit("doc");
    } else if (m.channel === "telemetry") {
      if (m.patch) {
        if (S.tele && (m.patch.seq ?? 0) <= (S.tele.seq ?? 0)) return; // older than the whole frame we hold
        S.tele = mergePatch(S.tele || {}, m.patch);
        S.teleStruct = structural(m.patch);
      } else {
        delete m.channel;
        S.tele = m.outputs ? m : null; // a server that just booted has no frame yet: its first diff is the whole
        if (!S.tele) return;
        S.teleStruct = true;
      }
      S.teleAt = performance.now();
      emit("tele");
    } else if (m.channel === "reply") {
      const p = pending.get(m.id);
      if (p) { pending.delete(m.id); m.ok ? p.res(m.result) : p.rej(new Error(m.error)); }
    }
  };
}

function send(msg) {
  return new Promise((res, rej) => {
    if (!ws || ws.readyState !== 1) return rej(new Error("not connected to spatial-control"));
    const id = nextId++;
    pending.set(id, { res, rej });
    ws.send(JSON.stringify({ ...msg, id }));
  });
}

async function resync() {
  try { S.doc = await (await fetch("/api/state", { cache: "no-store" })).json(); emit("doc"); } catch (e) { /* the socket will reconnect */ }
}

/** Merge-patch the document: applied here at once, then on the server (which validates it). */
export function patch(doc) {
  S.doc = mergePatch(S.doc, structuredClone(doc));
  emit("doc");
  return send({ op: "patch", doc }).catch((e) => { toast(e.message, true); resync(); });
}

// Sliders: coalesce patches and send at most every 40 ms (applied locally at once).
let queued = null, timer = 0;
export function patchSoon(doc) {
  S.doc = mergePatch(S.doc, structuredClone(doc));
  emit("doc");
  queued = mergePatch(queued || {}, structuredClone(doc));
  if (!timer) timer = setTimeout(() => { const q = queued; queued = null; timer = 0; send({ op: "patch", doc: q }).catch((e) => { toast(e.message, true); resync(); }); }, 40);
}

export function cmd(name, args = {}) {
  return send({ op: "cmd", name, args }).catch((e) => { toast(`${name}: ${e.message}`, true); throw e; });
}

/** Whole values at dotted paths in one commit: [["rig.outputs", {...}], ["scene.routes", [...]]]. */
export const put = (sets) => cmd("put", { sets });

/** The Mac's audio devices, plus paired Bluetooth audio devices connected or not (S.bt). */
export async function loadDevices() {
  const get = async (u, dflt) => { try { return await (await fetch(u, { cache: "no-store" })).json(); } catch (e) { return dflt; } };
  const [devs, bt] = await Promise.all([get("/api/devices", []), get("/api/bluetooth", { devices: [] })]);
  S.devices = devs;
  S.bt = bt.devices || [];
  return S.devices;
}

// ---- small helpers shared by the views ----

/** h("div.a.b", {title, onclick, style, dataset…}, ...children) */
export function h(sel, props = {}, ...kids) {
  const [tag, ...cls] = sel.split(".");
  const el = document.createElement(tag || "div");
  if (cls.length) el.className = cls.join(" ");
  for (const [k, v] of Object.entries(props || {})) {
    if (v === undefined || v === null || v === false) continue;
    if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
    else if (k === "style" && typeof v === "object") for (const [sk, sv] of Object.entries(v)) el.style.setProperty(sk.startsWith("--") ? sk : sk.replace(/[A-Z]/g, (c) => "-" + c.toLowerCase()), sv);
    else if (k === "html") el.innerHTML = v;
    else if (k in el && k !== "list") el[k] = v;
    else el.setAttribute(k, v === true ? "" : v);
  }
  for (const c of kids.flat()) if (c !== null && c !== undefined && c !== false) el.append(c.nodeType ? c : document.createTextNode(String(c)));
  return el;
}

let toastBox = null;
export function toast(text, error = false, ms = 4500) {
  if (!toastBox) { toastBox = h("div.ui-toasts"); document.body.append(toastBox); }
  const t = h("div.ui-toast" + (error ? ".err" : ""), {}, text);
  toastBox.append(t);
  setTimeout(() => t.remove(), error ? ms * 1.6 : ms);
}

export const outputs = () => Object.entries(S.doc?.rig?.outputs || {});
export const enabledOutputs = () => outputs().filter(([, o]) => o.enabled !== false);
export const otele = (name) => S.tele?.outputs?.[name] || null;
export const strip = (name) => ({ gain_db: 0, mute: false, solo: false, hp_hz: null, lp_hz: null, reverb: 0, ...(S.doc?.scene?.strips?.[name] || {}) });
/** The editable routes in effect: the scene's, or (when it has none) the engine's automatic pairing.
 *  Placed sources' panned shares are left out: the room map moves those. */
export const routes = () => (S.doc?.scene?.routes?.length ? S.doc.scene.routes : (S.tele?.routes || []).filter((r) => !r.panned))
  .map(({ from, to, gain_db = 0 }) => ({ from, to, gain_db }));
export const groups = () => (S.tele?.sources || []).flatMap((s, i) => (s.groups || []).map((g) => ({ ...g, src: i })));

export function statusClass(t) {
  if (!t) return "";
  if (t.status === "ok") return t.underruns || t.slips ? "warn" : "ok";
  if (t.status.startsWith("ok")) return "warn";
  if (t.status === "disabled") return "";
  return "bad";
}
export const fmtMs = (x) => (x >= 0 ? "+" : "−") + Math.abs(x).toFixed(1) + " ms";
export const fmtDb = (x) => (x <= -60 ? "−∞" : (x > 0 ? "+" : x < 0 ? "−" : "") + Math.abs(x).toFixed(1)) + " dB";
export function fmtTime(s) {
  if (!isFinite(s)) return "–";
  const m = Math.floor(s / 60);
  return `${m}:${(s - m * 60).toFixed(1).padStart(4, "0")}`;
}
export function ago(iso) {
  const t = Date.parse(iso);
  if (!isFinite(t)) return "";
  const s = (Date.now() - t) / 1000;
  return s < 60 ? "just now" : s < 3600 ? `${Math.round(s / 60)} min ago` : s < 86400 ? `${Math.round(s / 3600)} h ago` : `${Math.round(s / 86400)} d ago`;
}

/** Drag horizontally on `el` to change a number: onDelta(px, event) on every move; returns nothing. */
export function scrub(el, { start, move, end }) {
  el.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    e.preventDefault();
    el.setPointerCapture(e.pointerId);
    el.classList.add("drag");
    const x0 = e.clientX;
    start?.(e);
    const mv = (ev) => move(ev.clientX - x0, ev);
    const up = (ev) => { el.classList.remove("drag"); el.removeEventListener("pointermove", mv); el.removeEventListener("pointerup", up); el.removeEventListener("pointercancel", up); end?.(ev.clientX - x0, ev); };
    el.addEventListener("pointermove", mv);
    el.addEventListener("pointerup", up);
    el.addEventListener("pointercancel", up);
  });
}
