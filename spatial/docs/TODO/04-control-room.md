# 04 — The control room (proposal)

**Status: proposal, not accepted.** Written 2026-12-10 from surveys of this folder, the studio (`../sa3lab`), WZRD (`~/Documents/GitHub/Gigabrain/VJ/WZRD`), the LED controller (`~/Documents/GitHub/animated_LED`) and the audio-analysis server (`~/Documents/GitHub/Realtime_PyAudio_FFT`). Xander wants a second agent to review it before anything is built. If accepted it replaces [02](02-latency-measurement.md) (its measurement becomes this tool's calibration and soak run) and [03](03-engine.md) (its milestones 1, 2 and 4 are the MVP here; the rest is under *Later*). Reviewer: the claims marked *(inferred)* are reasoning, not measurements; attack those first.

## Goal

A local tool where Xander adds his speakers, calibrates them with the MacBook's microphone, and plays a pre-rendered multichannel file with each channel routed to a speaker, with a few live controls per speaker. It must stay easy to change: live input, performance effects, MIDI, visuals and an agent are all expected later.

**No real-speaker data exists yet.** The headphone simulation sounded promising (spec 01); the speaker half of spec 01 and all of spec 02 were never run. So the MVP is built measurement-first: calibration and the 30-minute stability run are its core, and the UI is the thin part.

## Decisions, with the reason for each

| Decision | Reason |
|---|---|
| **A local engine process plus a browser page**, not a Tauri app and not inside WZRD. | The browser cannot be the engine: Chrome sends one audio context to one device, and contexts on different devices share no clock. Tauri adds a build step and gives nothing this tool needs (WZRD uses it for native windows and projector outputs). WZRD's own plan rules out becoming an audio tool, and its UI already runs in a plain browser over one WebSocket surface, which is the pattern copied here. A Tauri shell or a WZRD panel can wrap the same page later. |
| **Engine in Python for the MVP** (`sounddevice`, `numpy`, `pedalboard`), behind an engine link a Rust engine can implement later. Departs from spec 00's recommendation (Rust now). | The design's hardest question (does Bluetooth latency hold still?) is unmeasured, and the measurement code is Python either way. Bluetooth already costs 150–350 ms, so large audio blocks are free and Python's weak spot (short stalls) is covered. `pedalboard` gives the effects, and `sim/`'s effect lists carry over unchanged. The analysis server went the same way: Python first, Rust engine later behind one protocol, the Python kept as reference. **Port to Rust when** the soak run shows underruns or slips at 2048-frame blocks, or when low-latency live input on wired speakers starts. |
| **One stream per device; an output is a device plus one or two of its channels.** Keeps spec 00's choice of separate streams over Apple's aggregate device. | A dropout or reconnect then touches one speaker. The same model covers a multichannel interface, an aggregate device made by hand, and the headphone jack's left and right feeding two wired speakers: several outputs share one device's stream. |
| **One session document, edited by patches.** | The UI, an agent, a MIDI bridge and a saved preset all become the same thing: something that writes the document. This is the loose protocol the whole tool hangs on. |
| **Rig and scene are separate halves of that document.** | The rig (speakers, calibration) outlives a track; a scene (what plays where) outlives a room. Changing track must never disturb calibration. |
| **Sync drift is handled by measuring, not by a resampler.** | *(inferred)* A Bluetooth device's stream runs on the Mac's own clock; the wander that matters happens inside the speaker's buffer, where only the microphone can see it. Reports put it at tens of ms within a minute. The engine counts clock error and the soak run measures the acoustic wander; both decide what gets built next. |

## The layers

```
control    browser page · curl / agent · later MIDI          ─ patches + commands ─┐
session    one JSON document: rig + scene + transport          (server owns it)   ◄─┘
engine     sources ─► routes ─► strip (effects, gain) ─► delay ─► correction ─► limiter
devices    one stream per device, keep-alive, clock fit, built-in mic
taps       telemetry (levels, heard position, clock error) · later a monitor output
```

Two processes. The **server** (FastAPI, port 7862, bound to 127.0.0.1) owns the session document, serves the page and supervises the engine. The **engine** is a child process that does nothing but audio; the two talk in JSON lines over the child's stdin and stdout. Audio never crosses that link: the engine opens files itself and writes calibration recordings to disk.

The split exists for three reasons: the web server cannot stall the audio; PortAudio only sees new devices after a restart, so "rescan" restarts the child and nothing else; and the JSON-lines link is exactly what a Rust engine would implement.

## Terms

- **Output**: one speaker as the engine sees it: a device name, one or two channel indices, a kind (`bluetooth`, `wired`, `builtin`, `virtual`).
- **Rig**: the outputs, the microphone, and per output its calibration and manual trims.
- **Source**: something that yields blocks of audio. MVP: a file stack (one or more files, channels laid side by side, aligned at zero) and two generators (click train, pink noise). Later: a live ring buffer.
- **Group**: a labelled mono or stereo slice of a source, e.g. "Hyperboom" = channels 0-1. The unit that gets routed.
- **Strip**: the creative controls of one output: gain, mute, solo, high-pass, low-pass, reverb, plus a free `effects` list.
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
                             "hp_hz": null, "lp_hz": null, "reverb": 0, "effects": []}},
    "master_db": -12
  },
  "transport": {"playing": false, "pos_s": 0, "loop": false}
}
```

- Output names are the speaker names in `sim/configs/layout.toml` (`Hyperboom`, `SoundLink`, `Boom3`). Positions stay in that file and nowhere else; the MVP engine does not use them.
- `effects` uses `sim/`'s format: `{type: <pedalboard class>, …kwargs}`. The page shows knobs for high-pass, low-pass and reverb; anything else is reachable by patching the document.
- Runtime state (connected, stream running, levels) travels in telemetry and is never written into the document.
- The rig saves to `control/state/rig.json` (gitignored; a `rig.example.json` is committed). Scenes save to `../outputs/spatial/scenes/<name>.scene.json`.

## Protocols

Three, all loose JSON. Unknown keys are kept and ignored, so each side can grow without the other.

1. **Control** (page, agents, later MIDI ↔ server), WebSocket `/ws` with HTTP twins for curl:
   - in: `{"op":"patch","doc":{…}}` (JSON merge patch on the session document; lists replace whole) and `{"op":"cmd","name":…,"args":{…}}` with `name` one of `play`, `pause`, `seek`, `load`, `save`, `rescan`, `identify`, `calibrate`, `verify`, `soak`, `panic`.
   - out: channel `state` (full document on connect, patches after, tagged with who made them), `telemetry` at about 20 Hz (`pos_heard_s`, per output: peak, status, underruns, slips, clock ppm; mic level), `calibration` (progress and results).
   - HTTP: `GET/PATCH /api/state`, `POST /api/cmd/<name>`, `GET /api/devices`, `GET /api/files?dir=`.
2. **Engine link** (server ↔ engine): the whole session document on every change, the same commands, telemetry back. The engine diffs and converges.
3. **Source** (inside the engine): `info()` → channels, sample rate, length or `None`, group labels; `read(pos, n)` → `float32[n, channels]`. A live source later is a ring buffer behind the same two calls.

A file's groups come from a manifest beside it, `<file>.spatial.json` (`{"groups":[{"label","ch"}], "bpm", "beat_offset"}`). With no manifest, channels pair up in order and route to the outputs in order.

## Engine rules

**Alignment, the one piece of math.**
- Each output has a measured latency `L`: the time from the engine handing a sample to the device until the microphone hears it (stream buffer, Bluetooth, the speaker's own buffer, the air).
- `L_max` is the largest `L` among enabled outputs. Each output gets a compensating delay `D = L_max − L + trim_ms`.
- All outputs then sound together, `L_max` after the engine's write position. Heard position = write position − `L_max`.
- Files and live input are treated the same. Spec 00's "lookahead" is this with the file started `L_max` early.
- An output with no microphone path (a virtual device) takes a hand-set `latency_ms`.

**Order inside one output:** routed groups summed → strip effects → strip gain and mute → delay line `D` → correction gain (`level_db + trim_db`) → master gain → limiter at −1 dBFS → keep-alive → device channels. Effects sit before the delay so a knob move lands on every speaker at the same moment.

**Clock.**
- The master clock is the Mac's monotonic host time. The transport is an anchor (host time, source position).
- Each device stream keeps a running fit of its sample count against host time, from PortAudio's callback DAC time (fallback: monotonic time at callback entry). The fit's slope is that device's clock rate, reported as ppm.
- Each stream advances its read head one block per callback and compares it with the position the master clock asks for. Past 2 ms it re-syncs with a 10 ms crossfade and counts a slip.
- Calibration plays through this same path, so any constant error in it is part of `L` and cancels.

**Streams.**
- Streams open when the rig is armed and stay open. Nothing in the scene, the transport or a track load may reopen one.
- Every reopen raises that output's `stream_epoch`. A calibration whose epoch is older is shown as stale: play still works, the page asks for a verify.
- The engine opens every device at `rig.sample_rate` and blocks of 2048 frames. Sources are decoded to that rate at load (`soundfile`; `ffmpeg` for mp3, whose encoder padding makes it a poor sync source: prefer FLAC).
- Idle outputs carry noise at −72 dBFS, so a Bluetooth speaker never gates its amplifier or lets its buffer run dry.
- **The engine opens input only on `rig.mic`, and refuses a Bluetooth device as mic.** Opening a speaker's own microphone drops it to the phone-call profile.
- Gain changes ramp across one block. `panic` mutes every output within one block.

## Calibration

A command, a recording on disk, and a pure analysis function: three pieces, so the method can be improved by re-running analysis on saved recordings.

1. **Play and record (engine).** Music stops; keep-alive has run for at least 2 s. Per enabled output in turn: a 1 s exponential sine sweep, 60 Hz to 16 kHz, peak −18 dBFS, played twice with 0.7 s between. Optionally first on the MacBook's own speakers as an anchor for absolute latency. The microphone records the whole sequence. `calibrate` plays with all compensating delays at zero; `verify` plays with them applied.
2. **Save.** `../outputs/spatial/calibration/<stamp>/`: `mic.flac`, `schedule.json` (per sweep: output, scheduled host time, stream sample index, epoch) and later `result.json`. Room recordings stay out of git.
3. **Analyse (`calibrate.py`, no audio devices).** Cross-correlate the recording with the sweep, band-limited to 300 Hz–6 kHz, which every speaker and codec passes. Take the first peak within 6 dB of the largest (the direct sound, not a louder reflection), interpolated below one sample. Latency = arrival − scheduled. Per output also: level (300 Hz–3 kHz), frequency response from the deconvolved sweep (sixth-octave smoothed, 40 Hz–16 kHz), `low_cutoff_hz` (the −10 dB point), and quality (peak over noise floor; the two sweeps must agree within 1 ms or the output is marked unstable).
4. **Apply.** Results go to the page as a table. "Lock in" writes `calibration`; level correction attenuates the louder speakers down to the quietest and never boosts.
5. **Verify.** Pass = every residual within ±2 ms (the project's bar is ±5 ms).

**Soak** is `verify` repeated: every 60 s for 30 minutes, over quiet pink noise on all outputs. It writes a CSV (time, output, latency, level, quality, slips, clock ppm) and a `context.md` to `../outputs/spatial/soak/<stamp>/`, and the page charts latency over time per speaker. This is spec 02's gate, run with the product's own code.

## The page

No build step: ES modules read from disk per request, like the studio's pages. The server mounts `../sa3lab/ui` read-only at `/kit` and uses its styles (`vars.css`, `tokens.css`, `components.css`: violet on near-black, Inter and JetBrains Mono) and its generic modules (`modal.js`, `menu.js`, `shortcuts.js`, `icons.js`). It imports nothing that calls studio routes.

Three steps across the top, each with a tick when satisfied; the page opens on the first unsatisfied one.

1. **Speakers.** The system's output devices (name, kind, channels). "Add" makes an output: a stereo device becomes one output, a device with more channels asks which. Per output: name, **Identify** (a one-second burst on that speaker only), remove. "Rescan" after connecting a speaker in macOS. Microphone choice, Bluetooth inputs greyed out with the reason.
2. **Calibrate.** One "Measure" button; a row per speaker fills in with latency, level trim, quality and a small response curve. Then "↻ Measure again" or one green "Lock in". After that: "Verify", a **Sync click** toggle (a click train on all speakers at once: one click heard means in sync, a flam means not), and ±1 ms trim per speaker for tuning by ear. Soak sits in a collapsed "Stability" section.
3. **Play.** Transport: load (a browser of `../outputs/` plus a path field), play, heard position on an overview waveform, loop. One strip per output: name and status (kind, latency, calibration age or "stale"), the groups feeding it as chips, high-pass, low-pass, reverb, fader with meter, mute, solo. A tray of the source's groups: **drag a group onto a strip to route it**; click a chip for its gain. The full routing matrix is a popover. Keys: space play/pause, Esc panic, ⌘S save.

## Code layout

```
spatial/control/
  pyproject.toml     uv: sounddevice numpy scipy soundfile pedalboard fastapi uvicorn
  server.py          page, /api, /ws; owns the session document; supervises the engine
  session.py         defaults, merge patch, validation, save/load of rig and scene
  devices.py         discovery in a short-lived subprocess (sounddevice + system_profiler for kind)
  calibrate.py       pure analysis + CLI to re-run on a saved recording
  engine/            __main__ (link loop) · clock · streams · sources · strip · calibrun
  page/              index.html · app.js · speakers.js · calibrate.js · play.js
  state/             rig.json (gitignored)
