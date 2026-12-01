# /// script
# requires-python = ">=3.10"
# dependencies = ["numpy", "pillow", "playwright"]
# ///
"""Render any track through the studio's DJ view (djview.js) to an MP4, faster than real time.

    uv run sa3lab/djvideo.py <audio file> [--out x.mp4] [--win 8] [--fps 60] [--start S --end S]

Two stages:
1. Assets, once, in headless Chromium: the real djview.js + djview.css open on a stub page (a fake
   <audio>; /sa3/djspec, /sa3/settings, /sa3/label answered from here). From it we take what the
   browser alone draws exactly: one screenshot of the static chrome (title, BPM, buttons, slider),
   the time readout's glyphs, the grid-label sprites and the playhead (drawn by the same canvas
   calls djview.js makes), and the overview background.
2. Frames, in numpy, mirroring djview.js draw() step for step: the window width is fixed, so the
   zoomed view is a sub-pixel slice of the sharp dadaspec resized once to screen scale; grid lines,
   labels, playhead, the overview's played shade + window box + playhead and the REMAIN readout
   go on top. Raw RGB is piped to ffmpeg (h264_videotoolbox), split over --workers processes, the
   segments joined without re-encoding and muxed with the original audio.

A change to djview.js's drawing has to be mirrored in render_segment(); the layout and text come
from the browser, so CSS changes carry over by themselves. The sharp dadaspec is hispec at
COLS_PER_S over the whole track (no djview.MAX_COLS cap: that's a browser-memory limit), the
overview is the card's 1920-wide dadaspec, title and BPM come from the render's sidecar (next to
the file, or the same filename under outputs/). Never touches the running studio.
"""
from __future__ import annotations

import argparse
import base64
import glob
import io
import json
import math
import multiprocessing as mp
import os
import subprocess
import sys
import time
from decimal import ROUND_HALF_UP, Decimal
from pathlib import Path

import numpy as np
from PIL import Image

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.path[:0] = [str(HERE), str(ROOT / "stable-audio-3/optimized/mlx/scripts")]
import hispec  # noqa: E402

SR = 44100
COLS_PER_S = 120
JPEG_MAX = 65000            # JPEG's width limit; tracks past ~9 min get fewer columns per second
ORIGIN = "http://djview.local"
PH = 0.5                    # djview.js: playhead at the centre
GLYPHS = "-0123456789:."
LABEL_W, LABEL_H = 72, 20   # grid-label sprite size (11 px text, bottom baseline 4 px up)


def decode(path: Path) -> np.ndarray:
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", str(path), "-f", "f32le", "-ac", "2", "-ar", str(SR), "-"],
                         check=True, capture_output=True).stdout
    return np.frombuffer(raw, np.float32).reshape(-1, 2)


def sidecar(path: Path) -> dict:
    for c in [Path(str(path) + ".json"), *(ROOT / "outputs").rglob(path.name + ".json")]:
        if c.is_file():
            try:
                return json.loads(c.read_text())
            except json.JSONDecodeError:
                pass
    return {}


def page_html(name: str, dur: float, win: float) -> str:
    js, css = (HERE / "djview.js").read_text(), (HERE / "djview.css").read_text()
    return f"""<!doctype html><html><head><meta charset="utf-8">
<link rel="stylesheet" href="https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600&family=JetBrains+Mono:wght@400;500;600&display=block">
<style>html,body{{margin:0;background:#000}}</style><style>{css}</style></head><body>
<div class="blk"><div class="sa3-lab"><span class="ex"></span></div>
<audio data-name={json.dumps(name)}></audio><img alt="spectrogram" src="/overview.jpg"></div>
<script>
const A = document.querySelector("audio");
Object.defineProperties(A, {{
  currentTime: {{ get: () => 0, set: () => {{}} }}, duration: {{ get: () => {dur} }},
  paused: {{ get: () => false }}, playbackRate: {{ get: () => 1 }} }});
A.play = () => Promise.resolve(); A.pause = () => {{}}; A.load = () => {{}};
localStorage.setItem("sa3-djview", JSON.stringify({{ win: {win}, remain: true }}));
({js})();
</script></body></html>"""


