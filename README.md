# AI_Audio

https://github.com/user-attachments/assets/671dd2e4-fd42-40bd-9b1b-feb106c6af30

*A Composer track played through the studio's DJ view (rendered with `uv run sa3lab/djvideo.py <audio file>`).*

Creative hacking on open AI audio models: style transfer, latent morphing, codec surgery, LoRA finetunes, sampler abuse. The current focus is **Stable Audio 3** (SA3) and its SAME-L codec, and the main tool is a local **studio**: an AI-native take on a DAW, with SA3's diffusion model underneath, built to make finished tracks for a live set.

It runs on an **Apple Silicon Mac** through SA3's MLX runtime. An NVIDIA box is optional, for faster remote renders and LoRA training.

## The studio

`make start` serves one web app with four tabs on `http://127.0.0.1:7860/sa3/app` (localhost only).

**Studio**: the generator. On the left are the prompt (or *Promptless*, which samples SA3's conditioning space instead of a written prompt), model, codec, seed, length, steps and CFG, plus LoRA adapters, audio → audio and inpainting. Renders stack up on the right with their spectrogram, a 0-10 score, a star, tags and measured BPM. From there you can extend a render, open it in the DJ view or send it to the Composer.

![Studio: prompt and sampling settings on the left, scored renders with spectrograms on the right](docs/img/studio.webp)

**Composer**: arrange renders into a piece. Tracks hold clips from the Library. The *Rewrite* lane is a per-frame strength curve (0 keeps the audio, 1 regenerates it), and the *Conditioning* lane sets what SA3 is prompted with along the timeline. Each render of the section lands as a new take underneath, to audition and compare.

![Composer: two tracks of clips, the Rewrite and Conditioning lanes, and three rendered takes](docs/img/composer.webp)

**Library**: every render with its spectrogram, score, BPM, key and source folder, read from the JSON sidecar saved next to each clip. Sort, search, and send a clip to the Composer with *Add*. *Map* lays the clips out by sound similarity (SAME-L latent fingerprints). The filter bar narrows the list by tag, BPM range, key, minimum score, folder, source and LoRA.

![Library with filters open: score ≥ 5 leaves 19 of 55 renders](docs/img/library-filters.webp)

**Arranger**: a mini-DAW for rough song-structure sketches (sections; drum, bass, chord, lead and FX lanes). It renders them to a crude WAV and sends that into the studio as an audio → audio job. It runs as its own server: `make arranger` (port 7861).

## Setup

**You need** an Apple Silicon Mac (MLX is Metal-only), about 10 GB of free disk for the weights, [uv](https://docs.astral.sh/uv/) and ffmpeg (used for BPM detection and Composer export). `make start` opens the app in Google Chrome. Any browser works if you open the URL yourself.

```bash
brew install uv ffmpeg

git clone --recurse-submodules https://github.com/aiXander/AI_Audio.git
cd AI_Audio
git submodule foreach 'git checkout main'      # submodules clone detached

# SA3's MLX runtime: a Python 3.11 venv in stable-audio-3/optimized/mlx/.venv (downloads no weights)
stable-audio-3/optimized/mlx/install.sh -y
# the studio's web UI extras (gradio, pillow, soundfile) into the same venv
uv pip install -p stable-audio-3/optimized/mlx/.venv/bin/python \
    -r stable-audio-3/optimized/mlx/requirements-gradio.txt

make start          # serves the studio on :7860 and opens it; Ctrl-C stops it
```

The first render downloads the weights it needs from Hugging Face into `models/hf-cache/`, never into `~/.cache`, so deleting `models/` reclaims all of that disk. To test the install from the shell with a short render:

```bash
sa3lab/sa3 --dit medium --decoder same-l --seconds 6 \
    --prompt "deep dub techno, warm chords" --out "$PWD/outputs/test.wav"
```

Use an absolute `--out`: a relative path lands under `stable-audio-3/optimized/mlx/output/`. Everything the studio makes goes to `outputs/`, which is gitignored. Run `make help` to list every target.

## Models

| Model | Used for | Source |
|---|---|---|
| **SA3 medium** (`sa3-medium-ARC`, 1.4 B DiT) + **SAME-L** decoder + **T5Gemma** text encoder | the default for every studio render | [`stabilityai/stable-audio-3-optimized`](https://huggingface.co/stabilityai/stable-audio-3-optimized), about 6-8 GB, auto-downloaded |
| `sm-music`, `sm-sfx` (small DiTs) + SAME-S | faster or SFX renders: pick them in the Model dropdown | same repo, downloaded when first picked |
| LoRA adapters (`.safetensors`) | style finetunes, stacked in the LoRA panel | drop them into `stable-audio-3/loras/` or upload them in the UI. None ship with the repo; train your own with `underfit/` |
| `squeakfix` decoder LoRA | quality benchmarks only (it did not beat stock SAME-L) | [`thepatch/same-l-decoder-lora`](https://huggingface.co/thepatch/same-l-decoder-lora) |
| Vocos, BigVGAN vocoders | only the spectrogram-inversion experiment in `experiments/astra_spectrograms/` | Hugging Face, via that experiment's own uv env |

**Promptless** needs one extra: [semantic-anarchy](https://github.com/yaoe/semantic-anarchy) cloned to `~/Documents/GitHub/semantic-anarchy` (or set `SA_REPO`), plus a fitted conditioning distribution. Build the distribution once with:

```bash
stable-audio-3/optimized/mlx/.venv/bin/python sa3lab/anarchy/fit.py \
    sa3lab/anarchy/corpora/grammar-music-100.txt --dit medium
```

It writes `models/derived/anarchy/`. Everything else in the studio works without it.

## Remote GPU rendering (optional)

The studio can send its render queue to an NVIDIA box. The box runs **the same MLX code on MLX's CUDA backend**, so a seed sounds the same there as on the Mac, and renders come back much faster (about 18× the M2's sampling speed on an RTX 3090). The UI, queue, sidecars and history stay on the Mac; only the GPU work moves.

- A **Render-on chip** next to *Queue* switches between *Remote* (the box when it is free, else the Mac) and *Local only*. If the box is off, busy (another process using more than 8 GB of VRAM) or running different code, the job renders on the Mac and the chip says why.
- `make start` deploys the Mac's current code to the box in the background, and the worker restarts only when that code changed. Each sidecar records where its render ran (`gen.backend`).
- The worker (`sa3lab/beast/worker.py`, FastAPI on port 7870, a systemd user service) has no auth of its own. It binds only to a [Tailscale](https://tailscale.com) address, so keep it on a private network.

To use your own Linux + NVIDIA box:
1. `cp .env.example .env` and fill in `SA3_BEAST_URL` (the worker's URL), `BEAST_SSH` (ssh alias) and the box paths. `.env` is gitignored, so your addresses stay private.
2. On the box, run `scripts/beast.sh install`.
3. `make start` deploys the code (and your `.env`) to the box.

Without a `.env`, everything renders on the Mac.

Design and troubleshooting: [docs/reference/sa3-beast-render.md](docs/reference/sa3-beast-render.md). `make beast` / `make beast-logs` show the worker's health and log.

## LoRA training

LoRA / DoRA finetunes on your own audio run on an NVIDIA GPU with [underfit](https://github.com/dada-bots/underfit) (the `underfit/` submodule), dadabots' training dashboard. Setup and how to launch a run: [underfit/CLAUDE.md](underfit/CLAUDE.md). Training on the Mac works but is too slow to be practical. Copy a trained `.safetensors` into `stable-audio-3/loras/` and it shows up in the LoRA panel.

## Repo layout

| Folder | What |
|---|---|
| `sa3lab/` | our own SA3 code: the studio (`studio.py` first; each module's docstring says what it does), Composer, Library, Arranger, remote worker, benchmarks |
| `stable-audio-3/` | submodule: our fork of [Stability-AI/stable-audio-3](https://github.com/Stability-AI/stable-audio-3); the MLX runtime is `optimized/mlx/` |
| `underfit/` | submodule: our fork of [dada-bots/underfit](https://github.com/dada-bots/underfit), the LoRA training dashboard |
| `experiments/` | one-off experiments with their own environment |
| `docs/` | design notes (`reference/`) and open plans (`TODO/`) |
| `models/`, `outputs/`, `audio-data/` | weights, renders and source audio. Gitignored: never commit them |

## Working on it with an AI agent

The repo is set up for coding agents. `CLAUDE.md` (with `AGENTS.md` as a symlink to it, for Codex and others) is the agent's map: what each part does, which doc to open for which task, and the traps. `stable-audio-3/CLAUDE.md` and `underfit/CLAUDE.md` cover the submodules. Some rules there are specific to the author's two machines (the GPU box's name, vault paths). The rest holds for any clone:
- weights go in `models/`;
- renders go in `outputs/`;
- test renders are 6 s, not 120 s;
- nothing large or copyrighted goes into git.

## Git: submodules and syncing

Edits inside a submodule are committed there first, then the parent records the new pointer:

```bash
cd stable-audio-3 && git commit -am "..." && git push && cd ..
git commit -am "Bump stable-audio-3" && git push

# on another machine
git pull && git submodule foreach 'git checkout main && git pull'
```

To pull Stability AI's updates into the fork, run `cd stable-audio-3 && git fetch upstream && git merge upstream/main` (once: `git remote add upstream https://github.com/Stability-AI/stable-audio-3.git`). `make push m="msg"` / `make pull` do the whole commit-and-sync in one step, but `make push` stages everything in every repo.
