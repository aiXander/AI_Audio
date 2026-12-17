//! Sources (spec 04 *Protocols* 3): a file stack decoded and resampled to
//! the rig's rate through one `ffmpeg` pipe, or a generator. Everything is
//! held in memory as one interleaved buffer that every device callback reads
//! at its own position; generators are pre-rendered loops.
//!
//! Memory is the cost: 4 bytes × channels × rate × seconds (a 5-minute
//! 6-channel file at 48 kHz is ~350 MB). A live input ([`crate::live`]) is a
//! ring behind the same `frame_at` + `sample` surface.

use crate::dsp::{Rng, db};
use crate::session::{Group, SourceSpec};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

/// A labelled mono or stereo slice of a source: the unit that gets routed.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct GroupInfo {
    pub label: String,
    pub ch: Vec<usize>,
}

pub struct Buffer {
    pub channels: usize,
    pub frames: usize,
    /// Generators loop forever; files end.
    pub looped: bool,
    pub groups: Vec<GroupInfo>,
    /// The beat grid of the first file (none for generators).
    pub grid: Option<crate::beat::Grid>,
    data: Vec<f32>,
    /// A live input: frames come from this ring, `data` stays empty.
    pub live: Option<Arc<crate::live::Ring>>,
}

impl Buffer {
    /// A live input's ring as a source (pair-in-order groups, no length).
    pub fn live(ring: Arc<crate::live::Ring>, name: &str) -> Buffer {
        Buffer {
            channels: ring.channels,
            frames: 0,
            looped: false,
            groups: pairs(name, 0, ring.channels),
            grid: None,
            data: vec![],
            live: Some(ring),
        }
    }

    #[inline]
    pub fn sample(&self, frame: usize, ch: usize) -> f32 {
        match &self.live {
            Some(r) => r.sample(frame, ch),
            None => self.data[frame * self.channels + ch],
        }
    }
    /// The frame to read for source position `pos`, if any.
    #[inline]
    pub fn frame_at(&self, pos: i64) -> Option<usize> {
        if let Some(r) = &self.live {
            r.frame_at(pos)
        } else if pos < 0 || self.frames == 0 {
            None
        } else if self.looped {
            Some(pos as usize % self.frames)
        } else if (pos as usize) < self.frames {
            Some(pos as usize)
        } else {
            None
        }
    }
}

/// `<stem>.spatial.json` beside an audio file (written by `sim/`'s `--real`
/// export later): channel groups plus the beat grid.
#[derive(Deserialize, Default)]
#[serde(default)]
struct Manifest {
    groups: Vec<Group>,
    bpm: Option<f64>,
    /// Seconds to the first beat.
    beat_offset: Option<f64>,
}

fn manifest(path: &str) -> Option<Manifest> {
    let m = Path::new(path).with_extension("spatial.json");
    serde_json::from_str(&std::fs::read_to_string(m).ok()?).ok()
}

/// The tempo the studio measured, from a render's sidecar (`<file>.json`:
/// `analysis.tempo.bpm`, or `analysis.beatgrid.bpm`).
fn sidecar_bpm(path: &str) -> Option<f64> {
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(format!("{path}.json")).ok()?).ok()?;
    let a = &v["analysis"];
    a["tempo"]["bpm"]
        .as_f64()
        .or(a["beatgrid"]["bpm"].as_f64())
        .filter(|b| (20.0..=400.0).contains(b))
}

/// Manifest grid as written; else the sidecar's tempo with the phase
/// detected; else both detected.
fn grid_of(path: &str, data: &[f32], channels: usize, sr: u32) -> Option<crate::beat::Grid> {
    let grid = |bpm, beat0_s, from: &str| crate::beat::Grid {
        bpm,
        beat0_s,
        from: from.into(),
    };
    let m = manifest(path).unwrap_or_default();
    if let Some(bpm) = m.bpm.filter(|b| (20.0..=400.0).contains(b)) {
        return Some(match m.beat_offset {
            Some(o) => grid(bpm, o, "manifest"),
            None => {
                let (_, p) = crate::beat::detect(data, channels, sr as f64, Some(bpm))?;
                grid(bpm, p, "manifest")
            }
        });
    }
    let hint = sidecar_bpm(path);
    let (bpm, p) = crate::beat::detect(data, channels, sr as f64, hint)?;
    Some(grid(
        bpm,
        p,
        if hint.is_some() {
            "sidecar"
        } else {
            "detected"
        },
    ))
}

