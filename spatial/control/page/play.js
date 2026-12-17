// Step 3, Perform: the instrument. A deck (load, transport on a waveform with the beat grid, tempo
// with tap, loop, master), the source tray, the room map (room.js: place a source and it pans by
// distance; spin turns the placed sources on the beat), and one performance strip per speaker:
// three beat-synced FX pads (Trem, Gate, Sweep), the band-pass filter, Space (reverb), fader with
// meter, mute, solo. The morph crossfades two saved mixes (levels, filters, reverb, positions).
//
// The structure is rebuilt only when it changes (speakers, sources, routing, status); values are
// updated in place (a knob being dragged is never rebuilt under the pointer), and meters, playhead
// and pad lights run on one animation loop that sleeps when nothing moves.
import { menu } from "/sa3/ui/menu.js";
import { modal } from "/sa3/ui/modal.js";
import { icon } from "/sa3/ui/icons.js";
import { S, h, patch, patchSoon, cmd, enabledOutputs, otele, strip, routes, groups, statusClass, fmtTime, fmtDb, ago, toast, loadDevices } from "./store.js";
import * as A from "./actions.js";
import { room, colorOf } from "./room.js";
import { knob, band } from "./widgets.js";

let root = null, sceneName = "", built = "", live = null, loop = 0;
const map = room();

// ---- routing (the mixer side: a chip dropped on a strip) ----
const placedSet = () => new Set(Object.keys(S.doc?.scene?.objects || {}));
/** Routes, and take `from` out of the room if it was placed there (one patch). */
function setRoutes(list, unplace) {
  const p = { scene: { routes: list } };
  if (unplace && placedSet().has(unplace)) p.scene.objects = { [unplace]: null };
  patch(p);
}
function addRoute(from, to) {
  const list = routes();
  if (list.some((r) => r.from === from && r.to === to) && !placedSet().has(from)) return;
  setRoutes([...list.filter((r) => !(r.from === from && r.to === to)), { from, to, gain_db: 0 }], from);
}
function moveRoute(from, fromOut, to) {
  if (fromOut === to) return;
  const list = routes();
  const r = list.find((x) => x.from === from && x.to === fromOut);
  setRoutes([...list.filter((x) => x !== r && !(x.from === from && x.to === to)), { ...(r || { from, gain_db: 0 }), to }]);
}
const removeRoute = (from, to) => setRoutes(routes().filter((r) => !(r.from === from && r.to === to)));

/** Replace one source's groups (sources replace whole in a merge patch); routes and placements follow `rename`. */
function setGroups(srcIdx, gs, rename) {
  const sources = structuredClone(S.doc.scene.sources);
  sources[srcIdx].groups = gs.map(({ label, ch }) => ({ label, ch }));
  const p = { scene: { sources } };
  const objs = S.doc.scene.objects || {};
  for (const [l, ob] of Object.entries(objs)) {
    const to = rename(l);
    if (to.length === 1 && to[0] === l) continue;
    p.scene.objects = p.scene.objects || {};
    p.scene.objects[l] = null;
    to.forEach((n, i) => { p.scene.objects[n] = { ...ob, pos: to.length === 2 ? [ob.pos[0] + (i ? 0.6 : -0.6), ob.pos[1]] : ob.pos }; });
  }
  if (S.doc.scene.routes?.length) {
    const list = [];
    for (const r of routes()) for (const to of rename(r.from)) list.push({ ...r, from: to });
    p.scene.routes = list.filter((r, i) => list.findIndex((x) => x.from === r.from && x.to === r.to) === i);
  }
  patch(p);
}
function splitGroup(g) {
  const gs = groups().filter((x) => x.src === g.src);
  const base = groups().length === 1 ? "" : g.label.replace(/ \d+-\d+$/, "") + " ";
  let [L, R] = [`${base}L`, `${base}R`];
  if (groups().some((x) => x !== g && (x.label === L || x.label === R))) [L, R] = [`${g.label} L`, `${g.label} R`];
  setGroups(g.src, gs.flatMap((x) => (x.label === g.label ? [{ label: L, ch: [g.ch[0]] }, { label: R, ch: [g.ch[1]] }] : [x])), (from) => (from === g.label ? [L, R] : [from]));
  toast(`Split into ${L} and ${R}. Drag each into the room or onto a speaker.`);
}
function joinGroup(g) {
  const pre = g.label.slice(0, -1);
  const gs = groups().filter((x) => x.src === g.src);
  const L = gs.find((x) => x.label === pre + "L"), R = gs.find((x) => x.label === pre + "R");
  if (!L || !R) return;
  const base = pre.trim() || "stereo";
  const out = [];
  for (const x of gs) { if (x === L) out.push({ label: base, ch: [L.ch[0], R.ch[0]] }); else if (x !== R) out.push(x); }
  setGroups(g.src, out, (from) => (from === L.label || from === R.label ? [base] : [from]));
}

