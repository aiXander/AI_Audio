// Controls the kit doesn't have: a rotary knob. Drag up/down (⇧ = fine), wheel, arrow keys;
// double-click resets. A bipolar knob draws its arc from the middle (the DJ filter).
// Every drag commits on release and Esc undoes it; the wheel only turns a control you clicked
// first, so scrolling the page past one never changes it.
import { h } from "./store.js";

/**
 * One pointer drag on `el`: move(ev) per pointermove until the release, then end(). Ends on any
 * lost release too (up outside the window, capture taken away, a move with no button held), so a
 * drag can never stick to the hover. Esc during the drag calls cancel() (restore) and ends it.
 */
function drag(el, e, { move, cancel }) {
  e.preventDefault(); el.focus();
  el.setPointerCapture(e.pointerId);
  el.classList.add("drag");
  const mv = (ev) => (ev.buttons & 1 ? move(ev) : done());
  const key = (ev) => { if (ev.key === "Escape") { ev.preventDefault(); ev.stopPropagation(); cancel(); done(); } };
  const done = () => {
    el.classList.remove("drag");
    el.removeEventListener("pointermove", mv);
    for (const t of ["pointerup", "pointercancel", "lostpointercapture"]) el.removeEventListener(t, done);
    window.removeEventListener("keydown", key, true);
    if (el.hasPointerCapture(e.pointerId)) el.releasePointerCapture(e.pointerId);
  };
  el.addEventListener("pointermove", mv);
  for (const t of ["pointerup", "pointercancel", "lostpointercapture"]) el.addEventListener(t, done);
  window.addEventListener("keydown", key, true);
}

/** Wheel on `el` → fn(e), but only while el has focus (clicked); otherwise the page scrolls. */
const wheel = (el, fn) => el.addEventListener("wheel", (e) => {
  if (document.activeElement !== el) return;
  e.preventDefault(); fn(e);
}, { passive: false });

const A0 = -135, A1 = 135; // degrees, 0 = up
const arc = (r, a, b) => {
  const p = (d) => { const t = ((d - 90) * Math.PI) / 180; return [20 + r * Math.cos(t), 20 + r * Math.sin(t)]; };
  const [x0, y0] = p(a), [x1, y1] = p(b);
  return `M${x0.toFixed(2)} ${y0.toFixed(2)} A${r} ${r} 0 ${Math.abs(b - a) > 180 ? 1 : 0} ${b > a ? 1 : 0} ${x1.toFixed(2)} ${y1.toFixed(2)}`;
};

/**
 * knob({label, value, min = 0, max = 1, reset, bipolar, format(v), onInput(v), title})
 * → {el, set(v)}. `set` moves it without firing onInput (an outside change, e.g. MIDI or morph).
 */
export function knob({ label, value, min = 0, max = 1, reset = min, bipolar = false, format = (v) => v.toFixed(2), onInput, title = "" }) {
  const NS = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(NS, "svg");
  svg.setAttribute("viewBox", "0 0 40 40");
  const track = document.createElementNS(NS, "path");
  const val = document.createElementNS(NS, "path");
  const tick = document.createElementNS(NS, "line");
  track.setAttribute("class", "k-track"); val.setAttribute("class", "k-val"); tick.setAttribute("class", "k-tick");
  track.setAttribute("d", arc(15, A0, A1));
  svg.append(track, val, tick);
  const out = h("span.k-out", {}, "");
  const el = h("div.knob", { tabIndex: 0, role: "slider", title, "aria-label": label }, svg, h("span.k-label", {}, label), out);
  let v = value;
  const norm = (x) => (x - min) / (max - min);
  function draw() {
    const a = A0 + (A1 - A0) * norm(v);
    const from = bipolar ? 0 : A0;
    val.setAttribute("d", Math.abs(a - from) < 0.5 ? "" : arc(15, Math.min(from, a), Math.max(from, a)));
    const t = ((a - 90) * Math.PI) / 180;
    tick.setAttribute("x1", (20 + 7 * Math.cos(t)).toFixed(2)); tick.setAttribute("y1", (20 + 7 * Math.sin(t)).toFixed(2));
    tick.setAttribute("x2", (20 + 12.5 * Math.cos(t)).toFixed(2)); tick.setAttribute("y2", (20 + 12.5 * Math.sin(t)).toFixed(2));
    out.textContent = format(v);
    el.classList.toggle("idle", Math.abs(v - reset) < 1e-6);
    el.setAttribute("aria-valuenow", String(Math.round(v * 100) / 100));
    el.setAttribute("aria-valuetext", format(v));
  }
  const setV = (x, fire = true) => { v = Math.max(min, Math.min(max, x)); draw(); if (fire) onInput(v); };
  el.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    const v0 = v;
    let y = e.clientY;
    drag(el, e, {
      move: (ev) => { const dy = y - ev.clientY; y = ev.clientY; setV(v + (dy / (ev.shiftKey ? 800 : 160)) * (max - min)); },
      cancel: () => setV(v0),
    });
  });
  el.addEventListener("dblclick", () => setV(reset));
  wheel(el, (e) => setV(v - (e.deltaY / 1500) * (max - min)));
  el.addEventListener("keydown", (e) => {
    const step = (e.shiftKey ? 0.01 : 0.05) * (max - min);
    if (e.key === "ArrowUp" || e.key === "ArrowRight") setV(v + step);
    else if (e.key === "ArrowDown" || e.key === "ArrowLeft") setV(v - step);
    else if (e.key === "Home" || e.key === "0") setV(reset);
    else return;
    e.preventDefault(); e.stopPropagation();
  });
  draw();
  return { el, set: (x) => { if (!el.classList.contains("drag")) setV(x, false); } };
}