/// Build a source. Slow for files (decode); call off the audio threads.
/// `spec.groups` is applied later ([`groups`]), so it never forces a decode.
pub fn load(spec: &SourceSpec, sr: u32) -> Result<Buffer, String> {
    match &spec.generator {
        Some(g) => generator(g, spec, sr),
        None => file_stack(&spec.files, sr),
    }
}

/// The groups a loaded source offers: the spec's override, else the
/// manifest's or the pair-in-order ones.
pub fn groups(buf: &Buffer, spec: &SourceSpec) -> Result<Vec<GroupInfo>, String> {
    let Some(gs) = &spec.groups else {
        return Ok(buf.groups.clone());
    };
    gs.iter()
        .map(|g| {
            let ch: Vec<usize> = g.ch.iter().map(|&c| c as usize).collect();
            if ch.iter().any(|&c| c >= buf.channels) {
                return Err(format!(
                    "group {:?} names a channel past the source's {}",
                    g.label, buf.channels
                ));
            }
            Ok(GroupInfo {
                label: g.label.clone(),
                ch,
            })
        })
        .collect()
}

/// `n` peaks (max |sample| over all channels per bucket) for an overview.
pub fn overview(buf: &Buffer, n: usize) -> Vec<f32> {
    let n = n.clamp(1, 4096);
    (0..n)
        .map(|k| {
            let (a, b) = (
                k * buf.frames / n,
                ((k + 1) * buf.frames / n).max(k * buf.frames / n + 1),
            );
            buf.data[a.min(buf.frames) * buf.channels..b.min(buf.frames) * buf.channels]
                .iter()
                .fold(0f32, |m, x| m.max(x.abs()))
        })
        .collect()
}

/// Mono/stereo groups pairing `channels` in order: "name 1-2", "name 3-4", …
fn pairs(name: &str, first: usize, channels: usize) -> Vec<GroupInfo> {
    (0..channels)
        .step_by(2)
        .map(|c| {
            let ch: Vec<usize> = (c..(c + 2).min(channels)).map(|x| x + first).collect();
            let label = if ch.len() == 2 {
                format!("{name} {}-{}", c + 1, c + 2)
            } else {
                format!("{name} {}", c + 1)
            };
            GroupInfo { label, ch }
        })
        .collect()
}

fn file_stack(files: &[String], sr: u32) -> Result<Buffer, String> {
    let mut decoded: Vec<(usize, Vec<f32>)> = files
        .iter()
        .map(|f| decode(f, sr))
        .collect::<Result<_, _>>()?;
    if let [(c, d)] = decoded.as_mut_slice() {
        // One file: its buffer is already the stack, no copy.
        let path = &files[0];
        let groups = manifest_groups(path, 0).unwrap_or_else(|| pairs(&stem(path), 0, *c));
        let (channels, data) = (*c, std::mem::take(d));
        let frames = data.len() / channels;
        let grid = grid_of(path, &data, channels, sr);
        return Ok(Buffer {
            channels,
            frames,
            looped: false,
            groups,
            grid,
            data,
            live: None,
        });
    }
    let channels: usize = decoded.iter().map(|d| d.0).sum();
    let frames = decoded.iter().map(|(c, d)| d.len() / c).max().unwrap_or(0);
    let mut data = vec![0f32; channels * frames];
    let mut groups = vec![];
    let grid = grid_of(&files[0], &decoded[0].1, decoded[0].0, sr);
    let mut first = 0;
    for (path, (c, d)) in files.iter().zip(&decoded) {
        for (i, frame) in d.chunks_exact(*c).enumerate() {
            data[i * channels + first..i * channels + first + c].copy_from_slice(frame);
        }
        groups
            .extend(manifest_groups(path, first).unwrap_or_else(|| pairs(&stem(path), first, *c)));
        first += c;
    }
    Ok(Buffer {
        channels,
        frames,
        looped: false,
        groups,
        grid,
        data,
        live: None,
    })
}

fn stem(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .map_or("file".into(), |s| s.to_string_lossy().into_owned())
}

fn manifest_groups(path: &str, first: usize) -> Option<Vec<GroupInfo>> {
    let m = manifest(path).filter(|m| !m.groups.is_empty())?;
    Some(
        m.groups
            .into_iter()
            .map(|g| GroupInfo {
                label: g.label,
                ch: g.ch.into_iter().map(|c| c as usize + first).collect(),
            })
            .collect(),
    )
}