let dragging = null; // {from, fromOut}
function draggableChip(chip, from, fromOut = null) {
  chip.draggable = true;
  chip.addEventListener("dragstart", (e) => {
    dragging = { from, fromOut };
    e.dataTransfer.setData("text/plain", from);
    if (!fromOut) e.dataTransfer.setData("text/x-group", from); // the room accepts tray chips
    e.dataTransfer.effectAllowed = "copyMove";
    chip.classList.add("dragging");
  });
  chip.addEventListener("dragend", () => { dragging = null; chip.classList.remove("dragging"); root?.querySelectorAll(".pstrip.drop").forEach((s) => s.classList.remove("drop")); });
}
function dropZone(card, out) {
  card.addEventListener("dragover", (e) => { if (!dragging) return; e.preventDefault(); card.classList.add("drop"); });
  card.addEventListener("dragleave", (e) => { if (!card.contains(e.relatedTarget)) card.classList.remove("drop"); });
  card.addEventListener("drop", (e) => {
    e.preventDefault(); card.classList.remove("drop");
    if (!dragging) return;
    dragging.fromOut ? moveRoute(dragging.from, dragging.fromOut, out) : addRoute(dragging.from, out);
  });
}

// ---- performance strip ----

function stripCard(name, o) {
  const st = strip(name);
  const t = otele(name);
  const placed = placedSet();
  const feeds = (S.tele?.routes || []).filter((r) => r.to === name && (r.panned ? r.gain_db > -12 : true));
  const feedBox = h("div.feeds", {}, ...feeds.map((r) => {
    if (r.panned) return h("span.gchip.placed", { title: `${r.from}: placed in the room, ${fmtDb(r.gain_db)} here. Move it on the map.`, style: { "--c": colorOf(r.from) } }, h("i"), r.from);
    const c = h("span.gchip.routed", { title: "drag to another speaker to move it; click for gain or remove", style: { "--c": colorOf(r.from) } },
      h("i"), r.from, r.gain_db ? h("span.ch", {}, fmtDb(r.gain_db)) : null,
      h("button", { title: "remove", "aria-label": `remove ${r.from}`, onclick: (e) => { e.stopPropagation(); removeRoute(r.from, name); } }, "×"));
    c.onclick = (e) => menu(e.clientX, e.clientY, [{ head: `${r.from} → ${name}` },
      ...[0, -3, -6, -12].map((g) => ({ label: `Gain ${fmtDb(g)}`, hint: r.gain_db === g ? "✓" : "", fn: () => setRoutes(routes().map((x) => (x.from === r.from && x.to === name ? { ...x, gain_db: g } : x))) })),
      "-", { label: "Remove", danger: true, fn: () => removeRoute(r.from, name) }]);
    if (!placed.has(r.from)) draggableChip(c, r.from, name);
    return c;
  }), feeds.length ? null : h("span.ph", {}, "drop a source here, or place it in the room"));

  const fx = A.fxOf(name);
  const pads = h("div.pads", {}, ...A.FX.map((f) => h("button.pad" + (fx[f.key].on ? ".on" : ""), {
    title: `${f.title}\nClick: on/off. Right-click: settings.`, "aria-pressed": fx[f.key].on ? "true" : "false", "data-pad": `${name}\u0000${f.key}`,
    onclick: () => A.toggleFx(name, f.key),
    oncontextmenu: (e) => { e.preventDefault(); fxDialog(name); },
  }, f.label)));

  const filt = band({ hp: st.hp_hz, lp: st.lp_hz, onInput: (hp, lp) => A.setBand(name, hp, lp),
    title: "Band-pass: drag an edge to move it (all the way out = off); drag inside to slide the band (sideways) or narrow it (up/down); wheel narrows. ⇧ fine, double-click flat." });
  const space = knob({ label: "Space", value: st.reverb, reset: 0, format: (v) => (v < 0.005 ? "dry" : Math.round(v * 100) + "%"),
    title: "Reverb: how much of this speaker is room. Double-click: dry.", onInput: (v) => A.setSpace(name, v) });
  const dbv = h("span.db", {}, fmtDb(st.gain_db));
  const fader = h("input.vfader", { type: "range", min: -60, max: 12, step: 0.5, value: Math.max(-60, st.gain_db), title: "speaker level (double-click: 0 dB)", "aria-label": `${name} level`,
    oninput: (e) => { dbv.textContent = fmtDb(+e.target.value); A.setGain(name, +e.target.value); },
    ondblclick: (e) => { e.target.value = 0; dbv.textContent = fmtDb(0); A.setGain(name, 0, false); } });
  const mute = h("button.ui-btn.ms.mute" + (st.mute ? ".on" : ""), { title: "mute", "aria-pressed": st.mute ? "true" : "false", onclick: () => A.toggleMute(name) }, "M");
  const solo = h("button.ui-btn.ms.solo" + (st.solo ? ".on" : ""), { title: "solo", "aria-pressed": st.solo ? "true" : "false", onclick: () => A.toggleSolo(name) }, "S");
  const cal = o.calibration || {};
  const anySolo = enabledOutputs().some(([n]) => strip(n).solo);
  const card = h("section.pstrip" + (st.mute || (anySolo && !st.solo) ? ".dim" : ""), { "aria-label": `speaker ${name}` },
    h("header", {}, h("span.dot." + (statusClass(t) || "x"), { "data-dot": name, title: t?.status || "" }), h("b.name", {}, name),
      h("span.meta", {}, t?.kind || o.kind || "",
        t?.status && !t.status.startsWith("ok") ? h("span.ui-chip.bad", {}, t.status) : null,
        t?.stale ? h("span.ui-chip.warn", { title: "its stream reopened since Sync was locked in" }, "stale") : cal.at ? h("span", { title: `synced ${cal.at}` }, ` · synced ${ago(cal.at)}`) : null,
        t?.underruns || t?.slips ? h("span.ui-chip.warn", { title: "underruns / slips since the stream opened" }, `${t.underruns}u ${t.slips}s`) : null),
      h("button.ui-btn.small.ghost", { title: "identify, effect settings, exact filters", "aria-label": `${name} settings`, onclick: (e) => stripMenu(name, e) }, "⋯")),
    feedBox, pads,
    h("div.controls", {}, filt.el, space.el, h("div.fader", {}, fader, h("div.meter-v", {}, h("b", { "data-meter": name })))),
    h("footer", {}, dbv, mute, solo));
  dropZone(card, name);
  live.strips[name] = { filt, space, fader, dbv, mute, solo, card, pads, meter: card.querySelector("[data-meter]") };
  return card;
}

