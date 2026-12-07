#[cfg(any(all(windows, target_arch = "x86_64"), test))]
mod policy;
#[cfg(all(windows, target_arch = "x86_64"))]
mod windows;

fn main() -> std::process::ExitCode {
    #[cfg(all(windows, target_arch = "x86_64"))]
    let result = windows::run();
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    let result: Result<(), String> = Err("vsrnap requires x64 Windows.".into());

    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("vsrnap: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
