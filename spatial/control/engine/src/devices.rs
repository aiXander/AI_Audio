//! Device discovery: `cpal` for names and channel counts, CoreAudio's
//! transport type for the kind (`cpal` does not expose it).
//!
//! Devices are matched by exact name, never by index (indices shift as
//! Bluetooth speakers come and go) and never by "default device": the system
//! default is often a real speaker.

use cpal::traits::{DeviceTrait, HostTrait};
use serde::Serialize;

#[derive(Serialize, Clone, Debug)]
pub struct DeviceInfo {
    pub name: String,
    pub kind: String,
    pub output_channels: u16,
    pub input_channels: u16,
    pub default_sample_rate: Option<u32>,
    /// The device's own output volume in macOS, 0–1 (a Bluetooth speaker's
    /// is its hardware volume); `None` when it has none.
    pub volume: Option<f32>,
}

/// The name, else the id; never cpal's `Display`, which panics on a device
/// whose description can't be read (a half-torn-down aggregate).
pub fn device_name(d: &cpal::Device) -> String {
    d.description()
        .map(|x| x.name().to_string())
        .or_else(|_| d.id().map(|i| i.to_string()))
        .unwrap_or_else(|_| "unknown device".into())
}

fn max_channels<I: Iterator<Item = cpal::SupportedStreamConfigRange>>(
    it: Result<I, cpal::Error>,
) -> u16 {
    it.map(|it| it.map(|c| c.channels()).max().unwrap_or(0))
        .unwrap_or(0)
}

/// A fresh enumeration. `cpal::default_host()` is rebuilt on every call, and
/// on CoreAudio `devices()` queries the hardware list live.
pub fn list() -> Vec<DeviceInfo> {
    let host = cpal::default_host();
    let kinds = transport_kinds();
    let Ok(devs) = host.devices() else {
        return vec![];
    };
    devs.map(|d| {
        let name = device_name(&d);
        let kind = kinds
            .iter()
            .find(|(n, _)| *n == name)
            .map_or("unknown", |(_, k)| k)
            .to_string();
        let output_channels = max_channels(d.supported_output_configs());
        let input_channels = max_channels(d.supported_input_configs());
        let default_sample_rate = d
            .default_output_config()
            .or_else(|_| d.default_input_config())
            .ok()
            .map(|c| c.sample_rate());
        let volume = (output_channels > 0).then(|| volume(&name)).flatten();
        DeviceInfo {
            name,
            kind,
            output_channels,
            input_channels,
            default_sample_rate,
            volume,
        }
    })
    .collect()
}

/// The output device with exactly this name.
pub fn find_output(name: &str) -> Option<cpal::Device> {
    cpal::default_host()
        .output_devices()
        .ok()?
        .find(|d| device_name(d) == name)
}

/// The input device with exactly this name.
pub fn find_input(name: &str) -> Option<cpal::Device> {
    cpal::default_host()
        .input_devices()
        .ok()?
        .find(|d| device_name(d) == name)
}

/// The device is muted in macOS (Audio MIDI Setup), input or output side:
/// a muted loopback (BlackHole) passes only silence.
#[cfg(target_os = "macos")]
pub fn muted(name: &str) -> bool {
    coreaudio::muted(name)
}

#[cfg(not(target_os = "macos"))]
pub fn muted(_name: &str) -> bool {
    false
}

/// The output volume macOS keeps for this device, 0–1.
#[cfg(target_os = "macos")]
pub fn volume(name: &str) -> Option<f32> {
    coreaudio::volume(name)
}

/// Set it (every channel alike); false when the device has no settable volume.
#[cfg(target_os = "macos")]
pub fn set_volume(name: &str, v: f32) -> bool {
    coreaudio::set_volume(name, v.clamp(0.0, 1.0))
}

