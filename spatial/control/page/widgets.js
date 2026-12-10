// Controls the kit doesn't have: a rotary knob. Drag up/down (⇧ = fine), wheel, arrow keys;
// double-click resets. A bipolar knob draws its arc from the middle (the DJ filter).
import { h } from "./store.js";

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
    e.preventDefault(); el.focus();
    el.setPointerCapture(e.pointerId);
    el.classList.add("drag");
    let y = e.clientY;
    const mv = (ev) => { const dy = y - ev.clientY; y = ev.clientY; setV(v + (dy / (ev.shiftKey ? 800 : 160)) * (max - min)); };
    const up = () => { el.classList.remove("drag"); el.removeEventListener("pointermove", mv); el.removeEventListener("pointerup", up); el.removeEventListener("pointercancel", up); };
    el.addEventListener("pointermove", mv); el.addEventListener("pointerup", up); el.addEventListener("pointercancel", up);
  });
  el.addEventListener("dblclick", () => setV(reset));
  el.addEventListener("wheel", (e) => { e.preventDefault(); setV(v - (e.deltaY / 1500) * (max - min)); }, { passive: false });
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