function stripMenu(name, e) {
  menu(e.clientX, e.clientY, [{ head: name },
    { label: "Identify (a noise burst)", fn: () => cmd("identify", { output: name }).catch(() => {}) },
    { label: "Effect settings…", fn: () => fxDialog(name) },
    { label: "Exact filters…", fn: () => filterDialog(name) },
    "-", { label: "Reset this strip", fn: () => patch({ scene: { strips: { [name]: null } } }) }]);
}

function seg(options, current, onPick, fmt = String) {
  return h("div.ui-seg", {}, ...options.map((v) => h("button" + (v === current ? ".on" : ""), { onclick: (e) => { onPick(v); e.target.parentElement.querySelectorAll("button").forEach((b) => b.classList.toggle("on", b === e.target)); } }, fmt(v))));
}
const GATES = [["x..x..x...x..x..", "tresillo"], ["x...x...x...x...", "on the beat"], ["..x...x...x...x.", "off-beat"], ["x.x.x.x.x.x.x.x.", "eighths"], ["xx.xx.x.xx.x.xx.", "stutter"]];
function fxDialog(name) {
  const f = A.fxOf(name);
  const row = (label, ...kids) => h("div.frow", {}, h("span.flabel", {}, label), ...kids);
  const pattern = h("input.ui-input.mono", { value: f.gate.pattern, spellcheck: false, style: { width: "220px" }, title: "x = open, . = shut, one character per step (up to 64)",
    onchange: (e) => { const v = e.target.value.trim(); if (/^[xX.]{1,64}$/.test(v)) A.setFx(name, "gate", { pattern: v }); else toast("A pattern is x (open) and . (shut), 1–64 steps.", true); } });
  const body = h("div.fxdlg", {},
    h("h4", {}, "Tremolo"), row("one swell per", seg([1, 2, 4, 8, 16], f.tremolo.beats, (v) => A.setFx(name, "tremolo", { beats: v }), (v) => `${v} beat${v > 1 ? "s" : ""}`)),
    row("depth", seg([0.5, 0.75, 1], f.tremolo.depth, (v) => A.setFx(name, "tremolo", { depth: v }), (v) => `${v * 100}%`)),
    row("phase", seg([0, 90, 120, 180, 240, 270], f.tremolo.phase_deg, (v) => A.setFx(name, "tremolo", { phase_deg: v }), (v) => `${v}°`)),
    h("h4", {}, "Gate"), row("pattern", h("div.ui-seg", {}, ...GATES.map(([p, l]) => h("button" + (p === f.gate.pattern ? ".on" : ""), { title: p, onclick: () => { pattern.value = p; A.setFx(name, "gate", { pattern: p }); } }, l)))),
    row("", pattern),
    row("one step per", seg([1, 0.5, 0.25, 0.125], f.gate.step_beats, (v) => A.setFx(name, "gate", { step_beats: v }), (v) => ({ 1: "beat", 0.5: "8th", 0.25: "16th", 0.125: "32nd" })[v])),
    h("h4", {}, "Sweep"), row("one sweep per", seg([4, 8, 16, 32], f.sweep.beats, (v) => A.setFx(name, "sweep", { beats: v }), (v) => `${v} beats`)),
    row("resonance", seg([0.2, 0.4, 0.7, 0.9], f.sweep.resonance, (v) => A.setFx(name, "sweep", { resonance: v }), (v) => `${Math.round(v * 100)}%`)),
    row("phase", seg([0, 90, 120, 180, 240, 270], f.sweep.phase_deg, (v) => A.setFx(name, "sweep", { phase_deg: v }), (v) => `${v}°`)),
    h("p.hint", {}, "Phases spread across speakers make the effect travel around the room: 0°, 120° and 240° on three speakers circle it once per cycle."));
  modal({ title: `${name}: effects`, body });
}
function filterDialog(name) {
  const st = strip(name);
  const num = (k, ph) => h("input.ui-input.num", { type: "number", min: 10, max: 20000, step: 1, value: st[k] ?? "", placeholder: ph,
    onchange: (e) => { const v = +e.target.value; patch({ scene: { strips: { [name]: { [k]: v >= 10 && v <= 20000 ? v : null } } } }); } });
  modal({ title: `${name}: exact filters`, body: h("div.fxdlg", {},
    h("div.frow", {}, h("span.flabel", {}, "high-pass"), num("hp_hz", "off"), h("span.hint", {}, "Hz")),
    h("div.frow", {}, h("span.flabel", {}, "low-pass"), num("lp_hz", "off"), h("span.hint", {}, "Hz")),
    h("p.hint", {}, "Both at once make a band-pass, as on the strip's Filter.")) });
}

