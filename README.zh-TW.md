<div align="center">
  <img src="apps/zerorgb/logo.svg" alt="zerorgb logo" width="88" height="88" />
  <h1>zerorgb</h1>
  <p>
    輕量、開源的 Windows RGB 燈光、風扇曲線與 LCD 螢幕控制工具，使用 Rust 撰寫。
  </p>
  <p>
    <a href="README.md">English</a> | <a href="README.zh-CN.md">简体中文</a> | <strong>繁體中文</strong>
  </p>
  <p>
    <a href="https://github.com/sao-coding/zerorgb/actions/workflows/ci.yml"><img src="https://github.com/sao-coding/zerorgb/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
    <a href="https://github.com/sao-coding/zerorgb/releases"><img src="https://img.shields.io/github/v/release/sao-coding/zerorgb?include_prereleases" alt="Release" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0--or--later-blue.svg" alt="License" /></a>
    <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D6.svg" alt="Platform" />
  </p>
</div>

---

作為肥大原廠控制套件（Armoury Crate、L-Connect 3 等）的開源替代方案，`zerorgb` 擁有**約 5 MB 的背景系統匣記憶體佔用**與**沙盒化 Luau 外掛系統**，社群無需重新編譯主程式即可擴充新硬體支援。

> **目前狀態：v0.1（積極開發中）。** 下方列出的內建硬體外掛皆已在真實硬體上實測通過，並內建記憶體（RAM）SMBus 燈效支援（透過 PawnIO 選擇性啟用）及虛擬展示裝置，沒有實體硬體也能完整體驗全套功能。

---

## 介面截圖

<table>
  <tr>
    <td align="center" width="33%">
      <img src="docs/images/ui-lighting.png" alt="燈光控制" />
      <br /><sub><b>燈光控制</b> — 單一裝置與全域燈效同步</sub>
    </td>
    <td align="center" width="33%">
      <img src="docs/images/ui-displays.png" alt="即時 LCD 儀表板預覽" />
      <br /><sub><b>即時 LCD 螢幕</b> — 360° 向量感測器儀表板與多元件面板</sub>
    </td>
    <td align="center" width="33%">
      <img src="docs/images/ui-fans.png" alt="風扇控制" />
      <br /><sub><b>風扇控制</b> — 溫控曲線、安全保護與即時轉速</sub>
    </td>
  </tr>
</table>

---

## 設計理念

- **平台與驅動分離。** 核心 Rust crate 不含任何廠商特定程式碼，所有裝置皆由 `plugin.toml` 與沙盒化的 Luau 腳本驅動。官方外掛位於主程式旁的 [`plugins/`](plugins) 目錄；使用者可將第三方外掛放入 `%APPDATA%\zerorgb\plugins`（相同 ID 會覆蓋內建版本）。詳見 [`docs/plugin-api.md`](docs/plugin-api.md)。
- **背景極致輕量。** 關閉視窗即銷毀 WebView，系統匣常駐程序記憶體僅約 **5 MB**。
- **統一控制平面。** 桌面 UI、`zerorgb` CLI（`\\.\pipe\zerorgb` 具名管道）、[HTTP + WebSocket API](docs/api.md)、[MQTT 裝置介面](docs/mqtt.md)、[OpenRGB SDK 伺服器](docs/openrgb.md) 以及 [Home Assistant 整合](integrations/home-assistant/README.md) 皆共用同一套指令與事件模型。
- **主機端安全防護。** 風扇曲線、最低轉速下限與感測器失效保護均由 `zerorgb-engine` 統一強制執行。
- **預設不需核心驅動。** USB HID、WinUSB Bulk、NVIDIA GPU I2C（`NvAPI`）與系統感測器（Win32 CPU/RAM、NVML GPU、HWiNFO 共享記憶體）全數在使用者模式執行，無需系統管理員權限。
- **睡眠 / 喚醒自癒。** 監聽 Windows `WM_POWERBROADCAST`，在 S3/S4 睡眠前乾淨釋放 USB/HID 控制代碼，喚醒後自動重新枚舉裝置並恢復燈光、風扇策略與 LCD 畫面。

---

## 支援的硬體

