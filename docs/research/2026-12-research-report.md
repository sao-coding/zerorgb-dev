# zerorgb 技術調研報告（2026-12）

> 範圍：Project Research Plan 中 Task 1–4，以及追加的 Task 5（API / CLI / Home Assistant）。本文件是調研與架構建議，**不是定案**。
> 標記說明：✅ 已以原始碼/官方文件/實測驗證　⚠️ 來源為社群回報或單一來源，需實機驗證　❓ 未知，必須在 Phase 0 驗證

---

## 0. 摘要（TL;DR）

| 議題 | 結論 |
|---|---|
| RAM RGB 底層 | Windows 上唯一實際可行、可長期維護的路線是 **PawnIO**（OpenRGB 1.0 於 2026-09 已改用）。**不要**使用 WinRing0（Defender 已判定為 `VulnerableDriver`），也**不要**自寫 kernel driver。 |
| RAM 風險 | DDR5 有實際的 **SPD 損毀／暖開機無法 POST** 案例（OpenRGB meta-issue #4934）。RAM 功能必須是**預設關閉、獨立行程、白名單式**的實驗功能。 |
| 防作弊 | WinRing0／InpOut 會被 Vanguard 擋下（⚠️ 社群回報）；PawnIO 目前已知被 **FACEIT** 封鎖（簽章憑證問題），Vanguard/EAC 狀況 ❓。 |
| Lian Li | `sgtaziz/lian-li-linux` 是 **MIT + Rust**，協定涵蓋 UNI HUB SL/AL/INF/V2、TL、TL LCD、0x1CBE 系列 LCD（DES-CBC 標頭 + JPEG/H.264）。可**直接 fork/重用**（保留授權聲明），移植主要工作是傳輸層換成 Windows 版本。 |
| ASUS | 主機板 Aura USB（VID `0x0B05`）協定公開資訊多，但**主要來源是 GPL 的 OpenRGB**，授權上可依 §2.3 直接移植，專案既有外掛則採較保守的 clean-room 流程。 |
| 授權 | 核心採 **`AGPL-3.0-or-later`**（2026-12-06 起，與 README 一致）。OpenRGB 為 GPL-2.0-or-later，可依 §2.3 直接移植（保留版權聲明、記錄來源 commit）；**GPL-2.0-only 的檔案不可複製**。 |
| 外掛 | 建議 **「宣告式描述檔 + Luau（mlua）腳本」** 兩層，主機（host）API 以語言無關的方式定義，日後再加 WASM 後端。效果渲染與 LCD 編碼**留在 Rust 原生程式**，外掛只負責「顏色緩衝 → 封包」。 |
| 維護邊界 | 核心只做**通用功能**（能力模型、通用燈效、風扇曲線與 failsafe、傳輸層、外掛執行環境、UI）。**廠商相關的燈光／風扇控制全部是外掛**，放在作者自己的 repo 維護；核心只提供一份上架用的索引清單（§3.1.1）。 |
| Tauri | ✅ 本機實測：`destroy()` 最後一個視窗後，6 個 WebView2 子行程全部結束，行程樹從 **約 230 MB 降到 5.3 MB**，三輪開關無累積；`hide()` 則完全不釋放。MVP 用**單一行程 + destroy** 就夠了，引擎放在不依賴 Tauri 的 crate，保留日後拆成 daemon 的空間（§3.2）。 |
| 對外介面 | 所有入口（UI、CLI、REST/WebSocket、MQTT、OpenRGB SDK）共用**同一個控制平面**（命令／查詢／事件模型），各入口只是轉接層。Home Assistant 有兩條路：**MQTT Discovery**（能力完整，建議主力）和 **OpenRGB SDK server**（HA Core 2025.11 起內建 OpenRGB 整合，不用寫 HA 程式碼；`lian-li-linux` 已有 MIT 授權的 SDK v6 server 實作可參考）（Task 5）。 |
| MVP | 先做 **USB HID 有線裝置**（ASUS Aura USB 主機板燈控、Lian Li UNI HUB SL/AL）＋ 風扇 PWM/RPM＋系統列常駐；LCD 第二階段；RAM 放到最後且為實驗功能。 |

---

## Task 1：RAM 記憶體 RGB 控制技術與風險

### 1.1 底層存取機制

**硬體拓撲**：DIMM 上的 RGB 微控制器（ENE、Kingston Fury、Corsair 等自家 MCU）掛在主機板的 **SMBus**上，與 SPD EEPROM（DDR4：EE1004；DDR5：SPD5118 hub，位址 `0x50–0x57`）**共用同一條匯流排**。SMBus host controller 是晶片組的 PCI 裝置：

- Intel：i801（PCH SMBus），另有 Skylake-X/X299 的 IMC SMBus
- AMD：PIIX4 相容（FCH），部分主機板還有 aux port
- 部分主機板的 SMBus 透過 Super I/O（例如 Nuvoton NCT6793）

**Windows 使用者模式無法直接存取這些 I/O port／PCI 設定空間**，一定需要 kernel driver。現有選項：

| 驅動 | 機制 | 現況 |
|---|---|---|
| **WinRing0** | 通用 raw port I/O / MSR / 實體記憶體 | ✅ CVE-2020-14979；Microsoft Defender 自 2025-03 起偵測為 `VulnerableDriver:WinNT/Winring0`。OpenRGB 1.0 已移除。**不可採用。** |
| **InpOut32/64** | 通用 raw port I/O | 同類風險；⚠️ 社群回報被 Vanguard 擋下（FanControl issue #1694）。**不可採用。** |
| 原廠驅動（ASUS `AsIO2/AsIO3.sys`、MSI、Gigabyte 等） | 原廠私有 IOCTL | ✅ `AsIO3.sys` 有 CVE-2025-3464（TOCTOU 授權繞過 → SYSTEM）。原廠驅動本身就是攻擊面，且第三方不應依賴。Armoury Crate 的 RAM 燈控即依賴這類驅動加上自家 Lighting Service，**沒有可供第三方使用的公開 API**。 |
| **PawnIO**（namazso） | 已簽章 driver，只執行**已簽章的 Pawn bytecode 模組**；模組透過 IOCTL 對使用者模式暴露有限功能（如 `ioctl_smbus_xfer`） | ✅ OpenRGB 1.0（2026-09-11）、LibreHardwareMonitor、FanControl 已改用。官方模組含 `SmbusI801`、`SmbusPIIX4`、`SmbusIntelSkylakeIMC`、`SmbusNCT6793`（另有 `IntelMSR`、`AMDFamily17`、`RyzenSMU` 等感測器用模組）。需**系統管理員權限**、使用者需**另外安裝**。 |
| SignalRGB 私有 SMBus driver | 私有 | ⚠️ 閉源，不可用。 |
| GPU I2C（NVAPI / AMD ADL） | 使用者模式 API | ✅ 顯示卡燈效不需 kernel driver（OpenRGB 有 `i2c_smbus_nvapi` / `i2c_smbus_amdadl`）。與 RAM 無關，但值得放進路線圖。 |
| Windows Dynamic Lighting（HID LampArray） | 系統 API | ✅ 只支援符合 HID LampArray 標準的裝置，RAM 通常不適用。可作為**未來與 Windows 共存**的介面（見 Task 4）。 |

**PawnIO 授權**（✅ 已讀 README）：driver 為 GPL-2.0-or-later，**附例外條款**：只透過 IOCTL 介面溝通的獨立程式不受 GPL 傳染 → zerorgb（AGPL-3.0-or-later）透過 `PawnIOLib` / IOCTL 呼叫是允許的。模組（`PawnIO.Modules`）為 LGPL-2.1，且必須由 namazso 簽章才能載入 → **zerorgb 無法自行新增 SMBus 控制器支援，必須上游化**。

**結論**：zerorgb 的 RAM 支援 = 依賴使用者自行安裝的 PawnIO + 官方簽章模組。自寫 kernel driver 需 EV 憑證、Microsoft attestation signing，且驅動漏洞將成為專案責任，**強烈不建議**。

### 1.2 安全性：SPD 損毀風險與防範