// ---- transport ----
let peaks = null, peaksKey = "";
async function loadPeaks(key) {
  if (key === peaksKey) return;
  peaksKey = key; peaks = null;
  if (key) try { peaks = await (await fetch(`/api/overview?n=800`, { cache: "no-store" })).json(); } catch (e) { peaks = null; }
  drawWave();
}
function drawWave() {
  const canvas = live?.wave;
  if (!canvas?.isConnected) return;
  const r = canvas.getBoundingClientRect();
  const dpr = devicePixelRatio || 1;
  canvas.width = Math.max(1, r.width * dpr); canvas.height = Math.max(1, r.height * dpr);
  const c = canvas.getContext("2d");
  c.clearRect(0, 0, canvas.width, canvas.height);
  const d = S.tele?.duration_s;
  if (!peaks?.length || !d) return;
  const max = Math.max(...peaks, 1e-6), mid = canvas.height / 2, w = canvas.width / peaks.length;
  c.fillStyle = "rgba(169, 156, 255, 0.5)";
  peaks.forEach((p, i) => { const y = Math.sqrt(p / max) * mid * 0.9; c.fillRect(i * w, mid - y, Math.max(1, w - 0.4 * dpr), Math.max(1, 2 * y)); });
  // the beat grid: bars (4 beats) when they are 6 px apart or more, beats when 6 px apart
  const g = A.grid();
  const pxPerBeat = (60 / g.bpm / d) * canvas.width;
  for (const [every, alpha] of [[1, 0.07], [4, 0.2]]) {
    if (pxPerBeat * every < 6 * dpr) continue;
    c.fillStyle = `rgba(255,255,255,${alpha})`;
    const first = Math.ceil(A.beatAt(0) / every) * every;
    for (let b = first; ; b += every) {
      const s = g.beat0_s + (b * 60) / g.bpm;
      if (s > d) break;
      if (s >= 0) c.fillRect((s / d) * canvas.width, 0, Math.max(1, dpr * (every === 4 ? 1 : 0.5)), canvas.height);
    }
  }
}
function waveBox() {
  const canvas = h("canvas");
  const head = h("div.head");
  const box = h("div.wave", { title: "click or drag to seek" }, canvas, head, h("div.msg"));
  const seekAt = (e) => {
    const d = S.tele?.duration_s;
    if (!d) return;
    const r = box.getBoundingClientRect();
    const pos = Math.max(0, Math.min(1, (e.clientX - r.left) / r.width)) * d;
    head.style.transform = `translateX(${(pos / d) * r.width}px)`;
    return pos;
  };
  box.addEventListener("pointerdown", (e) => {
    box.setPointerCapture(e.pointerId);
    box.dataset.drag = 1;
    seekAt(e);
    const mv = (ev) => seekAt(ev);
    const up = (ev) => { delete box.dataset.drag; box.removeEventListener("pointermove", mv); box.removeEventListener("pointerup", up); const p = seekAt(ev); if (p !== undefined) cmd("seek", { pos_s: p }).catch(() => {}); };
    box.addEventListener("pointermove", mv);
    box.addEventListener("pointerup", up);
  });
  new ResizeObserver(() => { if (box.isConnected) { live.waveW = box.clientWidth; drawWave(); } }).observe(box);
  live.wave = canvas; live.head = head; live.waveBox = box;
  return box;
}

function tempoBlock() {
  const g = A.grid();
  const bpm = h("button.bpm", { title: "the beat grid the effects and the spin follow. Click: halve, double, set beat 1, back to the track's own.",
    onclick: (e) => menu(e.clientX, e.clientY, [{ head: `${g.bpm.toFixed(1)} bpm · ${({ detected: "detected from the audio", sidecar: "the studio's measured tempo", manifest: "from the track's manifest", scene: "tapped / set here", live: "detected live from the input (every 3 s)", none: "no grid: tap the tempo" })[g.from] || g.from}` },
      { label: "Double (×2)", fn: A.doubleTempo }, { label: "Halve (÷2)", fn: A.halveTempo },
      { label: "The beat playing now is beat 1", fn: A.downbeatNow },
      { label: "Back to the track's own grid", disabled: !S.doc.scene.tempo, fn: A.autoTempo }]) },
    h("b", { "data-bpm": 1 }, g.bpm.toFixed(1)), h("span", {}, "bpm"));
  const dots = h("span.beats", { "aria-hidden": "true" }, h("i"), h("i"), h("i"), h("i"));
  live.beats = dots;
  return h("div.tempo", {}, bpm, dots,
    g.from === "scene" ? h("span.ui-chip.accent", { title: "set by tap; the menu goes back to the track's own grid" }, "tap") : g.from === "none" ? h("span.ui-chip.warn", {}, "no grid") : null,
    h("button.ui-btn.small", { title: "tap the tempo on the beat (T)", onclick: A.tap }, "Tap"));
}

function sourceTitle() {
  const src = S.doc.scene.sources?.[0];
  if (!src) return "nothing loaded";
  if (src.generator) return src.generator === "click" ? "click train" : "pink noise";
  if (src.input) return `live · ${src.input}`;
  return src.files.map((f) => f.split("/").pop()).join(" + ");
}

