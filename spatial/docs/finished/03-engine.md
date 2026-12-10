# 03 — The realtime engine

**Proposal pending:** [04-control-room.md](04-control-room.md) would replace this spec: milestones 1, 2 and 4 as a Python engine with a browser page, the rest as later specs. Until Xander accepts it, this spec stands.

**Depends on:** spec 01's listening notes (which content works) and spec 02's numbers (static calibration or drift tracking). Neither exists yet; do not start here.
**Decide first (Xander):** where the engine lives and in which language. Agent recommendation in [00](00-idea-and-research.md): Rust, sharing WZRD's MCP agent.

A guideline, not a spec: written before any measurement. Expect steps 1 and 2 to reshape it.

## Milestones, in build order

Each one is usable on its own.

1. **Synced playback of pre-rendered files.** Three audio files, three separate output streams, a manual delay per speaker. Proves the output stage. In Rust: `cpal` for device streams. Each stream gets its own delay line and a small asynchronous resampler (`rubato`), because three devices run on three clocks and will otherwise drift apart over minutes.
2. **Built-in calibration.** Port spec 02's sweep measurement: one button measures all three speakers and sets delay, level and a correction EQ. Low frequencies routed to the Hyperboom only. Re-run on demand and automatically after a detected dropout.
3. **Drift tracking while music plays.** *Only if spec 02 shows wander beyond ±5 ms.* Options, cheapest first: re-run a short sweep between tracks; cross-correlate the mic signal with each speaker's known output during play; a quiet pilot signal per speaker under the music. Pick by what spec 02 showed.
4. **Lookahead and live effects.** Each speaker's stream is rendered early by its measured latency, so sync adds no delay. Per speaker: filter, reverb, delay, level, and which variant it plays. Wired speakers respond instantly; show the remaining control delay per speaker in the UI so the player knows which ones can be played by feel.
5. **The DJ surface.** Controls laid out for live play, MIDI controller mapping, headphone cue. The cue must be delayed to match the room, or mixing by ear will not line up. *Proposal:* the headphone cue can reuse `sim/`'s binaural render (HRTF + room per speaker) in realtime, so a set can be rehearsed on headphones and played on the speakers.
6. **Variant pipeline.** Per track, offline: stems (pick the best current open stem separator at build time) and SA3 variations through `sa3lab`'s audio-to-audio at low strength. Output: a folder per track that the engine loads as one multi-version item. The SA3 half exists: `../../variations.py` (noise × seed ladder of a studio render with its own conditioning, LoRA and CFG, rendered on the GPU box).
7. **Agent control.** The engine's controls exposed over MCP, so an agent can drive routing and effects, alone or together with WZRD's visuals.

## Rules that hold across milestones

- Target ±5 ms between speakers at the listening position; no work below that bar.
- The engine never opens a Bluetooth speaker's microphone (it degrades that speaker's audio).
- Calibration data is per session and per connection: never persist a delay value across a reconnect.
- Per-speaker facts (name, wired or Bluetooth, bass-capable) are config, not code: other rooms will have other speakers.

## Not in scope

Sample-accurate phase alignment, object-based spatial audio (Atmos-style panning), running SA3 live, and support for more than a handful of speakers.
