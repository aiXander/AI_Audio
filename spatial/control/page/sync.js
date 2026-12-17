// Step 2, Sync (the lean version, spec 04 build step 2): the Sync click (one click heard = in
// sync, a flam = not), a trim per speaker tuned by ear (±1 / ±10 ms, or drag the number), and
// Measure gap: the Mac's mic records the click while one speaker plays at a time, and the page
// offers trims that line them up. "Lock in" stamps each speaker's calibration with the time and
// its stream, so a reconnect reads as stale. M mutes a speaker (the same mute as Play's strip),
// so the click can be heard on fewer speakers. Full sweep calibration comes later.
import { S, h, patch, patchSoon, cmd, enabledOutputs, otele, strip, statusClass, fmtMs, ago, scrub, toast } from "./store.js";
import { toggleMute } from "./actions.js";

let root = null, sig = "";
const BPMS = [60, 90, 120];
let bpm = 60;

function el() { root = h("div.view"); sig = ""; draw(); return root; }

const trimOf = (o) => o.trim_ms || 0;
const round1 = (x) => Math.round(x * 10) / 10;
function setTrim(name, v, soon = false) {
  const p = { rig: { outputs: { [name]: { trim_ms: round1(v) } } } };
  soon ? patchSoon(p) : patch(p);
}

/** Trims that line the measured speakers up: each one earlier by its gap, then all shifted so none is negative. */
function proposedTrims(m) {
  const outs = S.doc.rig.outputs;
  const raw = m.gaps.filter((g) => outs[g.output]).map((g) => [g.output, trimOf(outs[g.output]) - g.gap_ms]);
  const min = Math.min(...raw.map((r) => r[1]));
  return raw.map(([n, t]) => [n, round1(t - Math.min(min, 0))]);
}

function lockIn() {
  const outs = {};
  const at = new Date(Date.now() - new Date().getTimezoneOffset() * 60000).toISOString().slice(0, 19); // local time, like the spec's example
  for (const [n] of enabledOutputs()) {
    const ep = otele(n)?.stream_epoch;
    outs[n] = { calibration: { at, stream_epoch: ep ?? null } };
  }
  patch({ rig: { outputs: outs } });
  toast("Locked in. A speaker that reconnects shows as stale until you check it again.");
}

function measureCard() {
  const m = S.tele?.measure;
  const mic = S.doc.rig.mic;
  const running = !!m?.running;
  const go = h("button.ui-btn.primary", { disabled: running || !mic, title: mic ? "" : "choose a microphone in step 1 (Speakers)",
    onclick: () => cmd("measure", { seconds: 4 }).catch(() => {}) }, running ? "Measuring…" : m?.gaps?.length ? "↻ Measure again" : "Measure gap");
  const kids = [
    h("header", {}, h("h3", {}, "Measure gap"), h("span.grow"), h("span.hint", {}, mic ? `mic: ${mic}` : "no microphone chosen (step 1)")),
    h("div.hint", {}, "The Mac's microphone listens to the click while one speaker plays at a time (about 5 s each). Sit where you listen and keep the room quiet."),
  ];
  const row = h("div.srcbar", {}, go);
  if (running) {
    row.append(h("div.grow", { style: { flex: "1" } }, h("div.bar", {}, h("b", { "data-prog": 1, style: { width: `${(m.progress * 100).toFixed(0)}%` } }))),
      h("span.hint", { "data-now": 1 }, `listening to ${m.output}`), h("span.meter-h", { title: "microphone level" }, h("b", { "data-mic": 1 })));
  } else if (m?.gaps?.length && !m.error) {
    const prop = proposedTrims(m);
    const changes = prop.filter(([n, t]) => Math.abs(t - trimOf(S.doc.rig.outputs[n])) >= 0.5);
    const weak = m.gaps.filter((g) => !g.ok).map((g) => g.output);
    const spread = Math.max(...m.gaps.map((g) => g.gap_ms)) - Math.min(...m.gaps.map((g) => g.gap_ms));
    row.append(h("span", { style: { flex: "1" } },
      spread <= 2 ? h("span.ui-chip.ok", {}, `in sync: within ${spread.toFixed(1)} ms`) : h("span.ui-chip.warn", {}, `${spread.toFixed(1)} ms apart`),
      " ", weak.length ? h("span.ui-chip.bad", { title: "the click was barely louder than the room: turn up, move closer or quieten the room, then measure again" }, `weak: ${weak.join(", ")}`) : "",
      " ", h("span.hint", {}, ago(new Date(m.done_at).toISOString()))));
    if (changes.length) row.append(h("button.ui-btn", { title: prop.map(([n, t]) => `${n}: ${fmtMs(t)}`).join("\n"),
      onclick: () => { patch({ rig: { outputs: Object.fromEntries(prop.map(([n, t]) => [n, { trim_ms: t }])) } }); toast("Trims applied. Measure again to check."); } }, "Apply trims"));
  }
  if (m?.error) kids.push(h("div.hint", { style: { color: "var(--danger)" } }, m.error));
  kids.splice(2, 0, row);
  return h("div.card", {}, ...kids);
}