// ---- dialogs ----
async function loadDialog() {
  let dir = "outputs/spatial";
  // Live: anything the Mac plays (Spotify…) with its sound output set to BlackHole, or an interface's input.
  const ins = (S.devices.length ? S.devices : await loadDevices()).filter((d) => d.input_channels > 0 && d.kind !== "bluetooth");
  const pick = h("select.ui-input", { "aria-label": "live input device" },
    ...ins.map((d) => h("option", { value: d.name, selected: /blackhole/i.test(d.name) || undefined }, d.name)));
  const liveRow = h("div.srcbar", {}, h("span.hint", { title: "Set the Mac's sound output to BlackHole 2ch (Sound settings or the menu bar), then play Spotify or anything else: it comes in here, to place, spin and effect like a track." }, "Live input:"),
    pick, h("button.ui-btn.small", { disabled: !ins.length, onclick: () => load({ input: pick.value }) }, "Listen live"));
  const list = h("div.files");
  const crumbs = h("div.crumbs");
  const path = h("input.ui-input", { placeholder: "or a path: outputs/…/track.flac, or absolute", style: { flex: "1" } });
  const m = modal({ title: "Load a track", wide: true, body: h("div.view", { style: { gap: "10px" } },
    crumbs, list,
    h("div.srcbar", {}, path, h("button.ui-btn", { onclick: () => load({ file: path.value.trim() }) }, "Load path")),
    h("div.srcbar", {}, h("span.hint", {}, "Test signals:"),
      h("button.ui-btn.small", { onclick: () => load({ generator: "pink", channels: 2 }) }, "Pink noise"),
      h("button.ui-btn.small", { onclick: () => load({ generator: "click", channels: 2, bpm: 120 }) }, "Click train")),
    liveRow) });
  async function load(args) {
    if (args.file === "") return;
    try { await cmd("load", args); m.close(); sceneName = ""; } catch (e) { /* toasted */ }
  }
  async function go(d) {
    try {
      const r = await (await fetch("/api/files?dir=" + encodeURIComponent(d), { cache: "no-store" })).json();
      if (r.error) throw new Error(r.error);
      dir = r.dir;
      const parts = dir.split("/");
      const rootAt = parts.findIndex((p) => p === "outputs" || p === "audio-data");
      crumbs.replaceChildren(...parts.slice(rootAt).flatMap((p, i) => [i ? " / " : "", h("a", { onclick: () => go(parts.slice(0, rootAt + i + 1).join("/")) }, p)]),
        "  ·  ", h("a", { onclick: () => go("outputs") }, "outputs"), "  ", h("a", { onclick: () => go("audio-data") }, "audio-data"));
      list.replaceChildren(...(r.entries.length ? r.entries : [{ name: "(empty)", none: true }]).map((e) => e.none ? h("div.hint", { style: { padding: "10px" } }, "nothing here")
        : h("button", { onclick: () => (e.dir ? go(`${dir}/${e.name}`) : load({ file: `${dir}/${e.name}` })) },
          e.dir ? "📁" : "♪", e.name, e.dir ? "" : h("span.sz", {}, `${(e.size / 1e6).toFixed(1)} MB`))));
    } catch (e) { if (d !== "outputs") go("outputs"); else list.replaceChildren(h("div.hint", {}, e.message)); }
  }
  go(dir);
}

async function scenesMenu(ev) {
  let names = [];
  try { names = await (await fetch("/api/scenes", { cache: "no-store" })).json(); } catch (e) { /* none */ }
  menu(ev.clientX, ev.clientY, [{ head: names.length ? "Open a saved scene" : "No saved scenes yet" },
    ...names.map((n) => ({ label: n, fn: async () => { try { await cmd("load", { scene: n }); sceneName = n; toast(`Scene ${n} loaded`); } catch (e) { /* toasted */ } } })),
    "-", { label: "Save this scene…", hint: "⌘S", fn: save }]);
}

function save() {
  const name = h("input.ui-input", { value: sceneName || "", placeholder: "scene name (letters, digits, - _ .)", style: { width: "100%" } });
  const doSave = async () => {
    const n = name.value.trim();
    try { await cmd("save", { scene: n }); sceneName = n; toast(`Saved scene ${n}`); draw(true); return true; } catch (e) { return false; }
  };
  const m = modal({ title: "Save scene", body: h("div.view", { style: { gap: "8px" } }, name,
    h("div.hint", {}, "Saves what plays where: the source, routes, placed sources, strips with their effects, spin, tempo and the A/B morph, to outputs/spatial/scenes/. Speaker positions belong to the rig and save on every change.")),
    actions: [{ label: "Cancel", ghost: true }, { label: "Save", primary: true, fn: async () => (await doSave()) || false }] });
  name.addEventListener("keydown", async (e) => { if (e.key === "Enter") { if (await doSave()) m.close(); } });
  setTimeout(() => name.focus(), 0);
}

function matrix() {
  const gs = groups(), outs = enabledOutputs().map(([n]) => n);
  if (!gs.length || !outs.length) return toast("Load a track and add speakers first.", true);
  const placed = placedSet();
  const tbl = h("table.matrix", {},
    h("tr", {}, h("th", {}, "source ↓  speaker →"), ...outs.map((o) => h("th", {}, o))),
    ...gs.map((g) => h("tr", {}, h("td", {}, g.label, placed.has(g.label) ? h("span.hint", {}, "  (in the room)") : null),
      ...outs.map((o) => h("td", {}, h("input", { type: "checkbox", disabled: placed.has(g.label), checked: routes().some((r) => r.from === g.label && r.to === o),
        onchange: (e) => (e.target.checked ? addRoute(g.label, o) : removeRoute(g.label, o)) }))))));
  modal({ title: "Routing", body: h("div.view", {}, tbl, h("div.hint", {}, "Every source can feed any number of speakers. Until you change anything, sources go to speakers in order. A source placed in the room is panned by the map instead.")) });
}