| 外掛 / 模組 | 支援硬體 | 功能 |
|---|---|---|
| [`plugins/lianli-wireless`](plugins/lianli-wireless) | 聯力無線 TX/RX 接收器、TL V2 / SL V3 LCD 風扇 | RGB 燈光、風扇調速、RPM 讀取、400×400 LCD |
| [`plugins/lianli-universal-screen`](plugins/lianli-universal-screen) | 聯力 8.8" 副螢幕（`1cbe:a088` / `0416:8050`） | 480×1920 寬螢幕 LCD + 60 顆 LED 燈環 |
| [`plugins/asus-aura`](plugins/asus-aura) | 華碩 Aura USB 主機板 | 多區域 RGB 燈光（淨室逆向規格） |
| [`plugins/asus-ene-gpu`](plugins/asus-ene-gpu) | 華碩顯示卡（NVIDIA GPU I2C ENE 控制器） | 顯示卡 RGB 燈光（淨室逆向規格） |
| [`plugins/asus-tuf-lc3-lcd`](plugins/asus-tuf-lc3-lcd) | 華碩 TUF GAMING LC III 360 ARGB LCD 水冷（`0b05:1c7b`） | 320×320 HID LCD 螢幕 |
| 內建 `zerorgb-ram` | DDR4 / DDR5 記憶體 SMBus（ENE / Kingston / Corsair） | 記憶體 RGB 燈光（需搭配 [PawnIO](docs/pawnio-and-ram.md)） |
| [`examples/plugins`](examples/plugins) | 虛擬展示燈條、風扇與雙 LCD 螢幕 | 無硬體完整測試全棧（`ZERORGB_DEMO=1`） |

---

## 安裝與快速上手