function gapCell(name) {
  const m = S.tele?.measure;
  const g = m && !m.running ? m.gaps?.find((x) => x.output === name) : null;
  if (!g) return h("div.gapcell", {}, "");
  const first = m.gaps[0].output === name;
  const txt = first ? "reference" : Math.abs(g.gap_ms) < 0.5 ? "with the reference" : `${Math.abs(g.gap_ms).toFixed(1)} ms ${g.gap_ms > 0 ? "later" : "earlier"}`;
  return h("div.gapcell", { title: `snr ${g.snr_db} dB · residual ${fmtMs(g.residual_ms)}` },
    h("span" + (!first && Math.abs(g.gap_ms) > 2 ? ".late" : ""), {}, "measured: " + txt), g.ok ? "" : " ⚠");
}

function trimRow(name, o) {
  const t = otele(name);
  const val = h("div.val", { title: "drag sideways to tune (⌥ for 1 ms steps); double-click for 0\n+ plays this speaker later", ondblclick: () => setTrim(name, 0) }, fmtMs(trimOf(o)));
  let t0 = 0;
  scrub(val, {
    start: () => { t0 = trimOf(S.doc.rig.outputs[name]); },
    move: (dx, e) => { const v = t0 + dx * (e.altKey ? 1 : 0.1); val.textContent = fmtMs(round1(v)); setTrim(name, v, true); },
  });
  const step = (d) => h("button.ui-btn.small", { onclick: () => setTrim(name, trimOf(S.doc.rig.outputs[name]) + d) }, (d > 0 ? "+" : "−") + Math.abs(d));
  const cal = o.calibration || {};
  const lock = t?.stale ? h("span.ui-chip.warn", { title: "this speaker's stream reopened since you locked in" }, "stale")
    : cal.at ? h("span.ui-chip.ok", { title: `locked in ${cal.at}` }, "locked") : null;
  const muted = strip(name).mute;
  const mute = h("button.ui-btn.ms.mute" + (muted ? ".on" : ""), { title: muted ? "muted: click to hear this speaker again" : "mute this speaker (the click too), to hear the others alone",
    "aria-pressed": muted ? "true" : "false", onclick: () => toggleMute(name) }, "M");
  return h("div.row", { style: muted ? { opacity: ".55" } : {} },
    mute,
    h("span.dot." + (statusClass(t) || "x"), { "data-dot": name, title: t?.status || "" }),
    h("div.grow", {}, h("div.name", {}, name), h("div.sub", {}, `${t?.kind || o.kind || ""}${t?.delay_ms != null ? ` · delayed ${t.delay_ms.toFixed(1)} ms` : ""}`)),
    lock,
    h("span.meter-h", { title: "output level" }, h("b", { "data-meter": name })),
    gapCell(name),
    h("div.trim", { "data-trim": name }, step(-10), step(-1), val, step(1), step(10),
      h("button.ui-btn.small", { disabled: !trimOf(o), title: "reset this speaker's trim to 0 ms", onclick: () => setTrim(name, 0) }, "↺ 0")),
  );
}

function advanced() {
  const outs = enabledOutputs();
  const m = S.tele?.measure;
  return h("details.adv", {}, h("summary", {}, "Advanced"),
    h("div", {},
      h("div.hint", {}, "Extra latency is added on top of the latency macOS reports for the speaker (the engine schedules on CoreAudio's playback time, which already includes it). 0 is right unless a speaker reports its own latency wrongly."),
      ...outs.map(([n, o]) => h("div.row", {},
        h("div.grow", {}, h("div.name", {}, n)),
        h("label.hint", {}, "extra latency"),
        h("input.ui-input.num", { type: "number", step: 1, min: 0, value: o.calibration?.latency_ms ?? 0,
          onchange: (e) => patch({ rig: { outputs: { [n]: { calibration: { latency_ms: Math.max(0, +e.target.value || 0) } } } } }) }),
        h("span.hint", {}, "ms"),
        h("label.hint", { style: { marginLeft: "10px" } }, "level trim"),
        h("input.ui-input.num", { type: "number", step: 0.5, max: 12, value: o.trim_db ?? 0,
          onchange: (e) => patch({ rig: { outputs: { [n]: { trim_db: +e.target.value || 0 } } } }) }),
        h("span.hint", {}, "dB"))),
      m?.gaps?.length ? h("div.hint", {}, "Last measurement, residual after the time the engine expects (includes the mic's own input latency and ~1 ms of detector; on a virtual device it reflects buffer timestamps, not sound): ",
        m.gaps.map((g) => `${g.output} ${fmtMs(g.residual_ms)} (snr ${g.snr_db} dB)`).join(" · "), m.dir ? ` · run saved in ${m.dir}` : "") : null,
    ));
}