// ---- spin and morph (under the map) ----
const fmtSpin = (x) => `${x.toFixed(1)}×`;
function roomFoot() {
  const spin = S.doc.scene.spin || 0;
  const hasPlaced = placedSet().size > 0;
  const tip = "turn the sources around you, in turns per 32 bars at the track's tempo (R toggles)" + (hasPlaced ? "" : ". Sources not yet in the room are placed on the speaker they play from first.");
  const still = h("button.ui-btn.small" + (spin ? "" : ".on"), { title: "stop turning (the room stays where it is)", onclick: () => A.setSpin(0) }, "still");
  live.spinv = h("span.spinv", {}, spin ? fmtSpin(A.spinSpeed()) : "—");
  live.spin = h("input.spinr", { type: "range", min: A.SPIN_MIN, max: A.SPIN_MAX, step: 0.1, value: A.spinSpeed() || 1, title: tip, "aria-label": "spin speed, turns per 32 bars",
    oninput: (e) => { live.spinv.textContent = fmtSpin(+e.target.value); A.setSpinSpeed(+e.target.value, true); } });
  const dir = h("button.ui-btn.small", { title: "direction", disabled: !spin, onclick: A.reverseSpin, "aria-label": "reverse the spin" }, spin < 0 ? "↺" : "↻");
  return h("div.roomfoot", {}, h("span.flabel", {}, "Spin"), still, live.spin, live.spinv, dir, h("span.grow"), morphBlock());
}

// The morph: two saved mixes, A and B, and a crossfader that glides the whole room between them
// (every speaker's level, filter and reverb, the master, and where each placed source sits).
// The block always shows the same shape: slot A, the fader, slot B; until both are saved the
// fader is disabled and its caption says the next step.
const MORPHS = "levels, filters, reverb and source positions";
function morphBlock() {
  const sn = S.doc.scene.snapshots || {};
  const both = !!(sn.A && sn.B);
  const slot = (k) => {
    const has = !!sn[k];
    const b = h("button.mslot" + (has ? ".full" : ""), {
      title: has ? (both ? `Mix ${k}: click to jump there (the fader snaps to ${k}). ▾ to re-save or clear.` : `Mix ${k} is saved. ▾ to re-save or clear.`) : `Save the mix as it sounds now as ${k}: ${MORPHS}.`,
      onclick: () => (has ? (both ? A.morph(k === "A" ? 0 : 1) : null) : A.storeSnapshot(k)),
    }, has ? k : `Save ${k}`);
    if (!has) return b;
    const more = h("button.mslot-more", { "aria-label": `mix ${k} options`, title: `re-save or clear ${k}`, onclick: (e) => menu(e.clientX, e.clientY, [{ head: `Mix ${k}` },
      both ? { label: `Jump to ${k}`, fn: () => A.morph(k === "A" ? 0 : 1) } : null,
      { label: `Re-save the current mix as ${k}`, fn: () => A.storeSnapshot(k) },
      "-", { label: `Clear ${k}`, fn: () => patch({ scene: { snapshots: { [k]: null } } }) },
      { label: "Clear A and B", fn: () => patch({ scene: { snapshots: null } }) }].filter(Boolean)) }, "▾");
    return h("span.mslotw", {}, b, more);
  };
  const fader = h("input.xfader", { type: "range", min: 0, max: 1, step: 0.01, value: both ? A.morphX() : 0.5, disabled: !both,
    "aria-label": "crossfade from mix A to mix B", title: both ? `Glide ${MORPHS} from A to B (← →, APC fader 9). Moving it overwrites hand changes to those.` : "",
    oninput: (e) => A.morph(+e.target.value) });
  const cap = h("span.mcap", {}, both ? "levels · filters · reverb · positions"
    : sn.A ? "now change the mix, then save B" : sn.B ? "now change the mix, then save A" : "save a mix, change it, save another, fade");
  live.xfader = both ? fader : null;
  live.mslots = [slot("A"), slot("B")];
  return h("div.morph", { title: `Morph: crossfade between two saved mixes (${MORPHS}).` },
    h("span.flabel", {}, "Morph"), live.mslots[0], h("span.mfade", {}, fader, cap), live.mslots[1]);
}


// ---- the view ----
function structureKey() {
  const t = S.tele, sc = S.doc.scene;
  const outs = enabledOutputs();
  return JSON.stringify([sceneName, outs.map(([n, o]) => [n, o.kind, o.calibration?.at]), t.sources.map((s) => [s.status, s.groups]), t.duration_s, !!t.click_bpm,
    sc.routes, (t.routes || []).map((r) => [r.from, r.to, r.panned ? r.gain_db > -12 : r.gain_db]), Object.keys(sc.objects || {}), sc.sources,
    !!sc.snapshots?.A, !!sc.snapshots?.B, !sc.spin, sc.spin < 0, A.grid().from, Math.round(A.grid().bpm * 10),
    outs.map(([n]) => { const o = otele(n); return [o?.status, o?.stale, o?.kind, o?.underruns, o?.slips]; }),
    outs.map(([n]) => { const s = strip(n); return [s.mute, s.solo, Object.values(A.fxOf(n)).map((f) => f.on)]; })]);
}

