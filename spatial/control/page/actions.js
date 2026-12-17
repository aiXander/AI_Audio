// What a performer does, as document patches: the one place the screen and the APC mini (midi.js)
// write through, so both play the same instrument. Reads S, writes with patch / patchSoon / put.
import { S, patch, patchSoon, put, cmd, enabledOutputs, strip, routes, groups, toast } from "./store.js";

const send = (p, soon) => (soon ? patchSoon : patch)(p);
const setStrip = (name, p, soon) => send({ scene: { strips: { [name]: p } } }, soon);

// ---- clock: where the listener is now, and on which beat ----

/** Heard position (s), advanced since the last telemetry frame so animation runs smooth between frames. */
export function heardNow() {
  const t = S.tele;
  if (!t) return 0;
  let p = t.pos_heard_s + (t.playing ? (performance.now() - S.teleAt) / 1000 : 0);
  if (t.duration_s && S.doc?.transport?.loop) p %= t.duration_s;
  return p;
}
/** The grid the engine follows (120 bpm from 0 when it has none). */
export const grid = () => S.tele?.grid || { bpm: 120, beat0_s: 0, from: "none" };
export const beatAt = (s) => { const g = grid(); return (s - g.beat0_s) * g.bpm / 60; };
export const beatNow = () => beatAt(heardNow());

// ---- tempo ----
let taps = [];
/** Tap tempo: two or more taps set the bpm, the last tap is a beat (heard time). */
export function tap() {
  const now = performance.now();
  if (taps.length && now - taps[taps.length - 1] > 2000) taps = [];
  taps.push(now);
  if (taps.length > 8) taps.shift();
  if (taps.length < 3) return taps.length;
  const iv = taps.slice(1).map((t, i) => t - taps[i]).sort((a, b) => a - b);
  const bpm = Math.round(600000 / iv[iv.length >> 1]) / 10;
  if (bpm >= 20 && bpm <= 400) patch({ scene: { tempo: { bpm, beat0_s: Math.round(heardNow() * 1000) / 1000 } } });
  return taps.length;
}
const setTempo = (bpm, beat0_s) => patch({ scene: { tempo: { bpm: Math.round(bpm * 100) / 100, beat0_s } } });
export const doubleTempo = () => { const g = grid(); if (g.bpm * 2 <= 400) setTempo(g.bpm * 2, g.beat0_s); };
export const halveTempo = () => { const g = grid(); if (g.bpm / 2 >= 20) setTempo(g.bpm / 2, g.beat0_s); };
/** The beat heard right now is beat 1 (keeps the tempo). */
export const downbeatNow = () => setTempo(grid().bpm, Math.round(heardNow() * 1000) / 1000);
/** Back to the track's own grid (detected, sidecar or manifest). */
export const autoTempo = () => patch({ scene: { tempo: null } });

// ---- speakers ----
export const setGain = (name, db, soon = true) => setStrip(name, { gain_db: db <= -60 ? -120 : Math.round(db * 2) / 2 }, soon);
export const toggleMute = (name) => setStrip(name, { mute: !strip(name).mute });
// Solo is a shortcut over mute, not a state of its own (Xander, 2026-12-17): it mutes every other speaker
// and unmutes this one, so the M buttons show what plays. Pressed again it puts back the mutes it replaced
// (all unmuted after a reload). It also clears the engine's own `solo` flag, which the page no longer sets.
let preSolo = null; // each speaker's mute before the first solo
export const isSolo = (name) => {
  const outs = enabledOutputs();
  return outs.length > 1 && !strip(name).mute && outs.every(([n]) => n === name || strip(n).mute);
};
export function toggleSolo(name) {
  const outs = enabledOutputs().map(([n]) => n);
  const strips = {};
  if (isSolo(name)) {
    for (const n of outs) strips[n] = { mute: preSolo ? !!preSolo[n] : false, solo: false };
    preSolo = null;
  } else {
    if (!outs.some(isSolo)) preSolo = Object.fromEntries(outs.map((n) => [n, strip(n).mute]));
    for (const n of outs) strips[n] = { mute: n !== name, solo: false };
  }
  send({ scene: { strips } });
}
export const setSpace = (name, v, soon = true) => setStrip(name, { reverb: Math.round(Math.max(0, Math.min(1, v)) * 100) / 100 }, soon);