function draw(force = false) {
  if (!root || !S.doc || !S.tele) return;
  const m = S.tele.measure;
  const key = JSON.stringify([S.doc.rig, enabledOutputs().map(([n]) => strip(n).mute), S.tele.click_bpm, m && { r: m.running, o: m.output, d: m.done_at, e: m.error },
    enabledOutputs().map(([n]) => [otele(n)?.status, otele(n)?.stale, otele(n)?.delay_ms])]);
  if (!force && key === sig) return;
  if (root.querySelector(".val.drag") || root.contains(document.activeElement) && document.activeElement.matches("input")) return;
  sig = key;
  const on = !!S.tele.click_bpm;
  if (on) bpm = S.tele.click_bpm;
  const clickBtn = h("button.ui-btn" + (on ? ".on" : ".primary"), { onclick: () => cmd("click", { on: !on, bpm }).catch(() => {}) },
    h("span.pulse" + (on ? ".on" : ""), { style: { "--beat": `${60 / bpm}s` } }), on ? "Sync click on" : "Play sync click");
  const tempo = h("div.ui-seg", { title: "click tempo" }, ...BPMS.map((b) => h("button" + (b === bpm ? ".on" : ""), { onclick: () => { bpm = b; if (on) cmd("click", { on: true, bpm: b }).catch(() => {}); else draw(true); } }, `${b}`)));
  const outs = enabledOutputs();
  const allLocked = outs.length && outs.every(([n, o]) => o.calibration?.at && !otele(n)?.stale);
  root.replaceChildren(
    h("div.lead", {}, h("b", {}, "Make the speakers sound as one. "), "Play the click: one click means in sync, a double \"tk-tk\" means one speaker is late. Measure the gap with the Mac's mic, or nudge a speaker by ear (+ plays it later)."),
    h("div.card.clickbig", {}, clickBtn, tempo, h("span.hint", { style: { flex: "1" } }, on ? "The click replaces the music on every speaker, effects bypassed. Mute a speaker (M) to hear the others alone. Play turns the click off." : "Plays on every speaker at once. Stops the music."),
      h("button.ui-btn" + (allLocked ? "" : ".primary"), { disabled: !outs.length, onclick: lockIn, title: "these speakers sound together: remember it for this session" }, allLocked ? "✓ Locked in" : "Lock in")),
    h("div.card", {}, h("header", {}, h("h3", {}, "Speakers"), h("span.grow"), h("span.hint", {}, "trim: drag the number, or step it")),
      outs.length ? h("div.rows", {}, ...outs.map(([n, o]) => trimRow(n, o))) : h("div.empty", {}, "Add speakers in step 1 first.")),
    measureCard(),
    advanced(),
  );
}

const meters = {};
function tele() {
  if (!root) return;
  if (S.teleStruct || S.tele.measure) draw(); // measure progress is not structural, but this view shows it
  const t = S.tele;
  for (const [n] of enabledOutputs()) {
    const b = root.querySelector(`[data-meter="${CSS.escape(n)}"]`);
    const pk = otele(n)?.peak_db ?? -90;
    meters[n] = Math.max(pk, (meters[n] ?? -90) - 2.5);
    if (b) b.style.width = `${Math.max(0, Math.min(100, (meters[n] + 60) / 60 * 100))}%`;
    const d = root.querySelector(`[data-dot="${CSS.escape(n)}"]`);
    if (d) d.className = "dot " + statusClass(otele(n));
  }
  const m = t.measure;
  if (m?.running) {
    const p = root.querySelector("[data-prog]");
    if (p) p.style.width = `${(m.progress * 100).toFixed(0)}%`;
    const mb = root.querySelector("[data-mic]");
    meters.__mic = Math.max(t.mic ?? -90, (meters.__mic ?? -90) - 1.5);
    if (mb) mb.style.width = `${Math.max(0, Math.min(100, (meters.__mic + 70) / 70 * 100))}%`;
  }
}

export const sync = { el, doc: () => draw(), tele };
