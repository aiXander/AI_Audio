# spatial — one track, three Bluetooth speakers, a soundscape in the room

## Mission

Turn a single audio track into a **spatial soundscape on ordinary Bluetooth speakers**: render several versions of the track (stems, filtered or reverbed copies, SA3 variations), send each version to a different speaker placed around the listener, and keep the speakers in sync by measuring them with the Mac's microphone. The end goal is a tool Xander can **DJ live** with: effects and routing per speaker, played as an instrument. It serves the repo's north star (an hour of original music performed live, see [../CLAUDE.md](../CLAUDE.md)) by adding the room as a dimension of the performance.

Built so far: a headphone simulator (`sim/`) that renders the speakers binaurally, to judge ideas before touching hardware; and the control room (`control/`, spec 04 steps 1–2c): a Rust engine and server with a browser page at http://127.0.0.1:7862 (add speakers; sync them by ear or with the Mac's mic via a click train; then **Perform** a file or a **live input** (Spotify through BlackHole, ~12 ms engine round trip): place sources on a room map that pans them across the speakers, spin them on the beat, beat-synced Tremolo / Gate / Sweep and a band-pass filter per speaker, A/B morph, an Akai APC mini), with full sweep calibration still to build. The idea, the research behind it and the design are in [docs/TODO/00-idea-and-research.md](docs/TODO/00-idea-and-research.md).

**His speakers:** UE Hyperboom (Bluetooth, 3.5 mm aux, optical in; the only one with real bass), Bose SoundLink Mini II (Bluetooth, 3.5 mm aux), UE Boom 3 (Bluetooth only). The operating centre is the M2 MacBook.

## Blast radius

- **Free without asking:** everything local: code, measurement runs, playing test signals through the speakers, renders into `../outputs/spatial/`.
- **Ask first:** buying hardware (an audio interface, cables); installing a system audio driver or virtual device (BlackHole and the like); anything the parent [../CLAUDE.md](../CLAUDE.md) lists (model downloads over ~1 GB, paid compute).
- **Never restart or touch the studio** (`sa3lab`, port 7860): it is Xander's live workspace. This project runs beside it.
- Git here is public: no audio, no recordings of the room, no secrets.

## Documentation map

The specs in `docs/TODO/` are **numbered in build order, and each one gates the next**: its result decides whether and how the next is built. Read 00 first, then the lowest-numbered spec that is not done.

| Where | Open when |
|---|---|
| [docs/TODO/00-idea-and-research.md](docs/TODO/00-idea-and-research.md) | starting any work here: the idea, what research found, the design, the bottlenecks, the decisions still open |
| [docs/TODO/01-manual-test.md](docs/TODO/01-manual-test.md) | step 1: Xander's no-code listening test with macOS's aggregate device and a DAW |
| [docs/TODO/04-control-room.md](docs/TODO/04-control-room.md) | step 2, the control room MVP: what's built (engine, server, page with Measure gap) and what's next (full calibration, verify, soak), the hardware-session results; embedded in WZRD later |
| [docs/TODO/05-guest-swarm.md](docs/TODO/05-guest-swarm.md) | the parked guest-swarm idea: friends bring their own Bluetooth speakers and their phones relay one stream each over Wi-Fi (the Mac's radio caps at 3–4); the listen page, drift correction, security, and the two-phone prototype that gates it |
| [docs/reference/control-room.md](docs/reference/control-room.md) (`control/`; `engine/src/lib.rs` first) | working on the control room's engine, server or page (`control/page/`, ES modules on the SA3 UI kit): the session document, alignment math, device streams and callback, Bluetooth auto-connect and per-speaker volume (`server/src/bt.rs`, its Swift helper and why it is spawned the way it is), sources, the sync click and Measure gap (`engine/src/mic.rs`), the live input and its latency controller (`live.rs`), placed sources and DBAP panning (`pan.rs`), the beat grid and FX (`beat.rs`), the Perform view and APC mini (`page/actions.js`, `room.js`, `midi.js`), the HTTP/WebSocket API (telemetry as diffs); its traps (clock base, cpal changing a device's sample rate, ffmpeg capture dropping buffers, residual vs gap) and runbook, incl. running a test instance with `--state` |
| `sim/` (`simulate.py` docstring; `configs/layout.toml` = room + speakers, the other configs = per-speaker sources and effect chains: pedalboard plugins plus tempo-synced `Tremolo` / `Gate` / `Sweep` read from the track's beat grid; `rotation_seconds` turns the whole scene around the speaker ring) | hearing a speaker setup on headphones: one track, one config → binaural FLAC, a no-effects reference and a dry multichannel file per speaker, in `../outputs/spatial/sim/` |
| `variations.py` (docstring) | making other speakers' sources: SA3 re-renders of a studio render or Composer take (audio-to-audio noise level, or the studio's soft re-synthesis strength, × seed; its own conditioning, LoRA and CFG), beat-aligned with it, via `sa3lab/anarchy/headless.py` (GPU box when up), into `../outputs/spatial/variations/<name>/` |