```

Also: a `make spatial` target beside `make arranger`, and one small change to `sim/simulate.py`: a `--real` export that skips the simulated speaker roll-off and `lag_ms` and writes the `.spatial.json` manifest. Today's `*_speakers.flac` bakes both in, carries no channel labels, and is tagged as 5.1 by generic players.

## Build order

Built in one push; the hardware session at the end is the test.

1. Engine, session, server and CLI twins (`curl` drives everything): file stack and generators, routes, strips, alignment, keep-alive, telemetry.
2. Calibration, verify, soak.
3. The page.
4. The `--real` export in `sim/`.

**Checks an agent can run with no Bluetooth speaker:**
- `calibrate.py` on a synthetic recording (the sweep delayed by a known amount, plus noise and one louder late reflection) recovers the delay within 0.2 ms. Catches the analysis picking a reflection.
- Loop test through BlackHole 2ch, which is installed and is both an output and an input: two mono outputs on BlackHole's channels 0 and 1, BlackHole as `rig.mic`. Calibrate, lock in, `verify`: both residuals under 1 ms. Set `trim_ms = 120` on one and `verify` again: that output's residual is 120 ± 1 ms, the other's unchanged. Catches every sign and unit error in the alignment path. Skipped when BlackHole is absent.
- Acoustic run on the MacBook's own speakers and microphone, quietly, once. It is audible on Xander's laptop: say so before running it.

**Hardware session with Xander** (speakers are paired but not connected; he connects them). Fill these in at the top of this spec:

| Question | Decides |
|---|---|
| Do three Bluetooth speakers play at once from three separate streams? | If not: one aggregate device made in Audio MIDI Setup, three outputs on its channels. No code change. |
| Does each device accept 44.1 kHz? | If not: per-stream resampling moves from *Later* into the MVP. |
| Callback timestamps: is the clock fit's residual under 1 ms? | If not: the monotonic fallback. |
| Underruns and slips over a 30-minute soak at 2048 frames? | The Rust port's trigger. |
| Latency per speaker over 30 minutes: within ±5 ms? | Whether the sync watchdog under *Later* is needed. |
| Does latency change after a stream reopen, a Bluetooth reconnect, a forced stutter? | Whether "stale" must block play instead of warn. |
| Hyperboom and Bose on aux, if cables are at hand. | The wired baseline. |

Then the first real listen: the best headphone setup (original in front, SA3 variations at noise 0.65–0.80 at the sides) exported with `--real` and played on the rig.

## Security

- The server binds 127.0.0.1. WebSocket and every mutating HTTP call reject a foreign `Origin`: without that, any web page open in his browser could drive the speakers at full level or start a microphone recording.
- The file browser reads only under `../outputs/` and `../audio-data/`.
- Microphone recordings exist only under `../outputs/spatial/` (gitignored).
- Remote control from a phone needs a token before the bind address changes; not in the MVP.

## Later, each its own spec

Order is a suggestion; the hardware session will reorder it.

- **Performance effects.** `sim/`'s tempo-synced Tremolo, Gate and Sweep and its scene rotation, rewritten to keep state across blocks; beat grid from the manifest. This is where the tool becomes an instrument.
- **Room map.** Speakers on a top view from `layout.toml`; drag a group between them with distance-based panning.
- **Monitor output for lights and visuals.** Add BlackHole as one more output fed the full mix with a hand-set latency of zero: it then carries the sound at heard time. The analysis server listens there and its existing `/audio/*` OSC messages drive WZRD and the LEDs with no change on their side. Plus a clock message with the heard position for WZRD's cue lists.
- **MIDI.** The Akai APC mini as one more patch-writing client.
- **Live source.** A multichannel virtual device or a PCM socket behind the Source interface, for a realtime model.
- **Sync watchdog.** Only if the soak shows wander past ±5 ms. Cheapest first: a short sweep between tracks; correlating the microphone with what each speaker was sent; a quiet pilot noise per speaker under the music.
- **Rust engine** behind the engine link, on the analysis server's skeleton (`cpal`, lock-free ring, no allocation in the callback).
- **Bass routing** from the measured `low_cutoff_hz`; **agent control** over MCP on the same control protocol; a tab in the studio's host and a "send to spatial" action; headphone rehearsal through `sim/`'s binaural render; stems as sources.

## Not in the MVP, on purpose

Resampling, drift tracking while music plays, correction EQ, tempo-synced effects, the room map, live input, MIDI, MCP, OSC out, connecting Bluetooth speakers from the tool, and any change to the studio.

## Open decisions (Xander's)

1. **Python engine now, Rust later**, against spec 00's Rust-now. Recommended; the triggers for the port are named above.
2. **Wire two of the three speakers.** The Hyperboom and the Bose have aux inputs, so only the Boom 3 has to stay on Bluetooth. That removes most dropouts and most control delay, and the output model already covers it. Needs a small interface or cables: his call after the first listen.
3. **Retire specs 02 and 03 into this one** when it is accepted.