// The DJ filter (the APC's shift + fader): one bipolar macro, left closes a low-pass (20 kHz → 150 Hz), right opens a
// high-pass (20 Hz → 4 kHz), both log; the middle is flat.
const LP = [20000, 150], HP = [20, 4000];
const logLerp = ([a, b], v) => a * Math.pow(b / a, v);
const logPos = ([a, b], f) => Math.log(f / a) / Math.log(b / a);
export function filterValue(st) {
  if (st.lp_hz && !st.hp_hz) return -Math.max(0, Math.min(1, logPos(LP, st.lp_hz)));
  if (st.hp_hz && !st.lp_hz) return Math.max(0, Math.min(1, logPos(HP, st.hp_hz)));
  return 0; // flat, or both set by hand in the strip's settings
}
function filterPatch(v) {
  if (Math.abs(v) < 0.02) return { hp_hz: null, lp_hz: null };
  return v < 0 ? { lp_hz: Math.round(logLerp(LP, -v)), hp_hz: null } : { hp_hz: Math.round(logLerp(HP, v)), lp_hz: null };
}
export const setFilter = (name, v, soon = true) => setStrip(name, filterPatch(Math.max(-1, Math.min(1, v))), soon);
/** The strip's band-pass, both edges in one patch (null = that edge off). */
export const setBand = (name, hp_hz, lp_hz, soon = true) => setStrip(name, { hp_hz, lp_hz }, soon);

// ---- beat-synced effects (engine: strips.<name>.fx) ----
export const FX = [
  { key: "tremolo", label: "Trem", title: "Tremolo: the level swells once per bar-length you choose. On several speakers it circles the room." },
  { key: "gate", label: "Gate", title: "Gate: a step pattern chops the level on the beat." },
  { key: "sweep", label: "Sweep", title: "Sweep: a resonant low-pass opens and closes over several bars." },
];
const FX_DEFAULT = {
  tremolo: { on: false, beats: 4, depth: 1, phase_deg: 0 },
  gate: { on: false, pattern: "x..x..x...x..x..", step_beats: 0.25 },
  sweep: { on: false, beats: 16, low_hz: 300, high_hz: 12000, resonance: 0.4, phase_deg: 0 },
};
export const fxOf = (name) => {
  const fx = S.doc?.scene?.strips?.[name]?.fx || {};
  return Object.fromEntries(Object.entries(FX_DEFAULT).map(([k, d]) => [k, { ...d, ...(fx[k] || {}) }]));
};
/** Toggle one effect. The first time, tremolo and sweep get a phase by speaker order (0/120/240° on three) so they circle. */
export function toggleFx(name, kind, on = !fxOf(name)[kind].on) {
  const p = { on };
  if (on && kind !== "gate" && S.doc.scene.strips?.[name]?.fx?.[kind]?.phase_deg == null) {
    const outs = enabledOutputs().map(([n]) => n);
    p.phase_deg = Math.round((360 * Math.max(0, outs.indexOf(name))) / Math.max(1, outs.length));
  }
  setStrip(name, { fx: { [kind]: p } });
}
export const setFx = (name, kind, p) => setStrip(name, { fx: { [kind]: p } });

/** What an effect does to the level / brightness right now (0–1), to light its pad in time. */
export function fxLight(name, kind, beat) {
  const f = fxOf(name)[kind];
  if (!f.on) return 0;
  const cyc = (b, ph) => 0.5 + 0.5 * Math.cos(2 * Math.PI * (b - ph));
  if (kind === "tremolo") return 1 - f.depth + f.depth * cyc(beat / f.beats, f.phase_deg / 360);
  if (kind === "gate") {
    const n = f.pattern.length, i = ((Math.floor(beat / f.step_beats) % n) + n) % n;
    return "xX".includes(f.pattern[i]) ? 1 : 0.08;
  }
  return 1 - cyc(beat / f.beats, f.phase_deg / 360); // sweep: 0 = closed, 1 = open
}