/// (channels, interleaved samples) at `sr`, through ffprobe + ffmpeg.
fn decode(path: &str, sr: u32) -> Result<(usize, Vec<f32>), String> {
    // A plain file only: ffmpeg would also open URLs and devices.
    if !Path::new(path).is_file() {
        return Err(format!("not a file: {path}"));
    }
    let probe = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "a:0"])
        .args([
            "-show_entries",
            "stream=channels:format=duration",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(path)
        .output()
        .map_err(|e| format!("ffprobe: {e}"))?;
    let probe = String::from_utf8_lossy(&probe.stdout);
    let mut lines = probe.lines();
    let channels: usize = lines
        .next()
        .and_then(|l| l.trim().parse().ok())
        .filter(|&c| c > 0)
        .ok_or_else(|| format!("no audio stream in {path}"))?;
    let seconds: f64 = lines
        .next()
        .and_then(|l| l.trim().parse().ok())
        .unwrap_or(0.0);
    let mut child = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args([
            "-map",
            "0:a:0",
            "-f",
            "f32le",
            "-c:a",
            "pcm_f32le",
            "-ar",
            &sr.to_string(),
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ffmpeg: {e}"))?;
    let mut out = child.stdout.take().expect("piped");
    // Reserve the probed length (+1 s) so the buffer isn't regrown and copied.
    let mut samples = Vec::with_capacity(((seconds + 1.0) * sr as f64) as usize * channels);
    let mut chunk = vec![0u8; 1 << 16];
    let mut carry = Vec::with_capacity(4);
    loop {
        let n = out
            .read(&mut chunk)
            .map_err(|e| format!("ffmpeg read: {e}"))?;
        if n == 0 {
            break;
        }
        carry.extend_from_slice(&chunk[..n]);
        let whole = carry.len() / 4 * 4;
        samples.extend(
            carry[..whole]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_le_bytes(*b)),
        );
        carry.drain(..whole);
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() {
        let mut err = String::new();
        let _ = child.stderr.take().map(|mut e| e.read_to_string(&mut err));
        return Err(format!("ffmpeg failed on {path}: {}", err.trim()));
    }
    samples.truncate(samples.len() / channels * channels);
    Ok((channels, samples))
}

fn generator(kind: &str, spec: &SourceSpec, sr: u32) -> Result<Buffer, String> {
    let channels = spec.channels.unwrap_or(2) as usize;
    let peak = db(spec.level_db.unwrap_or(-18.0)) as f32;
    let srf = sr as f64;
    let (frames, mut data) = match kind {
        // A 3 ms Hann-windowed 3 kHz burst on every beat, identical on every
        // channel: one click heard means in sync, a flam means not.
        "click" => {
            let period = (60.0 / spec.bpm.unwrap_or(120.0) * srf).round() as usize;
            let burst = (0.003 * srf) as usize;
            let mut d = vec![0f32; period * channels];
            for i in 0..burst {
                let w = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / burst as f64).cos();
                let x = (w * (2.0 * std::f64::consts::PI * 3000.0 * i as f64 / srf).sin()) as f32;
                d[i * channels..(i + 1) * channels].fill(x);
            }
            (period, d)
        }
        // 10 s of independent pink noise per channel (Kellett's economy filter).
        "pink" => {
            let frames = 10 * sr as usize;
            let mut d = vec![0f32; frames * channels];
            for c in 0..channels {
                let mut rng = Rng::new(0x9E37_79B9 ^ (c as u32 + 1).wrapping_mul(0x85EB_CA6B));
                let (mut b0, mut b1, mut b2) = (0f32, 0f32, 0f32);
                for i in 0..frames {
                    let w = rng.white();
                    b0 = 0.99765 * b0 + w * 0.099_046;
                    b1 = 0.96300 * b1 + w * 0.296_516_4;
                    b2 = 0.57000 * b2 + w * 1.052_691_3;
                    d[i * channels + c] = b0 + b1 + b2 + w * 0.1848;
                }
            }
            (frames, d)
        }
        _ => return Err(format!("unknown generator {kind:?}")),
    };
    let max = data.iter().fold(0f32, |m, x| m.max(x.abs())).max(1e-9);
    data.iter_mut().for_each(|x| *x *= peak / max);
    Ok(Buffer {
        channels,
        frames,
        looped: true,
        groups: pairs(kind, 0, channels),
        grid: None,
        data,
        live: None,
    })
}
