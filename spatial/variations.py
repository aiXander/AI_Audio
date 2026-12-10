"""SA3 audio-to-audio variations of one studio render, to play as other speakers' sources.

For each (noise level, seed) pair the track is re-rendered through SA3 with the
source's own recipe, read from its sidecar: the exact conditioning when it was an
anarchy render (`<audio>.cond.npz`, passed as `anarchy: @file` so it also works
on the GPU box); a Composer take's per-frame conditioning anchors and curves
(`gen.segments.cond`, via condsrc.self_contained; its prompt is only a job label);
else its prompt; plus its model, LoRAs, CFG, steps and length.
Audio-to-audio keeps the timeline, so a variation stays beat-aligned with the
original: low noise = the same track re-played, high = a new track on its bones.

`--strength` adds the studio's soft re-synthesis (the Inpaint strength curve,
differential diffusion, segments.py) at a flat strength u per (u, seed): 0.2-0.4 = the
same music in a shifted timbre, 0.6 = same arrangement in a new sound, 0.8 = sections
survive, a new piece on top. Cleaner than upstream a2a, which smears at low noise.

Renders go through `sa3lab/anarchy/headless.py` (studio format, sidecars), so they
land on the RTX 3090 box when it is up and on the same code, else on this Mac.
Output: ../outputs/spatial/variations/<name>/ with flat `<name>_a2a_n0.50_s1.flac`
(`<name>_soft_u0.60_s1.flac`) links next to the studio-named files, and a context.md.

Runs in the MLX venv:
  ../stable-audio-3/optimized/mlx/.venv/bin/python variations.py <render.mp3> \
      [--noise 0.35 0.5 0.65 0.8] [--strength 0.6 0.8] [--seeds 1 2] [--name jungle]
"""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
from pathlib import Path

AI_AUDIO = Path(__file__).resolve().parents[1]
AUDIO = (".flac", ".mp3", ".wav")   # the studio's save format (24-bit FLAC now; older renders mp3)
HEADLESS = AI_AUDIO / "sa3lab" / "anarchy"
sys.path.insert(0, str(AI_AUDIO / "sa3lab"))
import condsrc  # noqa: E402  (a Composer take's conditioning, banked anchors resolved)


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("track", type=Path, help="a studio render (its .json sidecar next to it)")
    ap.add_argument("--noise", type=float, nargs="*", default=[0.35, 0.5, 0.65, 0.8])
    ap.add_argument("--strength", type=float, nargs="*", default=[],
                    help="soft re-synthesis strengths u in (0, 1] (the studio's Inpaint curve, flat)")
    ap.add_argument("--seeds", type=int, nargs="+", default=[1, 2])
    ap.add_argument("--name", help="folder / file prefix (default: the track's file stem)")
    ap.add_argument("--length", type=float, help="seconds (default: the source's; 6 for a smoke test)")
    ap.add_argument("--out", type=Path, help="output folder (default: outputs/spatial/variations/<name>)")
    a = ap.parse_args()

    track = a.track.resolve()  # follows starred/ symlinks to the real render
    side = json.loads(Path(str(track) + ".json").read_text())
    gen = side["gen"]
    name = a.name or track.stem[:40]
    out = (a.out or AI_AUDIO / "outputs" / "spatial" / "variations" / name).resolve()
    out.mkdir(parents=True, exist_ok=True)

    cond = Path(str(track) + ".cond.npz")
    segs = None    # conditioning anchors for the segments box (a Composer take)
    if isinstance((gen.get("segments") or {}).get("cond"), dict):
        segs = {"cond": condsrc.self_contained(track, gen["segments"])["cond"]}
        prompt = gen["prompt"]     # only the composer's job label: condmix replaces the encoding
    elif cond.exists():
        local = out / "source.cond.npz"
        shutil.copy(cond, local)
        prompt = f"anarchy: @{local}"
    else:
        prompt = gen["prompt"]

    overrides = {
        "Model": gen.get("dit", "medium"), "Codec": gen.get("decoder", "same-l"),
        "Length": a.length or float(gen.get("seconds", 120)), "Steps": int(gen.get("steps", 8)),
        "CFG": float(gen.get("cfg", 1.0)), "APG": float(gen.get("apg", 1.0)),
    }
    if gen.get("loras"):  # first LoRA only: enough for every render we have
        lora = gen["loras"][0]
        overrides["LoRA 1 (.safetensors)"] = lora["path"]
        overrides["strength"] = float(lora.get("strength", 1.0))  # first "strength" = LoRA 1's

    # Every job shares one prompt, so headless's resume-by-label would skip all but the
    # first: it is switched off, and jobs resume by their (noise, seed) link instead.
    # One child process per job: studio.main() is not re-entrant.
    jobs = [(f"a2a_n{n:.2f}", {"Guide audio": str(track), "Noise level": n, **({"segments": segs} if segs else {})})
            for n in a.noise]
    jobs += [(f"soft_u{u:.2f}", {"Reference audio": str(track), "segments": {**(segs or {}), "strength": [[0.0, u]]}})
             for u in a.strength]
    for tag, job in jobs:
        for s in a.seeds:
            stem = f"{name}_{tag}_s{s}"
            if any((out / (stem + e)).exists() for e in AUDIO):
                continue
            before = {p for p in out.iterdir() if p.suffix in AUDIO}
            code = (f"import sys; sys.path.insert(0, {str(HEADLESS)!r});"
                    f"import headless; headless._done_labels = lambda _d: set();"
                    f"from pathlib import Path;"
                    f"headless.run(Path({str(out)!r}), [headless.Job({prompt!r}, seed={s})],"
                    f" overrides={{**{overrides!r}, **{job!r}}})")
            subprocess.run([sys.executable, "-c", code], check=True)
            new = [p for p in out.iterdir() if p.suffix in AUDIO and p not in before and not p.is_symlink()]
            if len(new) == 1:
                link = out / (stem + new[0].suffix)
                link.symlink_to(new[0].name)
                print(f"→ {link.name}", flush=True)
            else:
                print(f"!! {tag} seed {s}: expected one new render, got {new}", flush=True)

    ctx = out / "context.md"
    if not ctx.exists():
        ctx.write_text(
            f"# SA3 audio-to-audio variations of {track.name}\n\n"
            f"Why: alternative sources for the spatial simulator (`spatial/sim/`): each speaker plays "
            f"a different re-render of the same track, beat-aligned with the original.\n\n"
            f"Held fixed (from the source's sidecar): conditioning "
            f"`{'its Composer anchors: ' + '; '.join(condsrc.label(x) for x in segs['cond']['anchors']) if segs else prompt}`, LoRA "
            f"{[(lo['name'], lo.get('strength')) for lo in gen.get('loras', [])]}, CFG {gen.get('cfg')}, "
            f"steps {gen.get('steps')}, length {gen.get('seconds')} s.\n"
            f"Varied: a2a noise level {a.noise}, soft strength {a.strength} × seed {a.seeds} "
            f"(`<name>_a2a_n<noise>_s<seed>`, `<name>_soft_u<strength>_s<seed>` links).\n\n"
            f"## What we learned\n\n(fill in after listening)\n")
    print(out)


if __name__ == "__main__":
    main()