// A rebuild makes a new rack, scrolled to the top. So it keeps the old rack's offset, and waits while
// the rack is being scrolled (a rebuild mid-swipe kills the trackpad's momentum), retrying once it stops.
let rackTop = 0, rackScrollAt = 0, rackRetry = 0;
const RACK_SETTLE_MS = 250;
function onRackScroll(e) {
  rackTop = e.target.scrollTop;
  rackScrollAt = performance.now();
  clearTimeout(rackRetry);
  rackRetry = setTimeout(() => draw(), RACK_SETTLE_MS);
}

function draw(force = false) {
  if (!root || !S.doc || !S.tele) return;
  const key = structureKey();
  if (!force && key === built) return values();
  if (document.activeElement?.matches?.("input[type=range]:active") && root.contains(document.activeElement)) return values();
  if (dragging || root.querySelector(".knob.drag, .band.drag")) return values();
  if (!force && performance.now() - rackScrollAt < RACK_SETTLE_MS) return values();
  built = key;
  live = { strips: {} };
  const t = S.tele, sc = S.doc.scene;
  const playing = t.playing;
  const src = t.sources[0];
  const status = !src ? "" : src.status === "ready" ? "" : src.status;
  const master = h("input", { type: "range", min: -60, max: 6, step: 0.5, value: sc.master_db, "aria-label": "master level",
    title: "master level. Run near 0 dB with the speakers turned down: less hiss than a quiet signal into loud speakers.",
    oninput: (e) => { live.mv.textContent = fmtDb(+e.target.value); patchSoon({ scene: { master_db: +e.target.value } }); } });
  live.master = master; live.mv = h("span.v", {}, fmtDb(sc.master_db));
  const loopBtn = h("button.ui-btn" + (S.doc.transport.loop ? ".on" : ""), { title: "loop the track", "aria-pressed": S.doc.transport.loop ? "true" : "false", onclick: () => patch({ transport: { loop: !S.doc.transport.loop } }), html: icon("loop") + "Loop" });
  live.loop = loopBtn;
  const gs = groups();
  const placed = placedSet();
  const tray = h("div.tray", {}, h("span.flabel", {}, "Sources"),
    ...gs.map((g) => {
      const n = routes().filter((r) => r.from === g.label).length;
      const inRoom = placed.has(g.label);
      const c = h("span.gchip" + (inRoom ? ".inroom" : ""), { style: { "--c": colorOf(g.label) }, title: "drag into the room to place it, or onto a speaker to route it there" + (g.ch.length === 2 ? "; ⋯ splits left and right" : "") },
        h("i"), g.label, h("span.ch", {}, g.ch.length === 2 ? "stereo" : "mono"), inRoom ? h("span.ch", {}, "in the room") : n ? h("span.ch", {}, `→ ${n}`) : null,
        h("button", { title: "split, join, place, send everywhere", "aria-label": `${g.label} options`, onclick: (e) => {
          e.stopPropagation();
          const pre = g.label.slice(0, -1);
          const pair = /(^| )[LR]$/.test(g.label) && gs.some((x) => x.label === pre + "L") && gs.some((x) => x.label === pre + "R");
          menu(e.clientX, e.clientY, [{ head: g.label },
            inRoom ? null : { label: "Place in the room (at the listener)", fn: () => A.place(g.label, [0, 0]) },
            g.ch.length === 2 ? { label: "Split into left and right", fn: () => splitGroup(g) } : null,
            pair ? { label: `Join ${pre}L + ${pre}R into stereo`, fn: () => joinGroup(g) } : null,
            { label: "Send to every speaker", fn: () => setRoutes([...routes().filter((r) => r.from !== g.label), ...enabledOutputs().map(([o]) => ({ from: g.label, to: o, gain_db: 0 }))], g.label) },
            { label: "Unroute", disabled: !n && !inRoom, fn: () => setRoutes(routes().filter((r) => r.from !== g.label), g.label) }].filter(Boolean));
        } }, "⋯"));
      draggableChip(c, g.label);
      return c;
    }),
    gs.length ? null : h("span.hint", {}, src ? (status || "…") : "load a track to see its channels here"),
    h("span.grow"),
    !sc.routes?.length && gs.length && placed.size < gs.length ? h("span.hint", { title: "sources go to speakers in order until you route or place one" }, "auto-routed") : null,
    h("button.ui-btn.small", { onclick: matrix, html: icon("grid") + "Routing" }));
  const outs = enabledOutputs();
  const empty = !src;
  map.touch();
  root.replaceChildren(
    h("section.deck", { "aria-label": "track and transport" },
      h("div.srcbar", {},
        h("button.ui-btn" + (empty ? ".primary" : ""), { onclick: loadDialog }, "Load track"),
        h("span.title", { title: (sc.sources?.[0]?.files || []).join("\n") }, sourceTitle()),
        status ? h("span.ui-chip" + (status.startsWith("error") ? ".bad" : ".dim"), {}, status) : null,
        sceneName ? h("span.ui-chip.accent", { title: "the scene you loaded or saved last" }, sceneName) : null,
        h("span.grow"),
        h("button.ui-btn", { onclick: scenesMenu }, "Scenes ▾"),
        h("button.ui-btn", { onclick: save, title: "save the scene (⌘S)" }, "Save")),
      h("div.transport", {},
        h("button.ui-btn.playbtn" + (playing ? ".on" : ".primary"), { title: "play / pause (space)", "aria-label": playing ? "pause" : "play", disabled: !src, onclick: A.togglePlay, html: icon(playing ? "pause" : "play") }),
        (live.time = h("span.time", {}, " ")),
        waveBox(), sc.sources?.[0]?.input ? null : loopBtn, tempoBlock(),
        h("div.master", {}, h("span.flabel", {}, "Master"), master, live.mv)),
      t.click_bpm ? h("div.hint", { style: { color: "var(--warn)" } }, `The sync click is playing instead of the track (${t.click_bpm} bpm). Play turns it off.`) : null),
    h("section.traycard", { "aria-label": "sources" }, tray),
    h("div.stage", {},
      h("section.roomcard", { "aria-label": "the room" }, map.el,
        empty ? h("div.roomempty", {}, h("p", {}, "Load a track, then drag its sources into the room."), h("button.ui-btn.primary", { onclick: loadDialog }, "Load track")) : null,
        roomFoot()),
      outs.length ? (live.rack = h("div.rack", { onscroll: onRackScroll }, ...outs.map(([n, o]) => stripCard(n, o))))
        : h("div.empty", {}, "No speakers yet. ", h("a", { href: "#speakers", onclick: () => location.reload() }, "Add them in step 1"), ".")));
  const pkey = t.duration_s && src?.status === "ready" ? JSON.stringify([sc.sources.map((s) => s.files), t.duration_s, A.grid()]) : "";
  if (live.rack) live.rack.scrollTop = rackTop;
  peaksKey === pkey && pkey ? requestAnimationFrame(drawWave) : loadPeaks(pkey);
  values();
}

