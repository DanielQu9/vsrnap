# vsrnap

[英文版 README](README.md)

vsrnap 是一款 Windows 背景工具。當白名單以外的程式持續大量使用 NVIDIA GPU 時，vsrnap 會暫停 NVIDIA RTX Video Super Resolution（VSR）。負載回落後，會恢復暫停前的品質等級或 Auto 模式。設定透過 NVIDIA App 的 DLL 即時套用，無需重啟顯示驅動程式。

## 致謝

**感謝 Alex-D-Green 與 VsrSwitcher 的貢獻者。** vsrnap 透過 `NvCpl.dll` 與 NVIDIA 驅動程式設定互動時，參考了 VsrSwitcher.Core，尤其是 DLL 匯出函式的簽章，以及 RTX Video 設定的 ID 與對應值。VsrSwitcher 採用 MIT 授權。 [VsrSwitcher.Core 原始碼](https://github.com/Alex-D-Green/VsrSwitcher/tree/95d3b49060c06becf7b15f435eb268eb607d9aeb/VsrSwitcher.Core) · [VsrSwitcher 的 MIT 授權](https://github.com/Alex-D-Green/VsrSwitcher/blob/95d3b49060c06becf7b15f435eb268eb607d9aeb/LICENSE)

## 安裝與執行

需要 x64 Windows 10 或 11、支援 VSR 的 NVIDIA GPU、NVIDIA App，以及支援 Rust 2024 版次的工具鏈。請在登入後的 Windows 工作階段執行。

用 Cargo 從 crates.io 安裝 vsrnap。

~~~powershell
cargo install vsrnap --locked
~~~

安裝後，可檢查 NVIDIA 設定和 GPU 取樣。

~~~powershell
vsrnap --check
vsrnap --dry-run
~~~

也可以從原始碼建置。

~~~powershell
cargo build --release
.\target\release\vsrnap.exe --check
.\target\release\vsrnap.exe --dry-run
~~~

`--check` 讀取三項 RTX Video 設定並與 Windows 登錄檔核對。`--dry-run` 印出 GPU 取樣值，並從 VSR 已啟用的假設狀態模擬切換。兩種模式都只讀取資料。

先在 NVIDIA App 啟用 VSR，再執行 `vsrnap` 開始監測。若 VSR 原本關閉，vsrnap 會維持該設定。從原始碼建置後，可執行 `.\target\release\vsrnap.exe`。

已安裝的版本可透過 PowerShell 啟動背景監測，並將日誌寫入目前目錄。

~~~powershell
$vsrnap = (Get-Command vsrnap.exe -CommandType Application).Source
Start-Process -FilePath $vsrnap -WindowStyle Hidden -RedirectStandardOutput .\vsrnap.log -RedirectStandardError .\vsrnap-errors.log
~~~

執行 `& $vsrnap --stop` 可要求背景程序在結束前恢復它暫停的 VSR。前景執行時可按 Ctrl+C。

## PowerShell Tab 補齊

安裝 vsrnap 後，在 PowerShell 執行以下指令，即可在目前的工作階段啟用補齊。把同一行加入 `$PROFILE`，之後每次開啟 PowerShell 都會載入。

~~~powershell
. ([scriptblock]::Create((vsrnap --completions powershell | Out-String)))
~~~

輸入 `vsrnap --se` 後按 Tab，會補成 `--set-vsr`。輸入 `vsrnap --set-vsr` 再加一個空格後按 Tab，可以在可用的模式之間切換。

## 直接控制 VSR

如果由外部程式決定何時開關 VSR，可以呼叫 `--set-vsr`。每次呼叫只套用一次設定，完成後就會結束。

~~~powershell
vsrnap --set-vsr off
vsrnap --set-vsr 4
vsrnap --set-vsr auto
~~~

可用模式為 `off`、`1` 到 `4`，以及 `auto`。成功時結束碼為 0，並將 `VSR=<值>` 印到標準輸出，其中 `0` 表示關閉、`5` 表示 Auto。失敗時會回傳非零結束碼，並將錯誤印到標準錯誤。如果要恢復使用者原本的品質，請先用 `vsrnap --check` 讀取設定，並由外部程式保存。

請在登入後的 Windows 工作階段執行。如果 vsrnap 正在監測，請先用 `vsrnap --stop` 要求停止，並等監測程序結束後再切換。同一時間只允許一個 vsrnap 程序控制 VSR。

## GPU 負載與門檻

vsrnap 透過 Windows GPU Engine 計數器取得各程序的 GPU 使用率，以 DXGI 的介面卡 LUID 辨識 NVIDIA GPU。它將白名單以外的程序用量按引擎加總，再取使用率最高的引擎百分比。 [Microsoft 的 GPU 使用率說明](https://devblogs.microsoft.com/directx/gpus-in-the-task-manager/)

白名單依執行檔名稱比對，不分大小寫。符合的程序會排除所有 GPU 負載，包括瀏覽器的 WebGPU 或 WebGL 工作。NvCpl 匯出函式提供全域設定，因此 vsrnap 無法判斷個別程序當下是否正在使用 VSR。

| 參數 | 預設值與用途 |
| --- | --- |
| `--high`、`--high-ms` | 負載持續大於或等於 80% 一秒後暫停 VSR。 |
| `--low`、`--low-ms` | 負載持續小於或等於 50% 五秒後恢復 VSR。 |
| `--interval-ms` | 每 500 毫秒取樣，允許 100–5000 毫秒。 |
| `--allowlist` | 預設排除 Chrome、Edge、Firefox、Brave、Opera、Opera GX、VLC、mpv、MPC-HC x64 和 MPC-BE x64。用逗號分隔的 `.exe` 檔名取代預設清單，或用 `-` 清空清單。 |

~~~powershell
vsrnap --high 85 --low 45 --allowlist 'msedge.exe,mpv.exe'
~~~

負載介於兩個門檻之間時，vsrnap 會維持目前狀態。無效的取樣會重設達到門檻的持續時間。vsrnap 只恢復它自己暫停的 VSR。暫停期間若手動從 NVIDIA App 啟用 VSR，vsrnap 在下次嘗試恢復時會保留目前設定。若強制結束程序，vsrnap 可能來不及恢復 VSR。需要時可從 NVIDIA App 重新啟用。

## NVIDIA 設定介面

vsrnap 動態載入 `C:\Program Files\NVIDIA Corporation\NVIDIA App\NvCpl\NvCpl.dll`，每個程序只呼叫一次 `NvCplApiInit`。`NvCplApiGetSetting` 與 `NvCplApiSetSetting` 都在同一執行緒依序呼叫。切換前會以唯讀方式核對 Windows 登錄檔中的設定，寫入後會透過 DLL 讀回確認。

| ID | 設定 |
| --- | --- |
| `0x317` | VSR 品質。`0` 為關閉，`1`–`4` 為品質等級，`5` 為 Auto。自動切換時會寫入這項設定。 |
| `0x32F` | Auto 模式的 GPU 優先程度，用於核對。 |
| `0x330` | RTX Video 功能旗標，用於核對。 |

更新 NVIDIA App 或顯示驅動程式後，可用 `--check` 確認相容性。若登錄檔尚未有 VSR 設定，可先從 NVIDIA App 啟用 VSR，再重新檢查。

## 授權

vsrnap 採用 [MIT 授權](LICENSE)。