// A band-pass editor: the strip's high-pass and low-pass drawn as one response curve on a log
// axis (20 Hz – 20 kHz). Press on an edge to drag it; press away from the edges to move the nearest
// one there; with both edges on, drag inside the band to slide it (sideways) or narrow / widen it
// (up / down; the first few pixels pick one axis and the drag keeps it); wheel (once clicked)
// narrows / widens; ⇧ = fine; double-click = flat; release keeps, Esc undoes the drag.
// An edge pulled to the end of the axis is off (null), so a lone edge is a plain HP or LP.
const F0 = 20, F1 = 20000, SPAN = Math.log(F1 / F0);
const uOf = (f) => Math.log(f / F0) / SPAN, fOf = (u) => F0 * Math.exp(u * SPAN);
const GAP = 0.04; // the narrowest band, in axis units (~ a third of an octave)
const DB = 30;    // the curve's floor
const fmtHz = (f) => (f >= 1000 ? `${(f / 1000).toFixed(f >= 10000 ? 0 : 1)}k` : `${Math.round(f)}`);

/** band({hp, lp, onInput(hp, lp), title}) → {el, set(hp, lp)}; null = that edge off. */
export function band({ hp, lp, onInput, title = "" }) {
  const NS = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(NS, "svg");
  const mk = (tag, cls) => { const e = document.createElementNS(NS, tag); e.setAttribute("class", cls); svg.append(e); return e; };
  const grid = mk("path", "b-grid"), fill = mk("path", "b-fill"), line = mk("path", "b-line");
  const edges = [mk("line", "b-edge"), mk("line", "b-edge")], grips = [mk("circle", "b-grip"), mk("circle", "b-grip")];
  const out = h("span.b-out", {}, "");
  // the help sits on the label, not the graph: a native tooltip over the graph hides the curve
  const el = h("div.band", { tabIndex: 0, role: "group", "aria-label": "band-pass filter", "aria-description": title },
    h("div.b-head", {}, h("span.b-label", { title }, "Filter ⓘ"), out), svg);
  let u = [hp ? uOf(hp) : 0, lp ? uOf(lp) : 1], W = 200, H = 60;
  const off = (i) => (i ? u[1] >= 0.995 : u[0] <= 0.005);
  const value = () => [off(0) ? null : Math.round(fOf(u[0])), off(1) ? null : Math.round(fOf(u[1]))];

  function draw() {
    svg.setAttribute("viewBox", `0 0 ${W} ${H}`);
    const yOf = (db) => 3 + (Math.min(DB, -db) / DB) * (H - 6);
    let d = "";
    for (const f of [100, 1000, 10000]) { const x = uOf(f) * W; d += `M${x.toFixed(1)} 0V${H}`; }
    grid.setAttribute("d", d);
    // 12 dB/oct Butterworth sections, as the engine runs them (dsp.rs)
    const [h0, l0] = value();
    let p = "";
    for (let i = 0; i <= 96; i++) {
      const f = fOf(i / 96);
      let g = 1;
      if (h0) { const r = (f / h0) ** 2; g *= r / Math.sqrt(1 + r * r); }
      if (l0) { const r = (f / l0) ** 2; g /= Math.sqrt(1 + r * r); }
      p += `${i ? "L" : "M"}${((i / 96) * W).toFixed(1)} ${yOf(20 * Math.log10(Math.max(g, 1e-6))).toFixed(1)}`;
    }
    line.setAttribute("d", p);
    fill.setAttribute("d", `${p}L${W} ${H}L0 ${H}Z`);
    u.forEach((v, i) => {
      const x = Math.max(1.5, Math.min(W - 1.5, v * W));
      edges[i].setAttribute("x1", x); edges[i].setAttribute("x2", x); edges[i].setAttribute("y1", 0); edges[i].setAttribute("y2", H);
      grips[i].setAttribute("cx", x); grips[i].setAttribute("cy", H / 2); grips[i].setAttribute("r", 4.5);
      edges[i].classList.toggle("off", off(i)); grips[i].classList.toggle("off", off(i));
    });
    out.textContent = h0 && l0 ? `${fmtHz(h0)} – ${fmtHz(l0)}` : h0 ? `HP ${fmtHz(h0)}` : l0 ? `LP ${fmtHz(l0)}` : "flat";
    el.classList.toggle("idle", !h0 && !l0);
    el.setAttribute("aria-valuetext", out.textContent);
  }
  const clampU = () => {
    u[0] = Math.max(0, Math.min(1 - GAP, u[0]));
    u[1] = Math.max(u[0] + GAP, Math.min(1, u[1]));
  };
  const emit = () => { clampU(); draw(); onInput(...value()); };
  /** Slide both edges by du, keeping the width; an edge that is off stays off, one that is on stays on. */
  const slide = (du) => {
    const on = [!off(0), !off(1)];
    let lo = -Infinity, hi = Infinity;
    if (on[0]) { lo = Math.max(lo, 0.006 - u[0]); if (!on[1]) hi = Math.min(hi, 1 - GAP - u[0]); }
    if (on[1]) { hi = Math.min(hi, 0.994 - u[1]); if (!on[0]) lo = Math.max(lo, GAP - u[1]); }
    du = Math.max(lo, Math.min(hi, du));
    if (on[0]) u[0] += du;
    if (on[1]) u[1] += du;
  };
  /** Widen (dw > 0) or narrow around the band's centre; narrowing a flat filter opens a band mid-axis. */
  const widen = (dw) => {
    if (off(0) && off(1)) { if (dw < 0) u = [0.3, 0.7]; return; }
    if (!off(0)) u[0] -= dw / 2;
    if (!off(1)) u[1] += dw / 2;
    if (u[1] - u[0] < GAP) { const c = (u[0] + u[1]) / 2; u = [c - GAP / 2, c + GAP / 2]; }
  };

  const ro = new ResizeObserver(() => { const r = svg.getBoundingClientRect(); if (r.width) { W = r.width; H = r.height || H; draw(); } });
  ro.observe(svg);
  el.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    const r = svg.getBoundingClientRect();
    if (!r.width) return;
    const x = (e.clientX - r.left) / r.width;
    const dist = u.map((v) => Math.abs(v - x) * r.width);
    const near = Math.min(...dist) < 12;
    // inside a band with both edges on (away from them) a press takes the band; else the nearest edge
    const what = !off(0) && !off(1) && x > u[0] && x < u[1] && !near ? "band" : dist[0] <= dist[1] ? 0 : 1;
    const u0 = [...u];
    // a press on the edge itself grabs it where it is; a press away from the edges moves it there
    if (what !== "band" && !near) { u[what] = x; emit(); }
    let px = e.clientX, py = e.clientY, axis = null;
    drag(el, e, {
      move: (ev) => {
        if (what === "band" && !axis) {
          const ax = Math.abs(ev.clientX - px), ay = Math.abs(ev.clientY - py);
          if (Math.max(ax, ay) < 4) return; // not yet decided: slide or narrow
          axis = ax >= ay ? "x" : "y";
        }
        const k = ev.shiftKey ? 0.25 : 1;
        const dx = ((ev.clientX - px) / r.width) * k, dy = ((ev.clientY - py) / 120) * k;
        px = ev.clientX; py = ev.clientY;
        if (what !== "band") u[what] += dx; else if (axis === "x") slide(dx); else widen(dy);
        emit();
      },
      cancel: () => { u = u0; emit(); },
    });
  });
  el.addEventListener("dblclick", () => { u = [0, 1]; emit(); });
  wheel(el, (e) => { widen((e.deltaY / 1200) * (e.shiftKey ? 0.25 : 1)); emit(); });
  el.addEventListener("keydown", (e) => {
    const s = e.shiftKey ? 0.01 : 0.04;
    if (e.key === "ArrowLeft") slide(-s); else if (e.key === "ArrowRight") slide(s);
    else if (e.key === "ArrowUp") widen(-s); else if (e.key === "ArrowDown") widen(s);
    else if (e.key === "Home" || e.key === "0") u = [0, 1];
    else return;
    e.preventDefault(); e.stopPropagation(); emit();
  });
  draw();
  return { el, set: (hp2, lp2) => { if (el.classList.contains("drag")) return; u = [hp2 ? uOf(hp2) : 0, lp2 ? uOf(lp2) : 1]; draw(); } };
}