/// Whether CoreAudio lists a device with this name now (cheap: no stream probing).
#[cfg(target_os = "macos")]
pub fn present(name: &str) -> bool {
    coreaudio::devices().iter().any(|(n, _)| n == name)
}

#[cfg(not(target_os = "macos"))]
pub fn volume(_name: &str) -> Option<f32> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn set_volume(_name: &str, _v: f32) -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub fn present(name: &str) -> bool {
    list().iter().any(|d| d.name == name)
}

/// (device name, kind) for every CoreAudio device.
#[cfg(target_os = "macos")]
fn transport_kinds() -> Vec<(String, &'static str)> {
    coreaudio::devices()
        .into_iter()
        .map(|(name, transport)| (name, coreaudio::kind(transport)))
        .collect()
}

#[cfg(not(target_os = "macos"))]
fn transport_kinds() -> Vec<(String, &'static str)> {
    vec![]
}

#[cfg(target_os = "macos")]
mod coreaudio {
    //! Property queries, plus the volume setter; the framework is linked by cpal already.
    use std::ffi::c_void;

    #[repr(C)]
    struct Address {
        selector: u32,
        scope: u32,
        element: u32,
    }

    #[link(name = "CoreAudio", kind = "framework")]
    unsafe extern "C" {
        fn AudioObjectGetPropertyDataSize(
            id: u32,
            addr: *const Address,
            qs: u32,
            q: *const c_void,
            size: *mut u32,
        ) -> i32;
        fn AudioObjectGetPropertyData(
            id: u32,
            addr: *const Address,
            qs: u32,
            q: *const c_void,
            size: *mut u32,
            out: *mut c_void,
        ) -> i32;
        fn AudioObjectSetPropertyData(
            id: u32,
            addr: *const Address,
            qs: u32,
            q: *const c_void,
            size: u32,
            data: *const c_void,
        ) -> i32;
        fn AudioObjectIsPropertySettable(id: u32, addr: *const Address, out: *mut u8) -> i32;
    }

