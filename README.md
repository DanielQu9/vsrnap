# vsrnap

Windows 背景工具。當未列入 VSR 白名單的程式持續占用 NVIDIA GPU，vsrnap 會暫停 RTX Video Super Resolution。負載回落後會恢復暫停前的品質等級或 Auto 模式。設定透過 NVIDIA App 的 DLL 即時套用，無需重啟顯示驅動。

## 建置與執行

需要 x64 Windows 10 或 11、支援 VSR 的 NVIDIA GPU、NVIDIA App 與支援 Rust 2024 的工具鏈。請在登入使用者的 Windows 工作階段執行。

~~~powershell
cargo build --release
.\target\release\vsrnap.exe --check
.\target\release\vsrnap.exe --dry-run
~~~

`--check` 讀取三個 VSR 設定並與 Registry 核對。`--dry-run` 印出取樣值，並從 VSR 已啟用的假設狀態模擬切換。兩種模式都不會寫入 NVIDIA 設定。

啟動背景監測並將輸出儲存至目前目錄：

~~~powershell
$vsrnap = (Resolve-Path .\target\release\vsrnap.exe).Path
Start-Process -FilePath $vsrnap -WindowStyle Hidden -RedirectStandardOutput .\vsrnap.log -RedirectStandardError .\vsrnap-errors.log
~~~

執行 `& $vsrnap --stop` 可要求背景程序恢復其暫停的 VSR 並結束。前景執行時可按 Ctrl+C。

## 負載與門檻

vsrnap 用 GPU Engine 計數器取得逐進程使用率，以 DXGI 的 LUID 篩出 NVIDIA 顯示卡，將白名單以外的進程用量按引擎加總，再取最忙引擎的百分比。[Microsoft 的 GPU 使用率說明](https://devblogs.microsoft.com/directx/gpus-in-the-task-manager/)

白名單比對不分大小寫，會排除整個執行檔的 GPU 負載。瀏覽器的 WebGPU 或 WebGL 工作也會排除。這三個 NvCpl 匯出提供全域設定，vsrnap 無法藉它們判斷某個進程當下是否正在使用 VSR。

| 參數 | 預設與用途 |
| --- | --- |
| `--high`、`--high-ms` | 負載持續大於等於 80% 一秒後暫停 VSR |
| `--low`、`--low-ms` | 負載持續小於等於 50% 五秒後恢復 VSR |
| `--interval-ms` | 每 500 毫秒取樣，允許 100–5000 毫秒 |
| `--allowlist` | 預設排除 Chrome、Edge、Firefox、Brave、Opera、Opera GX、VLC、mpv、MPC-HC x64、MPC-BE x64。用逗號分隔的 `.exe` 名稱取代清單，`-` 代表空清單。 |

~~~powershell
.\target\release\vsrnap.exe --high 85 --low 45 --allowlist 'msedge.exe,mpv.exe'
~~~

門檻之間維持當前狀態，無效樣本會中斷持續時間的計算。程式只恢復它自己暫停的 VSR。暫停期間若從 NVIDIA App 手動開啟 VSR，恢復時會保留目前的設定。強制終止程序可能來不及恢復，這時可從 NVIDIA App 重新啟用 VSR。

## NVIDIA 設定介面

工具動態載入 `C:\Program Files\NVIDIA Corporation\NVIDIA App\NvCpl\NvCpl.dll`，一個程序只呼叫一次 `NvCplApiInit`。所有 `NvCplApiGetSetting` 與 `NvCplApiSetSetting` 呼叫在同一執行緒依序進行。切換前以 Registry 唯讀資料核對，寫入後透過 DLL 讀回確認。[VsrSwitcher 原始碼](https://github.com/Alex-D-Green/VsrSwitcher/tree/95d3b49060c06becf7b15f435eb268eb607d9aeb/VsrSwitcher.Core)

| ID | 功能 |
| --- | --- |
| `0x317` | VSR，`0` 關閉、`1`–`4` 品質等級、`5` Auto。自動切換寫入此設定。 |
| `0x32F` | Auto 模式的 GPU 優先程度，用於核對。 |
| `0x330` | RTX Video 功能旗標，用於核對。 |

NVIDIA App 或驅動程式更新後，可用 `--check` 檢查相容性。若 Registry 尚未有 VSR 設定，可先從 NVIDIA App 手動開啟 VSR，再重新檢查。
