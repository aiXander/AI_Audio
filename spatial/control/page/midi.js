// The Akai APC mini (mk1 or mk2) as a controller, over Web MIDI. It writes through actions.js,
// the same patches the screen writes, and its LEDs mirror the document (the effect pads pulse in
// time on an mk2). The layout, as data in LAYOUT below:
//
//   grid columns 1–8  = the speakers in rig order
//     row 1 (top)     Tremolo on/off        row 4   Space throw (hold: reverb full)
//     row 2           Gate on/off           row 5   Mute
//     row 3           Sweep on/off          row 6   Solo
//   right column      Spin: still, 32, 16, 8, 4 beats per turn, reverse · Morph: jump to A, to B
//   bottom buttons    1 play/pause · 2 tap tempo · 3 loop · 8 panic
//   faders 1–8        speaker level (picks up when it crosses the current value: no jumps)
//   shift + fader     that speaker's DJ filter (middle = flat)
//   fader 9           morph A ↔ B (master level when A and B are not stored)
//
// Note numbers: mk2 from Akai's mk2 layout as tested by Bome (pads 0–63 from the bottom left,
// faders CC 48–56, buttons below 100–107, right 112–119, shift 122, pad colour = velocity on
// channel 7); mk1 from its published map (buttons below 64–71, right 82–89, shift 98, LED
// velocity 1 green, 3 red, 5 yellow, +1 blinks). Neither has been checked on Xander's unit yet.
import { S, patch, patchSoon, enabledOutputs, strip } from "./store.js";
import * as A from "./actions.js";

const MODELS = {
  mk2: { below: 100, right: 112, shift: 122, pad: (on, kind) => [0x96, on ? COLOR[kind] : 0], dim: (kind) => [0x90, COLOR[kind]], btn: (v) => [0x90, v] },
  mk1: { below: 64, right: 82, shift: 98, pad: (on, kind) => [0x90, on ? MK1[kind] : 0], dim: () => [0x90, 0], btn: (v) => [0x90, v] },
};
// mk2 palette velocities (Bome's table); mk1 has green / red / yellow only
const COLOR = { tremolo: 67, gate: 96, sweep: 78, throw: 3, mute: 72, solo: 87, spin: 41, morph: 95 };
const MK1 = { tremolo: 1, gate: 5, sweep: 1, throw: 5, mute: 3, solo: 1, spin: 5, morph: 1 };
const ROWS = ["tremolo", "gate", "sweep", "throw", "mute", "solo"]; // from the top
const RIGHT = [["spin", 0], ["spin", 32], ["spin", 16], ["spin", 8], ["spin", 4], ["reverse"], ["morph", 0], ["morph", 1]];
const BELOW = ["play", "tap", "loop", null, null, null, null, "panic"];
const FADERS = 48; // CC 48–56

let access = null, input = null, output = null, model = null, shift = false;
const throwFrom = {}; // speaker → reverb before the throw
const fad = {}; // fader key → {prev: last raw position, sent: value last written, armed}
const sent = new Map(); // note → last LED bytes, so only changes are sent
const listeners = new Set();
export const onMidi = (fn) => listeners.add(fn);
const notify = () => listeners.forEach((fn) => fn());

/** {state: "off" | "ask" | "none" | "on", name} for the header. */
export function midiState() {
  if (!navigator.requestMIDIAccess) return { state: "off" };
  if (!access) return { state: "ask" };
  return input ? { state: "on", name: input.name } : { state: "none" };
}

const speakers = () => enabledOutputs().map(([n]) => n).slice(0, 8);
const padNote = (row, col) => (7 - row) * 8 + col; // row 0 = top

/** One incoming message: [status, data1, data2]. */
function handle([st, d1, d2]) {
  const kind = st & 0xf0;
  const m = MODELS[model || "mk2"];
  if (kind === 0xb0 && d1 >= FADERS && d1 <= FADERS + 8) return fader(d1 - FADERS, d2 / 127);
  const down = kind === 0x90 && d2 > 0, up = kind === 0x80 || (kind === 0x90 && d2 === 0);
  if (!down && !up) return;
  if (d1 === m.shift) { shift = down; return; }
  if (d1 < 64) {
    const row = 7 - (d1 >> 3), col = d1 & 7, what = ROWS[row], n = speakers()[col];
    if (!what || !n) return;
    if (what === "throw") return throwSpace(n, down);
    if (!down) return;
    if (what === "mute") A.toggleMute(n);
    else if (what === "solo") A.toggleSolo(n);
    else A.toggleFx(n, what);
    return;
  }
  if (!down) return;
  const r = d1 - m.right, b = d1 - m.below;
  if (r >= 0 && r < 8) {
    const [what, v] = RIGHT[r];
    if (what === "spin") A.setSpin(v);
    else if (what === "reverse") A.reverseSpin();
    else if (what === "morph") A.morph(v);
  } else if (b >= 0 && b < 8) {
    ({ play: A.togglePlay, tap: A.tap, loop: () => patch({ transport: { loop: !S.doc.transport.loop } }), panic: A.panic })[BELOW[b]]?.();
  }
}

