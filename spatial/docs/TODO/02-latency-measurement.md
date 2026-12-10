# 02 — Measure each speaker's latency over a session

**Proposal pending:** [04-control-room.md](04-control-room.md) would run this measurement as the control room's calibration and soak run instead of a separate script. Until Xander accepts it, this spec stands.

**Spec 01's headphone half (2026-12-04):** promising: SA3 variations around the original sound interesting on the binaural simulation; details at the top of [01](01-manual-test.md). The hardware half (three Bluetooth streams from one Mac) is still untested.

**Depends on:** spec 01 said the idea is worth building (or spec 01's aggregate device failed and this script stands in for it).
**Gate:** does each speaker's latency stay within ±5 ms across half an hour? Yes → the engine calibrates once per session. No → the engine must track drift while music plays (spec 03, milestone 3).

No published data answers this (see [00](00-idea-and-research.md)), so this measurement decides the engine's hardest design question before any engine code exists.

## What to build

One Python script in `spatial/measure/`, run with `uv` (`sounddevice`, `numpy`, `scipy`, `matplotlib`). A script, not a product: no tests, no UI.

1. **Open each speaker as its own output stream** plus the MacBook's built-in microphone as input. Never open a speaker's own microphone: macOS then drops that speaker to the low-quality hands-free profile.
2. **Keep all three streams busy the whole run** (music or quiet noise), because radio contention between the three is part of what is being measured.
3. **Every minute, per speaker in turn:** play a short logarithmic sine sweep (about 0.5 s, 200 Hz to 8 kHz so the Bose can reproduce it and the codec passes it), record, cross-correlate the recording with the sweep, take the peak as the arrival time.
4. **Log per measurement:** timestamp, speaker, delay in ms, peak level, correlation peak quality (to discard measurements ruined by room noise).
5. **Once at the start, per speaker:** a longer sweep for the frequency response and level, saved for spec 03.

## The technical risk in this step

The delay must be measured against one common clock. Output and input are different devices with different clocks, so "sample N of the output stream" and "sample M of the input stream" are not directly comparable. Use the host-time timestamps the audio callbacks carry to place both on the Mac's clock. If those prove unreliable for Bluetooth devices, fall back to a reference: play the same sweep on the MacBook's built-in speakers first (near-zero, stable latency) and measure every Bluetooth speaker relative to it. Only the differences between speakers and their change over time matter; absolute latency does not.

## Runs to do

| Run | Why |
|---|---|
| 30 min, all three on Bluetooth, speakers in their normal places | the main answer |
| Same, after disconnecting and reconnecting each speaker | does latency change per connection? (expected: yes, so calibration is per session) |
| Same, with one speaker moved far enough to stutter | what a dropout does to latency afterwards |
| If cables are at hand: Hyperboom and Bose on aux | the wired baseline for bottleneck 1 |

## Output

`../outputs/spatial/<date>-latency/`: the CSV, one plot of delay over time per speaker, the frequency responses, and a `context.md` (parent repo rule 6). Report to Xander: per speaker the mean delay, how far it wandered, and any jumps.

## What to write at the top of spec 03 when done

The wander per speaker in ms, whether latency changes per connection and after a dropout, and the resulting decision: static calibration or drift tracking.
