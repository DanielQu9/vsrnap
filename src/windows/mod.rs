mod gpu;
mod nvidia;

use crate::policy::{Action, Hysteresis};
use std::collections::HashSet;
use std::ffi::c_void;
use std::io;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

type Handle = *mut c_void;
type Result<T> = std::result::Result<T, String>;

const STOP_EVENT: &str = r"Global\vsrnap.stop";
const DEFAULT_ALLOWLIST: &str = "chrome.exe,msedge.exe,firefox.exe,brave.exe,opera.exe,opera_gx.exe,vlc.exe,mpv.exe,mpc-hc64.exe,mpc-be64.exe";
const HELP: &str = "\
Usage: vsrnap [--dry-run] [options]
       vsrnap --check | --stop | --help

  --high <percent>       Suspend at or above this load (default 80)
  --low <percent>        Restore at or below this load (default 50)
  --high-ms <ms>         Continuous high-load time (default 1000)
  --low-ms <ms>          Continuous low-load time (default 5000)
  --interval-ms <ms>     Sample interval, 100–5000 ms (default 500)
  --allowlist <a,b>      Replace default VSR executable names; '-' clears the list
  --dry-run              Print measurements and simulated transitions
  --check                Read and verify NVIDIA settings
  --stop                 Ask the running instance to restore and exit
";

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CloseHandle(handle: Handle) -> i32;
    fn CreateEventW(attributes: Handle, manual_reset: i32, initial_state: i32, name: *const u16)
        -> Handle;
    fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> Handle;
    fn SetEvent(event: Handle) -> i32;
    fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
    fn SetConsoleCtrlHandler(handler: extern "system" fn(u32) -> i32, add: i32) -> i32;
    fn GetLastError() -> u32;
}

struct OwnedHandle(Handle);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

fn last_error(operation: &str) -> String {
    format!("{operation}: {}", io::Error::last_os_error())
}

extern "system" fn interrupt(event: u32) -> i32 {
    if event <= 1 {
        INTERRUPTED.store(true, Ordering::Relaxed);
        return 1;
    }
    0
}

fn request_stop() -> Result<()> {
    let event = unsafe { OpenEventW(0x0002, 0, wide(STOP_EVENT).as_ptr()) }; // EVENT_MODIFY_STATE
    if event.is_null() {
        return Err(last_error("OpenEventW (vsrnap stop event)"));
    }
    let event = OwnedHandle(event);
    if unsafe { SetEvent(event.0) } == 0 {
        return Err(last_error("SetEvent"));
    }
    println!("Stop requested.");
    Ok(())
}

enum Command {
    Monitor(Options),
    Check,
    Stop,
    Help,
}

struct Options {
    dry_run: bool,
    high: f64,
    low: f64,
    high_ms: u64,
    low_ms: u64,
    interval_ms: u32,
    allowlist: HashSet<String>,
}

impl Options {
    fn parse() -> Result<Command> {
        let mut args = std::env::args().skip(1).peekable();
        for (flag, command) in [
            ("--help", Command::Help),
            ("-h", Command::Help),
            ("--check", Command::Check),
            ("--stop", Command::Stop),
        ] {
            if args.peek().is_some_and(|arg| arg == flag) {
                return if args.count() == 1 {
                    Ok(command)
                } else {
                    Err(format!("{flag} takes no additional arguments."))
                };
            }
        }

        let mut options = Self {
            dry_run: false,
            high: 80.0,
            low: 50.0,
            high_ms: 1_000,
            low_ms: 5_000,
            interval_ms: 500,
            allowlist: DEFAULT_ALLOWLIST.split(',').map(str::to_owned).collect(),
        };
        while let Some(flag) = args.next() {
            if flag == "--dry-run" {
                options.dry_run = true;
                continue;
            }
            match flag.as_str() {
                "--high" => options.high = number(&flag, args.next())?,
                "--low" => options.low = number(&flag, args.next())?,
                "--high-ms" => options.high_ms = number(&flag, args.next())?,
                "--low-ms" => options.low_ms = number(&flag, args.next())?,
                "--interval-ms" => options.interval_ms = number(&flag, args.next())?,
                "--allowlist" => {
                    let value = args.next().ok_or("--allowlist requires a value.")?;
                    options.allowlist.clear();
                    if value != "-" {
                        for name in value.split(',').map(str::trim) {
                            let name = name.to_lowercase();
                            if name.contains(['\\', '/', ':']) || !name.ends_with(".exe") || name.len() <= 4 {
                                return Err(format!("Expected an executable basename, got {name:?}."));
                            }
                            options.allowlist.insert(name);
                        }
                    }
                }
                _ => return Err(format!("Unknown argument {flag:?}. See --help.")),
            }
        }
        if !((0.0..=100.0).contains(&options.low)
            && (0.0..=100.0).contains(&options.high)
            && options.low < options.high)
        {
            return Err("Thresholds must satisfy 0 <= low < high <= 100.".into());
        }
        if !(100..=5000).contains(&options.interval_ms) {
            return Err("--interval-ms must be between 100 and 5000.".into());
        }
        Ok(Command::Monitor(options))
    }
}