## Standing debugging priors

- **A sudden echo or flam between speakers** → a Bluetooth dropout made one speaker rebuffer and its latency changed. Re-measure before suspecting the code.
- **A speaker sounds like a phone call** → macOS switched it to the hands-free profile because something opened its microphone. Record only from the MacBook's built-in mic.
- **Short drops, worst on the SoundLink and Boom 3, while telemetry shows 0 underruns** → Wi-Fi on 2.4 GHz is taking Bluetooth's airtime (confirmed 2026-12-17). Join the 5 GHz network, or perform with Wi-Fi off; keep the speakers close.

## Repo layout

`sim/` is the headphone simulator (own `uv` env; HRTF downloads into `../models/hrtf/`); `variations.py` makes SA3 variations (MLX venv). `control/` is a Cargo workspace (toolchain pinned to WZRD's): `engine/` (lib `spatial-engine`, no HTTP) and `server/` (bin `spatial-control`); `page/` is the browser UI (no build step); `state/` (the live `rig.json`) and `target/` are gitignored. Planned in `control/`: `calibrate/` (`calibrate.py`, `uv`).

## Load-bearing rules

1. **Sync target is ±5 ms at the listening position, not sample accuracy.** Sound travels 34 cm per millisecond, so head movement outweighs anything tighter, and each speaker plays different content. Don't spend complexity below that bar.
2. **Bluetooth latency (150–350 ms per speaker) cannot be removed, only compensated.** Because the source is a file, each speaker's stream is sent early by its measured latency (lookahead). Live control changes on a Bluetooth speaker still arrive late; a design that needs instant response uses a wired speaker.
3. **The hardware session is the acceptance test.** The MVP is built in one push, assuming latency problems are fixable (Xander's call); its soak run then decides whether one calibration per session is enough. Don't build drift tracking, resampling or a sync watchdog before those numbers exist.
4. Measurement results go to `../outputs/spatial/<run>/` with a `context.md` (parent rule 6).

## Definition of done

- The spec you worked from is drained per the `doc-pass` skill, and its gate result (what was measured or heard, and what it decides for the next step) is written at the top of the next spec.
- A new folder or doc has its row above; the parent map's `spatial/` row still describes the project.

## Commands

- Headphone simulation: `cd sim && uv run simulate.py configs/effects.toml <track> [--start 30 --duration 60]` (`orbit.toml`, `scatter.toml`, `bass-split.toml`, `stems.toml` likewise; `stems.toml` needs a `source` file per speaker).
- SA3 variations: `../stable-audio-3/optimized/mlx/.venv/bin/python variations.py <studio render> [--noise 0.35 0.5 0.65 0.8] [--strength 0.6 0.8] [--seeds 1 2] [--name x]`. Smoke-test on a 6 s excerpt (with its sidecar copied): the input's length sets Length.
- Control room: `make spatial` from the repo root; it focuses (and reloads) or opens http://127.0.0.1:7862 in Chrome once the server answers (foreground; it re-arms the rig in `control/state/rig.json`; page edits load on reload, Rust edits need a restart). Curl works too: `GET /api/devices`, `PATCH /api/state` (a merge patch), `POST /api/cmd/{play,pause,seek,load,save,rescan,identify,panic,click,measure,put}`, `GET /api/telemetry`. A second instance for tests: `--port 7863 --state <dir>`, never Xander's `control/state/`. Tests and lint: `cd control && cargo test --release && cargo clippy --release --all-targets`.
- Python work uses `uv`.
