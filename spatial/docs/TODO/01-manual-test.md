# 01 — Manual listening test (no code)

**Who:** Xander, by hand. An agent can prepare the audio files (the three versions) but cannot do the listening.
**Gate:** is three-versions-on-three-speakers exciting enough to build software for, and do three Bluetooth streams from one Mac work at all?
**Headphones first:** `sim/` renders each test of step 6 binaurally, so the "exciting or gimmick" half can be judged before the speakers are set up; the hardware half (three streams, drift) still needs this test or spec 04's hardware session.

**Headphone results so far (2026-12-04, one track: the starred jungle render; folders in `outputs/spatial/sim/`, each with a context.md):**
- Xander: "pretty interesting", "very nice work". Strongest so far: the original in front with SA3 variations of it on the side speakers (`trio`, `trio-rotate`, `halo`, `halo-bloom` configs). Variations from `../variations.py` at noise 0.65–0.80: different enough to tell apart, still beat-aligned.
- Bass split sounds like the reference on headphones: bass barely localizes. That test only means something on the real Hyperboom.
- Plain effect copies (dry / low-pass / reverb) pulled the image to the loudest speaker until each speaker's version was loudness-matched (`level_match`, now the default).
- Not yet tried: stems (no separator installed), the `orbit` / `scatter` tempo effects judged by ear.

## What the terms mean

- **Aggregate device:** a macOS feature that glues several sound outputs into one virtual sound card. With three stereo speakers it has six output channels: 1-2 is the first speaker, 3-4 the second, 5-6 the third.
- **DAW:** a multitrack music app (Ableton Live, or Reaper, which has a free trial). Each track can be sent to its own output pair, so each track lands on its own speaker.
- **Track delay:** a per-track setting in milliseconds that plays that track later. Each Bluetooth speaker lags by a different amount; delaying the faster ones lines all three up.

## Optional warm-up on headphones

Headphones cannot test the spatial idea (two channels, no room). They answer one smaller question: do the versions sound good layered? Pan three versions left, centre and right in the DAW. If that mix is dull, speakers will not save it.

## Steps

1. Connect all three speakers over Bluetooth. Put the Mac's Wi-Fi on a 5 GHz network.
2. Open **Audio MIDI Setup** (Applications → Utilities). Click **+** bottom left → **Create Aggregate Device**, tick the three speakers. Tick **Drift Correction** on two; the third is the clock source.
3. In the DAW's audio settings choose the aggregate device as output and enable all six outputs.
4. Three tracks with the same song. Route track 1 to outputs 1-2, track 2 to 3-4, track 3 to 5-6.
5. Put a metronome click on all three and adjust track delays until the three clicks merge into one. Write down the three delay values.
6. Replace the click with the music. Try, in this order:
   - the same track with a different effect per speaker (low-pass, reverb, dry);
   - stems, one per speaker (an agent can separate a track on request);
   - bass only on the Hyperboom.
7. Leave it playing for twenty minutes, then re-check the click.

## Known risk

Some users report an aggregate of Bluetooth speakers plays only through the first one. If so, try two speakers. If it still fails, skip to spec 04: its engine opens each speaker separately and plays a multichannel file with per-speaker delays, which replaces this test.

## What to write down (at the top of spec 04)

- Exciting or gimmick? Which content type worked best (effects, stems, bass split)?
- The three delay values, and whether the click was still aligned after twenty minutes.
- Any dropouts or stutter, and with how many speakers.
