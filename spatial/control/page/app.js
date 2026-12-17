// Spatial control room page (spec 04 *The page*): three steps across the top (Speakers, Sync,
// Perform), each ticked when satisfied; the page opens on the first one that isn't. One sticky top
// bar: the steps, the current view's own bar controls (Perform's deck: view.bar()), a mini transport
// on the other steps, "Muted · unmute" while Panic holds, the master level, the APC mini's state and
// Panic. Keys: space play/pause, Esc panic, ⌘S save scene,
// T tap tempo, R spin on/off, ← → morph, 1/2/3 steps, ? help.
import { bind } from "/sa3/ui/shortcuts.js";
import { S, on, connect, enabledOutputs, otele, fmtTime, fmtDb, h, loadDevices, toast, cmd, patchSoon } from "./store.js";
import { speakers } from "./speakers.js";
import { sync } from "./sync.js";
import { play } from "./play.js";
import * as A from "./actions.js";
import { midiState, connectMidi, autoConnectMidi, onMidi } from "./midi.js";

const STEPS = [
  { key: "speakers", label: "Speakers", view: speakers, done: () => enabledOutputs().some(([n]) => otele(n)?.status === "ok") },
  { key: "sync", label: "Sync", view: sync, done: () => {
    const outs = enabledOutputs();
    return outs.length > 0 && outs.every(([n, o]) => o.calibration?.at && !otele(n)?.stale);
  } },
  { key: "play", label: "Perform", view: play, done: () => (S.tele?.sources || []).some((s) => s.status === "ready") },
];
const main = document.getElementById("main");
const nav = document.querySelector(".steps");
const barslot = document.getElementById("barslot");
let current = null;

function show(key) {
  const st = STEPS.find((s) => s.key === key) || STEPS[0];
  if (current === st) return;
  current?.view.hide?.();
  current = st;
  document.body.dataset.step = st.key;
  history.replaceState(null, "", "#" + st.key);
  main.replaceChildren(st.view.el());
  barslot.replaceChildren(...(st.view.bar ? [st.view.bar()] : []));
  st.view.show?.();
  drawNav();
}

let navKey = "";
function drawNav() {
  const key = JSON.stringify([current?.key, STEPS.map((s) => !!(S.doc && S.tele && s.done()))]);
  if (key === navKey) return;
  navKey = key;
  nav.replaceChildren(...STEPS.map((s, i) => {
    const done = S.doc && S.tele && s.done();
    return h("a" + (current === s ? ".on" : "") + (done ? ".done" : ""), { onclick: () => show(s.key), title: `${s.label} (${i + 1})` },
      h("b", {}, done ? "✓" : String(i + 1)), h("span.l", {}, s.label));
  }));
}

const mini = document.getElementById("mini");
const unmute = document.getElementById("unmute");
unmute.onclick = () => cmd("unpanic").catch(() => {});

// Master level, always in reach: the page's only master fader.
const hm = document.getElementById("hmaster"), hmv = document.getElementById("hmaster-v");
hm.oninput = () => { hmv.textContent = fmtDb(+hm.value); patchSoon({ scene: { master_db: +hm.value } }); };
function drawMaster() {
  const v = S.doc?.scene?.master_db;
  if (v == null || document.activeElement === hm) return;
  hm.value = v; hmv.textContent = fmtDb(v);
}
function drawMini() {
  const t = S.tele;
  if (!t) return;
  unmute.hidden = !t.panic;
  const state = t.panic ? "muted" : t.click_bpm ? `click ${t.click_bpm} bpm` : t.playing ? "▶" : "❚❚";
  const text = `${state}  ${fmtTime(t.pos_heard_s)}${t.duration_s ? " / " + fmtTime(t.duration_s) : ""}`;
  if (!mini.firstChild) mini.textContent = text;
  else if (mini.firstChild.data !== text) mini.firstChild.data = text;
}

let opened = false;
function maybeOpen() {
  if (opened || !S.doc || !S.tele) return;
  opened = true;
  const hash = location.hash.slice(1);
  show(STEPS.some((s) => s.key === hash) ? hash : (STEPS.find((s) => !s.done()) || STEPS[2]).key);
}

on("doc", () => { maybeOpen(); drawNav(); drawMaster(); current?.view.doc?.(); });
addEventListener("hashchange", () => { const k = location.hash.slice(1); if (opened && k !== current?.key && STEPS.some((s) => s.key === k)) show(k); });
let navTick = 0;
on("tele", () => {
  maybeOpen(); drawMini(); current?.view.tele?.();
  if (++navTick % 10 === 0) drawNav();
});
on("conn", () => document.getElementById("conn").classList.toggle("up", S.up));

// The APC mini: a chip that asks Chrome for MIDI on click (never on load), then shows the device.
const midiBtn = document.getElementById("midi");
function drawMidi() {
  const m = midiState();
  midiBtn.hidden = m.state === "off";
  midiBtn.classList.toggle("on", m.state === "on");
  midiBtn.textContent = m.state === "on" ? "APC mini" : m.state === "none" ? "no APC" : "MIDI";
  midiBtn.title = m.state === "on" ? `${m.name}: playing the instrument` : m.state === "none" ? "MIDI is on; plug in the APC mini" : "use the Akai APC mini (Chrome asks for MIDI access once)";
}
midiBtn.onclick = () => connectMidi().catch((e) => toast(`MIDI: ${e.message}`, true));
onMidi(drawMidi);
autoConnectMidi();

document.getElementById("panic").onclick = A.panic;
bind("space", "Play / pause", A.togglePlay);
bind("escape", "Panic: silence every speaker", A.panic);
bind("mod+s", "Save the scene", () => { show("play"); play.save(); });
bind("t", "Tap the tempo", () => A.tap());
bind("r", "Spin on / off", A.toggleSpin);
bind("arrowleft", "Morph toward A", () => A.morph(A.morphX() - 0.05));
bind("arrowright", "Morph toward B", () => A.morph(A.morphX() + 0.05));
STEPS.forEach((s, i) => bind(String(i + 1), `Step ${i + 1}: ${s.label}`, () => show(s.key)));

loadDevices();
connect();
