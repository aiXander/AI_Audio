# 04 — The control room (MVP)

**Status: accepted 2026-12-10 after a two-round review with Xander. Steps 1 (engine + server), 2 (the page, with sync click, trims and Measure gap) and 2b (the Perform view: room map, beat-synced FX, APC mini) are built: see [reference/control-room.md](../reference/control-room.md). Next: Xander plays the Perform view on real speakers (and the APC mini, whose note numbers are unchecked), then step 3 (full calibration) once the Hyperboom shows whether macOS's reported latencies hold.** Written from surveys of this folder, the studio (`../sa3lab`), WZRD (`~/Documents/GitHub/Gigabrain/VJ/WZRD`), the LED controller (`~/Documents/GitHub/animated_LED`) and the audio-analysis server (`~/Documents/GitHub/Realtime_PyAudio_FFT`). It replaces the former specs 02 (a standalone latency-measurement script, now this tool's calibration and soak run) and 03 (the engine milestones, now this MVP plus *Later*). Claims marked *(inferred)* are reasoning, not measurements.

## Goal

A local tool where Xander adds his speakers, calibrates them with the MacBook's microphone, and plays a pre-rendered multichannel file with each channel routed to a speaker, with a few live controls per speaker. It must stay easy to change: live input, performance effects, MIDI, visuals and an agent are all expected later, and its end home is WZRD's performance rig.

**No real-speaker data exists yet.** The headphone simulation sounded promising (spec 01); no Bluetooth latency has been measured. Xander's call: build the whole MVP in one push, assuming any latency problems are fixable, and let the hardware session at the end (Bluetooth only) be the acceptance test.

## Decisions, with the reason for each

| Decision | Reason |
|---|---|
| **A local engine plus a browser page**, not a Tauri app. | The browser cannot be the engine: Chrome sends one audio context to one device, and contexts on different devices share no clock. Tauri adds a build step and gives nothing this tool needs. WZRD's UI already runs in a plain browser over one WebSocket surface, the pattern copied here. |
| **Rust from the start** (`cpal`, `rtrb`), started from the analysis server's engine (`Realtime_PyAudio_FFT/engine/server`: `cpal` 0.18, `rtrb` 0.4). Xander's call, over an earlier Python-first proposal. | The end goal is the WZRD rig, which is Rust. Bluetooth already costs 150–350 ms, so 2048-frame blocks are free and leave room for any jitter. |
| **Standalone now, embedded in WZRD later.** The engine is a library crate with no HTTP in it; a small binary adds the server and page. | WZRD's decision A4 (its `docs/TODO/clip-audio.md`: "not a general audio tool: no audio effects, mixing desk, standalone audio files") stands until the merge, when it gets amended. Building here keeps WZRD's render loop and its agents out of this work; the crate boundary keeps the later merge cheap. Pin WZRD's `rust-toolchain.toml` version so the crate drops into its workspace. |
| **One process**: audio on `cpal`'s callback threads plus one engine thread, the web side on `axum`. **Calibration analysis stays Python** (`calibrate.py`), run as a subprocess. | Audio threads never wait on the web side, so it cannot stall them: a second process buys nothing. The analysis is offline math on a saved recording: numpy/scipy iterate fastest, and old recordings can be re-analysed. |
| **One stream per device; an output is a device plus one or two of its channels.** Separate streams, not Apple's aggregate device (spec 00). | A dropout or reconnect then touches one speaker. The same model covers a multichannel interface, an aggregate device made by hand, and the headphone jack's left and right feeding two wired speakers: several outputs share one device's stream. |
| **One session document, edited by patches.** | The UI, an agent, a MIDI bridge, a saved preset and later WZRD all become the same thing: something that writes the document. The loose protocol the whole tool hangs on. |
| **Rig and scene are separate halves of that document.** | The rig (speakers, calibration) outlives a track; a scene (what plays where) outlives a room. Changing track must never disturb calibration. |
| **A fixed strip** (gain, mute, solo, high-pass, low-pass, reverb). No plugin hosting. | `pedalboard` is Python-only; hosting AU/VST is a large job and against A4. `sim/`'s effects get native Rust ports under *Later*. |
| **Sync drift is handled by measuring, not by a resampler.** | *(inferred)* A Bluetooth device's stream runs on the Mac's own clock; the wander that matters happens inside the speaker's buffer, where only the microphone can see it. Reports put it at tens of ms within a minute. The engine counts clock error and the soak run measures the acoustic wander; both decide what gets built next. |

