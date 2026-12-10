# Control room (`spatial/control/`)

A local Rust tool that plays one scene over several speakers, each on its own device stream, delayed so they all sound together. `spatial-control` (port 7862, 127.0.0.1 only) owns a JSON **session document** (rig + scene + transport), edited by JSON merge patches over HTTP or `/ws`. Each new document goes whole to the **engine** library (`spatial-engine`, no HTTP, embeddable in WZRD), which opens one `cpal` stream per device, decodes sources into memory, and builds an immutable plan per stream. The device callbacks render straight from that plan. Telemetry (heard position, per-output peak, status, underruns, slips, clock ppm, delay) flows back at 20 Hz. Calibration, verify and soak are still to build (spec [04](../TODO/04-control-room.md), step 2), and so is the page (step 3). Today `calibration.latency_ms` is set by hand.

## Where the code lives

- `engine/src/lib.rs`: the public surface. `Engine::start` → `apply(Session)` on every change, `command(Command)`, telemetry receiver.
- `engine/src/session.rs`: the document types and their defaults, `merge_patch` (RFC 7386), `validate`, and `alignment()`, the one piece of math. Both unit tests live here.
- `engine/src/engine.rs`: the engine thread. It reconciles sources and streams, owns the transport anchor (`reanchor`), maps outputs to stream slots and builds plans (`push_plans`), and produces telemetry.
- `engine/src/stream.rs`: `DeviceStream::open` and the realtime callback: the per-output chain, the slip check and crossfades, plan hand-over over `rtrb`.
- `engine/src/source.rs`: the ffprobe + ffmpeg decode, the file stack, the `<stem>.spatial.json` manifest, pair-in-order groups, and the click and pink generators.
- `engine/src/devices.rs`: enumeration by exact name, plus CoreAudio's transport type for `kind` (raw FFI, two property reads).
- `engine/src/clock.rs`: host clock (`now_ns`), the per-stream `ClockFit` (ppm, residual) and underrun detection.
- `engine/src/dsp.rs`: biquads, Freeverb, the −1 dBFS limiter, noise.
- `server/src/main.rs`: axum routes, the WebSocket client loop, the Host/Origin `guard`. `server/src/app.rs`: patches, commands, rig autosave, scene save/load, the file browser, auto-stop at the end of a file.
- `rig.example.json`: a BlackHole-only test rig (two mono outputs). The live rig is `state/rig.json` (gitignored, written on every rig change).

## Why it's built this way

- **Sources live in memory; every callback renders its own outputs.** A file stack is decoded once to one interleaved f32 buffer. The plan carries it by `Arc`, and each device callback reads it at the position the master clock asks for. This replaces the spec's engine-thread-plus-audio-rings design: there is no audio hop, and each device's position comes from its own timestamps. The cost is memory (4 B × channels × rate × seconds, about 180 MB for a 6-channel 154 s file at 48 kHz). A live source later needs a ring buffer behind the same read.
- **Generators are pre-rendered loops** (one click period; 10 s of pink noise per channel), so every source has random access.
- **Alignment uses `base = max(L − trim)`, not `max(L)`**: `D = base − L + trim`, heard position = write position − base. With trims ≥ 0 this is the spec's `D = L_max − L + trim` shifted by one constant for all outputs, so the relative alignment is identical. It also never goes negative on a negative trim. Pinned by `alignment_delays_the_faster_speakers` (D + L = base + trim for every output).
- **Plans are swapped whole.** The engine thread sends an `Arc<StreamPlan>` over an `rtrb` ring; the callback swaps it in at the top of a buffer and returns the old one, so plans are freed off the audio thread. Per-output DSP state sits in fixed slots (8 per device) preallocated at open, including a 4 s delay line. A new slot generation resets that state.
- **The transport is an anchor** `(host0, pos0, base)`: heard(t) = pos0 + (t − host0)·sr. A block whose first frame plays at `T` (cpal's `playback` instant) renders from heard(T + base). Play sets host0 = now + base + 150 ms. An alignment or loop change keeps the heard timeline and bumps the anchor epoch; the callbacks then re-sync with a 10 ms crossfade and count no slip.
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
