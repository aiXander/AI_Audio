# 05 — Guest swarm: everyone's own Bluetooth speaker in one spatial set

**Status: idea, parked by Xander (2026-12-10). Nothing built.** Starts with the prototype below, after spec [04](04-control-room.md)'s calibration work. The control room's current state is in [reference/control-room.md](../reference/control-room.md).

## The idea

An ambient / downtempo evening: friends each bring a Bluetooth speaker, place it somewhere in the room, and the control room plays one spatial set across all of them: a source drifting through twenty speakers instead of three. The audience brings the instrument.

## Why phones relay, not the Mac

The Mac has one Bluetooth radio, so it can drive 3–4 speakers at most: Bluetooth Classic allows 7 active devices per radio, and each audio stream (A2DP) takes 250–350 kbit/s of about 2 Mbit/s usable airtime, shared with Wi-Fi's 2.4 GHz band. macOS can't use several USB Bluetooth dongles at once. Auracast (LE Audio broadcast) reaches any number of speakers, but sends the same channels to all of them.

So each guest's **phone** is the relay. It already pairs with its owner's speaker over its own radio, and it gets its own stream from the Mac over Wi-Fi: 20 guests, 20 radios. 20 Opus streams at 64 kbit/s is about 1.3 Mbit/s, nothing for Wi-Fi.

## Design

- **Listen page.** The control room serves `/listen` on the LAN. A guest scans a QR code; the page plays one assigned stream (a speaker output of the scene, rendered by the engine) through Web Audio to the phone's Bluetooth speaker.
- **Each guest speaker is an output.** It gets added to the rig like any other, placed on the room map, and panned by the existing DBAP (distance-based amplitude panning). Measure gap (the Mac's mic hears a click from one speaker at a time) measures its delay, whatever the path (Wi-Fi + phone + Bluetooth).
- **Drift correction is required here.** Phone and speaker audio clocks differ from the Mac's by roughly 20–100 ppm: 70–360 ms over an hour. The page reports its playback position against a shared clock, and the server nudges its playback rate. This is the drift tracking spec 04 postponed; this spec can't work without it.
- **Wired anchors carry the rhythm.** Beats stay on the speakers wired to the Mac (Hyperboom, Bose), which sync exactly. Guest speakers carry texture and movement: pads, stems, SA3 variations (`variations.py`). Ambient forgives tens of milliseconds, and speakers playing *different* material can't flam (audibly double-hit) against each other.

## Security

The server binds 127.0.0.1 today. `/listen` opens it to the LAN, so:
- listen-only: the endpoint streams audio and accepts clock reports, nothing that controls the scene;
- a per-event token in the QR code; no token, no stream;
- the control page and `/api/*` stay on 127.0.0.1.

## Risks

- **Phones sleep.** iOS and Android stop browser audio when the screen locks or the tab goes to the background: guests keep the page open, screen on, plugged in. If that doesn't hold, a native app is the fallback (much bigger build).
- **Dropouts.** A guest speaker that rebuffers jumps in delay. The page must detect it (its clock report jumps) and re-sync, or that speaker gets re-measured between tracks.
- **A zoo of speakers.** Level and bass differ wildly: level matching (calibration's unbuilt half) matters more here than with three known speakers.

## Gate: the prototype

Two phones, two Bluetooth speakers, plus the wired anchors. A minimal `/listen` page with token, Web Audio playback, clock reports and rate correction; calibrated with Measure gap.

**Pass:** 30 minutes of play, both guest speakers within ±20 ms of the anchors at the listening position, no re-measure, phones left on the page. **Measure:** offset over time per speaker (mic recordings folded per minute, as in spec 04's drift check), dropouts, phone sleeps.

Pass → plan the event (QR onboarding, speaker placement on the map, a set designed for anchors + swarm). Fail on drift → better correction before anything else. Fail on sleep → decide between a native app and dropping the idea.