# Runs in the page once the DJ view is open: freezes djview's draw loop, then draws with the same
# canvas calls as djview.js draw() the pieces numpy can't reproduce exactly (text, antialiased shapes).
ASSETS_JS = """async ({ D, step, nLabels, LW, LH }) => {
  window.requestAnimationFrame = () => 0;                 // djview's loop stops after its next frame
  await new Promise((r) => setTimeout(r, 150));
  await document.fonts.load('11px "JetBrains Mono"'); await document.fonts.load('600 30px "JetBrains Mono"');
  const dj = document.querySelector("#sa3-dj"), main = dj.querySelector("canvas.main"), ov = dj.querySelector("canvas.ov");
  const tb = dj.querySelector(".tm b"), img = document.querySelector('img[alt="spectrogram"]');
  const rect = (e) => { const b = e.getBoundingClientRect(); return [b.left, b.top, b.width, b.height]; };
  const b64 = (u8) => { let s = ""; for (let i = 0; i < u8.length; i += 0x8000) s += String.fromCharCode.apply(null, u8.subarray(i, i + 0x8000)); return btoa(s); };
  const cv = (w, h) => { const c = document.createElement("canvas"); c.width = w; c.height = h; return [c, c.getContext("2d")]; };
  const fmt = (t, tenths = true) => {                    // djview.js fmt
    t = Math.max(0, t);
    const m = Math.floor(t / 60), s = t - m * 60;
    return `${String(m).padStart(2, "0")}:${tenths ? s.toFixed(1).padStart(4, "0") : String(Math.floor(s)).padStart(2, "0")}`;
  };
  const W = main.width, H = main.height, OW = ov.width, OH = ov.height, bar = Math.round(OH * 0.78);
  // overview background: image + minute ticks (the parts that don't move)
  const [oc, o] = cv(OW, OH);
  o.fillStyle = "#000"; o.fillRect(0, 0, OW, OH);
  o.drawImage(img, 0, 0, OW, bar);
  o.fillStyle = "rgba(255,255,255,0.45)";
  const mt = D > 150 ? 60 : D > 40 ? 30 : 10;
  for (let s = mt; s < D; s += mt) o.fillRect(Math.round((s / D) * OW), bar + 2, 1, OH - bar - 2);
  // playhead: a strip around the centre, on transparent
  const px = Math.round(W * 0.5), [pc, g] = cv(W, H);
  g.fillStyle = "rgba(0,0,0,0.55)"; g.fillRect(px - 2, 0, 5, H);
  g.fillStyle = "#fff"; g.fillRect(px - 1, 0, 2, H);
  g.fillStyle = "#ff3b3b";
  for (const [y, dir] of [[0, 1], [H, -1]]) { g.beginPath(); g.moveTo(px - 7, y); g.lineTo(px + 7, y); g.lineTo(px, y + dir * 9); g.fill(); }
  // grid labels, one sprite per major tick k*step; sprite column 0 = the line's rounded x
  const [lc, l] = cv(LW, LH * nLabels);
  l.font = '11px "JetBrains Mono", ui-monospace, monospace'; l.textBaseline = "bottom"; l.fillStyle = "rgba(255,255,255,0.55)";
  for (let k = 0; k < nLabels; k++) l.fillText(fmt(k * step, step < 1), 4.5, (k + 1) * LH - 4);
  // readout: advance of one tabular glyph
  const cs = getComputedStyle(tb), [, m] = cv(10, 10);   // not cs.font: its line-height makes canvas reject it
  m.font = `${cs.fontWeight} ${cs.fontSize} ${cs.fontFamily}`;
  return { W, H, OW, OH, bar, px, main: rect(main), ov: rect(ov), tb: rect(tb), adv: m.measureText("0000000000").width / 10,
           ovbg: b64(o.getImageData(0, 0, OW, OH).data), ph: b64(pc.getContext("2d").getImageData(px - 12, 0, 24, H).data),
           labels: b64(l.getImageData(0, 0, LW, LH * nLabels).data) };
}"""


def chromium() -> str | None:
    hits = sorted(glob.glob(os.path.expanduser(
        "~/Library/Caches/ms-playwright/chromium_headless_shell-*/*/chrome-headless-shell")))
    return hits[-1] if hits else None


def tick_step(span: float, n: int) -> float:              # djview.js tickStep
    for s in (0.5, 1, 2, 5, 10, 15, 30, 60, 120, 300):
        if span / s <= n:
            return s
    return 600


def js_round(x: float) -> int:                            # Math.round: halves go up
    return math.floor(x + 0.5)


def fmt(t: float) -> str:                                 # djview.js fmt(t, true), toFixed rounding
    t = max(0.0, t)
    m = math.floor(t / 60)
    s = Decimal(t - m * 60).quantize(Decimal("0.1"), ROUND_HALF_UP)
    return f"{m:02d}:{str(s).rjust(4, '0')}"


