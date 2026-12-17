//! Bluetooth: the rig's paired speakers connect themselves, so nobody opens
//! macOS's Bluetooth menu. [`watch`] runs every few seconds: an enabled
//! output whose stream is missing or lost gets its stream reopened once macOS
//! lists the device again, and, while it doesn't, its paired speaker is asked
//! to connect (with backoff: paging a speaker that is off occupies the radio
//! the other speakers stream on). The page's Connect calls [`Bluetooth::connect`].
//!
//! IOBluetooth runs in `bt/spatial-bt` (Swift), built here with swiftc and
//! spawned as its own responsible process: macOS kills a process that touches
//! Bluetooth when its responsible app (the terminal running this server)
//! declares no Bluetooth use, and the helper carries that declaration itself.

use crate::app::App;
use serde::{Deserialize, Serialize};
use spatial_engine::{Command, devices};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Paired {
    pub address: String,
    pub name: String,
    pub connected: bool,
    /// speaker, headphones, headset or audio.
    pub kind: String,
}

/// Auto-connect backoff per speaker: 10 s, doubling, at most 5 min.
const FIRST_RETRY: Duration = Duration::from_secs(10);
const MAX_RETRY: Duration = Duration::from_secs(300);

#[derive(Default)]
pub struct Bluetooth {
    /// The built helper; `None` while it builds or when swiftc failed.
    exe: Mutex<Option<PathBuf>>,
    /// address → "connecting" or "failed: …", for the page.
    state: Mutex<HashMap<String, String>>,
    /// address → (next auto attempt, current backoff).
    next: Mutex<HashMap<String, (Instant, Duration)>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Bluetooth {
    /// Build `target/spatial-bt` when it is missing or older than its source
    /// (a few seconds of swiftc); blocking.
    pub fn build(&self, control: &Path) {
        let (src, plist) = (
            control.join("bt/spatial-bt.swift"),
            control.join("bt/Info.plist"),
        );
        let out = control.join("target/spatial-bt");
        let mtime = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        let fresh = mtime(&out).is_some_and(|o| Some(o) >= mtime(&src) && Some(o) >= mtime(&plist));
        if !fresh {
            let sect = ["-sectcreate", "__TEXT", "__info_plist"];
            let mut cmd = std::process::Command::new("swiftc");
            cmd.arg("-O").arg(&src).arg("-o").arg(&out);
            for a in sect {
                cmd.args(["-Xlinker", a]);
            }
            cmd.arg("-Xlinker").arg(&plist);
            match cmd.status() {
                Ok(s) if s.success() => {}
                r => {
                    eprintln!("bluetooth off: building {} failed ({r:?})", out.display());
                    return;
                }
            }
        }
        *lock(&self.exe) = Some(out);
    }

    pub fn ready(&self) -> bool {
        lock(&self.exe).is_some()
    }

    fn run(&self, args: &[&str]) -> Result<String, String> {
        let exe = lock(&self.exe)
            .clone()
            .ok_or("the Bluetooth helper isn't built (swiftc missing?)")?;
        spawn_disclaimed(&exe, args)
    }

    /// Paired audio devices (speakers, headphones, headsets).
    pub fn paired(&self) -> Result<Vec<Paired>, String> {
        let out = self.run(&["list"])?;
        serde_json::from_str(out.trim()).map_err(|e| format!("spatial-bt list: {e}: {out:?}"))
    }

    /// Connect one paired device (blocks until macOS connects it or gives up,
    /// a few seconds). Its audio device appears in CoreAudio shortly after.
    pub fn connect(&self, address: &str) -> Result<(), String> {
        lock(&self.state).insert(address.into(), "connecting".into());
        let res = self.run(&["connect", address]).and_then(|out| {
            let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap_or_default();
            if v["ok"].as_bool() == Some(true) {
                Ok(())
            } else {
                Err(v["error"].as_str().unwrap_or("connect failed").to_string())
            }
        });
        match &res {
            Ok(()) => {
                lock(&self.state).remove(address);
                lock(&self.next).remove(address);
            }
            Err(e) => {
                lock(&self.state).insert(address.into(), format!("failed: {e}"));
            }
        }
        res
    }

    /// The paired list with each device's connect state, for the page.
    pub fn list_json(&self) -> serde_json::Value {
        let state = lock(&self.state).clone();
        match self.paired() {
            Ok(list) => serde_json::json!({
                "ready": true,
                "devices": list.into_iter().map(|p| {
                    let mut v = serde_json::to_value(&p).unwrap_or_default();
                    v["state"] = state.get(&p.address).cloned().into();
                    v
                }).collect::<Vec<_>>(),
            }),
            Err(e) => serde_json::json!({"ready": false, "error": e, "devices": []}),
        }
    }

    /// Whether an automatic attempt on this speaker is due; books the next.
    fn due(&self, address: &str) -> bool {
        let now = Instant::now();
        let mut next = lock(&self.next);
        let (at, wait) = next.get(address).copied().unwrap_or((now, FIRST_RETRY / 2));
        if now < at {
            return false;
        }
        let wait = (wait * 2).min(MAX_RETRY);
        next.insert(address.into(), (now + wait, wait));
        true
    }
}

/// Every 3 s: reopen the streams of devices macOS lists again, and connect
/// the paired speakers of enabled outputs that are still missing.
pub fn watch(app: &App) {
    loop {
        std::thread::sleep(Duration::from_secs(3));
        tick(app);
    }
}

fn tick(app: &App) {
    let doc = app.doc();
    let status: HashMap<String, String> = lock(&app.telemetry)
        .outputs
        .iter()
        .map(|(n, t)| (n.clone(), t.status.clone()))
        .collect();
    let mut needy: Vec<String> = vec![];
    for (name, o) in doc["rig"]["outputs"].as_object().into_iter().flatten() {
        let st = status.get(name).map_or("", String::as_str);
        if o["enabled"] != false
            && (st.starts_with("missing") || st.starts_with("lost"))
            && let Some(d) = o["device"].as_str()
            && !needy.iter().any(|n| n == d)
        {
            needy.push(d.into());
        }
    }
    if needy.is_empty() {
        return;
    }
    let (back, gone): (Vec<_>, Vec<_>) = needy.into_iter().partition(|d| devices::present(d));
    if !back.is_empty() {
        let _ = app.engine.command(Command::Rescan);
    }
    if gone.is_empty() || !app.bt.ready() {
        return;
    }
    let Ok(paired) = app.bt.paired() else { return };
    for d in gone {
        if let Some(p) = paired.iter().find(|p| p.name == d && !p.connected)
            && app.bt.due(&p.address)
        {
            match app.bt.connect(&p.address) {
                Ok(()) => {
                    println!("bluetooth: connected {d}");
                    wait_listed(&d);
                    let _ = app.engine.command(Command::Rescan);
                }
                Err(e) => println!("bluetooth: {d}: {e}"),
            }
        }
    }
}

/// After a connect: until macOS lists the speaker's audio device (≤ 6 s).
pub fn wait_listed(name: &str) {
    for _ in 0..30 {
        if devices::present(name) {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Run `exe args…` as its own responsible process and return its stdout.
/// `responsibility_spawnattrs_setdisclaim` is the libSystem call LLDB and
/// Chromium use for the same reason (see the module header).
fn spawn_disclaimed(exe: &Path, args: &[&str]) -> Result<String, String> {
    use std::ffi::CString;
    use std::io::Read;
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;
    unsafe extern "C" {
        fn responsibility_spawnattrs_setdisclaim(
            attr: *mut libc::posix_spawnattr_t,
            disclaim: libc::c_int,
        ) -> libc::c_int;
        static environ: *const *mut libc::c_char;
    }
    let path = CString::new(exe.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let mut owned = vec![path.clone()];
    for a in args {
        owned.push(CString::new(*a).map_err(|e| e.to_string())?);
    }
    let mut argv: Vec<*mut libc::c_char> = owned.iter().map(|c| c.as_ptr().cast_mut()).collect();
    argv.push(std::ptr::null_mut());
    // SAFETY: every pointer handed to libc outlives the call (owned, argv,
    // the attr/action structs); the read end is owned by the File below.
    unsafe {
        let mut fds = [0; 2];
        if libc::pipe(fds.as_mut_ptr()) != 0 {
            return Err("pipe failed".into());
        }
        // Not inherited by other children spawned meanwhile (dup2 onto 1 clears it).
        for fd in fds {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
        let mut fa: libc::posix_spawn_file_actions_t = std::mem::zeroed();
        libc::posix_spawn_file_actions_init(&mut fa);
        libc::posix_spawn_file_actions_adddup2(&mut fa, fds[1], 1);
        let mut at: libc::posix_spawnattr_t = std::mem::zeroed();
        libc::posix_spawnattr_init(&mut at);
        responsibility_spawnattrs_setdisclaim(&mut at, 1);
        let mut pid = 0;
        let r = libc::posix_spawn(&mut pid, path.as_ptr(), &fa, &at, argv.as_ptr(), environ);
        libc::posix_spawn_file_actions_destroy(&mut fa);
        libc::posix_spawnattr_destroy(&mut at);
        libc::close(fds[1]);
        let mut f = std::fs::File::from_raw_fd(fds[0]);
        if r != 0 {
            return Err(format!("spawn {}: errno {r}", exe.display()));
        }
        let mut out = String::new();
        let _ = f.read_to_string(&mut out);
        let mut status = 0;
        libc::waitpid(pid, &mut status, 0);
        Ok(out)
    }
}