#### 已知事故（✅ OpenRGB issue #4934 meta-thread）
DDR5 平台上觀察到的典型序列：
1. 開機後首次偵測正常；
2. 重新掃描／重開 OpenRGB／睡眠喚醒後偵測不到 DIMM；
3. CPU-Z / HWiNFO 讀到的 SPD 變成空白或損毀；
4. Windows 內「重新啟動」（暖開機）無法 POST，亮記憶體錯誤燈；
5. 最壞情況 SPD 真的被寫壞，需要外部燒錄器或從同款 DIMM 複製 SPD 復原。

#### 機制分析
- **DDR5 SPD5118 的分頁暫存器**（✅ OpenRGB `DDR5DirectAccessor.cpp`）：讀取 SPD 內容時須寫入 hub 的 virtual page 暫存器（MR11）。若 page 被留在非 0 值、或與其他程式（BIOS SMM、HWiNFO、Armoury Crate）的交易交錯，BIOS 暖開機時會讀錯頁 → 無法 POST。這是「偵測失敗＋暖開機失敗」最可能的成因（⚠️ 推論，與症狀吻合）。
- **ENE 位址重映射**（✅ `ENESMBusControllerDetect.cpp`）：所有 ENE DIMM 上電時都在 `0x77`，軟體必須寫入「slot index + 新位址」逐一重映射。這是**對匯流排的主動寫入**。
- **盲掃描副作用**（✅ OpenRGB MR !2548）：ASRock B760 PRO RS 上探測 `0x7E` 會讓 SMBus 控制器卡死，之後完全偵測不到 DIMM。
- **真正寫壞 SPD 的條件**：SPD5118 有逐 block 的寫入保護，但取決於 DIMM 廠商是否正確設定；Gigabyte 曾發 BIOS 更新強制開啟保護（Tom's Hardware）。部分主機板 BIOS 有「SPD Write Disable」選項。

#### 防範設計（建議寫入 zerorgb 的 RAM 模組規範）
1. **不盲掃**：DIMM 型號優先由 **SMBIOS Type 17**（`Win32_PhysicalMemory.PartNumber`）取得，完全不碰 SMBus；只有命中白名單型號才對該型號已知的 RGB 位址做通訊。
2. **永不寫入 `0x50–0x57`**，唯一例外是「把 page 還原為 0」。若必須讀 SPD，讀完立即還原 page 0，並且只讀一次後快取。
3. **每一筆交易都持有全域 mutex `Global\Access_SMBUS.HTP.Method`**（✅ OpenRGB、HWiNFO、AIDA64、CPU-Z 共用的業界慣例）。
4. **電源事件**：收到 `PBT_APMSUSPEND` 立即停止 SMBus 存取，喚醒後延遲數秒再重新初始化，不重做重映射，除非確認位址遺失。
5. **偏好硬體效果**：RAM 設定成 DIMM 內建效果並「寫入 MCU（save）」後即可**關閉驅動 handle**，不需要每幀串流。逐幀 direct mode 列為進階選項，且限低 FPS（SMBus 100 kHz，四條 DIMM 的 direct 更新會與監控軟體搶匯流排）。
6. **主機板 quirk 清單**（例如避開特定位址），預設唯讀診斷模式，並在 UI 明確提示風險與 BIOS「SPD Write Disable」建議。

### 1.3 防作弊相容性

| 對象 | 現況 |
|---|---|
| Windows 本身 | ✅ Win11 22H2 起「易受攻擊驅動封鎖清單」預設啟用；HVCI（記憶體完整性）在多數新機預設開啟。WinRing0 等已列入或被 Defender 偵測。 |
| Riot Vanguard | ⚠️ 會掃描並阻擋可被用來繞過防作弊的易受攻擊驅動（WinRing0 / inpoutx64 有社群回報）。Riot 已推出 Vanguard On-Demand 模式，但未說明阻擋清單是否改變。PawnIO ❓ 無公開資料。 |
| FACEIT | ✅ 官方支援文章列出 `PawnIO.sys`，原因是其簽章憑證也曾用於作弊軟體；需更換憑證才能相容。 |
| EAC / BattlEye | ❓ 無 PawnIO 相關公開資料。 |

**建議**：
- RAM 功能**預設關閉**，啟用時明確告知「可能與部分防作弊不相容」。
- 提供「遊戲模式」：釋放 PawnIO handle；文件中說明 driver 以 service 形式存在，**完全移除需停用／解除安裝 PawnIO**。
- 長期替代：鼓勵「設定一次、存到 DIMM、之後不載入驅動」的使用模式；純 USB 使用者完全不需要任何 kernel driver。

### 1.4 架構隔離建議（✅ 強烈建議）

```
zerorgbd（一般使用者權限）  ──named pipe──▶  zerorgb-smbus-helper.exe（需管理員，opt-in）
   USB HID / WinUSB 裝置                         └─ PawnIOLib（動態載入）→ PawnIO.sys
```
- USB HID 與 WinUSB 在 Windows 上**不需要管理員權限**，所以主 daemon 以一般權限執行；只有 SMBus helper 需要提權（UAC 或排程工作）。
- helper 是**獨立的二進位檔**，主程式不連結任何 PawnIO 程式碼；未啟用 RAM 功能的使用者完全不會載入它。
- helper 崩潰不影響 USB 裝置；IPC 協定只暴露「白名單裝置的高階操作」（設定顏色/模式），不暴露 raw SMBus xfer。
- 同一個 helper 未來可提供 **CPU 溫度**（PawnIO `IntelMSR` / `AMDFamily17` 模組），供風扇曲線使用（見 Task 4 瓶頸）。

---

## Task 2：目標硬體協定調研

### 2.1 ASUS 生態系

**主機板 Aura USB 控制器**（資料來源：OpenRGB 原始碼與 wiki，GPL → 僅取事實，見 §2.3）
- VID `0x0B05`；主機板 PID：`0x18F3`、`0x1939`、`0x19AF`、`0x1AA6`、`0x1BED`；獨立 ARGB 控制器 PID：`0x1867`、`0x1872`、`0x18A3`、`0x18A5`。
- 65 bytes HID output report、零填充，首位元組為 `0xEC`；有韌體字串查詢、組態表查詢、效果設定與 direct（逐 LED）模式。
- **ARGB Gen1 / Gen2** 協定不同（Z790 世代），Gen2 目前只能 direct mode；H570 等板型也有差異 → **以韌體/組態表判斷版本，不能只看 PID**。
- 較舊的板子（例如 Z390 世代）Aura 走 **SMBus ENE 控制器**而非 USB → 屬於 Task 1 的高風險類別，MVP 不納入。

**ROG 周邊**（鍵盤、滑鼠、滑鼠墊、耳機架、螢幕、AIO 等）：OpenRGB 有十多個獨立控制器，**每個型號協定差異大**。目前只做燈光；DPI、回報率等其他參數暫不納入範圍（§3.1.2）。

**共存問題**：Armoury Crate 的 Lighting Service 會持續寫入裝置，與 zerorgb 互相覆蓋 → 偵測到服務執行時需引導使用者停用。

### 2.2 Lian Li 生態系（✅ 已讀 `lian-li-linux` v1.3.3 原始碼）

| 裝置族 | VID:PID | 傳輸 | 協定重點 |
|---|---|---|---|
| UNI HUB SL / AL / SL-INF / SL V2 / AL V2（ENE 6K77） | `0CF2:A100–A106` | HID **Feature Report**，Report ID `0xE0` | `0x10\|port` 設燈效模式；`0x20\|group` 設 PWM；`0x50` 讀 RPM；`0x60` 幀資料。**指令間需約 20 ms 間隔** → 軟體燈效上限約 20 FPS。 |
| UNI FAN TL Controller | `0416:7371/7372…` | HID | 4 ports，硬體效果 |
| UNI FAN TL LCD | `04FC:7393` | HID Output Report ID `0x02`，512 B/包 | 11 B 標頭（cmd、資料長度、包序號、payload 長度，big-endian），JPEG 切成 501 B payload，400×400，約 30 FPS。**純 HID，不需 WinUSB → 最適合當第一個 LCD 目標。** |
| SL V3 / TL V2 無線 LCD、HydroShift II、Lancool 207、Universal Screen 8.8"、TL/SL-INF Flex LCD | `1CBE:xxxx` | **USB Bulk（vendor class）** | 512 B 標頭，以 **DES-CBC 加密，金鑰為固定字串**（原始碼常數），內含命令碼、時間戳、CRC-16/CCITT；後接 JPEG 或 H.264 分塊（預設 202,752 B，可協商至 1 MiB）。 |
| 無線接收器 | V1 `0416:8040/8041`；V2 `1A86:E304/E305`（CH340） | USB Bulk | RF 綁定、時鐘同步、上傳動畫；**LCD 仍需 USB 線**。 |

