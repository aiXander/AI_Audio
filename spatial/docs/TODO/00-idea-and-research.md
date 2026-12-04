# 00 — The idea, the research and the design

Owns: why this project exists, what is known, the shape of the solution, and what is still undecided. The build steps are specs 01 to 03. Written 2026-12-04 from a brainstorm session with Xander; the design is an agent proposal he has not yet reviewed in detail.

## The idea (Xander, 2026-12-04)

- Stream three different audio channels at once, one to each of his Bluetooth speakers.
- Take one track and generate slightly different versions (frequency filters, reverb, SA3 variations through denoising), one per speaker, and experience that as a spatial soundscape in the room.
- A calibration step: the MacBook plays signals through the speakers, records the response, and tunes the streams so there is no time offset between speakers.
- End goal: software to DJ live with, adding filters and effects per speaker.

## What research found

| Question | Finding | Confidence |
|---|---|---|
| Can a Mac play to three Bluetooth speakers at once? | Yes. Forum reports put the ceiling at about three; a fourth disconnects the third. Dropouts get more likely with each speaker. | Anecdotal, consistent |
| Does macOS sync them? | An aggregate device with drift correction keeps them from drifting apart but leaves a fixed offset per speaker that the user cannot set. One report: an aggregate of Bluetooth speakers played only the first. | Anecdotal |
| How late is Bluetooth? | 150–350 ms depending on codec and device (SBC ~275–310, AAC ~350–370 in published tests). | Measured, on phones and Linux |
| Is that latency stable? | Between measurements it varies 25–45 ms on phones. **Nobody has published how one speaker's latency wanders within a session.** | Gap: spec 02 measures it |
| Wired inputs? | Hyperboom: aux and optical, both far lower latency. Bose Mini II: aux. Boom 3: none. | Vendor docs |
| Existing tools? | Tutti (Mac app: per-device delay for a multi-output group, tuned by ear). Snapcast (time-synced network audio, a few ms, needs its own client per speaker). None sends different content per speaker with automatic calibration. | — |

Sources: [Apple aggregate device](https://support.apple.com/guide/audio-midi-setup/ams094c7edb4/mac) · [drift correction does not cut latency](https://www.Github.com/ExistentialAudio/BlackHole/discussions/603) · [three-speaker ceiling](https://cycling74.com/ja/forums/connecting-10-bluetooth-speakers-to-a-macbook-at-once) · [codec latency and variance](https://soundguys.com/android-bluetooth-latency-22732) · [PipeWire codec latencies](https://gist.github.com/mrintrepide/700f7065aba9974ee23aa6e3fe3688c1) · [Hyperboom optical](https://support.logi.com/hc/en-my/articles/19093723623063-Troubleshooting-optical-in-audio-issues-with-HYPERBOOM) · [Boom 3 has no aux](https://m.gsmarena.com/ultimate_ears_boom_3_review-news-35813.php) · [Bose aux](https://bose.co.uk/en_gb/support/article/using-the-aux-connector-soundlink-mini-ii.html) · [Tutti](https://awesome.ecosyste.ms/projects/github.com%2FBarryBarrywu%2Ftutti) · [Snapcast](https://github.com/snapcast/snapcast)

## Three corrections to the original framing

1. **Sync is solvable; latency is not.** Aligning the speakers means delaying everything to the slowest one. On pure Bluetooth a knob turn is heard about 0.3 s later. Fine for slow morphs, bad for anything played by feel.
2. **"Perfect sync" is the wrong target.** Sound travels 34 cm per millisecond, so moving your head changes relative timing more than a good calibration error. With different content per speaker, ±5 ms is enough. Below about 1 ms identical signals fuse into one phantom source; up to about 30 ms the earliest speaker pulls the image; beyond that transients become echoes.
3. **Stems may beat filtered copies.** Drums in one speaker, vocals in another is likely a stronger spatial effect than three EQ'd copies of the full mix. Untested: spec 01 is where he hears the difference.

## The design

```
track ─► variant renderer (offline: stems, SA3 variations)
            │
            ▼
   realtime engine: 3 buses ─► filters / reverb / routing per bus
            │
   per-speaker output stage: delay line + small resampler + EQ / level
            │
   3 separate output streams ─► Hyperboom / Bose / Boom 3
            ▲
   calibration: MacBook mic ─► delay, level, frequency response per speaker
```

- **Separate streams, not Apple's aggregate device,** in the engine: the aggregate hides the per-speaker offset we need to control. The aggregate is still the tool for the no-code test (spec 01).
- **Calibration:** a sine sweep through one speaker at a time, recorded by the built-in mic and deconvolved. Yields delay (including the acoustic path), loudness and frequency response. The mic's own latency is common to all three and cancels. The Mac sits at the listening position.
- **Lookahead:** the source is a file, so each speaker's stream is rendered early by its measured latency. Sync then costs no added delay; only live control changes on a Bluetooth speaker are late.
- **Speaker mismatch:** use the measured responses to level-match and to send low frequencies only to the Hyperboom.
- **Variants:** filters, reverb and delays run live. Stem separation and SA3 variations (audio-to-audio at low strength, already in `sa3lab`) are pre-rendered per track.

## Bottlenecks, hardest first

1. **Control latency on Bluetooth** (physics of the protocol). Mitigation: wire the Hyperboom and the Bose; only the Boom 3 lags.
2. **Latency wander within a session** (unknown). Decides whether one calibration per session is enough or the engine must track drift while music plays. Spec 02.
3. **Radio:** three streams on one 2.4 GHz radio; a dropout makes a speaker rebuffer at a new latency. Mac Wi-Fi on 5 GHz, speakers close, re-measure after a dropout.
4. **Mismatched speakers.** Solved by calibration data.

The DSP and the language are not bottlenecks.

## Open decisions (Xander's)

- **Engine home and language.** Agent recommendation: Rust, as a module of WZRD (`~/Documents/GitHub/Gigabrain/VJ/WZRD`) or sharing its MCP agent, so one agent drives projection and spatial audio in the performance. Alternative: standalone here. Decide when spec 03 starts.
- **Buy a multichannel audio interface** to wire two speakers? Only worth deciding after spec 01 shows the idea is worth it.
- **Relation to the DJ view in `sa3lab`:** a separate tool, or the output stage of that view.

## Build order

| Step | Spec | Gate it answers |
|---|---|---|
| 1 | [01-manual-test.md](01-manual-test.md) | Is the soundscape exciting enough to build for? Do three Bluetooth streams hold up at all? |
| 2 | [02-latency-measurement.md](02-latency-measurement.md) | Does each speaker's latency stay within ±5 ms over a session? |
| 3 | [03-engine.md](03-engine.md) | The tool itself, shaped by both answers |