/** Push values into the controls without rebuilding (a knob or fader moved elsewhere: morph, MIDI, another tab). */
function values() {
  if (!live) return;
  for (const [n, s] of Object.entries(live.strips)) {
    const st = strip(n);
    s.filt.set(st.hp_hz, st.lp_hz);
    s.space.set(st.reverb);
    if (document.activeElement !== s.fader) { s.fader.value = Math.max(-60, st.gain_db); s.dbv.textContent = fmtDb(st.gain_db); }
  }
  if (live.master && document.activeElement !== live.master) { live.master.value = S.doc.scene.master_db; live.mv.textContent = fmtDb(S.doc.scene.master_db); }
  if (live.xfader && document.activeElement !== live.xfader) live.xfader.value = A.morphX();
  if (live.spin && document.activeElement !== live.spin && A.spinSpeed()) { live.spin.value = A.spinSpeed(); live.spinv.textContent = fmtSpin(A.spinSpeed()); }
  if (live.xfader) { const x = A.morphX(); live.mslots?.forEach((el, i) => el.classList.toggle("at", Math.abs(x - i) < 0.005)); }
}

const meters = {};
/** Change a text in place: no node is replaced, so nothing re-lays out around it. */
const setText = (el, text) => { const n = el?.firstChild; if (n && n.data !== text) n.data = text; };
function animate() {
  loop = requestAnimationFrame(animate);
  if (!root?.isConnected || !S.tele || !live) return;
  map.frame();
  const t = S.tele;
  const pos = A.heardNow();
  setText(live.time, t.duration_s ? `${fmtTime(pos)} / ${fmtTime(t.duration_s)}` : fmtTime(pos));
  // waveW is cached by a ResizeObserver: reading clientWidth here would force a layout every frame
  if (live.head && !live.waveBox.dataset.drag) live.head.style.transform = `translateX(${t.duration_s ? Math.min(1, pos / t.duration_s) * (live.waveW || 0) : 0}px)`;
  const beat = A.beatAt(pos);
  if (live.beats) {
    const k = t.playing ? ((Math.floor(beat) % 4) + 4) % 4 : -1;
    [...live.beats.children].forEach((d, i) => d.classList.toggle("on", i === k));
  }
  for (const [n, s] of Object.entries(live.strips)) {
    const pk = otele(n)?.peak_db ?? -90;
    meters[n] = Math.max(pk, (meters[n] ?? -90) - 0.9);
    s.meter.style.transform = `scaleY(${Math.max(0, Math.min(1, (meters[n] + 60) / 60)).toFixed(3)})`;
    for (const pad of s.pads.children) {
      const kind = pad.dataset.pad.split("\u0000")[1];
      pad.style.setProperty("--lit", t.playing ? A.fxLight(n, kind, beat).toFixed(2) : pad.classList.contains("on") ? "0.6" : "0");
    }
  }
}

function tele() {
  if (!root) return;
  if (S.teleStruct) draw();
  const msg = live?.waveBox?.querySelector(".msg");
  const lv = S.tele.live;
  if (msg) msg.textContent = lv ? `live · ${lv.status}${lv.status === "on air" ? ` · ${Math.round(lv.latency_ms)} ms from the input to the room (engine ${lv.engine_ms.toFixed(1)} ms)` : ""}`
    : S.tele.duration_s ? "" : S.tele.sources[0]?.status === "loading" ? "decoding…" : S.tele.sources.length ? "" : "no track";
  for (const [n] of enabledOutputs()) { const d = root.querySelector(`[data-dot="${CSS.escape(n)}"]`); if (d) d.className = "dot " + statusClass(otele(n)); }
}

export const play = {
  el() { root = h("div.view.perform"); built = ""; draw(); return root; },
  show() { cancelAnimationFrame(loop); loop = requestAnimationFrame(animate); },
  hide() { cancelAnimationFrame(loop); },
  doc: () => draw(),
  tele,
  save,
};