function throwSpace(n, down) {
  if (down) { if (!(n in throwFrom)) throwFrom[n] = strip(n).reverb; A.setSpace(n, 1, false); } // a lost note-off must not lose the level
  else if (n in throwFrom) { A.setSpace(n, throwFrom[n], false); delete throwFrom[n]; }
}

function fader(i, x) {
  const n = speakers()[i];
  let cur, set;
  if (i === 8) {
    const sn = S.doc?.scene?.snapshots;
    if (sn?.A && sn?.B) { cur = A.morphX(); set = A.morph; }
    else { cur = (S.doc.scene.master_db + 60) / 66; set = (v) => patchSoon({ scene: { master_db: Math.round((v * 66 - 60) * 2) / 2 } }); }
  } else if (!n) return;
  else if (shift) { cur = (A.filterValue(strip(n)) + 1) / 2; set = (v) => A.setFilter(n, v * 2 - 1); }
  else { cur = (Math.max(-60, strip(n).gain_db) + 60) / 66; set = (v) => A.setGain(n, v * 66 - 60); }
  // Pick up: a fader follows once it reaches (or crosses) the value it controls, so a level
  // never jumps; it lets go when that value is moved elsewhere (the screen, a morph).
  const f = (fad[`${i}${shift ? "s" : ""}`] ||= { prev: null, sent: null, armed: false });
  if (f.armed && f.sent !== null && Math.abs(cur - f.sent) > 0.03) f.armed = false;
  if (!f.armed) f.armed = Math.abs(x - cur) < 0.03 || (f.prev !== null && (f.prev - cur) * (x - cur) <= 0);
  f.prev = x;
  if (!f.armed) return;
  f.sent = x;
  set(x);
}

// ---- LEDs ----
function led(note, bytes) {
  if (!output) return;
  const k = bytes.join(",");
  if (sent.get(note) === k) return;
  sent.set(note, k);
  output.send([bytes[0], note, bytes[1]]);
}
function lights() {
  if (!output || !S.doc) return;
  const m = MODELS[model];
  const outs = speakers();
  const beat = A.beatNow();
  const playing = S.tele?.playing;
  for (let col = 0; col < 8; col++) {
    const n = outs[col];
    ROWS.forEach((what, row) => {
      const note = padNote(row, col);
      if (!n) return led(note, [0x90, 0]);
      let on;
      if (what === "mute") on = strip(n).mute;
      else if (what === "solo") on = strip(n).solo;
      else if (what === "throw") on = n in throwFrom;
      else on = A.fxOf(n)[what].on;
      // mk2: an effect that is on pulses with what it does to the sound (brightness = channel)
      if (on && model === "mk2" && playing && ["tremolo", "gate", "sweep"].includes(what)) {
        const lit = A.fxLight(n, what, beat);
        return led(note, [0x90 + Math.round(1 + lit * 5), COLOR[what]]);
      }
      led(note, on ? m.pad(true, what) : m.dim(what));
    });
  }
  const spin = S.doc.scene.spin || 0;
  RIGHT.forEach(([what, v], r) => {
    const on = what === "spin" ? Math.abs(spin) === v : what === "reverse" ? spin < 0 : A.morphX() === v && !!S.doc.scene.snapshots?.B;
    led(m.right + r, m.btn(on ? 1 : 0));
  });
  BELOW.forEach((what, b) => {
    const on = what === "play" ? playing : what === "loop" ? S.doc.transport.loop : what === "tap" ? playing && beat - Math.floor(beat) < 0.15 : false;
    led(m.below + b, m.btn(what ? (on ? 1 : 0) : 0));
  });
}

function attach() {
  input = output = null; model = null;
  for (const i of access.inputs.values()) if (/apc\s*mini/i.test(i.name)) { input = i; break; }
  if (input) {
    model = /mk\s*2/i.test(input.name) ? "mk2" : "mk1";
    for (const o of access.outputs.values()) if (/apc\s*mini/i.test(o.name)) { output = o; break; }
    input.onmidimessage = (e) => handle(e.data);
    sent.clear();
  }
  notify();
}

/** Ask Chrome for MIDI (a permission prompt the first time), then follow the APC as it comes and goes. */
export async function connectMidi() {
  if (access || !navigator.requestMIDIAccess) return attach();
  try {
    access = await navigator.requestMIDIAccess({ sysex: false });
  } catch (e) {
    notify();
    throw e;
  }
  access.onstatechange = attach;
  attach();
  setInterval(lights, 40);
}

/** On load: connect only if the permission was already granted (no prompt out of nowhere). */
export async function autoConnectMidi() {
  try {
    const p = await navigator.permissions.query({ name: "midi" });
    if (p.state === "granted") await connectMidi();
  } catch (e) { /* no Web MIDI here */ }
  notify();
}
