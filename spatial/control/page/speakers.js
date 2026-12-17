// Step 1, Speakers: the rig's outputs (rename, identify, volume, on/off, channels, move to another device,
// remove) beside the Mac's output devices (Add) and paired Bluetooth speakers that aren't connected
// (Connect / Add connects them; the server also reconnects the rig's speakers by itself), the
// microphone, and the sample rate tucked under Advanced.
import { menu } from "/sa3/ui/menu.js";
import { S, h, patch, put, cmd, outputs, otele, statusClass, loadDevices, toast } from "./store.js";

const btOf = (device) => S.bt.find((b) => b.name === device);

const chName = (chs, total) => chs.length === 2 && total <= 2 ? "L+R" : chs.length === 1 && total === 2 ? (chs[0] === 0 ? "L" : "R") : "ch " + chs.map((c) => c + 1).join("+");
// A Bluetooth speaker with a mic lists twice under one name (its 16 kHz call input too): take the output.
const devOf = (name) => S.devices.find((d) => d.name === name && d.output_channels > 0);

let root = null, sig = "";

function el() {
  root = h("div.view");
  sig = "";
  draw();
  return root;
}

function used(device) {
  return outputs().filter(([, o]) => o.device === device).flatMap(([, o]) => o.channels || [0, 1]);
}

function uniqueName(base) {
  const names = new Set(outputs().map(([n]) => n));
  if (!names.has(base)) return base;
  for (let i = 2; ; i++) if (!names.has(`${base} ${i}`)) return `${base} ${i}`;
}

/** add(dev, [[channels, nameSuffix], …]) in one patch. */
function add(dev, parts) {
  const outs = {};
  for (const [channels, suffix] of parts) {
    let name = uniqueName(dev.name + suffix);
    while (outs[name]) name += "'";
    outs[name] = { device: dev.name, channels, kind: dev.kind, enabled: true, trim_ms: 0, trim_db: 0, calibration: { latency_ms: 0 } };
  }
  patch({ rig: { outputs: outs } });
}

/** Add: a stereo device = one output on its free pair; a bigger one asks which channels. */
function addDefault(dev, ev) {
  const busy = used(dev.name);
  const n = dev.output_channels;
  if (n > 2) return addMenu(dev, ev);
  const free = [...Array(n).keys()].filter((c) => !busy.includes(c));
  if (!free.length) return toast(`every channel of ${dev.name} is in use`, true);
  add(dev, [[free.slice(0, 2), free.length === 1 && n === 2 ? (free[0] ? " R" : " L") : ""]]);
}

function addMenu(dev, ev) {
  const busy = used(dev.name);
  const n = dev.output_channels;
  const items = [{ head: dev.name }];
  if (n === 2) {
    items.push({ label: "Add as one stereo speaker", disabled: busy.length > 0, fn: () => add(dev, [[[0, 1], ""]]) });
    items.push({ label: "Add left and right as two speakers", hint: "a splitter on the jack", disabled: busy.length > 0, fn: () => add(dev, [[[0], " L"], [[1], " R"]]) });
    items.push({ label: "Add the left channel only", disabled: busy.includes(0), fn: () => add(dev, [[[0], " L"]]) });
    items.push({ label: "Add the right channel only", disabled: busy.includes(1), fn: () => add(dev, [[[1], " R"]]) });
  } else {
    for (let c = 0; c + 1 < n; c += 2) items.push({ label: `Channels ${c + 1}+${c + 2}`, disabled: busy.includes(c) || busy.includes(c + 1), fn: () => add(dev, [[[c, c + 1], ` ${c + 1}-${c + 2}`]]) });
    for (let c = 0; c < n; c++) items.push({ label: `Channel ${c + 1} alone`, disabled: busy.includes(c), fn: () => add(dev, [[[c], ` ${c + 1}`]]) });
  }
  menu(ev.clientX, ev.clientY, items);
}