    const fn fourcc(s: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*s)
    }
    const SYSTEM_OBJECT: u32 = 1;
    const GLOBAL: u32 = fourcc(b"glob");
    const DEVICES: u32 = fourcc(b"dev#");
    /// kAudioDevicePropertyDeviceName: a C string (deprecated, but needs no
    /// CoreFoundation); the same name cpal reports.
    const NAME: u32 = fourcc(b"name");
    const TRANSPORT: u32 = fourcc(b"tran");
    const MUTE: u32 = fourcc(b"mute");
    const INPUT: u32 = fourcc(b"inpt");
    const OUTPUT: u32 = fourcc(b"outp");
    /// kAudioDevicePropertyVolumeScalar: f32 0–1, per element (0 = master,
    /// 1/2 = left/right; Bluetooth speakers have only 1 and 2).
    const VOLUME: u32 = fourcc(b"volm");

    fn vol_addr(element: u32) -> Address {
        Address {
            selector: VOLUME,
            scope: OUTPUT,
            element,
        }
    }

    fn read_f32(id: u32, a: &Address) -> Option<f32> {
        let (mut v, mut n) = (0f32, 4u32);
        // SAFETY: valid address struct; out points at an f32 and n says so.
        let st = unsafe {
            AudioObjectGetPropertyData(
                id,
                a,
                0,
                std::ptr::null(),
                &mut n,
                (&mut v as *mut f32).cast(),
            )
        };
        (st == 0).then_some(v)
    }

    /// The mean volume of the first device with this name that has one (a
    /// Bluetooth speaker's input twin shares its name and has none).
    pub fn volume(name: &str) -> Option<f32> {
        ids_named()
            .into_iter()
            .filter(|(_, n)| n == name)
            .find_map(|(id, _)| {
                let v: Vec<f32> = (0..3).filter_map(|e| read_f32(id, &vol_addr(e))).collect();
                (!v.is_empty()).then(|| v.iter().sum::<f32>() / v.len() as f32)
            })
    }

    pub fn set_volume(name: &str, v: f32) -> bool {
        let mut any = false;
        for (id, _) in ids_named().into_iter().filter(|(_, n)| n == name) {
            for e in 0..3 {
                let a = vol_addr(e);
                let mut settable = 0u8;
                // SAFETY: valid address struct and out pointers; size matches the f32.
                unsafe {
                    if AudioObjectIsPropertySettable(id, &a, &mut settable) == 0
                        && settable != 0
                        && AudioObjectSetPropertyData(
                            id,
                            &a,
                            0,
                            std::ptr::null(),
                            4,
                            (&v as *const f32).cast(),
                        ) == 0
                    {
                        any = true;
                    }
                }
            }
        }
        any
    }

    fn addr(selector: u32) -> Address {
        Address {
            selector,
            scope: GLOBAL,
            element: 0,
        }
    }

    /// A u32 property of `id`, if it has it.
    fn read_u32(id: u32, a: &Address) -> Option<u32> {
        let (mut v, mut n) = (0u32, 4u32);
        // SAFETY: valid address struct; out points at a u32 and n says so.
        let st = unsafe {
            AudioObjectGetPropertyData(
                id,
                a,
                0,
                std::ptr::null(),
                &mut n,
                (&mut v as *mut u32).cast(),
            )
        };
        (st == 0).then_some(v)
    }

    pub fn muted(name: &str) -> bool {
        ids_named()
            .into_iter()
            .filter(|(_, n)| n == name)
            .any(|(id, _)| {
                [INPUT, OUTPUT].into_iter().any(|scope| {
                    let a = Address {
                        selector: MUTE,
                        scope,
                        element: 0,
                    };
                    read_u32(id, &a) == Some(1)
                })
            })
    }

    pub fn devices() -> Vec<(String, u32)> {
        ids_named()
            .into_iter()
            .map(|(id, name)| (name, read_u32(id, &addr(TRANSPORT)).unwrap_or(0)))
            .collect()
    }

    /// (CoreAudio id, name) of every device.
    fn ids_named() -> Vec<(u32, String)> {
        let mut size = 0u32;
        // SAFETY: valid address struct and out pointer; sizes come from CoreAudio.
        unsafe {
            if AudioObjectGetPropertyDataSize(
                SYSTEM_OBJECT,
                &addr(DEVICES),
                0,
                std::ptr::null(),
                &mut size,
            ) != 0
            {
                return vec![];
            }
            let mut ids = vec![0u32; size as usize / 4];
            if AudioObjectGetPropertyData(
                SYSTEM_OBJECT,
                &addr(DEVICES),
                0,
                std::ptr::null(),
                &mut size,
                ids.as_mut_ptr().cast(),
            ) != 0
            {
                return vec![];
            }
            ids.truncate(size as usize / 4);
            ids.into_iter()
                .filter_map(|id| {
                    let mut buf = [0u8; 256];
                    let mut n = buf.len() as u32;
                    if AudioObjectGetPropertyData(
                        id,
                        &addr(NAME),
                        0,
                        std::ptr::null(),
                        &mut n,
                        buf.as_mut_ptr().cast(),
                    ) != 0
                    {
                        return None;
                    }
                    let name = std::ffi::CStr::from_bytes_until_nul(&buf)
                        .ok()?
                        .to_string_lossy()
                        .into_owned();
                    Some((id, name))
                })
                .collect()
        }
    }

    pub fn kind(transport: u32) -> &'static str {
        match &transport.to_be_bytes() {
            b"blue" | b"blea" => "bluetooth",
            b"bltn" => "builtin",
            b"virt" => "virtual",
            b"grup" | b"agrp" => "aggregate",
            b"usb " | b"hdmi" | b"dprt" | b"thun" | b"fwir" | b"pci " | b"avb " => "wired",
            _ => "unknown",
        }
    }
}
