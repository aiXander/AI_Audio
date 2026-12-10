// Spatial control room page (spec 04 *The page*): three steps across the top (Speakers, Sync,
// Play), each ticked when satisfied; the page opens on the first one that isn't. Header: a mini
// transport and Panic. Keys: space play/pause, Esc panic, ⌘S save scene, 1/2/3 steps, ? help.
import { bind } from "/sa3/ui/shortcuts.js";
import { S, on, connect, cmd, enabledOutputs, otele, fmtTime, h, loadDevices } from "./store.js";
import { speakers } from "./speakers.js";
import { sync } from "./sync.js";
import { play } from "./play.js";

const STEPS = [
  { key: "speakers", label: "Speakers", view: speakers, done: () => enabledOutputs().some(([n]) => otele(n)?.status === "ok") },
  { key: "sync", label: "Sync", view: sync, done: () => {
    const outs = enabledOutputs();
    return outs.length > 0 && outs.every(([n, o]) => o.calibration?.at && !otele(n)?.stale);
  } },
  { key: "play", label: "Play", view: play, done: () => (S.tele?.sources || []).some((s) => s.status === "ready") },
];
const main = document.getElementById("main");
const nav = document.querySelector(".steps");
let current = null;

function show(key) {
  const st = STEPS.find((s) => s.key === key) || STEPS[0];
  if (current === st) return;
  current?.view.hide?.();
  current = st;
  history.replaceState(null, "", "#" + st.key);
  main.replaceChildren(st.view.el());
  st.view.show?.();
  drawNav();
}

function drawNav() {
  nav.replaceChildren(...STEPS.map((s, i) => {
    const done = S.doc && S.tele && s.done();
    return h("a" + (current === s ? ".on" : "") + (done ? ".done" : ""), { onclick: () => show(s.key), title: `${s.label} (${i + 1})` },
      h("b", {}, done ? "✓" : String(i + 1)), s.label);
  }));
}

const mini = document.getElementById("mini");
function drawMini() {
  const t = S.tele;
  if (!t) return;
  const state = t.panic ? "panic" : t.click_bpm ? `click ${t.click_bpm} bpm` : t.playing ? "▶" : "❚❚";
  mini.textContent = `${state}  ${fmtTime(t.pos_heard_s)}${t.duration_s ? " / " + fmtTime(t.duration_s) : ""}`;
}

let opened = false;
function maybeOpen() {
  if (opened || !S.doc || !S.tele) return;
  opened = true;
  const hash = location.hash.slice(1);
  show(STEPS.some((s) => s.key === hash) ? hash : (STEPS.find((s) => !s.done()) || STEPS[2]).key);
}

on("doc", () => { maybeOpen(); drawNav(); current?.view.doc?.(); });
let navTick = 0;
on("tele", () => {
  maybeOpen(); drawMini(); current?.view.tele?.();
  if (++navTick % 10 === 0) drawNav();
});
on("conn", () => document.getElementById("conn").classList.toggle("up", S.up));

const panic = () => cmd("panic").catch(() => {});
document.getElementById("panic").onclick = panic;
export const togglePlay = () => cmd(S.tele?.playing ? "pause" : "play").catch(() => {});
bind("space", "Play / pause", togglePlay);
bind("escape", "Panic: silence every speaker", panic);
bind("mod+s", "Save the scene", () => { show("play"); play.save(); });
STEPS.forEach((s, i) => bind(String(i + 1), `Step ${i + 1}: ${s.label}`, () => show(s.key)));

loadDevices();
connect();
