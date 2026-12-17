//! Throwaway: raw callback timing of one output device, writing silence.
use cpal::traits::{DeviceTrait, StreamTrait};
use std::sync::{Arc, Mutex};
fn main() {
    let name = std::env::args().nth(1).expect("device name");
    let bufsize: u32 = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(2048);
    let dev = spatial_engine::devices::find_output(&name).expect("device");
    let range: Vec<_> = dev
        .supported_output_configs()
        .unwrap()
        .map(|c| format!("{:?}", c.buffer_size()))
        .collect();
    println!("buffer ranges: {range:?}");
    let log = Arc::new(Mutex::new(Vec::<(i64, i64, usize, i64)>::new()));
    let l2 = log.clone();
    let cfg = cpal::StreamConfig {
        channels: 2,
        sample_rate: 44100,
        buffer_size: cpal::BufferSize::Fixed(bufsize),
    };
    let s = dev
        .build_output_stream::<f32, _, _>(
            cfg,
            move |d: &mut [f32], info: &cpal::OutputCallbackInfo| {
                d.fill(0.0);
                let t = info.timestamp();
                l2.lock().unwrap().push((
                    t.callback.as_nanos() as i64,
                    t.playback.as_nanos() as i64,
                    d.len() / 2,
                    spatial_engine::clock::now_ns(),
                ));
            },
            |e| eprintln!("err {e}"),
            None,
        )
        .expect("open");
    s.play().unwrap();
    std::thread::sleep(std::time::Duration::from_secs(6));
    drop(s);
    let v = log.lock().unwrap();
    let v = &v[v.len() / 4..]; // skip startup
    let n = v.len();
    let frames: Vec<usize> = v.iter().map(|x| x.2).collect();
    let dcb: Vec<f64> = v
        .windows(2)
        .map(|w| (w[1].0 - w[0].0) as f64 / 1e6)
        .collect();
    let dnow: Vec<f64> = v
        .windows(2)
        .map(|w| (w[1].3 - w[0].3) as f64 / 1e6)
        .collect();
    let lat: Vec<f64> = v.iter().map(|x| (x.1 - x.0) as f64 / 1e6).collect();
    let st = |x: &[f64]| {
        let m = x.iter().sum::<f64>() / x.len() as f64;
        let mn = x.iter().cloned().fold(f64::MAX, f64::min);
        let mx = x.iter().cloned().fold(f64::MIN, f64::max);
        format!("mean {m:.2} min {mn:.2} max {mx:.2} ms")
    };
    println!(
        "{n} callbacks; frames per callback: min {} max {}",
        frames.iter().min().unwrap(),
        frames.iter().max().unwrap()
    );
    println!("interval by host timestamp: {}", st(&dcb));
    println!("interval by entry clock:    {}", st(&dnow));
    println!("playback - callback:        {}", st(&lat));
    let total: usize = frames.iter().sum();
    let span = (v[n - 1].0 - v[0].0) as f64 / 1e9;
    println!(
        "frames/s by host timestamp: {:.1}",
        (total - frames[n - 1]) as f64 / span
    );
    println!(
        "first 12 intervals (ms): {:?}",
        dcb.iter()
            .take(12)
            .map(|x| (x * 10.0).round() / 10.0)
            .collect::<Vec<_>>()
    );
}