fn number<T: std::str::FromStr>(flag: &str, value: Option<String>) -> Result<T> {
    value
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| format!("{flag} requires a numeric value."))
}

pub fn run() -> Result<()> {
    match Options::parse()? {
        Command::Help => {
            print!("{HELP}");
            Ok(())
        }
        Command::Stop => request_stop(),
        Command::Check => {
            let mut cpl = nvidia::NvCpl::open()?;
            let state = cpl.check()?;
            println!(
                "Verified VSR={}, auto GPU priority={}, RTX Video flags={:#010x}, registry adapter={}",
                state.quality, state.priority, state.flags, state.adapter
            );
            Ok(())
        }
        Command::Monitor(options) => monitor(options),
    }
}

fn monitor(options: Options) -> Result<()> {
    // All writing instances share one stop event. Dry runs use a private event.
    let stop_name = (!options.dry_run).then(|| wide(STOP_EVENT));
    let stop_name = stop_name.as_ref().map_or(null(), |name| name.as_ptr());
    let stop = unsafe { CreateEventW(null_mut(), 1, 0, stop_name) };
    let creation_status = unsafe { GetLastError() };
    if stop.is_null() {
        return Err(format!(
            "CreateEventW: {}",
            io::Error::from_raw_os_error(creation_status as i32)
        ));
    }
    let stop = OwnedHandle(stop);
    if !options.dry_run && creation_status == 183 {
        // ERROR_ALREADY_EXISTS
        return Err("An instance in this mode is already running.".into());
    }
    if unsafe { SetConsoleCtrlHandler(interrupt, 1) } == 0 {
        return Err(last_error("SetConsoleCtrlHandler"));
    }

    let mut cpl = if options.dry_run {
        None
    } else {
        let mut cpl = nvidia::NvCpl::open()?;
        cpl.check()?;
        Some(cpl)
    };
    let mut gpu = gpu::Monitor::open(options.allowlist)?;
    let mut policy = Hysteresis::new(
        options.high,
        options.low,
        Duration::from_millis(options.high_ms),
        Duration::from_millis(options.low_ms),
        Duration::from_millis(options.interval_ms.into()),
    );
    let mut saved_quality = None;
    println!(
        "Monitoring NVIDIA GPU load. Suspend at {}% for {} ms, restore at {}% for {} ms.",
        options.high, options.high_ms, options.low, options.low_ms
    );

    let result = (|| {
        let mut last_sample_error = None;
        loop {
            match unsafe { WaitForSingleObject(stop.0, options.interval_ms) } {
                0 => return Ok(()), // WAIT_OBJECT_0
                258 => {}          // WAIT_TIMEOUT
                _ => return Err(last_error("WaitForSingleObject")),
            }
            if INTERRUPTED.load(Ordering::Relaxed) {
                return Ok(());
            }

            let load = match gpu.sample() {
                Ok(load) => {
                    if last_sample_error.take().is_some() {
                        eprintln!("GPU sampling resumed.");
                    }
                    load
                }
                Err(error) => {
                    policy.reset();
                    if last_sample_error.as_ref() != Some(&error) {
                        eprintln!("GPU sample unavailable: {error}");
                        last_sample_error = Some(error);
                    }
                    continue;
                }
            };
            if options.dry_run {
                println!("Non-allowlisted NVIDIA GPU load {:.1}%", load);
            }
            match policy.sample(Instant::now(), load, saved_quality.is_some()) {
                Some(Action::Suspend) => {
                    if let Some(cpl) = cpl.as_mut() {
                        let state = cpl.check()?;
                        if state.quality != 0 {
                            // Retain recovery information even if the write succeeds but readback fails.
                            saved_quality = Some(state.quality);
                            cpl.set_quality(0)?;
                            println!("VSR suspended at {load:.1}% GPU load (saved {}).", state.quality);
                        }
                    } else {
                        saved_quality = Some(5);
                        println!("Dry run: would suspend VSR.");
                    }
                }
                Some(Action::Restore) => restore(cpl.as_mut(), &mut saved_quality)?,
                None => {}
            }
        }
    })();

    let mut cleanup = restore(cpl.as_mut(), &mut saved_quality);
    // A stop can arrive just after a verified live write, before the registry reflects it.
    for _ in 0..3 {
        if cleanup.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
        cleanup = restore(cpl.as_mut(), &mut saved_quality);
    }
    match (result, cleanup) {
        (Err(error), Err(cleanup)) => Err(format!("{error}\nVSR restore also failed: {cleanup}")),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Ok(()), Ok(())) => Ok(()),
    }
}

fn restore(cpl: Option<&mut nvidia::NvCpl>, saved_quality: &mut Option<u32>) -> Result<()> {
    if let Some(quality) = *saved_quality {
        if let Some(cpl) = cpl {
            if cpl.check()?.quality == 0 {
                cpl.set_quality(quality)?;
                println!("VSR restored to {quality}.");
            } else {
                println!("VSR is already enabled. Keeping the current setting.");
            }
        } else {
            println!("Dry run: would restore VSR.");
        }
        *saved_quality = None;
    }
    Ok(())
}
