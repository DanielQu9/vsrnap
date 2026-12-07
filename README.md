# vsrnap

[Traditional Chinese README](README.zh-TW.md)

vsrnap is a Windows background utility that pauses NVIDIA RTX Video Super Resolution (VSR) when applications outside its allowlist sustain high GPU load. When the load drops, it restores the previous quality level or Auto mode. Changes take effect through NVIDIA App's DLL without restarting the display driver.

## Acknowledgments

**Thanks to Alex-D-Green and the VsrSwitcher contributors.** vsrnap references VsrSwitcher.Core for its integration with NVIDIA's driver settings through `NvCpl.dll`, specifically the exported function signatures and RTX Video setting IDs and values. VsrSwitcher is available under the MIT License. [VsrSwitcher.Core source](https://github.com/Alex-D-Green/VsrSwitcher/tree/95d3b49060c06becf7b15f435eb268eb607d9aeb/VsrSwitcher.Core) · [VsrSwitcher MIT License](https://github.com/Alex-D-Green/VsrSwitcher/blob/95d3b49060c06becf7b15f435eb268eb607d9aeb/LICENSE)

## Installation and usage

Requirements include x64 Windows 10 or 11, an NVIDIA GPU that supports VSR, NVIDIA App, and a Rust toolchain that supports the 2024 edition. Run vsrnap within your signed-in Windows session.

Install vsrnap from crates.io with Cargo.

~~~powershell
cargo install vsrnap --locked
~~~

Then verify the NVIDIA settings and GPU sampling.

~~~powershell
vsrnap --check
vsrnap --dry-run
~~~

You can also build from source.

~~~powershell
cargo build --release
.\target\release\vsrnap.exe --check
.\target\release\vsrnap.exe --dry-run
~~~

`--check` reads three RTX Video settings and verifies them against the Windows Registry. `--dry-run` prints GPU samples and simulates transitions starting with VSR assumed to be enabled. Both modes leave NVIDIA settings untouched.

Enable VSR in NVIDIA App, then run `vsrnap` to start monitoring. If VSR is already off, vsrnap leaves it off. For a build from source, run `.\target\release\vsrnap.exe`.

To run the installed executable in the background and write logs to the current directory, use PowerShell.

~~~powershell
$vsrnap = (Get-Command vsrnap.exe -CommandType Application).Source
Start-Process -FilePath $vsrnap -WindowStyle Hidden -RedirectStandardOutput .\vsrnap.log -RedirectStandardError .\vsrnap-errors.log
~~~

Run `& $vsrnap --stop` to ask the background process to restore VSR if it suspended it and then exit. For a foreground process, press Ctrl+C.

## PowerShell tab completion

After installing vsrnap, run this line to enable completion in the current PowerShell session. Add the same line to `$PROFILE` to enable it in future sessions.

~~~powershell
. ([scriptblock]::Create((vsrnap --completions powershell | Out-String)))
~~~

Type `vsrnap --se` and press Tab to complete `--set-vsr`. Press Tab after `vsrnap --set-vsr ` to cycle through the available modes.

## Direct VSR control

Use `--set-vsr` when an external program decides when to enable or disable VSR. Each call applies one setting and exits.

~~~powershell
vsrnap --set-vsr off
vsrnap --set-vsr 4
vsrnap --set-vsr auto
~~~

Valid modes are `off`, `1` through `4`, and `auto`. On success, the command exits with code 0 and prints `VSR=<value>` to stdout, where `0` is off and `5` is Auto. Errors use a nonzero exit code and stderr. To restore the user's previous quality, read it first with `vsrnap --check` and save it in the external program.

Run these commands in the signed-in Windows session. If vsrnap is already monitoring, request a stop with `vsrnap --stop` and wait for that process to exit before setting a mode. Only one vsrnap process can control VSR at a time.

## GPU load and thresholds

vsrnap reads per-process GPU utilization from the Windows GPU Engine counters and uses DXGI adapter LUIDs to identify NVIDIA GPUs. It sums utilization from applications outside the allowlist for each engine and uses the busiest engine's percentage. [Microsoft's GPU utilization documentation](https://devblogs.microsoft.com/directx/gpus-in-the-task-manager/)

The allowlist matches executable names case-insensitively and excludes all GPU work from matching processes, including browser WebGPU and WebGL workloads. The NvCpl exports expose global settings, so vsrnap cannot tell whether an individual process is currently using VSR.

| Options | Defaults and behavior |
| --- | --- |
| `--high`, `--high-ms` | Suspend VSR after load stays at or above 80% for one second. |
| `--low`, `--low-ms` | Restore VSR after load stays at or below 50% for five seconds. |
| `--interval-ms` | Sample every 500 ms. Accepts 100–5000 ms. |
| `--allowlist` | By default, excludes Chrome, Edge, Firefox, Brave, Opera, Opera GX, VLC, mpv, MPC-HC x64, and MPC-BE x64. Pass a comma-separated list of `.exe` filenames to replace the defaults, or `-` to clear the list. |

~~~powershell
vsrnap --high 85 --low 45 --allowlist 'msedge.exe,mpv.exe'
~~~

Between the thresholds, vsrnap keeps the current state. An invalid sample resets the time spent above or below a threshold. vsrnap only restores VSR that it suspended. If you enable VSR manually in NVIDIA App during a suspension, vsrnap keeps your current setting when it next attempts to restore. Force-closing the process may prevent restoration. You can re-enable VSR in NVIDIA App if needed.

## NVIDIA settings interface

vsrnap loads `C:\Program Files\NVIDIA Corporation\NVIDIA App\NvCpl\NvCpl.dll` dynamically and calls `NvCplApiInit` once per process. Calls to `NvCplApiGetSetting` and `NvCplApiSetSetting` run sequentially on the same thread. Before switching VSR, vsrnap verifies the settings against the Windows Registry using read-only access. After writing a setting, it reads the value back through the DLL.

| ID | Setting |
| --- | --- |
| `0x317` | VSR quality. `0` is off, `1`–`4` are quality levels, and `5` is Auto. Automatic switching writes this setting. |
| `0x32F` | GPU priority for Auto mode. Used for verification. |
| `0x330` | RTX Video feature flags. Used for verification. |

After updating NVIDIA App or the display driver, run `--check` to verify compatibility. If the Registry does not yet contain a VSR setting, enable VSR in NVIDIA App and run the check again.

## License

vsrnap is released under the [MIT License](LICENSE).
