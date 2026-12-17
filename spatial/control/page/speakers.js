// Step 1, Speakers: the rig's outputs (rename, identify, on/off, channels, move to another device, remove) beside the
// Mac's output devices (Add), the microphone, and the sample rate tucked under Advanced.
import { menu } from "/sa3/ui/menu.js";
import { S, h, patch, put, cmd, outputs, otele, statusClass, loadDevices, toast } from "./store.js";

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
  const st = o.enabled === false ? "off" : t?.status || "…";
  return h("div.row" + (o.enabled === false ? ".off" : ""), {},
    h("span.dot." + (statusClass(t) || "x"), { title: st, "data-dot": name }),
    nameIn,
    h("div.grow", {}, h("div.sub", { "data-sub": name }, `${o.device} · ${chName(o.channels || [0, 1], dev?.output_channels || 2)}${kind ? " · " + kind : ""}${st !== "ok" ? " · " + st : ""}`)),
    h("button.ui-btn.small", { title: "a one-second noise burst on this speaker only", disabled: !o.enabled || t?.status !== "ok", onclick: () => cmd("identify", { output: name }).catch(() => {}) }, "Identify"),
    h("label.switch", { title: o.enabled === false ? "turn on" : "turn off (its stream closes)" },
      h("input", { type: "checkbox", checked: o.enabled !== false, onchange: (e) => patch({ rig: { outputs: { [name]: { enabled: e.target.checked } } } }) }), h("i")),
    h("button.ui-btn.small.ghost", { title: "channels, remove", onclick: (e) => outputMenu(name, o, e) }, "⋯"),
  );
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
  const key = JSON.stringify([S.doc.rig, S.devices, Object.fromEntries(outputs().map(([n]) => [n, otele(n)?.status, otele(n)?.kind]))]);
  if (!force && key === sig) return;
  if (root.contains(document.activeElement) && document.activeElement.matches("input.name")) return;
  sig = key;
  const outs = outputs();
  const mine = h("div.card", {},
    h("header", {}, h("h3", {}, "Your speakers"), h("span.grow"), h("span.hint", {}, "order = the order sources are auto-routed in")),
    outs.length ? h("div.rows", {}, ...outs.map(([n, o]) => speakerRow(n, o)))
      : h("div.empty", {}, "No speakers yet. Connect them in macOS, then Add them from the list →"));
  const devs = S.devices.filter((d) => d.output_channels > 0);
  const mac = h("div.card", {},
    h("header", {}, h("h3", {}, "On this Mac"), h("span.grow"),
      h("button.ui-btn.small", { title: "after connecting a speaker in macOS: list devices again and reopen lost streams", onclick: async () => { await cmd("rescan").catch(() => {}); await loadDevices(); draw(true); } }, "↻ Rescan")),
    devs.length ? h("div.rows", {}, ...devs.map(deviceRow)) : h("div.empty", {}, "No output devices found."),
    h("div.hint", {}, "A Bluetooth speaker appears here once macOS has connected it."));
  const sr = h("select.ui-input", { style: { width: "120px" }, onchange: (e) => patch({ rig: { sample_rate: +e.target.value } }) },
    ...[44100, 48000].map((r) => h("option", { value: r, selected: S.doc.rig.sample_rate === r }, `${r / 1000} kHz`)));
  const adv = h("details.adv", {}, h("summary", {}, "Advanced"),
    h("div", {}, h("div.row", {}, h("div.grow", {}, h("div.name", {}, "Sample rate"), h("div.sub", {}, "every stream opens at this rate; changing it reopens them all")), sr)));
  root.replaceChildren(
    h("div.lead", {}, h("b", {}, "Add your speakers. "), "Each one plays on its own stream. Press Identify to hear which is which, and name them after where they stand."),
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

export const speakers = { el, doc: () => draw(), tele, show: () => loadDevices().then(() => draw(true)) };