## The layers

```
control    browser page · curl / agent · later MIDI, WZRD        ─ patches + commands ─┐
session    one JSON document: rig + scene + transport             (server owns it)    ◄─┘
engine     sources ─► routes ─► strip (filters, reverb, gain) ─► delay ─► correction ─► limiter
devices    one stream per device, keep-alive, clock fit, built-in mic
taps       telemetry (levels, heard position, clock error) · later a monitor output
```

One binary, `spatial-control` (port 7862, bound to 127.0.0.1). Its `axum` side owns the session document, serves the page and the API, and saves and loads. It hands the engine library each new document and each command. The engine library owns the devices: each callback reads an atomically swapped plan (sources held in memory, strip, delay, anchor) and renders its own outputs; counters and timestamps go back to the engine thread lock-free. Callbacks never allocate, lock or log. The engine opens files itself and writes calibration recordings to disk; no audio crosses into the web side.

## Terms

- **Output**: one speaker as the engine sees it: a device name, one or two channel indices, a kind (`bluetooth`, `wired`, `builtin`, `virtual`).
- **Rig**: the outputs, the microphone, and per output its calibration and manual trims.
- **Source**: something that yields blocks of audio. MVP: a file stack (one or more files, channels laid side by side, aligned at zero) and two generators (click train, pink noise). Later: a live ring buffer.
- **Group**: a labelled mono or stereo slice of a source, e.g. "Hyperboom" = channels 0-1. The unit that gets routed.
- **Strip**: the creative controls of one output: gain, mute, solo, high-pass, low-pass, reverb.
- **Scene**: sources, routes (group → output, with a gain) and strips.
- **Heard position**: where in the source the listener is right now. Always what the UI and other tools are shown.

## The session document

```json
{
  "rig": {
    "sample_rate": 44100,
    "mic": "MacBook Pro Microphone",
    "outputs": {
      "Hyperboom": {
        "device": "HYPERBOOM", "channels": [0, 1], "kind": "bluetooth", "enabled": true,
        "calibration": {"latency_ms": 212.4, "level_db": -3.1, "snr_db": 38,
                        "at": "2026-12-10T21:04:00", "stream_epoch": 3, "low_cutoff_hz": 48},
        "trim_ms": 0, "trim_db": 0
      }
    }
  },
  "scene": {
    "sources": [{"files": ["…/sim_halo_speakers.flac"],
                 "groups": [{"label": "Hyperboom", "ch": [0, 1]}]}],
    "routes": [{"from": "Hyperboom", "to": "Hyperboom", "gain_db": 0}],
    "strips": {"Hyperboom": {"gain_db": 0, "mute": false, "solo": false,
                             "hp_hz": null, "lp_hz": null, "reverb": 0}},
    "master_db": -12
  },
  "transport": {"playing": false, "pos_s": 0, "loop": false}
}
```

- Output names are the speaker names in `sim/configs/layout.toml` (`Hyperboom`, `SoundLink`, `Boom3`). Positions stay in that file and nowhere else; the MVP engine does not use them.
- Runtime state (connected, stream running, levels) travels in telemetry and is never written into the document.
- The rig saves to `control/state/rig.json` (gitignored; a `rig.example.json` is committed). Scenes save to `../outputs/spatial/scenes/<name>.scene.json`.

## Protocols

All loose JSON (`serde` with unknown keys kept and ignored), so each side can grow without the other.

1. **Control** (page, agents, later MIDI and WZRD ↔ server), WebSocket `/ws` with HTTP twins for curl:
   - in: `{"op":"patch","doc":{…}}` (JSON merge patch on the session document; lists replace whole) and `{"op":"cmd","name":…,"args":{…}}` with `name` one of `play`, `pause`, `seek`, `load`, `save`, `rescan`, `identify`, `calibrate`, `verify`, `soak`, `panic`.
   - out: channel `state` (full document on connect, patches after, tagged with who made them), `telemetry` at about 20 Hz (`pos_heard_s`, per output: peak, status, underruns, slips, clock ppm; mic level), `calibration` (progress and results).
   - HTTP: `GET/PATCH /api/state`, `POST /api/cmd/<name>`, `GET /api/devices`, `GET /api/files?dir=`.