// ---- the room ----
/** The spin speed is set in turns per 32 bars (128 beats, about a minute at 128 bpm), 1 to 10:
 *  a source drifting round the room up to a slow whirl. The document stores beats per turn. */
export const SPIN_BEATS = 128, SPIN_MIN = 1, SPIN_MAX = 10;
/** Presets for the APC's right column, as [beats per turn, label]. */
export const SPINS = [[0, "still"], [128, "1"], [64, "2"], [25.6, "5"], [12.8, "10"]];
/** Turns per 32 bars of the current spin (0 = still). */
export const spinSpeed = () => { const s = S.doc?.scene?.spin || 0; return s ? SPIN_BEATS / Math.abs(s) : 0; };
/** Turn a room position by `turns` (clockwise, seen from above). */
export const rotate = (p, turns) => { const a = 2 * Math.PI * turns, s = Math.sin(a), c = Math.cos(a); return [p[0] * c + p[1] * s, -p[0] * s + p[1] * c]; };
/** How far the spin has turned the room now: the engine's angle (it keeps turning on from where
 *  it is on every speed, tempo or transport change), advanced since the last telemetry frame. */
export function spinTurns() {
  const t = S.tele;
  if (!t) return 0;
  return (t.spin_turns || 0) + (t.playing ? (performance.now() - S.teleAt) / 1000 * (t.spin_rate || 0) : 0);
}
/** Set the spin (beats per turn, sign = direction, 0 = still). The engine carries the angle on, so
 *  nothing jumps. With nothing placed, it first places every routed source where it already plays:
 *  on its speaker (between its speakers if it feeds several), so the sound doesn't change until the
 *  room starts turning; a source that feeds no speaker stays silent and unplaced. */
function spinTo(spin, soon) {
  const was = S.doc.scene.spin || 0;
  if (spin === was) return;
  const p = { scene: { spin } };
  const objects = {};
  if (spin && !Object.keys(S.doc.scene.objects || {}).length) {
    const back = -spinTurns(); // stored positions are unspun
    const at = (n) => S.doc.rig.outputs[n]?.pos || S.tele?.outputs?.[n]?.pos;
    for (const g of groups()) {
      const ps = routes().filter((r) => r.from === g.label).map((r) => at(r.to)).filter(Boolean);
      if (ps.length) objects[g.label] = { pos: rotate([0, 1].map((i) => ps.reduce((a, q) => a + q[i], 0) / ps.length), back).map(r2), spread: 0.2 };
    }
    if (Object.keys(objects).length) p.scene.routes = (S.doc.scene.routes || []).filter((r) => !objects[r.from]);
  }
  if (Object.keys(objects).length) p.scene.objects = objects;
  (soon ? patchSoon : patch)(p);
}
export const setSpin = (beats, soon) => spinTo(beats ? (Math.sign(S.doc.scene.spin || 1) || 1) * beats : 0, soon);
/** Spin at `x` turns per 32 bars (the slider), keeping the direction. */
export const setSpinSpeed = (x, soon) => setSpin(SPIN_BEATS / Math.min(SPIN_MAX, Math.max(SPIN_MIN, x)), soon);
export const reverseSpin = () => spinTo(-(S.doc.scene.spin || 0));
let lastSpin = 128;
export function toggleSpin() {
  const s = S.doc.scene.spin || 0;
  if (s) lastSpin = Math.abs(s);
  setSpin(s ? 0 : lastSpin);
}