/** Rename keeps the rig's order (it sets auto-routing) and carries strips and routes along. */
function rename(oldName, newName) {
  newName = newName.trim();
  if (!newName || newName === oldName) return draw(true);
  if (S.doc.rig.outputs[newName]) { toast(`there is already a speaker called ${newName}`, true); return draw(true); }
  const outs = {};
  for (const [n, o] of outputs()) outs[n === oldName ? newName : n] = o;
  const strips = {};
  for (const [n, s] of Object.entries(S.doc.scene.strips || {})) strips[n === oldName ? newName : n] = s;
  const rts = (S.doc.scene.routes || []).map((r) => (r.to === oldName ? { ...r, to: newName } : r));
  put([["rig.outputs", outs], ["scene.strips", strips], ["scene.routes", rts]]);
}

function remove(name) {
  const p = { rig: { outputs: { [name]: null } }, scene: { strips: { [name]: null } } };
  if (S.doc.scene.routes?.length) p.scene.routes = S.doc.scene.routes.filter((r) => r.to !== name);
  patch(p);
}

function outputMenu(name, o, ev) {
  const dev = devOf(o.device);
  const n = dev?.output_channels || 2;
  const items = [{ head: `${name} on ${o.device}` }];
  if (n === 2) {
    const others = outputs().filter(([m, x]) => m !== name && x.device === o.device).flatMap(([, x]) => x.channels);
    for (const [label, chs] of [["Both channels (stereo)", [0, 1]], ["Left channel only", [0]], ["Right channel only", [1]]])
      items.push({ label, hint: JSON.stringify(o.channels) === JSON.stringify(chs) ? "✓" : "", disabled: chs.some((c) => others.includes(c)), fn: () => patch({ rig: { outputs: { [name]: { channels: chs } } } }) });
    items.push("-");
  }
  // Move: rebind this speaker (its place, trims and routes) to another device, e.g. aux → Bluetooth.
  const chs = o.channels || [0, 1];
  for (const d of S.devices.filter((d) => d.output_channels > 0 && d.name !== o.device))
    items.push({ label: `Move to ${d.name}`, disabled: chs.some((c) => c >= d.output_channels || used(d.name).includes(c)),
      fn: () => patch({ rig: { outputs: { [name]: { device: d.name, kind: d.kind } } } }) });
  items.push("-");
  items.push({ label: "Remove", danger: true, fn: () => remove(name) });
  menu(ev.clientX, ev.clientY, items);
}

function speakerRow(name, o) {
  const t = otele(name);
  const kind = t?.kind || o.kind || "";
  const dev = devOf(o.device);
  const nameIn = h("input.name", { value: name, title: "the speaker's name (also how scenes route to it)", spellcheck: false,
    onkeydown: (e) => { if (e.key === "Enter") e.target.blur(); if (e.key === "Escape") { e.target.value = name; e.target.blur(); } },
    onchange: (e) => rename(name, e.target.value) });
  let st = o.enabled === false ? "off" : t?.status || "…";
  const bt = btOf(o.device);
  // Bluetooth: the server reconnects and reopens it by itself (bt.rs), so say what's happening.
  if (/^(missing|lost)/.test(st) && bt) st = bt.state === "connecting" ? "connecting…" : bt.state ? bt.state : bt.connected ? "reopening…" : "reconnecting… (switch it on if it's off)";
  return h("div.row" + (o.enabled === false ? ".off" : ""), {},
    h("span.dot." + (statusClass(t) || "x"), { title: st, "data-dot": name }),
    nameIn,
    h("div.grow", {}, h("div.sub", { "data-sub": name }, `${o.device} · ${chName(o.channels || [0, 1], dev?.output_channels || 2)}${kind ? " · " + kind : ""}${st !== "ok" ? " · " + st : ""}`)),
    volume(o.device, dev),
    h("button.ui-btn.small", { title: "a one-second noise burst on this speaker only", disabled: !o.enabled || t?.status !== "ok", onclick: () => cmd("identify", { output: name }).catch(() => {}) }, "Identify"),
    h("label.switch", { title: o.enabled === false ? "turn on" : "turn off (its stream closes)" },
      h("input", { type: "checkbox", checked: o.enabled !== false, onchange: (e) => patch({ rig: { outputs: { [name]: { enabled: e.target.checked } } } }) }), h("i")),
    h("button.ui-btn.small.ghost", { title: "channels, remove", onclick: (e) => outputMenu(name, o, e) }, "⋯"),
  );
}