**移植到 Windows 的評估**
- `lian-li-linux` 為 **MIT**、Rust workspace（`lianli-transport`、`lianli-devices`、`lianli-shared` 等），`FanDevice`／RGB／`LcdDevice` trait 設計清楚 → **建議 fork 裝置層，保留 MIT 聲明與 NOTICE**，而不是重新逆向。`whyLIAN` 同為 MIT（HydroShift II AdvanceMode 分支），其 vendor 子模組 `tinyuz`、`HDiffPatch` 需個別檢查授權。
- 需要替換的部分：
  - `hidapi` 目前啟用 `linux-static-hidraw` → 改用 Windows 後端。
  - `rusb` 的 `detach_kernel_driver` 等 Linux 邏輯 → 改用 **`nusb`**（純 Rust、Windows 走 WinUSB、支援 hotplug）。
  - `lianli-evdi`（虛擬螢幕）、`ksni`、`gio`、systemd 相關全部是 Linux 專用，排除。
  - 媒體：`ffmpeg-next`／`turbojpeg` 在 Windows 建置成本高 → JPEG 改用純 Rust 編碼器；H.264 評估 Media Foundation（`windows` crate）或 OpenH264。
- ❓ **關鍵待驗證**：`0x1CBE` 裝置在 Windows 上綁定的是哪個驅動。若裝置韌體帶 WCID／MS OS 2.0 descriptor，Windows 會自動綁 **WinUSB**，`nusb` 可直接使用；若是 L-Connect 安裝的 INF，需確認是否為 WinUSB（是的話一樣可用）。若都不是，才需要考慮 Zadig/libwdi（體驗差，盡量避免）。驗證方式：`pnputil /enum-devices /connected /drivers` 看 Service 欄位。
- **共存**：L-Connect 3 必須關閉；同一個 RF dongle 不可同時被兩套軟體使用（whyLIAN 的 README 明確警告）。
- **安全**：風扇／幫浦屬於散熱安全關鍵裝置。`lian-li-linux` 有 "Cooling safety" 設計（感測來源失效時全速），zerorgb 必須保留同等機制。

### 2.3 授權合規

**事實**
- OpenRGB：✅ 原始碼絕大多數標頭為 `GPL-2.0-or-later`（少數 `GPL-2.0-only`）。
- `lian-li-linux`、`whyLIAN`：✅ MIT。
- PawnIO driver：GPL-2.0+（附 IOCTL 例外）；PawnIO.Modules：LGPL-2.1。

**法律邊界（非法律意見，正式發布前建議諮詢律師）**
- 協定的**事實**（VID/PID、命令碼、封包欄位意義、時序要求）一般不受著作權保護（idea/expression 二分）。
- 受保護的是**表達**：原始碼、註解、具創作性的程式結構。從 GPL 程式碼**逐行翻譯成 Rust**（無論人工或 AI）構成衍生著作。zerorgb 為 AGPL-3.0-or-later，因此 GPL-2.0-or-later 來源可以這樣移植，但該部分在整體中必須以 AGPL 發布，並保留原作者版權聲明；GPL-2.0-only 來源與 AGPL 不相容，不可移植。
- clean-room 不是法律上的唯一要求，但它是**最容易舉證的方式**。專利問題另計（clean-room 無法防禦專利）。
- 原廠軟體 EULA 可能禁止逆向工程；歐盟軟體指令與美國 DMCA §1201(f) 對「為互通性而逆向」有例外，但各法域不同。Lian Li LCD 的 DES 標頭屬協定混淆而非內容保護，風險較低，仍建議在文件中定位為「互通性用途」。

**建議作業流程**
1. 核心授權為 **`AGPL-3.0-or-later`**（見 README）。
2. 協定來源分級（每個 driver/外掛的 manifest 必填 `protocol_provenance`）：
   - `own-capture`：自行以 USBPcap 抓包整理（最佳）
   - `permissive:<repo>@<commit>`：來自 MIT/Apache 等寬鬆授權專案，保留 NOTICE
   - `gpl:<repo>@<commit>`：來自 GPL-2.0-or-later 專案，直接移植，保留原版權聲明並記錄 commit
   - `cleanroom-spec:<doc>`：由「閱讀者」根據 GPL 原始碼撰寫中立的協定文件（`docs/protocols/*.md`，不含程式碼），再由**未讀過 GPL 原始碼的人**實作。GPL-2.0-only 來源必須走此流程；GPL-2.0-or-later 來源可選用（專案既有外掛採用此流程，屬保守做法）。
3. **逐檔檢查授權**：OpenRGB 原始碼標頭並不一致（多數 `GPL-2.0-or-later`，少數 `GPL-2.0-only`）。移植前必須檢查該檔案的 SPDX 標頭，不能以整個 repo 的授權代替。
4. **AI 輔助開發規則（僅適用 clean-room 路線）**：讀過 GPL 程式碼的 AI session 只能產出協定文件，**不能產出實作程式碼**；實作 session 只餵協定文件。
5. 社群外掛可自選授權。外掛與核心分開發佈，授權由各外掛自行決定（§3.1.1）；但 zerorgb 官方若**打包發行**某外掛，需遵守該外掛的授權義務（例如 GPL 要求提供原始碼）。
6. 採用 DCO（`Signed-off-by`）記錄貢獻者聲明。

---

## Task 3：外掛架構與前端選型

### 3.1 外掛系統設計比較

**先決定「外掛負責什麼」**：
- 燈效運算（每幀 × 每顆 LED）由 **Rust 原生效果引擎**處理，輸出每個裝置的顏色緩衝。
- 外掛（driver）只做：裝置識別 → 初始化／握手 → **把整個顏色緩衝打包成封包**（每幀一次呼叫，而不是每顆 LED 一次）→ 參數讀寫。
- LCD：解碼、縮放、JPEG/H.264 編碼都在 host；外掛只負責「依 frame metadata 產生標頭」，payload 由 host 直接寫入 USB，**零拷貝經過腳本**。

在這個切分下，60 FPS × 20 台裝置 = 每秒約 1,200 次呼叫、每次打包數百 bytes，任何候選方案都撐得住，差異主要在**抖動、安全、門檻**。

**基準數據**（✅ `khvzak/script-bench-rs`，「Sort Rust objects」，Apple M5 Max，越低越好）：
wasmtime 2.71 ms · wasmi 7.04 · mlua/Luau 11.82 · roto 12.04 · mlua/Lua5.5 15.47 · rquickjs 36.38 · koto 49.33 · boa 79.99 · **rhai 112.02**

| 方案 | 效能（高頻燈效） | 沙箱 | 三方案抽象（燈效／參數／LCD） | 第三方與 AI 撰寫門檻 | 其他 |
|---|---|---|---|---|---|
| **宣告式（TOML/JSON）** | 最佳（原生執行） | 天然安全 | 只適合簡單裝置（固定標頭 + RGB 排列 + 分塊 + 延遲） | 最低；AI 非常擅長 | 預估可涵蓋相當比例的簡單 RGB 裝置；無法表達握手、校驗、狀態機 |
| **Luau（mlua）** | 好（約 rhai 的 10 倍） | ✅ Luau 內建 sandbox、記憶體上限、interrupt 中斷 | 好；以 host API 處理 bytes/handle | 低；單檔、免編譯、可熱重載；AI 熟悉 Lua | 會連結 C++（MSVC 可建置） |
| JS（rquickjs） | 中 | 可 | 好 | 低；與 SignalRGB 外掛模型（`Render()` + `device.write()`）相似 | 生態相近但**不保證相容 SignalRGB 外掛** |
| Rhai | 最慢 | 可 | 可 | 低 | 純 Rust、整合最簡單；官方也建議當「薄包裝層」而非主邏輯 |
| **WASM（wasmtime + WIT）** | 最佳 | ✅ 最強 | 最佳（WIT 型別化、版本化介面） | 高；需 `cargo-component` 等工具鏈 | wasmtime 會顯著增加執行檔大小；wasmi（直譯器）較小且仍快於 Luau |
| 原生 DLL | 最佳 | ❌ 無 | 好 | 中 | Rust ABI 不穩定；崩潰會拖垮 daemon。只適合第一方 |

