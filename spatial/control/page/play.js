// Step 3, Play: load a file (or a saved scene), the transport on an overview waveform, the
// source's groups as chips you drag onto a speaker's strip to route them (split a stereo group
// into L and R first to send each side to its own speaker), and one strip per speaker: filters,
// reverb, fader with meter, mute, solo. The full routing matrix is a popover.
import { menu } from "/sa3/ui/menu.js";
import { modal } from "/sa3/ui/modal.js";
import { icon } from "/sa3/ui/icons.js";
import { S, h, patch, patchSoon, cmd, enabledOutputs, otele, strip, routes, groups, statusClass, fmtTime, fmtDb, ago, toast } from "./store.js";

let root = null, sig = "", sceneName = "";
const meters = {};

function el() { root = h("div.view"); sig = ""; draw(); return root; }

// ---- routing ----
function setRoutes(list) { patch({ scene: { routes: list } }); }
function addRoute(from, to, gain_db = 0) {
  const list = routes();
  if (list.some((r) => r.from === from && r.to === to)) return;
  setRoutes([...list, { from, to, gain_db }]);
}
function moveRoute(from, fromOut, to) {
  if (fromOut === to) return;
  const list = routes();
  const r = list.find((x) => x.from === from && x.to === fromOut);
  setRoutes([...list.filter((x) => x !== r && !(x.from === from && x.to === to)), { ...(r || { from, gain_db: 0 }), to }]);
}
const removeRoute = (from, to) => setRoutes(routes().filter((r) => !(r.from === from && r.to === to)));