2. **Engine API** (server ↔ engine library, in process): apply the whole session document on every change (the engine diffs and converges), the same commands, a telemetry channel back. This is the surface WZRD embeds later.
3. **Source** (inside the engine): a trait with `info()` → channels, sample rate, length or none, group labels; `read(pos, n)` → `n × channels` f32. A live source later is a ring buffer behind the same two calls.

A file's groups come from a manifest beside it, `<stem>.spatial.json` (`{"groups":[{"label","ch"}], "bpm", "beat_offset"}`). With no manifest, channels pair up in order and route to the outputs in order.

## Engine rules

**Alignment, the one piece of math.**
- Each output has a measured latency `L`: the time from the engine handing a sample to the device until the microphone hears it (stream buffer, Bluetooth, the speaker's own buffer, the air).
- As built: `base = max(L − trim_ms)` over enabled outputs and `D = base − L + trim_ms` (the spec's `L_max − L + trim` up to one shared constant, never negative). Heard position = write position − `base`.
- Files and live input are treated the same. Spec 00's "lookahead" is this with the file started `L_max` early.
- An output with no microphone path (a virtual device) takes a hand-set `latency_ms`.

**Order inside one output:** routed groups summed → high-pass, low-pass, reverb → strip gain and mute → delay line `D` → correction gain (`level_db + trim_db`) → master gain → limiter at −1 dBFS → keep-alive → device channels. Effects sit before the delay so a knob move lands on every speaker at the same moment. Filters are biquads; the reverb is a Freeverb port or `fundsp`'s.

**Clock.**
- The master clock is the Mac's monotonic host time. The transport is an anchor (host time, source position).
- Each device stream keeps a running fit of its sample count against host time, from `cpal`'s callback timestamp (`OutputCallbackInfo`'s playback instant; fallback: monotonic time at callback entry). The fit's slope is that device's clock rate, reported as ppm.
- Each stream advances its read head one block per callback and compares it with the position the master clock asks for. Past 2 ms it re-syncs with a 10 ms crossfade and counts a slip.
- Calibration plays through this same path, so any constant error in it is part of `L` and cancels.

**Streams.**
- Streams open when the rig is armed and stay open. Nothing in the scene, the transport or a track load may reopen one.
- Every reopen raises that output's `stream_epoch`. A calibration whose epoch is older is shown as stale: play still works, the page asks for a verify.
- The engine opens every device at `rig.sample_rate` and blocks of 2048 frames. Sources are decoded and resampled to that rate at load through an `ffmpeg` pipe (`-f f32le -ar <rate>`), one path for every format. mp3's encoder padding makes it a poor sync source: prefer FLAC.
- Device kind comes from CoreAudio's transport type (`kAudioDevicePropertyTransportType`), which `cpal` does not expose; `system_profiler` is the fallback.
- Idle outputs carry a 10 Hz tone at −60 dBFS (inaudible; −72 dBFS noise hissed), so a Bluetooth speaker never gates its amplifier or lets its buffer run dry.
- **The engine opens input only on `rig.mic`, and refuses a Bluetooth device as mic.** Opening a speaker's own microphone drops it to the phone-call profile.
- Gain changes ramp across one block. `panic` mutes every output within one block.
- **Trap to check on the first build:** `rescan` re-enumerates through `cpal`, which should query CoreAudio fresh each time *(inferred)*. If a speaker connected after start doesn't appear, rescan must recreate the `cpal` host.

## Calibration

A command, a recording on disk, and a pure analysis function: three pieces, so the method can be improved by re-running analysis on saved recordings.

1. **Play and record (engine).** Music stops; keep-alive has run for at least 2 s. Per enabled output in turn: a 1 s exponential sine sweep, 60 Hz to 16 kHz, peak −18 dBFS, played twice with 0.7 s between. Optionally first on the MacBook's own speakers as an anchor for absolute latency. The microphone records the whole sequence. `calibrate` plays with all compensating delays at zero; `verify` plays with them applied.
2. **Save.** `../outputs/spatial/calibration/<stamp>/`: `mic.flac`, `schedule.json` (per sweep: output, scheduled host time, stream sample index, epoch) and later `result.json`. Room recordings stay out of git.
3. **Analyse (`calibrate.py`, Python, no audio devices).** The server runs it on the run folder when the recording ends; it also runs by hand on any saved run. Cross-correlate the recording with the sweep, band-limited to 300 Hz–6 kHz, which every speaker and codec passes. Take the first peak within 6 dB of the largest (the direct sound, not a louder reflection), interpolated below one sample. Latency = arrival − scheduled. Per output also: level (300 Hz–3 kHz), frequency response from the deconvolved sweep (sixth-octave smoothed, 40 Hz–16 kHz), `low_cutoff_hz` (the −10 dB point), and quality (peak over noise floor; the two sweeps must agree within 1 ms or the output is marked unstable).
4. **Apply.** Results go to the page as a table. "Lock in" writes `calibration`; level correction attenuates the louder speakers down to the quietest and never boosts.
5. **Verify.** Pass = every residual within ±2 ms (the project's bar is ±5 ms).

**Soak** is `verify` repeated: every 60 s for 30 minutes, over quiet pink noise on all outputs. It writes a CSV (time, output, latency, level, quality, slips, clock ppm) and a `context.md` to `../outputs/spatial/soak/<stamp>/`, and the page charts latency over time per speaker. Run it as is, then after disconnecting and reconnecting each speaker, then with one speaker moved far enough to stutter.

## The page

**Built (lean step 2, below), in `control/page/`.** Not built from this section: the sweep "Measure" table with response curves, level correction, Verify, the collapsed Stability (soak) section, drag-to-reorder speakers. Built beyond it: Measure gap with an Apply-trims button and a Lock in that stamps `calibration.at` + `stream_epoch`, L/R split and join on a source's group chip, scene list/open/save.

No build step: ES modules read from disk per request, like the studio's pages. The binary serves `../sa3lab/ui` read-only at `/kit` and the page uses its styles (`vars.css`, `tokens.css`, `components.css`: violet on near-black, Inter and JetBrains Mono) and its generic modules (`modal.js`, `menu.js`, `shortcuts.js`, `icons.js`). It imports nothing that calls studio routes.

Three steps across the top, each with a tick when satisfied; the page opens on the first unsatisfied one.

1. **Speakers.** The system's output devices (name, kind, channels). "Add" makes an output: a stereo device becomes one output, a device with more channels asks which. Per output: name, **Identify** (a one-second burst on that speaker only), remove. "Rescan" after connecting a speaker in macOS. Microphone choice, Bluetooth inputs greyed out with the reason.
2. **Calibrate.** One "Measure" button; a row per speaker fills in with latency, level trim, quality and a small response curve. Then "↻ Measure again" or one green "Lock in". After that: "Verify", a **Sync click** toggle (a click train on all speakers at once: one click heard means in sync, a flam means not), and ±1 ms trim per speaker for tuning by ear. Soak sits in a collapsed "Stability" section.
3. **Play.** Transport: load (a browser of `../outputs/` plus a path field), play, heard position on an overview waveform, loop. One strip per output: name and status (kind, latency, calibration age or "stale"), the groups feeding it as chips, high-pass, low-pass, reverb, fader with meter, mute, solo. A tray of the source's groups: **drag a group onto a strip to route it**; click a chip for its gain. The full routing matrix is a popover. Keys: space play/pause, Esc panic, ⌘S save.

## Code layout

```
spatial/control/
  Cargo.toml         workspace; toolchain pinned to WZRD's
  engine/            lib crate, no HTTP: session (defaults, merge patch, validation),
                     devices, clock, streams, sources, strip, calibrun
  server/            bin `spatial-control`: axum page + /api + /ws, save/load, runs calibrate.py
  calibrate/         uv project: calibrate.py (pure analysis + CLI on a saved run)
  page/              index.html · app.js · speakers.js · calibrate.js · play.js
  state/             rig.json (gitignored)
```

Also: a `make spatial` target beside `make arranger`, and one small change to `sim/simulate.py`: a `--real` export that skips the simulated speaker roll-off and `lag_ms` and writes the `.spatial.json` manifest. Today's `*_speakers.flac` bakes both in, carries no channel labels, and is tagged as 5.1 by generic players.

## Build order

Built in one push; the hardware session at the end is the test.

1. ~~Engine library, server and HTTP twins~~ **Done** (`spatial/control/`, `make spatial`). Verified on BlackHole only: trims of +120 and −35 ms measured exactly in a loopback recording, 2 min of a 6-channel file with 0 underruns and 0 slips, panic silent within one telemetry tick. Done — see [reference/control-room.md](../reference/control-room.md).
2. ~~The page, with a lean step 2~~ **Done** (Xander's call after the hardware session: macOS's latency report already aligned the pair within ~3 ms). Speakers and Play as specced; Sync = click toggle, ±1/±10 ms trims (or drag), Measure gap in the engine (`cpal` input; one output at a time, folded by the transport's click phase). Verified on BlackHole: a +12 ms trim measured as a 12.0 ms gap, Apply → re-measure within 0.0 ms; on the hardware session's recording the analysis gives the Python prototype's 2.5 ms. Also fixed: `load` keeps a `groups` argument; `pause` via a GET now errors instead of passing silently. Not yet tried on real speakers.
2b. ~~The Perform view~~ **Done** (Xander's call once the MVP worked: make it an instrument). Placed sources panned by DBAP with spread and beat-synced spin; Tremolo, Gate and Sweep per output on the heard beat grid (detected, sidecar, manifest or tapped); a room map, performance strips (FX pads, DJ filter knob, Space, fader), A/B morph; the APC mini over Web MIDI; telemetry as diffs. Verified on BlackHole and in Chrome only. Open: the APC note map on Xander's unit; whether a spin or a sweep reads well on Bluetooth (control changes arrive one latency late, effects don't: they are rendered ahead).
2c. ~~Live input~~ **Done** (Xander's ask: Spotify through the room, fast enough to DJ live). A source `{input: <device>}`, captured into a ring; the engine tunes its own latency from per-callback headroom; 256-frame buffers with a live input (128 via `rig.buffer_frames`). Measured on a BlackHole round trip: 12.2 ms at 256, 6.8 at 128, every click, 0 slips. Open: a listen with Spotify on the real rig (Bluetooth sets the floor there). Done — see [reference/control-room.md](../reference/control-room.md).
3. **Next:** full calibration, verify, soak, on top of the mic stream that now exists (`engine/src/mic.rs`). Open from step 2: the Bose's irregular Bluetooth timing needs a re-sync against a smoothed clock; whether the measured *residual* (onset vs the engine's heard time) can feed `latency_ms` needs an acoustic check, since on BlackHole it reads −85 ms of timestamp convention.
4. The `--real` export in `sim/`.

**Checks an agent can run with no Bluetooth speaker:**
- `calibrate.py` on a synthetic recording (the sweep delayed by a known amount, plus noise and one louder late reflection) recovers the delay within 0.2 ms. Catches the analysis picking a reflection.
- Loop test through BlackHole 2ch, which is installed and is both an output and an input: two mono outputs on BlackHole's channels 0 and 1, BlackHole as `rig.mic`. Calibrate, lock in, `verify`: both residuals under 1 ms. Set `trim_ms = 120` on one and `verify` again: that output's residual is 120 ± 1 ms, the other's unchanged. Catches every sign and unit error in the alignment path. Skipped when BlackHole is absent.
- Acoustic run on the MacBook's own speakers and microphone, quietly, once. It is audible on Xander's laptop: say so before running it.

**Hardware session with Xander, Bluetooth only** (speakers are paired but not connected; he connects them). Fill these in at the top of this spec:

| Question | Decides |
|---|---|
| Do three Bluetooth speakers play at once from three separate streams? | If not: one aggregate device made in Audio MIDI Setup, three outputs on its channels. No code change. |
| Does each device accept 44.1 kHz? | If not: per-stream resampling (`rubato`) moves from *Later* into the MVP. |
| Does a speaker connected after start appear on rescan? | Whether rescan must recreate the `cpal` host. |
| Callback timestamps: is the clock fit's residual under 1 ms? | If not: the monotonic fallback. |
| Underruns and slips over a 30-minute soak at 2048 frames? | The block size. |
| Latency per speaker over 30 minutes: within ±5 ms? | Whether the sync watchdog under *Later* is needed. |
| Does latency change after a stream reopen, a Bluetooth reconnect, a forced stutter? | Whether "stale" must block play instead of warn. |

**First hardware session (2026-12-10, by ear, two speakers):**
- **BOOM 3 (Bluetooth): fine.** Music, filters, reverb, panic and resume all worked; 0 underruns, 0 slips; callback timing exact (23.2 ms apart at 1024 frames).
- **Bose Mini II: its Bluetooth audio is broken in the speaker itself.** Silent over Bluetooth from the Mac's default output and from a phone, after a Mac-side forget and two Bose resets; its firmware is already the latest (1.1.4, per Bose Updater from btu.bose.com), so it is a hardware fault and the Bose stays wired. Before that, macOS gave it irregular callbacks (16–32 ms apart instead of 23.2; probe `control/engine/examples/btiming.rs`) and the engine logged constant slips and underruns. Both speakers cap the buffer at 1024 frames, not 2048. It now runs wired from the headphone jack (`device: "External Headphones"`), clean.
- **Wired Bose + Bluetooth BOOM 3 sound aligned (one click, 60 bpm) with `latency_ms` 0 on both.** The engine schedules on CoreAudio's playback timestamp, which already includes the latency macOS reports for the BOOM 3, and that report was right by ear (±5–10 ms). Starting from a 200 ms guess was the wrong direction. Mic calibration (step 2) may only need to measure the remainder, not the full Bluetooth latency.
- **No drift over 15 min.** Built-in mic, click train, one speaker muted at a time, phases folded per second: Bose 1.6, 3.5, 2.5 ms after the BOOM 3 (±1 ms wobble, no trend); 0 underruns, 0 slips over a 10-min run. One calibration per session looks enough for this pair; a 30-min soak and a Bluetooth dropout are still unmeasured.
- A stereo file split L → BOOM 3 (low-pass 250 Hz), R → Bose (high-pass 800 Hz, reverb 0.5) played clean on loop; saved as scene `jungle-split`. Run the speakers turned down with `master_db` near 0: less hiss than a quiet signal into loud speakers (new sessions still default to −18 dB).
- Still open: the Bose's irregular Bluetooth timing (step 3); three Bluetooth speakers at once, and the soak, are untested.

Then the first real listen: the best headphone setup (original in front, SA3 variations at noise 0.65–0.80 at the sides) exported with `--real` and played on the rig.

## Security

- The server binds 127.0.0.1. WebSocket and every mutating HTTP call reject a foreign `Origin`: without that, any web page open in his browser could drive the speakers at full level or start a microphone recording.
- The file browser reads only under `../outputs/` and `../audio-data/`.
- Microphone recordings exist only under `../outputs/spatial/` (gitignored).
- Remote control from a phone needs a token before the bind address changes; not in the MVP.

## Later, each its own spec

Order is a suggestion; the hardware session will reorder it.

- **Embed in WZRD.** WZRD depends on the engine library, the page becomes a WZRD panel, one agent drives projection and sound. WZRD's A4 is amended then.
- **Monitor output for lights and visuals.** Add BlackHole as one more output fed the full mix with a hand-set latency of zero: it then carries the sound at heard time. The analysis server listens there and its existing `/audio/*` OSC messages drive WZRD and the LEDs with no change on their side. Plus a clock message with the heard position for WZRD's cue lists.
- **Per-app capture** (no BlackHole, no rerouting the Mac's output): a Core Audio process tap on Spotify, muted at the source, as another kind of live input. `cpal` 0.18 already builds a tap when an output-only device is opened as an input (`host/coreaudio/macos/loopback.rs`: all processes, unmuted); it needs a process list and the muted behaviour. Also a PCM socket for a realtime model.
- **Band split of a live input**: a crossover turning one stereo stream into bass / mids / highs groups, each placeable, so a single Spotify mix has parts to move around the room.
- **Sync watchdog.** Only if the soak shows wander past ±5 ms. Cheapest first: a short sweep between tracks; correlating the microphone with what each speaker was sent; a quiet pilot noise per speaker under the music.
- **Bass routing** from the measured `low_cutoff_hz`; **agent control** over MCP on the same control protocol; a tab in the studio's host and a "send to spatial" action; a headphone cue through `sim/`'s binaural render, delayed to match the room, for rehearsing a set; stems as sources.

## Not in the MVP, on purpose

Resampling, drift tracking while music plays, correction EQ, plugin effects (`pedalboard`, AU/VST), MCP, OSC out, connecting Bluetooth speakers from the tool, and any change to the studio or WZRD. (Tempo-synced effects, the room map, object panning and MIDI came in step 2b; live input in 2c.)

## Open decision (Xander's)

**Wire two of the three speakers**, after the first Bluetooth listen. The Hyperboom and the Bose have aux inputs, so only the Boom 3 has to stay on Bluetooth: a stereo-to-two-mono splitter on the MacBook's headphone jack feeds both, and the output model already covers it. That removes most dropouts and most control delay.