**建議**
1. **兩層外掛**：
   - L0 宣告式描述檔（`plugin.toml`）：`id`、`api`、`entry`、`permissions`、`protocol_provenance`，以及 `[[match]]`（VID/PID/usage page/interface）與 `[[companion]]`。LED 數量、zone、能力與設定 schema **不在 toml 內**，而是由 `probe()` 回傳。
   - L1 **Luau 腳本**（預設入口 `main.luau`，可用 `entry` 改）：`probe()` 回傳 zone、能力與設定；`init()`、`render()`；處理握手、校驗碼、狀態機、風扇參數讀寫。
2. **Host API 語言無關**：以 IDL（可直接採 WIT 語法）定義 `device-handle`（`hid_write`、`hid_feature`、`bulk_write`、`read`、`sleep`）、`capabilities`、`settings`。Luau 與未來的 WASM 實作同一組 trait，日後加 WASM 後端不需改 host。**核心不內建任何裝置 driver**，治理方式見 §3.1.1。
   - 因為所有裝置都靠外掛，host 必須提供足夠的標準函式庫，複雜協定才寫得出來：`crc16/crc32`、`des/aes`（Lian Li LCD 標頭）、bytes 打包、分塊傳送、JPEG/H.264 編碼 handle、計時器。
3. **能力式權限**：外掛只拿得到符合其宣告 VID/PID 的裝置 handle；不開放檔案、網路、行程；**社群外掛不得存取 SMBus**。
4. **安全關鍵邏輯在 host**：風扇曲線、最低轉速、感測器失效時全速、幫浦不得為 0 —— 外掛只能「回報能力 + 執行 host 決定的值」。

### 3.1.1 維護邊界：核心只做通用功能，廠商相關全部外掛化、分散維護

**原則**：zerorgb 本身是一個「平台」，**不含任何廠商專屬的程式碼**。要控制 ASUS、Lian Li 等廠商的燈光或風扇，都靠外掛。每個外掛放在**自己作者的 repo**，自己發版、自己維護，核心 repo 不收這些程式碼。

**核心（你維護，盡量小）**

| 類別 | 內容 |
|---|---|
| 抽象模型 | 能力定義：`Lighting`（zone/LED 佈局）、`Fan`（PWM/RPM）、`Pump`、`Lcd`、`Sensor`、`Settings` |
| 引擎 | 燈效（彩虹、呼吸、靜態等通用效果）、跨裝置同步、幀排程、風扇曲線 + **failsafe** |
| 傳輸層 | HID、WinUSB（bulk）、權限控管；SMBus 只透過 opt-in helper |
| 外掛執行環境 | Luau 沙箱、host API、標準函式庫（CRC、DES/AES、bytes 打包、分塊、JPEG/H.264 編碼 handle） |
| 外掛管理 | 安裝、更新、停用、權限提示、崩潰隔離 |
| UI | 依外掛宣告的 schema 自動產生設定頁 |
| **廠商中立的標準協定**（可選） | HID LampArray（Windows Dynamic Lighting 標準）、OpenRGB SDK 網路協定。它們不屬於任何廠商，做一次就能支援一大批裝置 |

**外掛（別人維護）**
- 一個廠商一個套件，例如 `zerorgb-plugin-lianli`、`zerorgb-plugin-asus-aura`，同廠商的裝置可以共用程式碼。
- 作者在自己的 GitHub repo 發 release（附 checksum），**更新完全不經過你**。
- 外掛有問題就到外掛的 repo 開 issue，不是核心的 issue。

**外掛索引（取代集中式 repo）**
參考 Obsidian community-plugins、Homebrew tap 的做法：
- `zerorgb-plugin-index` repo 裡只有一份 JSON 清單，每筆只寫 `id`、repo URL、作者、要求的權限。
- **第一次上架**才需要發 PR 加一行，你只看「名稱有沒有衝突、權限合不合理」，不審程式碼。
- App 的外掛商城讀這份清單，直接從作者的 release 下載。
- 沒上架的外掛也能用 git URL 或本機資料夾安裝（會顯示警告）。

**收錄層級**：外掛 repo 可以留在作者自己的帳號，也可以搬到官方 GitHub 組織底下，**但無論哪一種都不是你維護**。

| | 索引收錄 | 官方組織託管 |
|---|---|---|
| repo 位置 | `github.com/<作者>/zerorgb-plugin-xxx` | `github.com/zerorgb/plugin-xxx`（作者用 GitHub 的 transfer 功能搬過來） |
| 誰維護 | 作者 | 作者（保有該 repo 的 Maintain/Admin 權限） |
| 你的工作 | 審清單上那一行 | 同上，另外在作者失聯時把 repo 權限交給新的維護者 |
| 好處 | 作者完全自主 | 作者刪除帳號或棄坑時 repo 不會消失、可以轉手；統一套用 CI 範本與 release 流程；使用者比較信任 |
| 適合 | 小眾裝置、個人專案 | 使用者多的廠商（ASUS、Lian Li 等） |

由作者自己選擇；託管不代表「官方 driver」，商城只會多顯示一個「託管於 zerorgb 組織」的標記。

**更新不審查的風險控管**：外掛更新不經過你，所以清單上要記下每個外掛**已核准的權限**。新版本如果要求更多權限（例如從 `hid` 變成 `usb-bulk` 或 `smbus`），App **不自動更新**，必須重新對清單發 PR 並經過核准。權限不變的更新照常自動套用。
- bot 定期檢查：release 下載失敗、與目前 API 版本不相容、repo 已封存，就自動標記 `unmaintained`，商城預設隱藏。你不需要手動清理。

**你唯一要長期負責的：host API 的穩定性**
- 外掛在設定檔宣告 `api = "1"`。
- 核心同時支援目前版與前一版，破壞性變更要附遷移說明。
- 提供外掛範本、文件、AI 撰寫用的提示，以及**封包重播測試工具**（USBPcap 錄的流量 → golden test），讓外掛作者自己跑 CI。現有 golden 測試的格式為 `tests/fixtures/NAME.json`（裝置回覆）＋ `NAME.actions`（動作序列）＋可選的 `NAME.settings`，比對 `tests/expected/NAME.txt`（IO 紀錄），範例見 `plugins/asus-aura/tests/README.md`。

**權限分級**（寫在外掛設定檔，安裝時向使用者顯示）
- `hid`、`usb-bulk`：安裝時提示即可。
- `smbus`（RAM）：只能呼叫 smbus-helper 提供的白名單操作，**不開放原始 SMBus 讀寫**。這是平台層唯一需要嚴格守住的安全邊界，因為外掛寫壞了會讓 RAM 的 SPD 損毀。

**起步**
API 沒有真實外掛很難設計對，所以初期你仍需要寫 1–2 個外掛來驗證 API（建議 Lian Li UNI HUB 與 ASUS Aura USB）。但它們從第一天起就放在**獨立的 repo**，跟其他人的外掛地位一樣，之後可以轉移給社群維護者。`lian-li-linux`（MIT）的協定改寫成 Luau 外掛時，要保留原作者的授權聲明。

**授權**：外掛由作者自行選擇授權，與核心分開發佈。核心為 `AGPL-3.0-or-later`，外掛自選的授權不影響核心（§2.3）。

### 3.1.2 LCD 螢幕：內容在核心，傳輸在外掛

螢幕要「顯示什麼」是通用功能，「怎麼送進裝置」才是廠商相關的部分。

| 層 | 負責 | 內容 |
|---|---|---|
| 內容來源（核心） | 你 | 圖片、GIF、影片、時鐘、感測器儀表板 |
| 渲染與編碼（核心） | 你 | 縮放／旋轉／裁切 → JPEG 或 H.264；儀表板以 Rust 繪製（例如 tiny-skia + 字型），**不依賴 WebView**，視窗關閉後照樣運作 |
| 傳輸（外掛） | 外掛作者 | 宣告解析度、支援格式、最高 FPS；把一幀送進裝置（握手、標頭、分塊） |