const r2 = (x) => Math.round(x * 100) / 100;
/** Put a group in the room at `pos` (metres); its explicit routes go (the engine pans it instead). */
export function place(label, pos, soon = false) {
  const was = S.doc.scene.objects?.[label];
  const p = { scene: { objects: { [label]: { pos: pos.map(r2), ...(was ? {} : { spread: 0.2 }) } } } };
  const rs = S.doc.scene.routes || [];
  if (!was && rs.some((r) => r.from === label)) p.scene.routes = rs.filter((r) => r.from !== label);
  send(p, soon);
}
export const setSpread = (label, v) => patchSoon({ scene: { objects: { [label]: { spread: r2(Math.max(0, Math.min(1, v))) } } } });
/** Take a group out of the room: it goes back to a plain route to the speaker it was nearest. */
export function unplace(label, nearest) {
  const placed = new Set(Object.keys(S.doc.scene.objects || {}));
  const live = (S.tele?.routes || []).filter((r) => !r.panned && !placed.has(r.from)).map(({ from, to, gain_db }) => ({ from, to, gain_db }));
  const rs = S.doc.scene.routes?.length ? S.doc.scene.routes.filter((r) => r.from !== label) : live;
  patch({ scene: { objects: { [label]: null }, routes: nearest ? [...rs, { from: label, to: nearest, gain_db: 0 }] : rs } });
}

// ---- morph: two snapshots of the performance (scene.snapshots.A / B) and a crossfader ----
const snapOf = () => {
  const sc = S.doc.scene;
  return {
    master_db: sc.master_db,
    strips: Object.fromEntries(enabledOutputs().map(([n]) => { const s = strip(n); return [n, { gain_db: s.gain_db, hp_hz: s.hp_hz, lp_hz: s.lp_hz, reverb: s.reverb }]; })),
    objects: structuredClone(sc.objects || {}),
  };
};
export function storeSnapshot(which) {
  put([[`scene.snapshots.${which}`, snapOf()], ["scene.snapshots.x", which === "A" ? 0 : 1]]);
  toast(`${which} stored: the crossfader now moves between A and B.`);
}
export const morphX = () => S.doc?.scene?.snapshots?.x ?? 0;
/** Crossfade every level, filter, reverb and placed position between A (0) and B (1). */
export function morph(x) {
  const sn = S.doc.scene.snapshots || {};
  x = Math.max(0, Math.min(1, x));
  if (!sn.A || !sn.B) { patchSoon({ scene: { snapshots: { x } } }); return false; }
  const lin = (a, b) => a + (b - a) * x;
  const lg = (a, b) => Math.exp(lin(Math.log(a), Math.log(b)));
  const strips = {};
  for (const n of new Set([...Object.keys(sn.A.strips || {}), ...Object.keys(sn.B.strips || {})])) {
    const a = sn.A.strips?.[n] || sn.B.strips[n], b = sn.B.strips?.[n] || a;
    const hp = lg(a.hp_hz || 20, b.hp_hz || 20), lp = lg(a.lp_hz || 20000, b.lp_hz || 20000);
    strips[n] = {
      gain_db: Math.round(lin(Math.max(-60, a.gain_db), Math.max(-60, b.gain_db)) * 10) / 10,
      hp_hz: hp > 20.5 ? Math.round(hp) : null,
      lp_hz: lp < 19900 ? Math.round(lp) : null,
      reverb: r2(lin(a.reverb || 0, b.reverb || 0)),
    };
  }
  const objects = {};
  for (const l of Object.keys(sn.A.objects || {})) {
    const a = sn.A.objects[l], b = sn.B.objects?.[l] || a;
    objects[l] = { pos: [r2(lin(a.pos[0], b.pos[0])), r2(lin(a.pos[1], b.pos[1]))], spread: r2(lin(a.spread ?? 0.2, b.spread ?? 0.2)) };
  }
  patchSoon({ scene: { master_db: Math.round(lin(sn.A.master_db, sn.B.master_db) * 2) / 2, strips, objects, snapshots: { x: r2(x) } } });
  return true;
}

export const togglePlay = () => cmd(S.tele?.playing ? "pause" : "play").catch(() => {});
export const panic = () => cmd("panic").catch(() => {});