/** The speaker's own volume (macOS keeps one per device; on Bluetooth it is the speaker's hardware volume). */
let volT = 0, dragging = false;
function volume(device, dev) {
  if (dev?.volume == null) return null;
  const pct = h("span.hint", { style: { width: "34px", textAlign: "right" } }, `${Math.round(dev.volume * 100)}%`);
  const r = h("input", { type: "range", min: 0, max: 1, step: 0.01, value: dev.volume, style: { width: "90px" }, "aria-label": `${device} volume`,
    title: "this speaker's own volume (the same as macOS's volume for it)",
    onpointerdown: () => { dragging = true; }, onpointerup: () => { dragging = false; }, onchange: () => { dragging = false; },
    oninput: (e) => {
      const v = +e.target.value; dev.volume = v; pct.textContent = `${Math.round(v * 100)}%`;
      clearTimeout(volT); volT = setTimeout(() => cmd("volume", { device, value: v }).catch(() => {}), 60);
    } });
  return h("span.vol", { style: { display: "flex", alignItems: "center", gap: "6px" } }, r, pct);
}

/** A paired Bluetooth speaker that isn't connected: Connect (it's in the rig) or Add (connect, then add). */
function btRow(b, inRig) {
  const state = b.state === "connecting" ? "connecting…" : b.state || "paired · not connected";
  const go = async (e) => {
    const btn = e.currentTarget; btn.disabled = true; btn.textContent = "Connecting…";
    try {
      await cmd("bt_connect", { address: b.address, name: b.name });
      await loadDevices();
      const d = S.devices.find((x) => x.name === b.name && x.output_channels > 0);
      if (!inRig && d) add(d, [[[0, 1], ""]]);
      else if (!d) toast(`${b.name} connected, but macOS hasn't listed its audio yet: Rescan in a moment`);
    } catch (err) { /* toast shown by cmd */ }
    draw(true);
  };
  return h("div.row", {},
    h("div.grow", {}, h("div.name", {}, b.name), h("div.sub", {}, `bluetooth ${b.kind} · ${state}`)),
    h("button.ui-btn.small" + (inRig ? "" : ".primary"), { title: "connect it over Bluetooth (it must be switched on)", onclick: go }, inRig ? "Connect" : "Add"));
}

function deviceRow(d) {
  const busy = used(d.name);
  const full = busy.length >= Math.min(2, d.output_channels) && d.output_channels <= 2;
  return h("div.row" + (full ? ".used" : ""), {},
    h("div.grow", {}, h("div.name", {}, d.name), h("div.sub", {}, `${d.kind} · ${d.output_channels} ch${d.default_sample_rate ? " · " + d.default_sample_rate / 1000 + " kHz" : ""}`)),
    full ? h("span.ui-chip.dim", {}, "in rig")
      : h("button.ui-btn.small" + (busy.length ? "" : ".primary"), { onclick: (e) => addDefault(d, e) }, "Add"),
    d.output_channels >= 2 && !full ? h("button.ui-btn.small.ghost", { title: "add one channel, or left and right as two speakers", onclick: (e) => addMenu(d, e) }, "⋯") : null,
  );
}