def capture_assets(routes: dict, W: int, H: int, win: float, dur: float, nread: int) -> dict:
    from playwright.sync_api import sync_playwright
    step = tick_step(win, 9)
    n_labels = int(dur // step) + 1
    with sync_playwright() as p:
        br = p.chromium.launch(executable_path=chromium(), args=["--use-mock-keychain", "--password-store=basic"])
        pg = br.new_page(viewport={"width": W, "height": H}, device_scale_factor=1)

        def serve(route):
            ct, body = routes.get(route.request.url[len(ORIGIN):].split("?")[0], ("text/plain", b""))
            route.fulfill(status=200 if body else 404, content_type=ct, body=body)
        pg.route(f"{ORIGIN}/**", serve)
        pg.goto(ORIGIN + "/")
        pg.evaluate("document.fonts.ready")
        pg.wait_for_selector(".sa3-lab .dj", timeout=5000).click()
        pg.wait_for_function("() => { const s = document.querySelector('#sa3-dj .st'); return s && s.textContent === '' }",
                             timeout=60000)            # the sharp spectrogram is in
        a = pg.evaluate(ASSETS_JS, {"D": dur, "step": step, "nLabels": n_labels, "LW": LABEL_W, "LH": LABEL_H})
        shot = lambda: np.asarray(Image.open(io.BytesIO(pg.screenshot())).convert("RGB"))  # noqa: E731
        chrome = shot().copy()
        bx, by, bw, bh = a["tb"]
        clip = (math.floor(bx), math.floor(by), math.ceil(bx + bw) - math.floor(bx), math.ceil(by + bh) - math.floor(by))
        glyphs = {}
        for c in GLYPHS:                                # each glyph rendered by the DOM in every slot
            pg.evaluate("t => { document.querySelector('#sa3-dj .tm b').textContent = t }", c * nread)
            glyphs[c] = shot()[clip[1]:clip[1] + clip[3], clip[0]:clip[0] + clip[2]].copy()
        br.close()
    dec = lambda s, h, w: np.frombuffer(base64.b64decode(s), np.uint8).reshape(h, w, 4)  # noqa: E731
    ri = lambda r: tuple(int(round(v)) for v in r)  # noqa: E731
    return {"W": a["W"], "H": a["H"], "OW": a["OW"], "OH": a["OH"], "bar": a["bar"], "px": a["px"],
            "main": ri(a["main"]), "ov": ri(a["ov"]), "clip": clip, "adv": a["adv"], "off": bx - clip[0],
            "chrome": chrome, "glyphs": glyphs, "step": step,
            "ovbg": dec(a["ovbg"], a["OH"], a["OW"])[..., :3].copy(),
            "ph": dec(a["ph"], a["H"], 24).astype(np.float32) / 255,
            "labels": dec(a["labels"], LABEL_H * n_labels, LABEL_W).reshape(n_labels, LABEL_H, LABEL_W, 4).astype(np.float32) / 255}


def span_cov(a: float, b: float, n: int) -> tuple[int, np.ndarray]:
    """Per-column coverage of the span [a, b) on an n-column canvas: (first column, coverages)."""
    lo, hi = max(0, math.floor(a)), min(n, math.ceil(b))
    if hi <= lo:
        return 0, np.zeros(0, np.float32)
    c = np.arange(lo, hi, dtype=np.float64)
    return lo, np.clip(np.minimum(b, c + 1) - np.maximum(a, c), 0, 1).astype(np.float32)


def blend_cols(img: np.ndarray, a: float, b: float, rgb, alpha: float, rows=slice(None)) -> None:
    """Canvas fillRect over columns [a, b) (fractional edges antialiased) with rgb at alpha, in place."""
    lo, cov = span_cov(a, b, img.shape[1])
    if not len(cov):
        return
    reg = img[rows, lo:lo + len(cov)].astype(np.float32)
    k = (alpha * cov)[None, :, None]
    img[rows, lo:lo + len(cov)] = reg * (1 - k) + np.asarray(rgb, np.float32) * k


def render_segment(A: dict, strip_path: str, dur: float, win: float, fps: int, start: float,
                   i0: int, i1: int, seg: str, log: bool) -> None:
    """Frames i0..i1 (time start + i/fps) → a video-only H.264 segment. Mirrors djview.js draw()."""
    strip = np.load(strip_path, mmap_mode="r")
    W, H, OW, OH, bar = A["W"], A["H"], A["OW"], A["OH"], A["bar"]
    mx, my, _, _ = A["main"]
    ox, oy, _, _ = A["ov"]
    cx, cy, cw, ch = A["clip"]
    frame = A["chrome"].copy()
    FH, FW = frame.shape[:2]
    step = A["step"]
    sub = step / (4 if step >= 2 else 2)
    ph, pxl = A["ph"], A["px"] - 12
    ff = subprocess.Popen([
        "ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", f"{FW}x{FH}", "-r", str(fps), "-i", "-",
        "-c:v", "h264_videotoolbox", "-b:v", "16M", "-pix_fmt", "yuv420p", seg], stdin=subprocess.PIPE)
    t_start = time.time()
    for i in range(i0, i1):
        t = start + i / fps
        t0 = t - win * PH
        # ── zoomed view: the strip is the dadaspec at screen scale, padded by W of black each side ──
        x0 = W + t0 / win * W
        j = math.floor(x0)
        w8 = int((x0 - j) * 256)
        m = strip[:, j:j + W].astype(np.uint16)
        m *= 256 - w8
        m += strip[:, j + 1:j + 1 + W].astype(np.uint16) * np.uint16(w8)
        m >>= 8
        main = m.astype(np.uint8)
        s = math.ceil(t0 / sub) * sub                    # time grid, same float steps as the JS loop
        while s <= t0 + win:
            if 0 <= s <= dur:
                xr = js_round((s - t0) / win * W)
                major = abs(s / step - js_round(s / step)) < 1e-6
                blend_cols(main, xr + 0.5, xr + 1.5, (255, 255, 255), 0.16 if major else 0.06)
                if major:
                    spr = A["labels"][js_round(s / step)]
                    lo, hi = max(0, xr), min(W, xr + LABEL_W)
                    if hi > lo:
                        sp = spr[:, lo - xr:hi - xr]
                        reg = main[H - LABEL_H:, lo:hi].astype(np.float32)
                        main[H - LABEL_H:, lo:hi] = reg * (1 - sp[..., 3:]) + 255 * sp[..., :3] * sp[..., 3:]
            s += sub
        reg = main[:, pxl:pxl + 24].astype(np.float32)   # playhead
        main[:, pxl:pxl + 24] = reg * (1 - ph[..., 3:]) + 255 * ph[..., :3] * ph[..., 3:]
        frame[my:my + H, mx:mx + W] = main
        # ── overview ──
        o = A["ovbg"].copy()
        x = t / dur * OW
        blend_cols(o, 0, x, (10, 10, 14), 0.62, rows=slice(0, bar))      # played part greyed
        wx0, ww = (t - win * PH) / dur * OW, win / dur * OW
        wr = max(2, ww - 1)                              # strokeRect(wx0 + .5, .5, wr, bar - 1), 1 px
        cov = np.zeros((bar, OW), np.float32)
        for a_, b_ in ((wx0, wx0 + 1), (wx0 + wr, wx0 + wr + 1)):
            lo, c = span_cov(a_, b_, OW)
            cov[:, lo:lo + len(c)] = np.maximum(cov[:, lo:lo + len(c)], c)
        lo, c = span_cov(wx0, wx0 + wr + 1, OW)
        for r in (0, bar - 1):
            cov[r, lo:lo + len(c)] = np.maximum(cov[r, lo:lo + len(c)], c)
        k = 0.7 * cov[..., None]
        o[:bar] = o[:bar] * (1 - k) + 255 * k
        xp = js_round(x)
        o[:, max(0, xp - 1):max(0, xp + 1)] = 255
        frame[oy:oy + OH, ox:ox + OW] = o
        # ── REMAIN readout, glyph by glyph from the DOM's own rendering ──
        txt = "-" + fmt(dur - t)
        tb = np.zeros((ch, cw, 3), np.uint8)
        for n, c in enumerate(txt):
            a_ = round(A["off"] + n * A["adv"]) if n else 0
            b_ = round(A["off"] + (n + 1) * A["adv"]) if n < len(txt) - 1 else cw
            tb[:, a_:b_] = A["glyphs"][c][:, a_:b_]
        frame[cy:cy + ch, cx:cx + cw] = tb
        ff.stdin.write(frame.data)
        if log and i > i0 and (i - i0) % (fps * 20) == 0:
            el = time.time() - t_start
            print(f"  worker 0: {i - i0}/{i1 - i0} frames, eta {el / (i - i0) * (i1 - i):.0f}s", flush=True)
    ff.stdin.close()
    if ff.wait():
        raise RuntimeError(f"ffmpeg failed on {seg}")


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("audio", type=Path)
    ap.add_argument("--out", type=Path)
    ap.add_argument("--win", type=float, default=8.0, help="seconds in view (djview: 2-32, default 8)")
    ap.add_argument("--fps", type=int, default=60)
    ap.add_argument("--size", default="1920x1080")
    ap.add_argument("--start", type=float, default=0.0)
    ap.add_argument("--end", type=float)
    ap.add_argument("--workers", type=int, default=max(1, (os.cpu_count() or 4) // 2))
    ap.add_argument("--mono", action="store_true", help="the studio's mono spectrogram setting")
    a = ap.parse_args()
    src = a.audio.expanduser().resolve()
    out = (a.out or ROOT / "outputs/djview" / f"djview_{src.stem}.mp4").resolve()
    out.parent.mkdir(parents=True, exist_ok=True)
    W, H = map(int, a.size.split("x"))

    t0 = time.time()
    y = decode(src)
    dur = len(y) / SR
    pcm = (np.clip(y, -1, 1) * 32767).astype(np.int16)
    cols = int(min(JPEG_MAX, max(hispec.WIDTH, dur * COLS_PER_S)))
    sharp = hispec.render_jpeg(pcm, SR, width=cols, mono=a.mono)
    over = hispec.render_jpeg(pcm, SR, mono=a.mono)

    sc = sidecar(src)
    tempo = (sc.get("analysis") or {}).get("tempo") or {}
    label = {"bpm": {"bpm": tempo["bpm"], "tier": tempo.get("tier")}} if tempo.get("bpm") else {}
    routes = {
        "/": ("text/html", page_html(src.name, dur, a.win).encode()),
        "/overview.jpg": ("image/jpeg", over),
        "/sa3/djspec": ("image/jpeg", sharp),
        "/sa3/settings": ("application/json", json.dumps({"prompt": sc.get("prompt") or src.stem}).encode()),
        "/sa3/label": ("application/json", json.dumps(label).encode()),
    }
    A = capture_assets(routes, W, H, a.win, dur, len("-" + fmt(dur)))
    print(f"spectrogram {cols} cols + view assets in {time.time() - t0:.1f}s", flush=True)

    tmp = out.with_suffix(".parts")
    tmp.mkdir(exist_ok=True)
    # the zoomed view's source: the sharp dadaspec at screen scale (djview draws it with high-quality
    # smoothing), padded with one view width of black on each side for the track's start and end
    mw, mh = A["W"], A["H"]
    wide = round(dur / a.win * mw)
    img = np.asarray(Image.open(io.BytesIO(sharp)).convert("RGB").resize((wide, mh), Image.BICUBIC))
    strip = np.zeros((mh, wide + 2 * mw + 2, 3), np.uint8)
    strip[:, mw:mw + wide] = img
    np.save(tmp / "strip.npy", strip)
    del img, strip

    end = min(dur, a.end if a.end is not None else dur)
    n = math.ceil((end - a.start) * a.fps)
    k = max(1, min(a.workers, n // (a.fps * 2)))
    bounds = [round(n * j / k) for j in range(k + 1)]
    segs = [tmp / f"{j:02d}.mp4" for j in range(k)]
    jobs = [(A, str(tmp / "strip.npy"), dur, a.win, a.fps, a.start, bounds[j], bounds[j + 1], str(segs[j]), j == 0)
            for j in range(k)]
    t1 = time.time()
    with mp.get_context("spawn").Pool(k) as pool:
        pool.starmap(render_segment, jobs)
    print(f"{n} frames on {k} workers in {time.time() - t1:.0f}s", flush=True)
    (tmp / "list.txt").write_text("".join(f"file '{s.name}'\n" for s in segs))
    subprocess.run([
        "ffmpeg", "-v", "error", "-y", "-f", "concat", "-safe", "0", "-i", str(tmp / "list.txt"),
        "-ss", str(a.start), "-t", str(end - a.start), "-i", str(src),
        "-map", "0:v", "-map", "1:a", "-c:v", "copy", "-c:a", "aac", "-b:a", "320k",
        "-shortest", "-movflags", "+faststart", str(out)], check=True)
    for f in [*segs, tmp / "list.txt", tmp / "strip.npy"]:
        f.unlink()
    tmp.rmdir()
    print(f"wrote {out}  ({time.time() - t0:.0f}s)")


if __name__ == "__main__":
    main()
