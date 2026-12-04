"""Hear N speakers around you on headphones: a binaural render of the spatial idea.

Each speaker plays its own version of a track (its own source file and effect
chain). The script places every speaker at a position around the listener in a
shoebox room and renders what your two ears would hear:

  version  = source → effect chain (pedalboard) → speaker character (bass/treble
             roll-off of a small box) → mono (a speaker is a point source)
  ears     = version ⊛ room response, where the room response is the direct path
             plus wall reflections up to `room.order` (image-source method), each
             arriving from its own direction through a measured dummy-head HRTF
             (MIT KEMAR, diffuse-field equalized), plus a diffuse reverb tail at
             `room.tail` level

Outputs in ../../outputs/spatial/sim/<config>__<track>/:
  *_binaural.wav    the simulation: listen on headphones
  *_reference.wav   same speakers and room, every speaker playing the plain
                    source (no effects): tells you whether the effects or just
                    the space make it interesting
  *_speakers.wav    the processed versions dry, two channels per speaker
                    (1-2, 3-4, …), ready to route to the real speakers later
  config.toml, context.md

Config: a TOML file (see configs/). `layout = "layout.toml"` pulls in the room
and the physical speakers; `[speakers.<name>]` tables then add or override
fields per speaker. Speaker fields:
  azimuth      degrees, clockwise from straight ahead: 0 front, 90 right,
               180 behind, -90 left
  distance     metres from the listener's head (horizontal)
  height       metres relative to ear height (a table speaker is below: < 0)
  bass_cut_hz / treble_cut_hz   the speaker's own roll-off; 0 = none
  gain_db      level of this speaker
  lag_ms       extra delay, to hear what unsynced Bluetooth does
  source       a file for this speaker only (a stem, an SA3 variation);
               relative to the config file; default: the main input
  effects      list of pedalboard plugins: {type = "LowpassFilter",
               cutoff_frequency_hz = 800}; any pedalboard class name works
  mute         true to leave this speaker out

The KEMAR HRTF (1.1 MB) downloads into AI_Audio/models/hrtf/ on first run.
Static head only: turning your head moves the whole scene with it.

  uv run simulate.py configs/effects.toml path/to/track.wav [--start 30 --duration 60]
"""

from __future__ import annotations

import argparse
import shutil
import tomllib
import urllib.request
from datetime import date
from pathlib import Path

import h5py
import numpy as np
import pedalboard
import pyloudnorm
import soundfile as sf
from scipy.signal import fftconvolve, resample_poly

ROOT = Path(__file__).resolve().parents[2]  # AI_Audio/
HRTF_URL = "https://sofacoustics.org/data/database/mit/mit_kemar_normal_pinna.sofa"
HRTF_PATH = ROOT / "models" / "hrtf" / "mit_kemar_normal_pinna.sofa"
OUT_ROOT = ROOT / "outputs" / "spatial" / "sim"
SPEED_OF_SOUND = 343.0
TARGET_LUFS = -16.0
TAIL_S = 4.0  # silence appended so reverbs and delays ring out


# --- config ---------------------------------------------------------------

def load_config(path: Path) -> dict:
    cfg = tomllib.loads(path.read_text())
    base: dict = {}
    if "layout" in cfg:
        base = tomllib.loads((path.parent / cfg["layout"]).read_text())
    room = {**base.get("room", {}), **cfg.get("room", {})}
    speakers = {s["name"]: dict(s) for s in base.get("speaker", [])}
    for s in cfg.get("speaker", []):  # a config may also define speakers inline
        speakers[s["name"]] = dict(s)
    for name, over in cfg.get("speakers", {}).items():
        if name not in speakers:
            raise SystemExit(f"[speakers.{name}]: no speaker called {name!r} in the layout "
                             f"(have: {', '.join(speakers)})")
        speakers[name].update(over)
    return {**cfg, "room": room, "speakers": [s for s in speakers.values() if not s.get("mute")]}


# --- HRTF -----------------------------------------------------------------

