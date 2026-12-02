() => {
  // Render-on chip next to Queue (remote.py): where renders go, and why. "GPU box" (green) while the
  // RTX 3090 box takes jobs; "Mac · <why>" (amber) when Remote is chosen but the box can't take one;
  // "Mac" (violet) when pinned to Local only. The dot pulses while a job renders, on the host it
  // renders on. Click → menu: a status block (now, next job, what to do) + Remote / Local only.
  // Pref values stay "auto" / "mac".
  const esc = (s) => String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]));
  const code = (s) => esc(s).replace(/`([^`]+)`/g, "<code>$1</code>");     // hints quote commands in backticks
  let st = null, prog = null, pop = null;

  async function load(method, body) {
    try {
      const r = await fetch("sa3/remote", method ? { method, headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) }
                                                 : { cache: "no-store" });
      if (r.ok) st = await r.json();
    } catch (e) { /* server restarting */ }
    paint();
  }
  async function poll() {
    try { prog = await (await fetch("sa3/progress", { cache: "no-store" })).json(); } catch (e) { prog = null; }
    paint();
  }
  function mount() {
    const top = document.getElementById("sa3-right") || document.getElementById("sa3-top");
    if (!top || document.getElementById("sa3-rchip")) return !!top;
    const b = document.createElement("button");
    b.id = "sa3-rchip";
    b.type = "button";
    b.innerHTML = `<i></i><span>…</span>`;
    b.addEventListener("click", (e) => { e.stopPropagation(); toggle(); });
    const q = document.getElementById("sa3-qbtn");
    if (q && q.parentElement === top) top.insertBefore(b, q); else top.appendChild(b);
    paint();
    return true;
  }
  const onBox = (host) => host && host !== "mac";
  const boxName = () => (st && st.health && st.health.host) || "GPU box";
  function paint() {
    const b = document.getElementById("sa3-rchip");
    if (!b || !st) return;
    const live = prog && prog.active, here = live ? (onBox(prog.host) ? "beast" : "mac") : st.target;
    const fallback = here === "mac" && st.pref !== "mac";
    b.classList.toggle("beast", here === "beast");
    b.classList.toggle("pinned", here === "mac" && st.pref === "mac");
    b.classList.toggle("fallback", fallback);
    b.classList.toggle("live", !!live);
    const where = here === "beast" ? "GPU box" : "Mac";
    b.querySelector("span").textContent = (live ? "Rendering on " : "") + where + (fallback && st.short ? ` · ${st.short}` : "");
    b.title = here === "beast"
      ? `${live ? "Rendering" : "Renders go"} to ${boxName()} (${(st.health && st.health.device) || "GPU"}). Click for details.`
      : `${live ? "Rendering" : "Renders go"} to this Mac: ${st.reason || ""}. Click for details.`;
    if (pop && pop.classList.contains("open")) build();
  }
  function build() {
    const h = (st && st.health) || {};
    const live = prog && prog.active;
    const row = (v, label, sub) => `<button type="button" class="rc-opt${st && st.pref === v ? " on" : ""}" data-v="${v}">
        <b>${label}</b><span>${sub}</span></button>`;
    const now = !st ? "…" : live
      ? `<b class="${onBox(prog.host) ? "ok" : "warn"}">Rendering on ${onBox(prog.host) ? esc(boxName()) : "this Mac"}</b>${prog.phase ? ` · ${esc(prog.phase)}` : ""}`
      : "idle";
    const next = !st ? "…" : st.target === "beast"
      ? `<b class="ok">${esc(boxName())}</b>${h.loaded && h.loaded.length ? "" : " · models load on the first job"}`
      : `<b class="${st.pref === "mac" ? "" : "warn"}">this Mac</b> · ${esc(st.short || st.reason || "")}`;
    const box = h.device ? `${esc(h.host)} · ${esc(h.device)}${h.vram_free_gb != null ? ` · ${h.vram_free_gb} GB VRAM free` : ""}` : "";
    pop.innerHTML = `<div class="rc-h">Render on</div>
      <div class="rc-st">
        <div><span>Now</span>${now}</div>
        <div><span>Next job</span>${next}</div>
        ${st && st.hint && st.target !== "beast" ? `<div class="rc-hint">${code(st.hint)}</div>` : ""}
        ${box ? `<div class="rc-box">${box}</div>` : ""}
      </div>
      ${row("auto", "Remote · GPU box", "render on the RTX 3090 box; falls back to this Mac when it’s busy or offline")}
      ${row("mac", "Local only", "render on this Mac, never send jobs to the box")}`;
  }
  function toggle(want) {
    if (!pop) {
      pop = document.createElement("div");
      pop.id = "sa3-rpop";
      document.body.appendChild(pop);
      pop.addEventListener("click", (e) => {
        const o = e.target.closest("[data-v]");
        if (o) { load("POST", { pref: o.dataset.v }); toggle(false); }
        e.stopPropagation();
      });
      document.addEventListener("click", () => toggle(false));
    }
    const open = want ?? !pop.classList.contains("open");
    if (open) {
      build();
      const r = document.getElementById("sa3-rchip").getBoundingClientRect();
      pop.style.top = `${r.bottom + 6}px`;
      pop.style.right = `${Math.max(8, window.innerWidth - r.right)}px`;
      load();
    }
    pop.classList.toggle("open", open);
  }

  const t = setInterval(() => { if (mount()) clearInterval(t); }, 300);
  load();
  poll();
  setInterval(() => { if (!document.hidden) load(); }, 10000);
  setInterval(() => { if (!document.hidden) poll(); }, 2000);
}