**外掛介面（概念）**
```
lcd_capabilities() -> { width: 400, height: 400, formats: ["jpeg","h264"], max_fps: 30,
                        local_playback: true }
lcd_send_frame(dev, frame)      -- frame 是核心編好的 bytes handle，外掛只組標頭再呼叫 bulk_write
lcd_upload_clip(dev, clip)      -- 選用：上傳整段影片給裝置自己循環播放
lcd_set_native_mode(dev, mode)  -- 選用：裝置內建時鐘／主題
```
- 影格資料**不複製進 Luau**：外掛拿到的是 handle，用 host 標準函式庫產生標頭（如 Lian Li 的 DES-CBC 標頭、CRC），payload 由 host 直接寫入 USB。
- 外掛用宣告的方式說明分塊規則（例如 TL LCD：每包 512 B、標頭 11 B），簡單的裝置不需要寫腳本。

**依內容選擇最省資源的模式**

| 內容 | 模式 | 持續負擔 |
|---|---|---|
| 靜態圖片 | 送一幀後停止 | 無 |
| 影片、GIF | 支援的裝置**上傳一次，由裝置自己循環播放**（Lian Li `0x1CBE` 系列有 start/stop play、query block 指令） | 無 |
| 時鐘、內建主題 | 裝置原生模式（例如 `SET_CLOCK`、主題索引） | 無 |
| 感測器儀表板 | 即時串流，但**內容有變才送**，預設 1–2 FPS | 低 |
| 桌面擷取、即時影片 | 即時串流，最高到裝置上限（TL LCD 約 30 FPS） | 高，使用者自行選用 |

**關閉與異常**
- 程式結束或外掛崩潰時，核心呼叫外掛的 `on_shutdown`，把裝置切回本機播放或內建模式，避免畫面卡在最後一幀。
- 睡眠前停止串流，喚醒後重新握手（裝置常會 reset）。

### 3.1.2 LCD 螢幕與滑鼠／耳機：通用部分歸核心，協定歸外掛

判斷標準：**多家廠商都有的功能，在核心定義成標準能力**（UI 可以統一呈現）；只有某家有的功能，外掛用 settings schema 宣告，由 UI 自動產生設定頁。

#### LCD 螢幕（Lian Li TL LCD、HydroShift 等）

畫面內容會一直變動（時鐘、溫度、GIF、影片），所以要拆開兩件事：

| 部分 | 歸屬 | 內容 |
|---|---|---|
| 內容來源 | 核心 | 圖片、GIF、影片、時鐘、感測器儀表板範本 |
| 渲染與編碼 | 核心 | 縮放、旋轉、亮度，編碼成 JPEG / H.264 / RGB565；依裝置上限排程 FPS |
| 傳送協定 | 外掛 | 宣告解析度、支援格式、最高 FPS、播放模式；每一幀只負責產生標頭，payload 由核心直接寫入 USB，不經過腳本 |

- 外掛宣告的播放模式有兩種：
  - `live`：每幀即時推送，例如 TL LCD 的 HID JPEG。
  - `upload`：把動畫一次上傳到裝置的儲存空間讓它自己循環播放，例如部分無線機種。這種模式上傳完就不耗主機資源，可用時優先使用。
- **背景耗用**：視窗關閉後串流仍持續。400×400 JPEG 30 FPS 的成本不高；感測器儀表板只在數值變化時重繪（約 1 FPS）；H.264 優先用 Media Foundation 硬體編碼。
- 自訂儀表板「範本」可以獨立成第二種外掛（純資料：版面 + 綁定哪些感測器），與裝置外掛無關，任何螢幕都能套用。

#### 韌體版本

韌體更新不在 zerorgb 的範圍內。外掛需讀取裝置的韌體版本，以選擇對應的協定（例如 ASUS Aura Gen1/Gen2）。

#### 滑鼠、鍵盤、耳機

**範圍決定（2026-12）：周邊以燈光控制為主。**

| 優先度 | 能力 | 說明 |
|---|---|---|
| **現在** | `Lighting` | 與其他 RGB 裝置共用同一套燈效與同步 |
| 之後再說 | `Dpi`、`PollingRate`、`Battery`、`OnboardProfiles` | API 先預留能力類型的擴充空間，不實作 |
| 之後再說 | 軟體巨集／按鍵注入、耳機音效（EQ、側音、虛擬環繞） | 暫不處理；日後要做時，輸入注入需另設權限並評估防作弊影響 |

外掛仍可用 settings schema 宣告少量裝置專屬的燈光相關設定（例如燈光亮度上限、閒置熄燈）。

**Windows 技術注意事項**：滑鼠與鍵盤的標準 HID 介面被系統獨佔，但原廠控制用的是另一個 vendor-defined 介面（usage page `0xFF00` 以上），`hidapi` 可以正常開啟。外掛 manifest 需要指定 usage page。

### 3.2 Tauri v2 資源管理實測

**實驗設定**（✅ 本機實測；程式碼、量測腳本與原始 CSV 在 `tools/tauri-mem-probe/`，重跑方式：`cargo build --release` 後執行 `measure.ps1 -Exe <exe> -Mode destroy|hide -OutCsv <csv>`）
- Tauri 2（release、LTO、`opt-level="s"`），系統列圖示 + 一個 1000×700 視窗；頁面為 400 個 LED 方格 + canvas，以 60 FPS 持續動畫（模擬 RGB 預覽）。
- 時間軸：t=0 開窗 → 20 s 關 → 45 s 開 → 65 s 關 → 90 s 開 → 110 s 關 → 140 s 結束。
- 模式 A `destroy`：`WebviewWindow::destroy()`，重開時重新 `WebviewWindowBuilder::build()`；`RunEvent::ExitRequested` 中 `prevent_exit()` 讓 app 常駐。
- 模式 B `hide`：`hide()` / `show()`。
- 每秒取樣整個行程樹（host + 所有 `msedgewebview2.exe` 子行程）的 Private Bytes 與 Working Set。
- 環境：Windows 10 Pro 19045、WebView2 Evergreen。

**結果**（Private Bytes 為整個行程樹的總和）

| 狀態 | 行程數（WebView2） | Private Bytes | Working Set | Host 自身 Private |
|---|---|---|---|---|
| 視窗開啟（兩種模式相同） | 7（6） | 約 **230 MB** | 約 375–383 MB | 約 5.2 MB |
| **destroy 後**（三輪皆同） | **1（0）** | **5.3 MB** | **26 MB** | 5.3 MB |
| hide 後 | 7（6） | 約 230 MB（**完全不釋放**） | 約 382 MB | 5.1 MB |

觀察：
- ✅ `destroy()` 最後一個 WebView 視窗後，**6 個 `msedgewebview2.exe` 子行程全部結束**，記憶體回到只剩 host 的 5.3 MB。
- ✅ 開／關三輪後回到相同數值（5.3 MB → 5.3 MB，Working Set 25.9 → 26.1 MB），**沒有觀察到累積洩漏**。
- ✅ `hide()` 完全不釋放（約 230 MB 常駐），不適合「背景常駐」需求。
- 重建視窗後 4 秒內即回到完整狀態（取樣間隔約 1 s，冷啟動延遲未精確量測）。
- 一個空的 Tauri host（含系統列）本身只佔約 5 MB Private，release exe 6.4 MB。

**結論與注意事項**
1. Tauri v2 的「關窗即銷毀、點系統列重建」在 Windows 上**實際有效**，單一行程就能達到 ~5 MB 背景佔用。必須攔截 `RunEvent::ExitRequested`（`code == None` 時 `prevent_exit()`），否則最後一個視窗關閉時 app 會結束。
2. 前提是**沒有其他 WebView 存活**（例如隱藏的 splash／背景 webview）；任何一個存活都會留住整組 WebView2 行程。
3. 本測試頁是純 HTML；React + shadcn 的實際頁面在**開啟時**會再多一些，但不影響關閉後的數值。
4. 本測試在 Win10 19045；Win11 與不同 WebView2 版本建議在 CI 或實機重跑一次（probe 程式可直接沿用）。

**架構選擇**

| | 單一行程（Tauri host 內含引擎） | 雙行程（daemon + 按需 UI） |
|---|---|---|
| 背景記憶體 | ✅ 約 5 MB（實測） | daemon 約數 MB（未實測，預期相近） |
| 實作複雜度 | 低 | 需要 IPC 協定、版本相容 |
| 隔離 | UI 端 Rust command panic 可能影響燈效／風扇控制 | UI 崩潰不影響散熱控制 |
| 更新 | 一起更新 | 可分開更新 |

