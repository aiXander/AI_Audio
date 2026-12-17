// The room, top down: the listener in the middle (front is up), each speaker where it stands, and
// every placed source as a puck with a beam of light to each speaker, as bright as that speaker's
// share of it. Each speaker wears a ring in the colours of what it plays, and names the sources
// routed to it straight from the mixer (those have no puck). Drag a puck to pan it, a speaker to tell the engine where it really is, a source
// chip from the tray onto the room to place it. While the scene spins, the pucks turn on the beat.
//
// The panning law is the engine's (engine/src/pan.rs: DBAP share × level by distance from the listener); `shares` below repeats it for drawing
// only: the sound is always panned by the engine.
import { menu } from "/sa3/ui/menu.js";
import { S, h, patch, cmd, outputs, otele, groups } from "./store.js";
import { spinTurns, rotate, place, unplace, setSpread, toggleMute, toggleSolo, isSolo } from "./actions.js";

const COLORS = ["#a99cff", "#5ed1b5", "#ffb86b", "#7fc8ff", "#ff8fa3", "#e2d36b", "#7ee2a0", "#d29cff"];
/** A group's colour: stable by its order in the source. */
export const colorOf = (label) => COLORS[Math.max(0, groups().findIndex((g) => g.label === label)) % COLORS.length];

const ROLLOFF = 9 / 6.0206;
const blurOf = (spread) => 0.15 + 2.85 * Math.max(0, Math.min(1, spread));
function shares(p, spk, blur) {
  const g = spk.map((s) => Math.pow((p[0] - s[0]) ** 2 + (p[1] - s[1]) ** 2 + blur * blur, -ROLLOFF / 2));
  const n = Math.hypot(...g) || 1;
  if (!g.length) return g;
  // The source's level by its distance from the listener (−6 dB per doubling): full out at the
  // speakers, louder inside but capped so no speaker goes above a source sitting on it.
  const R = Math.max(0.5, spk.reduce((a, s) => a + Math.hypot(...s), 0) / spk.length), N2 = R * R / 4;
  const level = Math.min(Math.sqrt((R * R + N2) / (p[0] ** 2 + p[1] ** 2 + N2)), n / Math.max(...g));
  return g.map((x) => (x / n) * level);
}