class Hrtf:
    """Nearest measured direction of a SOFA SimpleFreeFieldHRIR set."""

    def __init__(self, path: Path, sr: int):
        if not path.exists():
            path.parent.mkdir(parents=True, exist_ok=True)
            print(f"downloading HRTF → {path}")
            urllib.request.urlretrieve(HRTF_URL, path)
        with h5py.File(path) as f:
            ir = f["Data.IR"][:]  # (M, 2 ears [left, right], N)
            pos = f["SourcePosition"][:]  # azimuth ccw deg, elevation deg, dist
            hrtf_sr = int(f["Data.SamplingRate"][0])
        if hrtf_sr != sr:
            g = np.gcd(hrtf_sr, sr)
            ir = resample_poly(ir, sr // g, hrtf_sr // g, axis=-1)
        self.ir = ir.astype(np.float32)
        self.dirs = _unit(np.radians(pos[:, 0]), np.radians(pos[:, 1]))
        self.eq = _diffuse_field_eq(self.ir, sr)

    def __call__(self, direction: np.ndarray) -> np.ndarray:
        return self.ir[int(np.argmax(self.dirs @ direction))]


def _diffuse_field_eq(ir: np.ndarray, sr: int, n: int = 4096, max_boost_db: float = 20.0) -> np.ndarray:
    """Minimum-phase filter that flattens the HRTF set's average spectrum.

    Raw KEMAR measurements carry the measurement speaker and the dummy's ear
    canal: −27 dB at 30 Hz, +12 dB at 3 kHz on average. Without this a bass split
    is inaudible. Direction cues live in the differences between directions and
    ears, so one shared filter leaves them intact.
    """
    f = np.fft.rfftfreq(n, 1 / sr)
    power = (np.abs(np.fft.rfft(ir, n, axis=-1)) ** 2).mean((0, 1))
    logf = np.log2(np.maximum(f, 1.0))
    smooth = np.array([power[np.abs(logf - lf) < 1 / 6].mean() for lf in logf])  # 1/3 octave
    gain = 1 / np.sqrt(smooth / np.median(smooth[(f > 500) & (f < 2000)]))
    gain = np.minimum(gain, 10 ** (max_boost_db / 20))
    gain[f < 20] = gain[np.argmax(f >= 20)] * (f[f < 20] / 20) ** 2  # no subsonic boost
    cep = np.fft.irfft(np.log(np.maximum(gain, 1e-6)), n)  # real cepstrum → minimum phase
    fold = np.zeros(n)
    fold[0], fold[1:n // 2], fold[n // 2] = cep[0], 2 * cep[1:n // 2], cep[n // 2]
    h = np.fft.irfft(np.exp(np.fft.rfft(fold)), n)[: n // 2]
    return (h * np.hanning(n)[n // 2:]).astype(np.float32)


def _unit(az_ccw, el):
    """x front, y left, z up."""
    return np.stack([np.cos(el) * np.cos(az_ccw), np.cos(el) * np.sin(az_ccw), np.sin(el)], -1)


# --- room -----------------------------------------------------------------

def room_response(spk: dict, room: dict, hrtf: Hrtf, sr: int) -> np.ndarray:
    """(2, n) response from one speaker to both ears: direct path + image sources."""
    size = np.array(room.get("size", [6.0, 5.0, 2.7]), float)  # x front-back, y left-right, z
    listener = np.array(room.get("listener", size / 2 * [1, 1, 0] + [0, 0, 1.2]), float)
    beta = np.sqrt(1.0 - float(room.get("absorption", 0.4)))  # wall pressure reflection
    order = int(room.get("order", 2))

    az = -np.radians(spk.get("azimuth", 0.0))  # config is clockwise, maths is ccw
    d = float(spk.get("distance", 2.0))
    src = listener + [d * np.cos(az), d * np.sin(az), float(spk.get("height", 0.0))]
    if np.any(src < 0) or np.any(src > size):
        raise SystemExit(f"speaker {spk['name']} at {src.round(2)} is outside the room {size}")

    taps = []  # (delay s, gain, direction)
    rng = range(-order, order + 1)
    for nx in rng:
        for ny in rng:
            for nz in rng:
                bounces = abs(nx) + abs(ny) + abs(nz)
                if bounces > order:
                    continue
                img = np.array([_image(src[i], size[i], n) for i, n in enumerate((nx, ny, nz))])
                v = img - listener
                r = float(np.linalg.norm(v))
                taps.append((r / SPEED_OF_SOUND, beta**bounces / r, v / r))

    n = int(max(t for t, _, _ in taps) * sr) + hrtf.ir.shape[-1] + 1
    out = np.zeros((2, n), np.float32)
    for t, g, direction in taps:
        i = int(round(t * sr))
        out[:, i:i + hrtf.ir.shape[-1]] += g * hrtf(direction)
    return np.stack([fftconvolve(o, hrtf.eq) for o in out]).astype(np.float32)


def _image(s: float, length: float, n: int) -> float:
    """Coordinate of the n-th mirror image of s between walls at 0 and length."""
    return n * length + s if n % 2 == 0 else (n + 1) * length - s


# --- render ---------------------------------------------------------------

def read_audio(path: Path, sr: int | None, start: float, duration: float) -> tuple[np.ndarray, int]:
    if not path.exists():
        raise SystemExit(f"audio file not found: {path}")
    info = sf.info(path)
    a = int(start * info.samplerate)
    b = a + int(duration * info.samplerate) if duration else -1
    x, file_sr = sf.read(path, start=a, stop=b if b > 0 else None, dtype="float32", always_2d=True)
    x = x.T  # (channels, n)
    if sr and file_sr != sr:
        g = np.gcd(file_sr, sr)
        x = resample_poly(x, sr // g, file_sr // g, axis=-1).astype(np.float32)
        file_sr = sr
    return x, file_sr


def speaker_version(x: np.ndarray, sr: int, spk: dict, effects: bool) -> np.ndarray:
    """Mono signal this speaker emits."""
    x = np.pad(x, ((0, 0), (0, int(TAIL_S * sr))))
    chain = []
    if effects:
        for fx in spk.get("effects", []):
            fx = dict(fx)
            kind = fx.pop("type")
            if not hasattr(pedalboard, kind):
                raise SystemExit(f"speaker {spk['name']}: unknown effect type {kind!r}")
            chain.append(getattr(pedalboard, kind)(**fx))
    if spk.get("bass_cut_hz"):
        chain += [pedalboard.HighpassFilter(spk["bass_cut_hz"]) for _ in range(2)]  # ~12 dB/oct
    if spk.get("treble_cut_hz"):
        chain.append(pedalboard.LowpassFilter(spk["treble_cut_hz"]))
    y = pedalboard.Pedalboard(chain)(x, sr) if chain else x
    y = y.mean(0)
    y *= 10 ** (spk.get("gain_db", 0.0) / 20)
    lag = int(spk.get("lag_ms", 0.0) / 1000 * sr)
    return np.pad(y, (lag, 0))[: y.shape[0]]


def diffuse_tail(y: np.ndarray, sr: int, room: dict) -> np.ndarray:
    """Late reverb, decorrelated between ears; starts after the early reflections."""
    level = float(room.get("tail", 0.15))
    if level <= 0:
        return np.zeros((2, y.shape[0]), np.float32)
    rev = pedalboard.Pedalboard([
        pedalboard.Delay(delay_seconds=0.025, feedback=0.0, mix=1.0),
        pedalboard.Reverb(room_size=float(room.get("tail_size", 0.5)), damping=0.6,
                          wet_level=1.0, dry_level=0.0, width=1.0),
        pedalboard.LowpassFilter(6000),
    ])
    return level * rev(np.stack([y, y]), sr)


def render(versions: list[np.ndarray], responses: list[np.ndarray], sr: int, room: dict) -> np.ndarray:
    n = max(v.shape[0] for v in versions) + max(r.shape[1] for r in responses)
    out = np.zeros((2, n), np.float32)
    for v, r in zip(versions, responses):
        ears = np.stack([fftconvolve(v, r[0]), fftconvolve(v, r[1])])
        tail = diffuse_tail(v, sr, room) * float(np.abs(r).max())  # tail scales with distance
        out[:, : ears.shape[1]] += ears
        out[:, : tail.shape[1]] += tail
    return out


def loudness_match(x: np.ndarray, sr: int) -> np.ndarray:
    """To TARGET_LUFS, then pulled down if that would clip (so outputs A/B fairly)."""
    lufs = pyloudnorm.Meter(sr).integrated_loudness(x.T)
    if np.isfinite(lufs):
        x = x * 10 ** ((TARGET_LUFS - lufs) / 20)
    peak = float(np.abs(x).max())
    return x * (0.98 / peak) if peak > 0.98 else x


def trim_silence(x: np.ndarray, sr: int, floor_db: float = -70) -> np.ndarray:
    loud = np.nonzero(np.abs(x).max(0) > 10 ** (floor_db / 20))[0]
    return x[:, : loud[-1] + int(0.1 * sr)] if loud.size else x


# --- main -----------------------------------------------------------------

def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("config", type=Path)
    ap.add_argument("input", type=Path, nargs="?", help="the track (overrides the config's `input`)")
    ap.add_argument("--start", type=float, help="seconds into the track")
    ap.add_argument("--duration", type=float, help="seconds to render (0 = to the end)")
    ap.add_argument("--out", type=Path, help="output folder")
    ap.add_argument("--no-reference", action="store_true", help="skip the no-effects reference render")
    args = ap.parse_args()

    cfg_path = args.config.resolve()
    cfg = load_config(cfg_path)
    track = args.input or (cfg_path.parent / cfg["input"] if "input" in cfg else None)
    if track is None:
        raise SystemExit("no input track: pass one or set `input` in the config")
    track = track.resolve()
    start = args.start if args.start is not None else float(cfg.get("start", 0))
    duration = args.duration if args.duration is not None else float(cfg.get("duration", 0))
    speakers, room = cfg["speakers"], cfg["room"]
    if not speakers:
        raise SystemExit("no speakers (all muted?)")

    main_audio, sr = read_audio(track, int(cfg["sample_rate"]) if "sample_rate" in cfg else None,
                                start, duration)
    hrtf = Hrtf(HRTF_PATH, sr)
    sources = []
    for spk in speakers:
        if "source" in spk:
            x, _ = read_audio((cfg_path.parent / spk["source"]).resolve(), sr, start, duration)
            sources.append(x)
        else:
            sources.append(main_audio)
    responses = [room_response(spk, room, hrtf, sr) for spk in speakers]

    out = args.out or OUT_ROOT / f"{cfg_path.stem}__{track.stem}"
    out.mkdir(parents=True, exist_ok=True)
    tag = f"sim_{cfg_path.stem}_{track.stem}"

    versions = [speaker_version(x, sr, s, effects=True) for x, s in zip(sources, speakers)]
    sf.write(out / f"{tag}_binaural.wav",
             loudness_match(trim_silence(render(versions, responses, sr, room), sr), sr).T, sr)

    n = max(v.shape[0] for v in versions)
    dry = np.zeros((2 * len(versions), n), np.float32)
    for i, v in enumerate(versions):
        dry[2 * i: 2 * i + 2, : v.shape[0]] = v
    peak = float(np.abs(dry).max())
    sf.write(out / f"{tag}_speakers.wav", (dry * (0.98 / peak if peak > 0.98 else 1)).T, sr)

    if not args.no_reference:
        plain = [speaker_version(x, sr, {**s, "effects": []}, effects=False)
                 for x, s in zip(sources, speakers)]
        sf.write(out / f"{tag}_reference.wav",
                 loudness_match(trim_silence(render(plain, responses, sr, room), sr), sr).T, sr)

    shutil.copy(cfg_path, out / "config.toml")
    if "layout" in cfg:
        shutil.copy(cfg_path.parent / cfg["layout"], out / "layout.toml")
    ctx = out / "context.md"
    if not ctx.exists():
        lines = [f"# {cfg_path.stem} on {track.name}", "",
                 f"Rendered {date.today()} by `spatial/sim/simulate.py`: headphone simulation of "
                 f"{len(speakers)} speakers (KEMAR HRTF, shoebox room {room.get('size', [6, 5, 2.7])} m, "
                 f"reflection order {room.get('order', 2)}). Excerpt: {start:g} s"
                 f"{f' + {duration:g} s' if duration else ' to the end'}.", "",
                 "| speaker | azimuth | distance | plays |", "|---|---|---|---|"]
        for s in speakers:
            fx = ", ".join(e["type"] for e in s.get("effects", [])) or "dry"
            lines.append(f"| {s['name']} | {s.get('azimuth', 0)}° | {s.get('distance', 2)} m | "
                         f"{s.get('source', 'the track')}: {fx} |")
        lines += ["", "## What we learned", "", "(fill in after listening)", ""]
        ctx.write_text("\n".join(lines))
    print(out)


if __name__ == "__main__":
    main()