**建議**：MVP 採**單一行程 + destroy**（已驗證可行、最簡單），但**引擎與裝置邏輯放在不依賴 Tauri 的 crate**，Tauri 層只做薄 IPC 轉接；之後若散熱控制的穩定性需要更強的隔離，再把引擎搬到獨立 daemon，不需改寫。

### 3.3 前端：React + shadcn/ui + 動態外掛 UI

- **可行**。WebView2 的記憶體主要是 Chromium 基線，React/shadcn 的額外成本相對小；關鍵是「不看的時候不存在」（§3.2）。
- **外掛 UI 不執行外掛提供的 React 程式碼**：外掛只宣告 settings schema（JSON Schema 子集 + UI hint：`slider`、`color`、`select`、`fan-curve`、`led-layout`），由 host 以 shadcn 元件渲染。可以評估現成的 JSON Schema 表單庫，但固定 widget 集合的自寫 renderer 更好控制。
- 真的需要客製 UI 的外掛：未來再開放**沙箱 iframe**（無 Tauri IPC 權限，只透過 `postMessage` 與 host 溝通）。
- **LED 預覽串流**不要走 JSON event：用 `tauri::ipc::Channel` 傳二進位 `ArrayBuffer`，UI 可見時才訂閱，限 30 FPS。
- Tauri 的 Rust 端只做 IPC 轉接，引擎 crate 不依賴 Tauri。日後若拆成 daemon（UI 走 named pipe），或改用原生 GUI（egui/Slint/gpui），引擎都不受影響。

---

## Task 4：階段性路線圖

### 4.1 Workspace 劃分建議

```
zerorgb/
├─ crates/
│  ├─ zerorgb-core        # 裝置模型、能力（Lighting/Fan/Pump/Lcd/Sensor）、色彩、佈局；不做 IO
│  ├─ zerorgb-transport   # hidapi、nusb（WinUSB）、smbus-client（→ helper IPC）、錄製/重播 mock
│  ├─ zerorgb-engine      # 效果引擎、幀排程（高解析度計時器）、合成、風扇曲線 + failsafe
│  ├─ zerorgb-plugin-host # 宣告式載入器 + Luau runtime + host API（WIT 定義）
│  ├─ zerorgb-media       # 圖片/GIF/影片解碼、縮放、JPEG（H.264 後期）
│  ├─ zerorgb-ipc         # daemon ↔ UI / helper 的版本化協定（named pipe + serde）
│  ├─ zerorgb-api         # 控制平面：Command/Query/Event 型別、權限範圍、優先層；產生 JSON Schema/OpenAPI
│  └─ adapters/           # 皆為可選 feature、執行時預設關閉
│     ├─ pipe             # named pipe（CLI 用）
│     ├─ http             # REST + WebSocket（axum）
│     ├─ mqtt             # Home Assistant MQTT Discovery（rumqttc）
│     └─ openrgb-sdk      # OpenRGB SDK v6 server（＋日後的 client），參考 lian-li-linux 的 MIT 實作
├─ apps/
│  ├─ zerorgb             # Tauri v2 app（src-tauri：系統列 + 引擎 host，一般權限）+ ui/（React + TS + Tailwind + shadcn）
│  │                      # 關窗 destroy，背景約 5 MB；日後可拆出 zerorgbd 獨立 daemon
│  ├─ zerorgb-smbus-helper# opt-in、需管理員、PawnIO（RAM、CPU 溫度）
│  └─ zerorgb-cli         # 使用者 CLI，binary 名為 `zerorgb`（經 named pipe 控制執行中的主程式）；抓包／除錯工具尚未實作，見 §5.2
├─ examples/plugins/      # 外掛範本與 API 示範（廠商外掛都在作者各自的 repo）
└─ docs/protocols/        # clean-room 協定文件（含來源紀錄）
```

### 4.2 分階段計畫

| 階段 | 內容 | 驗收 |
|---|---|---|
| **Phase 0：驗證 spike**（2–3 週） | ① Windows HID 列舉 + 與原廠軟體共存測試 ② `0x1CBE` 裝置驅動綁定確認（❓）③ 在 Win11 上重跑 Tauri 記憶體 probe，並量測 React 頁面開啟時的數值 ④ 同一個 driver 分別用 Luau 與 WASM 實作，比較開發體驗 ⑤ 建立 USBPcap 抓包/重播流程 | 每項輸出一頁結論 |
| **Phase 1：MVP（平台 + 2 個驗證用外掛）** | 平台：能力模型、通用燈效、風扇曲線 + failsafe、HID 傳輸、Luau 執行環境、系統列常駐、開機自啟、最小 UI；**控制平面 `zerorgb-api` + named pipe + CLI**。驗證用外掛（**放在獨立 repo**，依你手上的硬體挑選）：ASUS Aura USB 主機板燈控、Lian Li UNI HUB SL/AL（ENE 6K77） | 連續 72 小時無洩漏；daemon 常駐 < 20 MB；UI 能做的操作 CLI 都能做 |
| **Phase 2：外掛生態 + Home Assistant** | 凍結 host API v1；`zerorgb-plugin-index`（JSON 清單 + 檢查 bot）；App 內外掛商城（從作者 release 下載）；外掛範本、封包重播測試工具、文件與 AI 撰寫提示。**MQTT Discovery**（燈光、感測器；風扇需使用者勾選）、**OpenRGB SDK v6 server** | 外部作者在自己的 repo 寫好外掛，發 PR 加一行就能上架，之後更新不經過核心；HA 能自動發現並控制燈光 |
| **Phase 3：LCD** | 先做 TL LCD（HID + JPEG），再做 `0x1CBE` WinUSB 系列（DES 標頭 + JPEG），最後 H.264 與感測器儀表板 | 400×400 @ 30 FPS 穩定，CPU 佔用可接受 |
| **Phase 4：感測器** | GPU 溫度（NVML/ADLX，使用者模式）；CPU 溫度（PawnIO MSR 模組、或讀 LibreHardwareMonitor/HWiNFO 共享記憶體） | 風扇曲線可綁 CPU/GPU 溫度 |
| **Phase 5：RAM（實驗功能）** | smbus-helper + PawnIO；先唯讀診斷 → DDR4 ENE → DDR5（白名單、SMBIOS 識別、mutex、電源事件） | 預設關閉；有明確風險提示 |
| **Phase 6：生態** | Lian Li 無線系列、WASM 後端、Windows Dynamic Lighting 互通、REST/WebSocket API（token + 權限範圍 + OpenAPI）、HACS 自訂整合（有需求再做）、視需要拆出 `zerorgbd`／Windows Service | — |

### 4.3 此類專案最常見的瓶頸

1. **與原廠軟體搶裝置**：Armoury Crate、L-Connect 3、iCUE、Synapse 會持續寫入，造成閃爍或互相覆蓋。OpenRGB 對 Corsair、Razer 甚至另外實作了全域 mutex（`Global\CorsairLinkReadWriteGuardMutex`、`Global\RazerLinkReadWriteGuardMutex`）來與原廠軟體協調。
2. **硬體多樣性 + 無法取得測試硬體**：同一 PID 不同韌體（Aura Gen1/Gen2）。對策：transport 層的錄製/重播 mock，讓社群提交抓包作為回歸測試。
3. **時序與吞吐**：ENE 6K77 指令需間隔約 20 ms；Windows 預設計時器解析度約 15.6 ms → 用 `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`，每台裝置獨立的幀時鐘，不要全域同步阻塞。
4. **熱插拔、睡眠喚醒、USB 重置**：需要完整的重新列舉與狀態重新套用（`lian-li-linux` 有 `transport_lost()` 與重開邏輯，可參考）。
5. **kernel driver 依賴**：RAM 與 **CPU 溫度**都需要 PawnIO；這也代表**風扇曲線**這個看似基本的功能也會碰到驅動與防作弊問題。
6. **散熱安全**：風扇/幫浦控制錯誤可能損壞硬體。failsafe 必須在 host，並有單元測試。
7. **媒體管線**：FFmpeg 的 LGPL/GPL 授權與 Windows 建置體積；建議 JPEG 純 Rust、H.264 用系統 Media Foundation。
8. **發佈**：未簽章的 exe 會觸發 SmartScreen；自啟動、單一實例、更新機制。
9. **授權衛生**：GPL-2.0-only 來源必須走 clean-room；GPL-2.0-or-later 來源可直接移植但需逐檔記錄來源與授權，越早建立此流程越好。
10. **多入口的狀態衝突**：UI、CLI、HA、OpenRGB client 同時下命令時，若沒有優先層與單一狀態來源，就會出現燈效互相覆蓋、UI 顯示和實際狀態不一致。要在控制平面一開始就設計好（§5.1）。
11. **對外開放 API 的安全性**：風扇／幫浦控制開放到區域網路，等於讓網路上的請求能影響硬體散熱。預設只綁 localhost，並以 token 權限範圍和 host 端安全下限把關。

