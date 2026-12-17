use cpal::traits::{DeviceTrait, HostTrait};
fn main() {
    let host = cpal::default_host();
    for d in host.devices().unwrap() {
        let name = spatial_engine::devices::device_name(&d);
        if !name.contains("Bose") {
            continue;
        }
        let outs: Vec<String> = d
            .supported_output_configs()
            .map(|it| {
                it.map(|c| {
                    format!(
                        "{}ch {:?} {}-{}Hz",
                        c.channels(),
                        c.sample_format(),
                        c.min_sample_rate(),
                        c.max_sample_rate()
                    )
                })
                .collect()
            })
            .unwrap_or_else(|e| vec![format!("err {e}")]);
        println!(
            "{name:?} supports_output={} id={:?} configs={outs:?}",
            d.supports_output(),
            d.id().map(|i| i.to_string())
        );
    }
    println!(
        "find_output: {}",
        spatial_engine::devices::find_output("Bose Mini II SoundLink").is_some()
    );
    match spatial_engine::stream::DeviceStream::open("Bose Mini II SoundLink", 44100) {
        Ok(s) => println!("open OK: {} ch (closing immediately, silent)", s.channels),
        Err(e) => println!("open error: {e}"),
    }
}
