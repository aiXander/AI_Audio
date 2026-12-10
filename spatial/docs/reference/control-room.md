# Control room (`spatial/control/`)

A local Rust tool that plays one scene over several speakers, each on its own device stream, delayed so they all sound together. `spatial-control` (port 7862, 127.0.0.1 only) owns a JSON **session document** (rig + scene + transport), edited by JSON merge patches over HTTP or `/ws`. Each new document goes whole to the **engine** library (`spatial-engine`, no HTTP, embeddable in WZRD), which opens one `cpal` stream per device, decodes sources into memory, and builds an immutable plan per stream. The device callbacks render straight from that plan. Telemetry (heard position, per-output peak, status, underruns, slips, clock ppm, delay, click, the last Measure gap) flows back at 20 Hz. The browser page at `/` drives it all in three steps: **Speakers** (rig), **Sync** (sync click, trims by ear, Measure gap with the Mac's mic, Lock in) and **Play** (transport, drag groups onto speaker strips). Sweep calibration, verify and soak are still to build (spec [04](../TODO/04-control-room.md), step 3); `calibration.latency_ms` is set by hand and means *extra* latency on top of what macOS reports.

## Where the code lives

- `engine/src/lib.rs`: the public surface. `Engine::start` → `apply(Session)` on every change, `command(Command)`, telemetry receiver.
- `engine/src/session.rs`: the document types and their defaults, `merge_patch` (RFC 7386), `validate`, and `alignment()`, the one piece of math. Both unit tests live here.
- `engine/src/engine.rs`: the engine thread. It reconciles sources and streams, owns the transport anchor (`reanchor`), maps outputs to stream slots and builds plans (`push_plans`), runs the sync click and the Measure gap state machine (`start_measure` / `step_measure`), and produces telemetry.
- `engine/src/mic.rs`: the mic input stream (`MicStream`, samples + capture stamps over `rtrb`), and `analyse`, the pure gap analysis.
- `engine/src/stream.rs`: `DeviceStream::open` and the realtime callback: the per-output chain, the slip check and crossfades, plan hand-over over `rtrb`.
- `engine/src/source.rs`: the ffprobe + ffmpeg decode, the file stack, the `<stem>.spatial.json` manifest, pair-in-order groups, and the click and pink generators.
- `engine/src/devices.rs`: enumeration by exact name, plus CoreAudio's transport type for `kind` (raw FFI, two property reads).
- `engine/src/clock.rs`: host clock (`now_ns`), the per-stream `ClockFit` (ppm, residual) and underrun detection.
- `engine/src/dsp.rs`: biquads, Freeverb, the −1 dBFS limiter, noise.
- `server/src/main.rs`: axum routes, the WebSocket client loop, the Host/Origin `guard`, static files (`/` and `/page/*` from `page/`, `/sa3/ui/*` from `sa3lab/ui`, read per request). Flags: `--port`, `--root`, `--state <dir>` (where `rig.json` lives: a test instance must not share the live one). `server/src/app.rs`: patches, commands (`click`, `measure`, `put` = whole values at dotted paths in one commit, for renames), rig autosave, scene save/load/list, the file browser, auto-stop at the end of a file.
- `page/`: no build step. `app.js` (steps, header, keys), `store.js` (the WebSocket, `patch` / `patchSoon` / `cmd` / `put`, helpers), `speakers.js`, `sync.js`, `play.js`. Uses the kit's `tokens.css`, `menu.js`, `modal.js`, `shortcuts.js`, `icons.js`; never `shell.js` or `api.js` (they call studio routes).
- `rig.example.json`: a BlackHole-only test rig (two mono outputs). The live rig is `state/rig.json` (gitignored, written on every rig change).

## Why it's built this way

- **Sources live in memory; every callback renders its own outputs.** A file stack is decoded once to one interleaved f32 buffer. The plan carries it by `Arc`, and each device callback reads it at the position the master clock asks for. This replaces the spec's engine-thread-plus-audio-rings design: there is no audio hop, and each device's position comes from its own timestamps. The cost is memory (4 B × channels × rate × seconds, about 180 MB for a 6-channel 154 s file at 48 kHz). A live source later needs a ring buffer behind the same read.
- **Generators are pre-rendered loops** (one click period; 10 s of pink noise per channel), so every source has random access.
- **Alignment uses `base = max(L − trim)`, not `max(L)`**: `D = base − L + trim`, heard position = write position − base. With trims ≥ 0 this is the spec's `D = L_max − L + trim` shifted by one constant for all outputs, so the relative alignment is identical. It also never goes negative on a negative trim. Pinned by `alignment_delays_the_faster_speakers` (D + L = base + trim for every output).
- **Plans are swapped whole.** The engine thread sends an `Arc<StreamPlan>` over an `rtrb` ring; the callback swaps it in at the top of a buffer and returns the old one, so plans are freed off the audio thread. Per-output DSP state sits in fixed slots (8 per device) preallocated at open, including a 4 s delay line. A new slot generation resets that state.
- **The transport is an anchor** `(host0, pos0, base)`: heard(t) = pos0 + (t − host0)·sr. A block whose first frame plays at `T` (cpal's `playback` instant) renders from heard(T + base). Play sets host0 = now + base + 150 ms. An alignment or loop change keeps the heard timeline and bumps the anchor epoch; the callbacks then re-sync with a 10 ms crossfade and count no slip.
- **The sync click is engine state, not a scene.** `Command::Click` swaps every plan's sources for one mono click buffer on its own playing anchor; strip effects and gain are bypassed (a 250 Hz low-pass would swallow the 3 kHz click), mute and solo still count. The scene stays untouched, so turning the click off resumes the track's setup; play turns the click off. All anchor epochs come from one counter, so a switch between the two always re-syncs the callbacks.
- **Measure gap runs in the engine with a `cpal` input stream**, not the Python prototype (which used `sounddevice`) and never ffmpeg. The click plays at 60 bpm on one output at a time (0.7 s settle + 4 s each, gating by zero pre-gain); each callback's capture stamp gives every mic sample a host time, so the recording is folded by the transport's own click phase. The *gap* between outputs is the result; the *residual* (onset vs where the engine thinks it is heard) is info only (see traps). Each run writes `mic.wav`, `result.json` and `context.md` to `outputs/spatial/measure/<UTC stamp>/`. The page's Apply sets `trim_i − gap_i`, shifted so no trim is negative. Validated on the hardware session's own recording: the same 2.5 ms Bose-after-BOOM gap as the Python prototype.
- **A source's `groups` are not part of its decode key** (`source_key`): splitting a stereo group into L and R is instant, no re-decode. Groups are resolved in `routing()` and telemetry via `source::groups`.
- **Commands are POST only.** A GET to `/api/cmd/<name>` answers a 405 that says so: `curl …/cmd/pause` without `-X POST` or `-d` is a GET, which used to read as "pause ignored". Running commands on GET would let any web page fire one with an `<img>`.
- **Panic is engine state, not a document mute.** It zeroes the post-delay gain within one block, so audio already inside a 300 ms delay line can't leak out. The server also stops the transport; the next play clears it.
- **Stream epoch = Unix ms at open.** It rises on every reopen, across restarts too. A calibration whose `stream_epoch` differs from the live one is reported `stale`; a hand-set calibration (no epoch) never is.
- **Device kind is outside the document.** Telemetry carries the detected kind; `rig.outputs.*.kind` is free-form documentation.
- **The engine never falls back to a "default device".** The system default is often a real speaker (the BOOM 3 when it's connected).

## Invariants and traps

- **The host clock must be `CLOCK_UPTIME_RAW`** (`clock::now_ns`), the base of cpal's `StreamInstant` on CoreAudio. Any other clock silently offsets every write position.
- **`cpal` sets the device's nominal sample rate on open.** Opening BlackHole at 44.1 kHz changes it for every app using it. The test rig uses 48 kHz, BlackHole's current rate.
- **ffmpeg's avfoundation capture drops buffers.** Recording BlackHole with `ffmpeg -f avfoundation` lost about 10% of the samples (clicks 447 ms apart instead of 500), which read as a 512-sample alignment error that wasn't there. PortAudio (`sounddevice`) recorded the same signal exactly. Don't use ffmpeg capture for any timing measurement; phase 2 records the mic inside the engine.
- **A telemetry peak covers the last 50 ms, max-held.** After a source switch, the first tick can still show the old source's last block. A WebSocket client also gets telemetry frames queued behind its replies, so read peaks over a window, not right after a command.
- **Auto-routing pairs groups with enabled outputs in rig order** (only when `scene.routes` is empty). A click train has one stereo group, so it reaches only the first output until you give routes.
- **The onset detector must not pick a reflection.** `analyse` takes the first bin above 30% of the peak in the 50 ms before it, not a walk back from the peak (that stops at the gap before a louder echo). Pinned by `analyse_recovers_the_gap_between_outputs` (12 ms gap, 6 ms louder reflection).
- **The residual depends on each device's timestamp convention.** On a BlackHole loopback it reads −85 ms (≈ two 2048-frame buffers) with the true gap exact. Compare outputs by gap; don't turn a residual into `latency_ms` without an acoustic check.
- **Lock in = `calibration.at` + `stream_epoch` per output.** Epochs are Unix ms at stream open, so every server restart or reconnect makes the lock stale and the page opens on Sync: one quick check per session, by design.
- **The kit is served at `/sa3/ui/`, not `/kit`**: its own files import each other by absolute `/sa3/ui/…` paths.
- **A saved scene names outputs by rig name.** Loading it on a rig without those outputs fails validation (`routes[i].to is not an output`); test rigs can't load Xander's scenes.
- **The manifest is `<stem>.spatial.json` beside the audio** (`track.flac` → `track.spatial.json`). Phase 4's `--real` export must write that name.
- **Lists in a merge patch replace whole** (`channels`, `routes`, `sources`): send the full list. `null` deletes a key. Pinned by `merge_patch_follows_rfc7386`.
- **`load` accepts only a plain file**, never a URL, because ffmpeg would fetch one. The file browser lists only under `outputs/` and `audio-data/`; `load` reads any local path.
- **Request bodies are parsed as JSON whatever their content type** (curl's `-d` sends a form type). Cross-site requests are stopped by the Origin guard (browsers always send `Origin` on a POST). Host must be `127.0.0.1:7862` or `localhost:7862`, which blocks DNS rebinding.
- **A device that fails to open is retried only on `rescan`** (or when the rig names a different device). The same applies to a stream whose device was lost.

## Runbook

- **An output reads `missing`**: the device name doesn't match exactly. Compare with `GET /api/devices`, connect the speaker in macOS, then `POST /api/cmd/rescan`.
- **`lost (rescan to reopen)`**: the device disconnected (Bluetooth dropout). Rescan reopens it with a new epoch, and its calibration turns stale.
- **Slips counting up**: the stream's position drifted more than 2 ms from the master clock and was re-synced. Check `clock_ppm`: Bluetooth on the Mac's clock should read ≈ 0.
- **Underruns**: a callback arrived more than 1.5× its buffer late (cpal reports no xruns on CoreAudio, so the engine infers them from timestamps).
- **Measure gap says "weak"**: the click is under 12 dB over the room. Turn the speakers up, sit closer, quieten the room. **"microphone … not found" or an open error**: macOS hasn't granted mic access to the terminal app running `spatial-control`; allow it in System Settings → Privacy → Microphone.
- **Testing without touching the live rig**: `spatial-control --port 7863 --state <scratch dir>` with a copy of `rig.example.json` (BlackHole only, `mic: "BlackHole 2ch"`), and a separate `CARGO_TARGET_DIR`. Measure gap there must report a trim set on one output as its gap.