---

## Task 5：對外介面（API / CLI / Home Assistant）

### 5.1 核心原則：一個控制平面，多個轉接層

```
                       ┌─────────── 控制平面 zerorgb-api ───────────┐
 Tauri UI ──(Tauri IPC)─┤ Command：set_lighting / set_fan / apply_profile / push_lcd …
 CLI ────(named pipe)───┤ Query  ：devices / capabilities / state / sensors
 REST + WebSocket ──────┤ Event  ：state_changed / device_added / sensor_tick / alert
 MQTT（HA Discovery）────┤ 權限範圍：read / lighting / cooling / lcd / admin
 OpenRGB SDK server ────┤ 優先層：安全警報 > 外部暫時覆寫（可設 TTL）> 使用者設定檔
                       └──────────────── 引擎 / 裝置層 ─────────────────┘
```

- 轉接層只認**核心的能力模型**（`Lighting`、`Fan`、`Sensor`、`Lcd`…），不認任何廠商。所以任何外掛支援的新裝置，都會自動出現在 CLI、API、HA、OpenRGB client 上，外掛作者不用額外做事（與 §3.1.1「核心不含廠商程式碼」一致）。
- 命令、查詢、事件的型別**只定義一次**（Rust 型別 + serde，並自動產生 JSON Schema / OpenAPI），每個入口只負責協定轉換。這樣新增入口時不會出現「UI 能做、API 不能做」的落差。
- **狀態唯一來源**：任何入口改了狀態，都以事件廣播給其他入口（UI 即時更新、MQTT 回報 state、SDK v6 推送更新）。
- **衝突優先層**：Home Assistant 把燈改成紅色時，原本執行中的設定檔效果怎麼辦？建議分三層：① 安全警報（過熱閃紅，最高）② 外部暫時覆寫（可帶 TTL，到期回到設定檔）③ 使用者設定檔。`lian-li-linux` 的「過熱時所有燈切成警示色」就是第 ① 層的例子。
- **散熱安全一律由 host 把關**：不管命令從哪個入口進來，都不能低於最低轉速，幫浦也不能設成 0。手動覆寫風扇要有逾時，到期後回到自動曲線。

### 5.2 CLI

- 名稱 `zerorgb`，透過 **named pipe**（`\\.\pipe\zerorgb`）連到執行中的主程式。pipe 的 ACL 只開放目前使用者，本機使用不需要 token。
- 指令範例（對應現有 `apps/zerorgb-cli` 的子指令）：
  ```
  zerorgb --json devices
  zerorgb light set <device-id>#<zone> --color ff0080
  zerorgb light set all --effect rainbow --speed 60
  zerorgb fan set <device-id> <channel> --percent 45 --ttl 600
  zerorgb display <device-id>#<display> image ./cat.gif --fit cover
  zerorgb watch               # 串流事件直到中斷
  ```
  現有子指令另有 `status`、`effects`、`plugins`、`settings`、`clear`、`rescan`、`reload`。`--ttl` 單位為秒。目前 CLI **沒有 profile 子指令**，列為待補。
- `--json` 為全域旗標，方便工作排程器、AutoHotkey、Stream Deck、PowerShell 腳本呼叫；exit code 規範尚未定義，列為待做。
- 除錯子指令（`zerorgb debug probe`、`capture record/replay`、`--standalone`）**目前均未實作**，CLI 只能連到執行中的主程式。規劃：抓包錄製/重播做成獨立工具（Phase 0 使用），或加為除錯子指令；`--standalone` 需另行設計，因為直接開裝置會與主程式搶 HID。
- CLI 同時也是**控制平面最好的測試工具**，建議和 MVP 一起做。

### 5.3 REST + WebSocket API

- 預設**關閉**；開啟後預設只綁 `127.0.0.1`。
- 要開放到區域網路（例如 HA 在另一台機器上）時：必須明確開啟、使用 bearer token 並依權限範圍發 token（例如給 HA 的 token 只有 `read + lighting`），並建議開 TLS 或只在可信任的網段使用。
- 技術：`axum` + WebSocket 推送事件；用 `utoipa` 之類的工具產生 OpenAPI 文件，讓第三方和 AI 都能直接產生 client。
- LCD 上傳要限制檔案大小與格式，在 host 端轉碼，避免 API 被拿來塞爆記憶體。
- 可選用 mDNS／zeroconf（`_zerorgb._tcp`）宣告服務，方便日後 HA 自訂整合自動發現。

### 5.4 Home Assistant 整合：三條路

| 方案 | 要寫的程式 | 能力 | 缺點 |
|---|---|---|---|
| **A. OpenRGB SDK server** | 只寫 zerorgb 端（SDK 協定 server） | ✅ HA Core **2025.11** 起內建 OpenRGB 整合（Light 平台、config flow）；OpenRGB GUI、openrgb-python、Artemis 等工具也能直接連 | 只有燈光；HA 端**每 15 秒輪詢**，**不支援 per-zone／per-LED**；沒有風扇、感測器、LCD |
| **B. MQTT Discovery**（建議主力） | 只寫 zerorgb 端（`rumqttc`） | `light`（JSON schema，含 `effect_list`、RGB、亮度）、`fan`（百分比）、`sensor`（RPM、溫度）、`select`（設定檔）、`button`、`number`；有 availability／LWT，電腦關機時 HA 顯示「無法使用」；Node-RED 等其他工具也能用 | 使用者需要 MQTT broker（HA 的 Mosquitto 外掛很普遍） |
| **C. 自訂 HA 整合（HACS，Python）** | zerorgb 端 + 一個 Python 專案 | 體驗最好：zeroconf 自動發現、config flow、自訂服務（例如 `zerorgb.push_lcd_image`） | 要多維護一個 Python 程式庫，並跟上 HA 的版本變動 |

**建議順序**：B（MQTT）先做，因為功能最完整，而且不用維護 HA 端程式。A（SDK server）接著做，成本低、相容性收益大。C 等社群有需求再做，可以建立在 REST/WS API 之上。

**OpenRGB SDK 的實作細節**
- ✅ 協定是二進位 TCP，封包標頭固定為 `"ORGB"` magic + dev_id + pkt_id + size。目前版本 **v6（OpenRGB 1.0）**，新增了 ACK、server／client flags、更新回呼（update callbacks）等。
- ✅ `lian-li-linux` 有 **MIT 授權的 SDK v6 server 實作**（`crates/lianli-daemon/src/openrgb_server*`），對 v0–5 的舊 client 也有相容處理 → 優先參考或重用這份，**不要從 OpenRGB 的 GPL 原始碼移植**（協定文件 `OpenRGBSDK.md` 位在 GPL repo 內，只取協定事實）。
- 預設埠避開 6742（OpenRGB 本身的預設埠），以免和同時安裝的 OpenRGB 衝突；`lian-li-linux` 用的是 6743。
- 文件中要提醒使用者：若同時使用 OpenRGB，需停用 OpenRGB 對同一批裝置的原生偵測，避免兩邊同時寫入。
- 方向要分清楚：這裡講的是 **SDK server**（讓別人控制 zerorgb）。§3.1.1 表格中的「OpenRGB SDK 網路協定」也可以反過來做成 **SDK client**（讓 zerorgb 控制 OpenRGB 已支援、但 zerorgb 還沒有外掛的裝置）。兩者共用同一份封包編解碼，可以放在同一個 crate。