前往 [Releases](https://github.com/sao-coding/zerorgb/releases) 下載最新的 Windows x64 版本：
- **安裝程式（`zerorgb-*-setup.exe`）**：標準 NSIS 安裝包。
- **免安裝版（`zerorgb-*-windows-x64-portable.zip`）**：解壓即可執行 `zerorgb.exe`（內含 `zerorgb-cli.exe` 與內建 `plugins/`）。

### 關於 PawnIO 與系統管理員權限（僅記憶體燈效需要）
- **USB / HID / 顯示卡裝置**：**不需安裝 PawnIO**，也**不需系統管理員權限**。
- **主機板記憶體（RAM）RGB**：透過 [PawnIO](https://pawnio.eu/) 存取 SMBus，目前需要**安裝 PawnIO** 並**以系統管理員身分執行 `zerorgb`**。詳細設定、免 UAC 開機自動啟動工作排程與關閉 SMBus 偵測（`ZERORGB_SMBUS_RAM=0`）請參閱 [`docs/pawnio-and-ram.md`](docs/pawnio-and-ram.md)。

---

## CLI 常用指令

`zerorgb-cli`（`zerorgb`）透過 `\\.\pipe\zerorgb` 與執行中的系統匣程式通訊：

```powershell
zerorgb devices
zerorgb sensors
zerorgb light set all --effect rainbow_wave --speed 70
zerorgb display <TARGET> image path\to\image.png --fit contain --brightness 80
zerorgb display <TARGET> gauge --sensor gpu0:temp --style ring --label GPU --accent ff66ff
zerorgb display <TARGET> panel --layout dashboard --sensors gpu0:temp,gpu0:load,system:cpu.load,system:ram.load
zerorgb display <TARGET> off
```

---

## 專案結構

| 路徑 | 用途 |
|---|---|
| `crates/zerorgb-core` | 裝置與能力模型、傳輸與驅動契約（無 IO） |
| `crates/zerorgb-api` | 控制平面：指令、查詢、事件與通訊格式 |
| `crates/zerorgb-display` | 螢幕算圖與編碼管線（`tiny-skia` + `ab_glyph` 360° 儀表板與多元件面板、SIMD `jpeg-encoder`） |
| `crates/zerorgb-engine` | 燈光特效與含安全保護的風扇曲線計算 |
| `crates/zerorgb-transport` | HID（`hidapi`）、USB Bulk（`nusb`）、GPU I2C（`NvAPI`）、SMBus（`PawnIO`）與虛擬後端 |
| `crates/zerorgb-ram` | 內建 SMBus 記憶體 RGB 驅動（ENE / Kingston / Corsair） |
| `crates/zerorgb-plugin-host` | 沙盒化 Luau 外掛載入器與 `plugin_run` 測試工具 |
| `crates/zerorgb-runtime` | 裝置註冊表、`SensorHub`（Win32 / NVML / HWiNFO SM2）、螢幕播放引擎、睡眠/喚醒生命週期 |
| `crates/zerorgb-pipe` | 具名管道伺服器（`\\.\pipe\zerorgb`） |
| `crates/zerorgb-http` | 原生 HTTP + WebSocket API 伺服器（`zerorgb-http`） |
| `crates/zerorgb-mqtt` | 外部 MQTT Broker 裝置介面（`mqtt_light`） |
| `crates/zerorgb-openrgb` | OpenRGB 相容 SDK 伺服器 |
| `crates/zerorgb-nvapi-i2c` | NvAPI GPU I2C 封裝 |
| `apps/zerorgb` | Tauri v2 桌面應用（系統匣、`WM_POWERBROADCAST`、React + shadcn UI 與即時 LCD 預覽） |
| `apps/zerorgb-cli` | `zerorgb` 命令列工具 |
| `integrations/home-assistant` | Home Assistant HACS 自訂整合 |
| `plugins/` | 官方內建硬體外掛 |
| `examples/plugins/` | 虛擬展示外掛 |

---

## 文件導覽

- [外掛 API 參考](docs/plugin-api.md) — 撰寫、沙盒限制與測試 Luau 硬體外掛
- [系統感測器與即時 LCD 螢幕](docs/sensors-and-displays.md) — `SensorHub`、`Gauge` / `Panel` 算圖與睡眠喚醒自癒
- [原生 HTTP + WebSocket API](docs/api.md) — REST 端點、WebSocket 事件與 OpenAPI
- [MQTT 裝置](docs/mqtt.md) — 外部 MQTT Broker 與 `mqtt_light` 協定預設
- [OpenRGB 相容伺服器](docs/openrgb.md) — OpenRGB SDK 伺服器與用戶端相容性
- [Home Assistant 整合](integrations/home-assistant/README.md) — HACS 自訂元件安裝說明
- [PawnIO 與記憶體 RGB 權限說明](docs/pawnio-and-ram.md) — 何時需要 PawnIO/管理員權限、自啟方案與防作弊說明
- [多語系支援 (i18n)](docs/i18n.md) — 介面與外掛在地化
- [硬體與協定逆向文件](docs/protocols) — 淨室協定分析與規格
- [貢獻與發版流程](CONTRIBUTING.md) — 本地開發、測試與 Knope / Changeset 流程

---

## 本地開發

環境需求：**Rust (stable 1.85+)**、**Node.js 20+**、**WebView2 執行階段**（Windows 10/11 已預裝）。

```powershell
# 無硬體執行：使用虛擬展示裝置
$env:ZERORGB_DEMO = "1"
$env:ZERORGB_PLUGIN_DIRS = "$PWD\examples\plugins"
cd apps/zerorgb; npm install; npx tauri dev

# 在另一個終端機使用 CLI
cargo run -p zerorgb-cli -- devices
cargo run -p zerorgb-cli -- sensors
cargo run -p zerorgb-cli -- light set all --effect rainbow_wave --speed 70
```

執行單元測試與外掛封包測試：

```powershell
cargo test --workspace --lib --bins
bash tools/check-plugins.sh
```

---

## 授權條款

`zerorgb` 採用 [GNU Affero General Public License v3.0 or later](LICENSE)（`AGPL-3.0-or-later`）開源授權。

因本專案相容 GPL，來自 GPL-2.0-or-later 專案（如 OpenRGB）的程式碼與協定知識可直接移植，但須保留原始版權聲明並在對應元件的 `NOTICE` / `protocol_provenance` 記錄來源與 commit。嚴禁複製僅限 GPL-2.0（GPL-2.0-only）的程式碼。內建外掛在來源允許的情況下保留各自寬鬆授權（`MIT`）。
