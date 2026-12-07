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
const WRITER_EVENT: &str = r"Global\vsrnap.writer";
const ERROR_ALREADY_EXISTS: u32 = 183;
const WRITER_BUSY: &str =
    "Another vsrnap instance is controlling VSR. Stop the monitor with --stop or wait for the other --set-vsr command to finish.";
const DEFAULT_ALLOWLIST: &str = "chrome.exe,msedge.exe,firefox.exe,brave.exe,opera.exe,opera_gx.exe,vlc.exe,mpv.exe,mpc-hc64.exe,mpc-be64.exe";
const HELP: &str = "\
Usage: vsrnap [--dry-run] [options]
       vsrnap --check | --stop | --help
       vsrnap --set-vsr <off|1|2|3|4|auto>
       vsrnap --completions powershell

  --high <percent>       Suspend at or above this load (default 80)
  --low <percent>        Restore at or below this load (default 50)
  --high-ms <ms>         Continuous high-load time (default 1000)
  --low-ms <ms>          Continuous low-load time (default 5000)
  --interval-ms <ms>     Sample interval, 100–5000 ms (default 500)
  --allowlist <a,b>      Replace default VSR executable names; '-' clears the list
  --dry-run              Print measurements and simulated transitions
  --check                Read and verify NVIDIA settings
  --stop                 Ask the running instance to restore and exit
  --set-vsr <mode>       Apply a VSR setting once and exit
  --completions powershell
                         Print the PowerShell tab-completion script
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

fn create_exclusive_event(name: Option<&str>, busy: &str) -> Result<OwnedHandle> {
    let name = name.map(wide);
    let name_ptr = name.as_ref().map_or(null(), |name| name.as_ptr());
    let event = unsafe { CreateEventW(null_mut(), 1, 0, name_ptr) };
    let status = unsafe { GetLastError() };
    if event.is_null() {
        return Err(format!(
            "CreateEventW: {}",
            io::Error::from_raw_os_error(status as i32)
        ));
    }
    let event = OwnedHandle(event);
    if name.is_some() && status == ERROR_ALREADY_EXISTS {
        return Err(busy.into());
    }
    Ok(event)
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
    SetVsr(u32),
    PowerShellCompletions,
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
    fn parse(args: impl Iterator<Item = String>) -> Result<Command> {
        let mut args = args.peekable();
        if args.peek().is_some_and(|arg| arg == "--completions") {
            args.next();
            return if args.next().as_deref() == Some("powershell") && args.next().is_none() {
                Ok(Command::PowerShellCompletions)
            } else {
                Err("Usage: vsrnap --completions powershell".into())
            };
        }

        if args.peek().is_some_and(|arg| arg == "--set-vsr") {
            args.next();
            let quality = match args.next().as_deref() {
                Some("off") => 0,
                Some("1") => 1,
                Some("2") => 2,
                Some("3") => 3,
                Some("4") => 4,
                Some("auto") => 5,
                _ => return Err("--set-vsr requires one of: off, 1, 2, 3, 4, auto.".into()),
            };
            if args.next().is_some() {
                return Err("--set-vsr takes exactly one argument.".into());
            }
            return Ok(Command::SetVsr(quality));
        }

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
    match Options::parse(std::env::args().skip(1))? {
        Command::Help => {
            print!("{HELP}");
            Ok(())
        }
        Command::PowerShellCompletions => {
            print!("{}", include_str!("completions.ps1"));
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
        Command::SetVsr(quality) => set_vsr(quality),
        Command::Monitor(options) => monitor(options),
    }
}

fn set_vsr(quality: u32) -> Result<()> {
    let _writer = create_exclusive_event(Some(WRITER_EVENT), WRITER_BUSY)?;
    let mut cpl = nvidia::NvCpl::open()?;
    if cpl.check()?.quality != quality {
        cpl.set_quality(quality)?;
    }
    println!("VSR={quality}");
    Ok(())
}

fn monitor(options: Options) -> Result<()> {
    // Keep the writer event alive through restoration. Dry runs only need a private stop event.
    let _writer = (!options.dry_run)
        .then(|| create_exclusive_event(Some(WRITER_EVENT), WRITER_BUSY))
        .transpose()?;
    let stop = create_exclusive_event(
        (!options.dry_run).then_some(STOP_EVENT),
        "An instance in this mode is already running.",
    )?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completions_accepts_only_powershell_as_a_standalone_command() {
        let args = ["--completions", "powershell"].into_iter().map(str::to_owned);
        assert!(matches!(
            Options::parse(args),
            Ok(Command::PowerShellCompletions)
        ));

        for args in [
            &["--completions"][..],
            &["--completions", "bash"],
            &["--completions", "powershell", "--dry-run"],
            &["--dry-run", "--completions", "powershell"],
        ] {
            assert!(Options::parse(args.iter().map(|arg| (*arg).to_owned())).is_err());
        }
    }

    #[test]
    fn set_vsr_parses_all_supported_modes() {
        for (mode, expected) in [("off", 0), ("1", 1), ("2", 2), ("3", 3), ("4", 4), ("auto", 5)] {
            let args = ["--set-vsr", mode].into_iter().map(str::to_owned);
            assert!(matches!(Options::parse(args), Ok(Command::SetVsr(quality)) if quality == expected));
        }
    }

    #[test]
    fn set_vsr_rejects_invalid_or_combined_arguments() {
        for args in [
            &["--set-vsr"][..],
            &["--set-vsr", "5"],
            &["--set-vsr", "off", "--dry-run"],
            &["--dry-run", "--set-vsr", "4"],
        ] {
            assert!(Options::parse(args.iter().map(|arg| (*arg).to_owned())).is_err());
        }
    }

    #[test]
    fn exclusive_event_can_be_reacquired_after_the_writer_exits() {
        let name = format!(r"Local\vsrnap.test.writer.{}", std::process::id());
        let writer = create_exclusive_event(Some(&name), WRITER_BUSY).unwrap();
        assert!(matches!(
            create_exclusive_event(Some(&name), WRITER_BUSY),
            Err(error) if error == WRITER_BUSY
        ));
        drop(writer);
        assert!(create_exclusive_event(Some(&name), WRITER_BUSY).is_ok());
    }
}