**HA 實體對應建議**
- 一個 HA 裝置對應一個實體硬體（UNI HUB、主機板）；每個燈光 zone 是一個 `light`，每個風扇群組是一個 `fan` 加一個 RPM `sensor`。
- `light` 的效果清單直接取自引擎的效果清單；per-LED 不開放給 HA（對自動化沒有意義，而且 MQTT 流量太大）。
- 散熱相關實體（`fan`）預設**不開放**，需要使用者在設定中勾選。
- 系統狀態（目前設定檔、CPU/GPU 溫度）用 `sensor` / `select` 開放。

### 5.5 對架構的影響

- 新增 crate：`zerorgb-api`（控制平面型別、權限範圍、優先層），以及 `adapters/`（`pipe`、`http`、`mqtt`、`openrgb-sdk`）。
- 每個轉接層都是**可選的 cargo feature**，並在執行時預設關閉，維持「低資源佔用」的定位。MQTT client 和 HTTP server 閒置時都只有一點點常駐成本，但仍應讓使用者自己決定要不要開。
- 單一行程（Tauri host）的決定**不受影響**：這些服務都跑在 host 的 tokio runtime 裡，關掉 UI 一樣保留約 5 MB 的基線（加上啟用的轉接層）。
- 什麼情況下要拆出獨立 daemon：如果要在**登入前**就讓 HA 控制燈光（必須做成 Windows Service），或是想讓 API／HA 長期使用時與 UI 崩潰完全隔離，就把引擎與轉接層搬到 `zerorgbd`。因為控制平面一開始就和 Tauri 分開設計，搬遷不需要重寫。

---

## 待你決定 / 需要實機驗證的事項

- 你手上實際有哪些裝置？（決定 Phase 1 的 driver 清單）
- 是否接受「RAM 功能需要使用者另外安裝 PawnIO」？
- 外掛腳本語言偏好 Luau，還是 JS（貼近 SignalRGB 生態）？
- 你的 Home Assistant 環境有沒有 MQTT broker？（決定 HA 整合先做 MQTT 還是先做 OpenRGB SDK）
- 是否需要「登入前」就能由 HA 控制？（需要的話，提早拆出 Windows Service）
- ❓ `0x1CBE` 裝置在 Windows 上的驅動綁定；❓ PawnIO 與 Vanguard/EAC 的相容性。

---

## 參考來源

**RAM / 驅動 / 防作弊**
- [OpenRGB issue #2227：WinRing0 已知漏洞](https://gitlab.com/CalcProgrammer1/OpenRGB/-/issues/2227)
- [OpenRGB MR !2885：從 WinRing0 改用 PawnIO](https://gitlab.com/CalcProgrammer1/OpenRGB/-/merge_requests/2885)
- [OpenRGB MR !2833：PawnIO SMBus 模組](https://gitlab.com/CalcProgrammer1/OpenRGB/-/merge_requests/2833)
- [OpenRGB Release History（1.0，2026-09-11）](https://openrgb.org/releases.html)
- [Microsoft：VulnerableDriver:WinNT/Winring0 警示](https://support.microsoft.com/en-us/windows/security/threat-malware-protection/microsoft-defender-antivirus-alert-vulnerabledriver-winnt-winring0)
- [Microsoft recommended driver block rules](https://learn.microsoft.com/en-us/windows/security/application-security/application-control/app-control-for-business/design/microsoft-recommended-driver-block-rules)
- [KB5020779：易受攻擊驅動封鎖清單](https://support.microsoft.com/en-us/kb/5020779)
- [Gamers Nexus：WinRing0 歷史](https://gamersnexus.net/features/insecure-code-vs-entire-rgb-industry-winring-0-driver-ft-wendell-level1-techs)
- [namazso/PawnIO](https://github.com/namazso/PawnIO) ・ [PawnIO.Modules](https://github.com/namazso/PawnIO.Modules)
- [FACEIT：Forbidden driver 清單](https://support.faceit.com/hc/en-us/articles/360014237259--Forbidden-driver-error-message-and-blocked-drivers) ・ [PawnIO.Setup issue #1](https://github.com/namazso/PawnIO.Setup/issues/1) ・ [FanControl discussion #3537](https://github.com/Rem0o/FanControl.Releases/discussions/3537)
- [FanControl issue #1694（Vanguard 阻擋 inpoutx64）](https://github.com/Rem0o/FanControl.Releases/issues/1694) ・ [OpenRGB issue #316：Vanguard 不相容](https://gitlab.com/CalcProgrammer1/OpenRGB/-/issues/316)
- [Riot：Vanguard On-Demand](https://www.riotgames.com/en/news/vanguard-on-demand)
- [Talos：CVE-2025-3464（AsIO3.sys）](https://talosintelligence.com/vulnerability_reports/TALOS-2025-2150) ・ [NVD CVE-2025-3464](https://nvd.nist.gov/vuln/detail/CVE-2025-3464)
- [OpenRGB issue #4934：DDR5 偵測 / SPD 損毀 meta-thread](https://gitlab.com/CalcProgrammer1/OpenRGB/-/issues/4934) ・ [MR !2548：ENE 避開 0x7E](https://gitlab.com/CalcProgrammer1/OpenRGB/-/merge_requests/2548)
- [Tom's Hardware：Gigabyte BIOS 更新避免 DDR5 SPD 損毀](https://www.tomshardware.com/news/gigabyte-motherboard-firmware-update-saving-your-ddr5-ram-from-corruption)
- [TechPowerUp 討論（SPD Write Disable）](https://www.techpowerup.com/forums/goto/post?id=5560137)
- [Windows Dynamic Lighting / LampArray](https://learn.microsoft.com/windows/uwp/devices-sensors/lighting-dynamic-lamparray)

**協定**
- [sgtaziz/lian-li-linux（MIT）](https://github.com/sgtaziz/lian-li-linux) ・ [byrdltd/whyLIAN（MIT）](https://github.com/byrdltd/whyLIAN)
- [OpenRGB Wiki：ASUS Aura USB](https://openrgb-wiki.readthedocs.io/en/latest/asus/ASUS-Aura-USB/) ・ [ASUS Aura Overview](https://openrgb-wiki.readthedocs.io/en/latest/asus/ASUS-Aura-Overview/)
- [OpenRGB issue #3929：Aura ARGB Gen2](https://gitlab.com/CalcProgrammer1/OpenRGB/-/issues/3929) ・ [issue #4222：Gen1 切換](https://gitlab.com/CalcProgrammer1/OpenRGB/-/issues/4222)
- [nusb（docs.rs）](https://docs.rs/nusb)

**授權**
- [Clean room design（Wikipedia）](https://en.wikipedia.com/wiki/Cleanroom_design)
- [OSI license-discuss：Clean room reverse engineering](https://lists.opensource.org/pipermail/license-discuss_lists.opensource.org/2009-December/016507.html)
- [LWN 討論](https://lwn.net/Articles/1040673)

**API / Home Assistant**
- [Home Assistant：OpenRGB 整合](https://home-assistant.io/integrations/openrgb) ・ [koying/openrgb_ha（HACS）](https://github.com/koying/openrgb_ha)
- [Home Assistant：MQTT Light](https://www.home-assistant.io/integrations/light.mqtt/)
- [OpenRGB SDK](https://openrgb.org/sdk.html) ・ [openrgb-python 協定實作](https://openrgb-python.readthedocs.io/en/stable/_modules/openrgb/network.html)
- [OpenRGB issue #4218：HA 燈光控制需求](https://gitlab.com/CalcProgrammer1/OpenRGB/-/issues/4218) ・ [signalrgb-homeassistant](https://www.github.com/hyperb1iss/signalrgb-homeassistant)

**外掛 / 前端**
- [khvzak/script-bench-rs](https://github.com/khvzak/script-bench-rs) ・ [Rhai benchmarks](https://rhai.rs/book/about/benchmarks.html)
- [SignalRGB Plugin 文件](https://docs.signalrgb.com/developer/plugins/) ・ [Writes and Reads](https://docs.signalrgb.com/plugins/writes-and-reads)
- [Wasmtime minimal embedding](https://docs.wasmtime.dev/examples-minimal.html) ・ [Extism issue #666](https://github.com/extism/extism/issues/666)
- [Tauri v2 release notes](https://v2.tauri.app/release/tauri/all-versions/) ・ [Tauri v2 menubar app 心得](https://dev.to/hiyoyok/building-a-menubar-app-with-tauri-v2-what-nobody-tells-you-9a2)