/** Replace one source's groups (sources replace whole in a merge patch); routes follow `rename`. */
function setGroups(srcIdx, gs, rename) {
  const sources = structuredClone(S.doc.scene.sources);
  sources[srcIdx].groups = gs.map(({ label, ch }) => ({ label, ch }));
  // Automatic routing stays automatic: after a split, L goes to the first speaker and R to the second.
  if (!S.doc.scene.routes?.length) return patch({ scene: { sources } });
  const list = [];
  for (const r of routes()) for (const to of rename(r.from)) list.push({ ...r, from: to });
  patch({ scene: { sources, routes: list.filter((r, i) => list.findIndex((x) => x.from === r.from && x.to === r.to) === i) } });
}
function splitGroup(g) {
  const gs = groups().filter((x) => x.src === g.src);
  // "track 1-2" → "track L" / "track R"; the only group in the scene → plain "L" / "R"
  const base = groups().length === 1 ? "" : g.label.replace(/ \d+-\d+$/, "") + " ";
  let [L, R] = [`${base}L`, `${base}R`];
  if (groups().some((x) => x !== g && (x.label === L || x.label === R))) [L, R] = [`${g.label} L`, `${g.label} R`];
  setGroups(g.src, gs.flatMap((x) => (x.label === g.label ? [{ label: L, ch: [g.ch[0]] }, { label: R, ch: [g.ch[1]] }] : [x])),
    (from) => (from === g.label ? [L] : [from]));
  toast(S.doc.scene.routes?.length ? `Split into ${L} and ${R}. Drag ${R} onto another speaker.` : `Split into ${L} and ${R}: they go to your first two speakers. Drag to change.`);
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

// ---- drag and drop: a group chip (from the tray, or a routed chip from a strip) onto a strip ----
let dragging = null; // {from, fromOut}
function draggableChip(chip, from, fromOut = null) {
  chip.draggable = true;
  chip.addEventListener("dragstart", (e) => { dragging = { from, fromOut }; e.dataTransfer.setData("text/plain", from); e.dataTransfer.effectAllowed = "copyMove"; chip.classList.add("dragging"); });
  chip.addEventListener("dragend", () => { dragging = null; chip.classList.remove("dragging"); root?.querySelectorAll(".strip.drop").forEach((s) => s.classList.remove("drop")); });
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

// ---- strips ----
const LOG = (min, max) => ({ to: (v) => min * Math.pow(max / min, v), from: (f) => Math.log(f / min) / Math.log(max / min) });
const HP = LOG(20, 2000), LP = LOG(100, 20000);
const fmtHz = (f) => (f >= 1000 ? (f / 1000).toFixed(f >= 10000 ? 0 : 1) + " kHz" : Math.round(f) + " Hz");
const setStrip = (name, p, soon = true) => (soon ? patchSoon : patch)({ scene: { strips: { [name]: p } } });

function knob(label, value, text, off, onInput, title) {
  const v = h("span.v" + (off ? ".off" : ""), {}, text);
  const input = h("input", { type: "range", min: 0, max: 1000, value: Math.round(value * 1000), title,
    oninput: (e) => { const r = onInput(e.target.value / 1000); v.textContent = r.text; v.classList.toggle("off", r.off); } });
  return h("div.knob", {}, h("label", { title }, label), input, v);
}

function stripCard(name, o) {
  const st = strip(name);
  const t = otele(name);
  const anySolo = enabledOutputs().some(([n]) => strip(n).solo);
  const feeds = routes().filter((r) => r.to === name);
  const feedBox = h("div.feeds", {}, ...feeds.map((r) => {
    const c = h("span.gchip.routed", { title: "drag to another speaker to move it; click for gain or remove" },
      r.from, r.gain_db ? h("span.ch", {}, fmtDb(r.gain_db)) : null,
      h("button", { title: "remove", onclick: (e) => { e.stopPropagation(); removeRoute(r.from, name); } }, "×"));
    c.onclick = (e) => menu(e.clientX, e.clientY, [{ head: `${r.from} → ${name}` },
      ...[0, -3, -6, -12].map((g) => ({ label: `Gain ${fmtDb(g)}`, hint: r.gain_db === g ? "✓" : "", fn: () => setRoutes(routes().map((x) => (x.from === r.from && x.to === name ? { ...x, gain_db: g } : x))) })),
      "-", { label: "Remove", danger: true, fn: () => removeRoute(r.from, name) }]);
    draggableChip(c, r.from, name);
    return c;
  }), feeds.length ? null : h("span.ph", {}, "drop a source here"));
  const hp = knob("HP", st.hp_hz ? HP.from(st.hp_hz) : 0, st.hp_hz ? fmtHz(st.hp_hz) : "off", !st.hp_hz, (v) => {
    const f = v < 0.01 ? null : Math.round(HP.to(v));
    setStrip(name, { hp_hz: f });
    return { text: f ? fmtHz(f) : "off", off: !f };
  }, "high-pass: cut the lows below this (far left = off)");
  const lp = knob("LP", st.lp_hz ? LP.from(st.lp_hz) : 1, st.lp_hz ? fmtHz(st.lp_hz) : "off", !st.lp_hz, (v) => {
    const f = v > 0.99 ? null : Math.round(LP.to(v));
    setStrip(name, { lp_hz: f });
    return { text: f ? fmtHz(f) : "off", off: !f };
  }, "low-pass: cut the highs above this (far right = off)");
  const verb = knob("Verb", st.reverb, st.reverb ? st.reverb.toFixed(2) : "dry", !st.reverb, (v) => {
    const r = Math.round(v * 100) / 100;
    setStrip(name, { reverb: r });
    return { text: r ? r.toFixed(2) : "dry", off: !r };
  }, "reverb amount (wet)");
  const dbv = h("span.db", {}, fmtDb(st.gain_db));
  const fader = h("input", { type: "range", min: -60, max: 12, step: 0.5, value: st.gain_db, title: "speaker gain (double-click: 0 dB)",
    oninput: (e) => { const g = +e.target.value; dbv.textContent = fmtDb(g); setStrip(name, { gain_db: g <= -60 ? -120 : g }); },
    ondblclick: (e) => { e.target.value = 0; dbv.textContent = fmtDb(0); setStrip(name, { gain_db: 0 }, false); } });
  const cal = o.calibration || {};
  const card = h("div.card.strip" + (st.mute || (anySolo && !st.solo) ? ".dim" : ""), {},
    h("div.top", {}, h("span.dot." + (statusClass(t) || "x"), { "data-dot": name, title: t?.status || "" }), h("span.name", {}, name),
      h("button.ui-btn.small.ghost", { title: "a one-second noise burst on this speaker", onclick: () => cmd("identify", { output: name }).catch(() => {}) }, "Identify")),
    h("div.meta", {}, t?.kind || o.kind || "", t?.status && t.status !== "ok" ? h("span.ui-chip.bad", {}, t.status) : null,
      t?.delay_ms ? `· delayed ${t.delay_ms.toFixed(1)} ms` : "", t?.stale ? h("span.ui-chip.warn", { title: "its stream reopened since Sync was locked in" }, "stale") : cal.at ? `· synced ${ago(cal.at)}` : "",
      t?.underruns || t?.slips ? h("span.ui-chip.warn", { title: "underruns / slips since the stream opened" }, `${t.underruns}u ${t.slips}s`) : null),
    feedBox,
    h("div.body", {}, h("div.knobs", {}, hp, lp, verb), h("div.fader", {}, fader, h("div.meter-v", {}, h("b", { "data-meter": name })))),
    h("div.foot", {}, dbv,
      h("button.ui-btn.ms.mute" + (st.mute ? ".on" : ""), { title: "mute", onclick: () => setStrip(name, { mute: !st.mute }, false) }, "M"),
      h("button.ui-btn.ms.solo" + (st.solo ? ".on" : ""), { title: "solo", onclick: () => setStrip(name, { solo: !st.solo }, false) }, "S")));
  dropZone(card, name);
  return card;
}

// ---- transport ----
let peaks = null, peaksKey = "";
async function loadPeaks(key, canvas) {
  if (key === peaksKey) return;
  peaksKey = key; peaks = null;
  if (!key) return drawWave(canvas);
  try { peaks = await (await fetch(`/api/overview?n=600`, { cache: "no-store" })).json(); } catch (e) { peaks = null; }
  drawWave(canvas);
}
function drawWave(canvas) {
  if (!canvas?.isConnected) return;
  const r = canvas.getBoundingClientRect();
  const dpr = devicePixelRatio || 1;
  canvas.width = Math.max(1, r.width * dpr); canvas.height = Math.max(1, r.height * dpr);
  const c = canvas.getContext("2d");
  c.clearRect(0, 0, canvas.width, canvas.height);
  if (!peaks?.length) return;
  const max = Math.max(...peaks, 1e-6), mid = canvas.height / 2, w = canvas.width / peaks.length;
  c.fillStyle = "rgba(169, 156, 255, 0.55)";
  peaks.forEach((p, i) => { const y = (p / max) * mid * 0.92; c.fillRect(i * w, mid - y, Math.max(1, w - 0.5), Math.max(1, 2 * y)); });
}

function wave() {
  const canvas = h("canvas");
  const head = h("div.head", { "data-head": 1 });
  const box = h("div.wave", { title: "click or drag to seek" }, canvas, head, h("div.msg", { "data-wmsg": 1 }));
  const seekAt = (e) => {
    const d = S.tele?.duration_s;
    if (!d) return;
    const r = box.getBoundingClientRect();
    const pos = Math.max(0, Math.min(1, (e.clientX - r.left) / r.width)) * d;
    head.style.left = `${(pos / d) * 100}%`;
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
  new ResizeObserver(() => drawWave(canvas)).observe(box);
  return { box, canvas };
}

function sourceTitle() {
  const src = S.doc.scene.sources?.[0];
  if (!src) return "nothing loaded";
  if (src.generator) return src.generator === "click" ? "click train" : "pink noise";
  return src.files.map((f) => f.split("/").pop()).join(" + ");
}

// ---- dialogs ----
async function loadDialog() {
  let dir = "outputs/spatial";
  const list = h("div.files");
  const crumbs = h("div.crumbs");
  const path = h("input.ui-input", { placeholder: "or a path: outputs/…/track.flac, or absolute", style: { flex: "1" } });
  const m = modal({ title: "Load a track", wide: true, body: h("div.view", { style: { gap: "10px" } },
    crumbs, list,
    h("div.srcbar", {}, path, h("button.ui-btn", { onclick: () => load({ file: path.value.trim() }) }, "Load path")),
    h("div.srcbar", {}, h("span.hint", {}, "Test signals:"),
      h("button.ui-btn.small", { onclick: () => load({ generator: "pink", channels: 2 }) }, "Pink noise"),
      h("button.ui-btn.small", { onclick: () => load({ generator: "click", channels: 2, bpm: 120 }) }, "Click train"))) });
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
    try { await cmd("save", { scene: n }); sceneName = n; toast(`Saved scene ${n}`); return true; } catch (e) { return false; }
  };
  const m = modal({ title: "Save scene", body: h("div.view", { style: { gap: "8px" } }, name,
    h("div.hint", {}, "Saves what plays where (source, routes, strips, master) to outputs/spatial/scenes/. The speakers themselves are saved on every change.")),
    actions: [{ label: "Cancel", ghost: true }, { label: "Save", primary: true, fn: async () => (await doSave()) || false }] });
  name.addEventListener("keydown", async (e) => { if (e.key === "Enter") { if (await doSave()) m.close(); } });
  setTimeout(() => name.focus(), 0);
}

function matrix() {
  const gs = groups(), outs = enabledOutputs().map(([n]) => n);
  if (!gs.length || !outs.length) return toast("Load a track and add speakers first.", true);
  const tbl = h("table.matrix", {},
    h("tr", {}, h("th", {}, "source ↓  speaker →"), ...outs.map((o) => h("th", {}, o))),
    ...gs.map((g) => h("tr", {}, h("td", {}, g.label),
      ...outs.map((o) => h("td", {}, h("input", { type: "checkbox", checked: routes().some((r) => r.from === g.label && r.to === o),
        onchange: (e) => (e.target.checked ? addRoute(g.label, o) : removeRoute(g.label, o)) }))))));
  modal({ title: "Routing", body: h("div.view", {}, tbl, h("div.hint", {}, "Every source can feed any number of speakers. Until you change anything, sources go to speakers in order.")) });
}

// ---- the view ----
function draw(force = false) {
  if (!root || !S.doc || !S.tele) return;
  const t = S.tele;
  const key = JSON.stringify([sceneName, S.doc.scene, S.doc.rig.outputs, t.routes, t.sources.map((s) => [s.status, s.groups]), t.duration_s,
    enabledOutputs().map(([n]) => [otele(n)?.status, otele(n)?.stale, otele(n)?.kind, otele(n)?.delay_ms, otele(n)?.underruns, otele(n)?.slips])]);
  if (!force && key === sig) return;
  // never rebuild under a dragging slider (its own oninput already patched the document)
  if (document.activeElement?.matches?.("input[type=range]") && root.contains(document.activeElement) && document.activeElement.matches(":active")) return;
  if (dragging) return;
  sig = key;
  const playing = t.playing;
  const { box, canvas } = wave();
  const sc = S.doc.scene;
  const src = t.sources[0];
  const status = !src ? "" : src.status === "ready" ? "" : src.status;
  const master = h("input", { type: "range", min: -60, max: 6, step: 0.5, value: sc.master_db,
    title: "master gain. Run near 0 dB with the speakers turned down: less hiss than a quiet signal into loud speakers.",
    oninput: (e) => { mv.textContent = fmtDb(+e.target.value); patchSoon({ scene: { master_db: +e.target.value } }); } });
  const mv = h("span.v", {}, fmtDb(sc.master_db));
  const loop = h("button.ui-btn" + (S.doc.transport.loop ? ".on" : ""), { title: "loop the track", onclick: () => patch({ transport: { loop: !S.doc.transport.loop } }), html: icon("loop") + "Loop" });
  const gs = groups();
  const tray = h("div.tray", {}, h("span.ui-label", {}, "Sources"),
    ...gs.map((g) => {
      const n = routes().filter((r) => r.from === g.label).length;
      const c = h("span.gchip", { title: "drag onto a speaker to send it there" + (g.ch.length === 2 ? "; ⋯ to split left and right" : "") },
        g.label, h("span.ch", {}, g.ch.length === 2 ? "stereo" : "mono"), n ? h("span.ch", {}, `→${n}`) : null,
        h("button", { title: "split, join, send everywhere", onclick: (e) => {
          e.stopPropagation();
          const pre = g.label.slice(0, -1);
          const pair = /(^| )[LR]$/.test(g.label) && gs.some((x) => x.label === pre + "L") && gs.some((x) => x.label === pre + "R");
          menu(e.clientX, e.clientY, [{ head: g.label },
            g.ch.length === 2 ? { label: "Split into left and right", fn: () => splitGroup(g) } : null,
            pair ? { label: `Join ${pre}L + ${pre}R into stereo`, fn: () => joinGroup(g) } : null,
            { label: "Send to every speaker", fn: () => setRoutes([...routes().filter((r) => r.from !== g.label), ...enabledOutputs().map(([o]) => ({ from: g.label, to: o, gain_db: 0 }))]) },
            { label: "Unroute", disabled: !n, fn: () => setRoutes(routes().filter((r) => r.from !== g.label)) }].filter(Boolean));
        } }, "⋯"));
      draggableChip(c, g.label);
      return c;
    }),
    gs.length ? null : h("span.hint", {}, src ? (status || "…") : "load a track to see its channels here"),
    h("span", { style: { flex: "1" } }),
    !sc.routes?.length && gs.length ? h("span.hint", { title: "sources go to speakers in order until you route one" }, "auto-routed") : null,
    h("button.ui-btn.small", { onclick: matrix, html: icon("grid") + "Routing" }));
  const outs = enabledOutputs();
  root.replaceChildren(
    h("div.card", {},
      h("div.srcbar", {},
        h("button.ui-btn.primary", { onclick: loadDialog }, "Load track"),
        h("span.title", { title: (sc.sources?.[0]?.files || []).join("\n") }, sourceTitle()),
        status ? h("span.ui-chip" + (status.startsWith("error") ? ".bad" : ".dim"), {}, status) : null,
        sceneName ? h("span.ui-chip.accent", { title: "the scene you loaded or saved last" }, "scene: " + sceneName) : null,
        h("span", { style: { flex: "1" } }),
        h("button.ui-btn", { onclick: scenesMenu }, "Scenes ▾"),
        h("button.ui-btn", { onclick: save, title: "save the scene (⌘S)" }, "Save")),
      h("div.transport", {},
        h("button.ui-btn.playbtn" + (playing ? ".on" : ".primary"), { title: "play / pause (space)", disabled: !src, onclick: () => cmd(playing ? "pause" : "play").catch(() => {}), html: icon(playing ? "pause" : "play") }),
        h("span.time", { "data-time": 1 }, ""),
        box, loop,
        h("div.master", {}, "Master", master, mv)),
      t.click_bpm ? h("div.hint", { style: { color: "var(--warn)" } }, `The sync click is playing instead of the track (${t.click_bpm} bpm). Play turns it off.`) : null),
    h("div.card", {}, tray),
    outs.length ? h("div.strips", {}, ...outs.map(([n, o]) => stripCard(n, o))) : h("div.empty", {}, "Add speakers in step 1 first."),
  );
  const pkey = t.duration_s && src?.status === "ready" ? JSON.stringify([sc.sources.map((s) => s.files), t.duration_s]) : "";
  peaksKey === pkey && pkey ? requestAnimationFrame(() => drawWave(canvas)) : loadPeaks(pkey, canvas);
  tele();
}

function tele() {
  if (!root) return;
  draw();
  const t = S.tele;
  const tm = root.querySelector("[data-time]");
  if (tm) tm.textContent = `${fmtTime(t.pos_heard_s)} / ${fmtTime(t.duration_s)}`;
  const head = root.querySelector("[data-head]");
  const box = head?.parentElement;
  if (head && !box.dataset.drag) head.style.left = t.duration_s ? `${Math.min(1, t.pos_heard_s / t.duration_s) * 100}%` : "0";
  const msg = root.querySelector("[data-wmsg]");
  if (msg) msg.textContent = t.duration_s ? "" : t.sources[0]?.status === "loading" ? "decoding…" : t.sources.length ? "" : "no track";
  for (const [n] of enabledOutputs()) {
    const pk = otele(n)?.peak_db ?? -90;
    meters[n] = Math.max(pk, (meters[n] ?? -90) - 2.5);
    const b = root.querySelector(`[data-meter="${CSS.escape(n)}"]`);
    if (b) b.style.height = `${Math.max(0, Math.min(100, (meters[n] + 60) / 60 * 100))}%`;
    const d = root.querySelector(`[data-dot="${CSS.escape(n)}"]`);
    if (d) d.className = "dot " + statusClass(otele(n));
  }
}

export const play = { el, doc: () => draw(), tele, save };