export function room() {
  const canvas = h("canvas", { tabIndex: 0, "aria-label": "room map: drag sources and speakers" });
  const hint = h("div.roomhint");
  const el = h("div.room", {}, canvas, hint);
  const level = {}; // smoothed speaker levels 0–1
  let view = { cx: 0, cy: 0, k: 1 };
  let drag = null; // {kind: "puck"|"speaker", name, pos, moved, x0, y0}
  let dirty = true, odd = false;

  const toScreen = ([x, y]) => [view.cx + x * view.k, view.cy - y * view.k];
  const toRoom = (sx, sy) => [(sx - view.cx) / view.k, (view.cy - sy) / view.k];
  const speakerPos = (n, o) => (drag?.kind === "speaker" && drag.name === n ? drag.pos : o.pos || otele(n)?.pos || [0, 0]);
  const placed = () => Object.entries(S.doc?.scene?.objects || {}).filter(([l]) => groups().some((g) => g.label === l));
  const puckPos = (label, ob, turns) => (drag?.kind === "puck" && drag.name === label ? rotate(drag.pos, turns) : rotate(ob.pos, turns));

  function layout() {
    const r = el.getBoundingClientRect();
    const dpr = devicePixelRatio || 1;
    if (canvas.width !== Math.round(r.width * dpr) || canvas.height !== Math.round(r.height * dpr)) {
      canvas.width = Math.round(r.width * dpr); canvas.height = Math.round(r.height * dpr);
    }
    // Fit the speakers and pucks, at least ±3 m.
    let R = 3;
    for (const [n, o] of outputs()) R = Math.max(R, ...speakerPos(n, o).map((v) => Math.abs(v) + 0.9));
    for (const [, ob] of placed()) R = Math.max(R, Math.hypot(...ob.pos) + 0.9);
    view = { cx: r.width / 2, cy: r.height / 2, k: (Math.min(r.width, r.height) / 2 - 18) / R, R, w: r.width, h: r.height, dpr };
  }

  function frame() {
    if (!el.isConnected || !S.doc) return;
    const playing = S.tele?.playing;
    // smooth levels toward the telemetry peaks (fast attack, slow release)
    let moving = false;
    for (const [n] of outputs()) {
      const pk = otele(n)?.peak_db ?? -90;
      const target = Math.max(0, Math.min(1, (pk + 54) / 54));
      const cur = level[n] ?? 0;
      level[n] = target > cur ? cur + (target - cur) * 0.5 : cur + (target - cur) * 0.12;
      if (Math.abs(level[n] - target) > 0.005) moving = true;
    }
    if (!dirty && !playing && !moving && !drag) return;
    // while the music moves the halos, 30 fps is plenty; a drag or an edit draws at once
    odd = !odd;
    if (!dirty && !drag && odd) return;
    dirty = false;
    layout();
    const c = canvas.getContext("2d");
    const { dpr, w, h: hh } = view;
    c.setTransform(dpr, 0, 0, dpr, 0, 0);
    c.clearRect(0, 0, w, hh);

    const outs = outputs();
    const live = outs.filter(([n, o]) => o.enabled !== false && otele(n)?.status?.startsWith("ok"));
    const turns = spinTurns();
    const feeds = feedsOf(live, turns);
    drawFloor(c);
    drawBeams(c, live, turns); // under everything
    drawListener(c);
    for (const [n, o] of outs) drawSpeaker(c, n, o, feeds[n] || []);
    for (const [label, ob] of placed()) drawPuck(c, label, ob, turns);

    const nothingPlaced = !placed().length;
    hint.textContent = !outs.length ? "Add speakers in step 1 to see them here." : !groups().length ? "" : nothingPlaced ? "Drag a source chip into the room to place it. It pans by distance across the speakers." : "";
    hint.hidden = !hint.textContent;
  }

  /** Metre rings around the listener, faint; the front axis a touch brighter. */
  function drawFloor(c) {
    const { k } = view;
    c.lineWidth = 1;
    for (let m = 1; m <= Math.floor(view.R); m++) {
      c.beginPath(); c.arc(view.cx, view.cy, m * k, 0, 2 * Math.PI);
      c.strokeStyle = m % 2 ? "rgba(255,255,255,0.035)" : "rgba(255,255,255,0.06)"; c.stroke();
    }
    c.strokeStyle = "rgba(169,156,255,0.10)";
    c.beginPath(); c.moveTo(view.cx, view.cy); c.lineTo(view.cx, view.cy - view.R * k); c.stroke();
    c.fillStyle = "rgba(196,187,255,0.45)"; c.font = "500 10.5px Inter, sans-serif"; c.textAlign = "center";
    c.fillText("front", view.cx, 14);
    c.fillStyle = "rgba(255,255,255,0.18)"; c.textAlign = "left";
    c.fillText("1 m", view.cx + k + 4, view.cy - 4);
  }

  /** What each live speaker plays: [{label, g}] with g its linear gain there (0–1), placed
   *  sources by their pan share at the spun position, routed ones by their route gain. */
  function feedsOf(live, turns) {
    const out = {};
    const spk = live.map(([n, o]) => speakerPos(n, o));
    for (const [label, ob] of placed()) {
      const g = spk.length ? shares(puckPos(label, ob, turns), spk, blurOf(ob.spread ?? 0.2)) : [];
      live.forEach(([n], i) => (out[n] ||= []).push({ label, g: g[i] }));
    }
    for (const r of S.tele?.routes || []) if (!r.panned) (out[r.to] ||= []).push({ label: r.from, g: Math.min(1, 10 ** (r.gain_db / 20)), routed: true });
    return out;
  }

  /** A beam from each placed source to each live speaker, as wide and bright as its share. */
  function drawBeams(c, live, turns) {
    const spk = live.map(([n, o]) => speakerPos(n, o));
    for (const [label, ob] of placed()) {
      const p = puckPos(label, ob, turns);
      const g = spk.length ? shares(p, spk, blurOf(ob.spread ?? 0.2)) : [];
      const col = colorOf(label);
      const [px, py] = toScreen(p);
      live.forEach(([n], i) => {
        const [sx, sy] = toScreen(spk[i]);
        const a = g[i] * g[i];
        const grad = c.createLinearGradient(px, py, sx, sy);
        grad.addColorStop(0, hexA(col, 0.10 + 0.55 * a));
        grad.addColorStop(1, hexA(col, 0.04 + 0.35 * a * (0.4 + level[n])));
        c.strokeStyle = grad; c.lineWidth = 1 + 7 * a; c.lineCap = "round";
        c.beginPath(); c.moveTo(px, py); c.lineTo(sx, sy); c.stroke();
      });
    }
  }

  /** The listener: a head with a nose pointing front. */
  function drawListener(c) {
    c.save(); c.translate(view.cx, view.cy);
    c.fillStyle = "rgba(255,255,255,0.10)"; c.beginPath(); c.arc(0, 0, 11, 0, 2 * Math.PI); c.fill();
    c.fillStyle = "rgba(232,232,240,0.85)";
    c.beginPath(); c.moveTo(0, -13); c.lineTo(-4, -8); c.lineTo(4, -8); c.closePath(); c.fill();
    c.beginPath(); c.arc(0, 0, 6, 0, 2 * Math.PI); c.fill();
    c.restore();
  }

  /** A speaker: a node whose halo breathes with its level, a ring in the colours of the sources
   *  it plays (brighter = louder here), its name, the routed sources by name (they have no puck),
   *  and a tag when it is not simply on. */
  function drawSpeaker(c, n, o, feeds) {
    const t = otele(n);
    const [x, y] = toScreen(speakerPos(n, o));
    const on = o.enabled !== false, ok = on && t?.status?.startsWith("ok");
    const lv = level[n] || 0;
    if (ok && lv > 0.01) {
      const r = 18 + 34 * lv;
      const halo = c.createRadialGradient(x, y, 8, x, y, r);
      halo.addColorStop(0, `rgba(196,187,255,${0.22 + 0.4 * lv})`); halo.addColorStop(1, "rgba(196,187,255,0)");
      c.fillStyle = halo; c.beginPath(); c.arc(x, y, r, 0, 2 * Math.PI); c.fill();
    }
    c.beginPath(); c.roundRect(x - 11, y - 11, 22, 22, 6);
    c.fillStyle = ok ? "#1d1d27" : "#111117"; c.fill();
    c.lineWidth = 1.5; c.setLineDash(ok ? [] : [3, 3]);
    c.strokeStyle = !on ? "#5d5d6c" : ok ? "#c4bbff" : "#ff6b81"; c.stroke(); c.setLineDash([]);
    const heard = feeds.filter((f) => f.g > 0.1); // above -20 dB
    const single = heard.length === 1 ? colorOf(heard[0].label) : null;
    c.fillStyle = !ok ? "#5d5d6c" : single || "#c4bbff"; c.beginPath(); c.arc(x, y, 3.5 + 2.5 * lv, 0, 2 * Math.PI); c.fill();
    if (ok && heard.length) {
      const seg = (2 * Math.PI) / heard.length, gap = heard.length > 1 ? 0.22 : 0;
      heard.forEach((f, i) => {
        const a0 = -Math.PI / 2 + i * seg + gap / 2;
        c.strokeStyle = hexA(colorOf(f.label), 0.3 + 0.7 * f.g); c.lineWidth = 2 + 2.5 * f.g; c.lineCap = "round";
        c.beginPath(); c.arc(x, y, 18, a0, a0 + seg - gap); c.stroke();
      });
    }
    const st = S.doc.scene.strips?.[n];
    c.textAlign = "center"; c.font = "600 12px Inter, sans-serif"; c.fillStyle = on ? "#e8e8f0" : "#5d5d6c";
    c.fillText(n, x, y + 34);
    let ty = y + 48;
    const tag = !on ? "off" : !ok ? (t?.status || "…").split(" ")[0] : st?.mute ? "muted" : !heard.length ? "silent" : "";
    c.font = "500 10.5px Inter, sans-serif";
    if (tag) { c.fillStyle = tag === "muted" ? "#ffb86b" : tag === "silent" ? "#5d5d6c" : "#ff6b81"; c.fillText(tag, x, ty); ty += 13; }
    if (ok) for (const f of feeds.filter((f) => f.routed)) {
      c.fillStyle = hexA(colorOf(f.label), 0.95);
      c.fillText(f.label.length > 22 ? f.label.slice(0, 21) + "…" : f.label, x, ty); ty += 13;
    }
  }

  /** A placed source: puck, spread ring, label. */
  function drawPuck(c, label, ob, turns) {
    const [x, y] = toScreen(puckPos(label, ob, turns));
    const col = colorOf(label);
    const rr = blurOf(ob.spread ?? 0.2) * view.k;
    c.setLineDash([2, 4]); c.lineWidth = 1; c.strokeStyle = hexA(col, 0.35);
    c.beginPath(); c.arc(x, y, Math.max(14, rr), 0, 2 * Math.PI); c.stroke(); c.setLineDash([]);
    const glow = c.createRadialGradient(x, y, 2, x, y, 22);
    glow.addColorStop(0, hexA(col, 0.55)); glow.addColorStop(1, hexA(col, 0));
    c.fillStyle = glow; c.beginPath(); c.arc(x, y, 22, 0, 2 * Math.PI); c.fill();
    c.fillStyle = col; c.beginPath(); c.arc(x, y, drag?.name === label ? 10 : 8, 0, 2 * Math.PI); c.fill();
    c.lineWidth = 2; c.strokeStyle = "#09090d"; c.stroke();
    c.textAlign = "left"; c.font = "500 11.5px Inter, sans-serif"; c.fillStyle = hexA(col, 0.95);
    c.fillText(label, x + 14, y + 4);
  }

  // ---- pointer: pick, drag, click menus ----
  function hit(sx, sy) {
    const turns = spinTurns();
    for (const [label, ob] of placed().reverse()) {
      const [x, y] = toScreen(puckPos(label, ob, turns));
      if (Math.hypot(sx - x, sy - y) < 16) return { kind: "puck", name: label, base: ob.pos };
    }
    for (const [n, o] of outputs()) {
      const [x, y] = toScreen(speakerPos(n, o));
      if (Math.abs(sx - x) < 16 && Math.abs(sy - y) < 16) return { kind: "speaker", name: n, base: o.pos || otele(n)?.pos || [0, 0] };
    }
    return null;
  }
  const local = (e) => { const r = canvas.getBoundingClientRect(); return [e.clientX - r.left, e.clientY - r.top]; };
  const snap = (p) => p.map((v) => Math.round(v * 20) / 20);

  canvas.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    const [sx, sy] = local(e);
    const hi = hit(sx, sy);
    if (!hi) return;
    e.preventDefault();
    canvas.setPointerCapture(e.pointerId);
    drag = { ...hi, pos: hi.base, moved: false, x0: e.clientX, y0: e.clientY };
    dirty = true;
  });
  canvas.addEventListener("pointermove", (e) => {
    const [sx, sy] = local(e);
    if (!drag) { const hi = hit(sx, sy); canvas.style.cursor = hi ? "grab" : "default"; return; }
    if (!drag.moved && Math.hypot(e.clientX - drag.x0, e.clientY - drag.y0) < 4) return;
    drag.moved = true;
    canvas.style.cursor = "grabbing";
    // a puck is dragged in the spinning frame: store the unspun position
    const p = toRoom(sx, sy);
    drag.pos = snap(drag.kind === "puck" ? rotate(p, -spinTurns()) : p);
    if (drag.kind === "puck") place(drag.name, drag.pos, true); // live: hear it move
    dirty = true;
  });
  const end = (e) => {
    if (!drag) return;
    const d = drag;
    drag = null; dirty = true;
    canvas.style.cursor = "default";
    if (!d.moved) return clickMenu(d, e);
    if (d.kind === "puck") place(d.name, d.pos);
    else patch({ rig: { outputs: { [d.name]: { pos: d.pos } } } }); // on drop only: the rig saves to disk on every change
  };
  canvas.addEventListener("pointerup", end);
  canvas.addEventListener("pointercancel", () => { drag = null; dirty = true; });
  canvas.addEventListener("wheel", (e) => {
    const hi = hit(...local(e));
    if (hi?.kind !== "puck") return;
    e.preventDefault();
    setSpread(hi.name, (S.doc.scene.objects[hi.name].spread ?? 0.2) - e.deltaY * 0.0015);
    dirty = true;
  }, { passive: false });

  function clickMenu(d, e) {
    if (d.kind === "puck") {
      const ob = S.doc.scene.objects[d.name];
      const spk = outputs().filter(([, o]) => o.enabled !== false).map(([n, o]) => [n, o.pos || otele(n)?.pos || [0, 0]]);
      const near = spk.sort((a, b) => Math.hypot(a[1][0] - ob.pos[0], a[1][1] - ob.pos[1]) - Math.hypot(b[1][0] - ob.pos[0], b[1][1] - ob.pos[1]))[0]?.[0];
      menu(e.clientX, e.clientY, [{ head: `${d.name}: spread (or scroll on it)` },
        ...[["Focused on the nearest speaker", 0], ["Close", 0.2], ["Wide", 0.5], ["The whole room", 1]].map(([l, v]) => ({ label: l, hint: Math.abs((ob.spread ?? 0.2) - v) < 0.05 ? "✓" : "", fn: () => setSpread(d.name, v) })),
        { label: "To the listener (every speaker)", fn: () => place(d.name, [0, 0]) },
        "-", { label: near ? `Back to the mixer, on ${near}` : "Back to the mixer", fn: () => unplace(d.name, near) }]);
    } else {
      const n = d.name, st = S.doc.scene.strips?.[n] || {};
      menu(e.clientX, e.clientY, [{ head: `${n}: drag it to where it stands` },
        { label: "Identify (a noise burst)", fn: () => cmd("identify", { output: n }).catch(() => {}) },
        { label: st.mute ? "Unmute" : "Mute", fn: () => toggleMute(n) },
        { label: isSolo(n) ? "Unsolo (mutes back as they were)" : "Solo (mute the others)", fn: () => toggleSolo(n) },
        "-", { label: "Back to the default ring", disabled: !S.doc.rig.outputs[n]?.pos, fn: () => patch({ rig: { outputs: { [n]: { pos: null } } } }) }]);
    }
  }

  // a source chip dropped from the tray places that group here
  el.addEventListener("dragover", (e) => { if (e.dataTransfer.types.includes("text/x-group")) { e.preventDefault(); el.classList.add("drop"); } });
  el.addEventListener("dragleave", (e) => { if (!el.contains(e.relatedTarget)) el.classList.remove("drop"); });
  el.addEventListener("drop", (e) => {
    const label = e.dataTransfer.getData("text/x-group");
    el.classList.remove("drop");
    if (!label) return;
    e.preventDefault();
    place(label, snap(rotate(toRoom(...local(e)), -spinTurns())));
  });

  new ResizeObserver(() => { dirty = true; }).observe(el);
  return { el, frame, touch: () => { dirty = true; } };
}

function hexA(hex, a) {
  const n = parseInt(hex.slice(1), 16);
  return `rgba(${n >> 16},${(n >> 8) & 255},${n & 255},${Math.max(0, Math.min(1, a)).toFixed(3)})`;
}