function micCard() {
  const ins = S.devices.filter((d) => d.input_channels > 0);
  const cur = S.doc.rig.mic || "";
  const sel = h("select.ui-input", { onchange: (e) => patch({ rig: { mic: e.target.value || null } }) },
    h("option", { value: "" }, "— none —"),
    ...ins.map((d) => h("option", { value: d.name, disabled: d.kind === "bluetooth", selected: d.name === cur },
      d.name + (d.kind === "bluetooth" ? "  (Bluetooth: would drop the speaker to call quality)" : ""))));
  if (cur && !ins.some((d) => d.name === cur)) sel.append(h("option", { value: cur, selected: true }, cur + " (not connected)"));
  return h("div.card", {},
    h("header", {}, h("h3", {}, "Microphone")),
    sel,
    h("div.hint", {}, "Used by Sync → Measure gap. The MacBook's own mic is the right one: a speaker's mic would switch it to phone-call sound."));
}

function draw(force = false) {
  if (!root || !S.doc) return;
  const key = JSON.stringify([S.doc.rig, S.devices, S.bt, Object.fromEntries(outputs().map(([n]) => [n, otele(n)?.status, otele(n)?.kind]))]);
  if (!force && key === sig) return;
  if (root.contains(document.activeElement) && document.activeElement.matches("input.name")) return;
  if (dragging) return;
  sig = key;
  const outs = outputs();
  const mine = h("div.card", {},
    h("header", {}, h("h3", {}, "Your speakers"), h("span.grow"), h("span.hint", {}, "order = the order sources are auto-routed in")),
    outs.length ? h("div.rows", {}, ...outs.map(([n, o]) => speakerRow(n, o)))
      : h("div.empty", {}, "No speakers yet. Switch them on and Add them from the list →"));
  const devs = S.devices.filter((d) => d.output_channels > 0);
  const offline = S.bt.filter((b) => b.kind === "speaker" && !devs.some((d) => d.name === b.name));
  const mac = h("div.card", {},
    h("header", {}, h("h3", {}, "On this Mac"), h("span.grow"),
      h("button.ui-btn.small", { title: "list devices again and reopen lost streams (also happens by itself every few seconds)", onclick: async () => { await cmd("rescan").catch(() => {}); await loadDevices(); draw(true); } }, "↻ Rescan")),
    devs.length || offline.length ? h("div.rows", {}, ...devs.map(deviceRow), ...offline.map((b) => btRow(b, outputs().some(([, o]) => o.device === b.name))))
      : h("div.empty", {}, "No output devices found."),
    h("div.hint", {}, "Speakers in your rig connect by themselves when they're switched on. A new speaker is paired once in macOS's Bluetooth settings (hold its Bluetooth button), then it's listed here."));
  const sr = h("select.ui-input", { style: { width: "120px" }, onchange: (e) => patch({ rig: { sample_rate: +e.target.value } }) },
    ...[44100, 48000].map((r) => h("option", { value: r, selected: S.doc.rig.sample_rate === r }, `${r / 1000} kHz`)));
  const adv = h("details.adv", {}, h("summary", {}, "Advanced"),
    h("div", {}, h("div.row", {}, h("div.grow", {}, h("div.name", {}, "Sample rate"), h("div.sub", {}, "every stream opens at this rate; changing it reopens them all")), sr)));
  root.replaceChildren(
    h("div.lead", {}, h("b", {}, "Add your speakers. "), "Switch them on: the ones in your rig connect by themselves. Press Identify to hear which is which, name them after where they stand, and set each one's volume here."),
    h("div.cols", {}, mine, h("div.view", {}, mac, micCard(), adv)),
  );
}

function tele() {
  if (!root) return;
  for (const [n] of outputs()) {
    const d = root.querySelector(`[data-dot="${CSS.escape(n)}"]`);
    if (d) d.className = "dot " + statusClass(otele(n));
  }
  if (S.teleStruct) draw();
}

// While shown, devices are re-read every few seconds: the server connects speakers on its own.
let poll = 0;
export const speakers = { el, doc: () => draw(), tele,
  show: () => { loadDevices().then(() => draw(true)); clearInterval(poll); poll = setInterval(() => loadDevices().then(() => draw()), 4000); },
  hide: () => clearInterval(poll) };
