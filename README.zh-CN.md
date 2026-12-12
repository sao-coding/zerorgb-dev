<div align="center">
  <img src="apps/zerorgb/logo.svg" alt="zerorgb logo" width="88" height="88" />
  <h1>zerorgb</h1>
  <p>
    轻量、开源的 Windows RGB 灯光、风扇曲线与 LCD 屏幕控制工具，使用 Rust 编写。
  </p>
  <p>
    <a href="README.md">English</a> | <strong>简体中文</strong> | <a href="README.zh-TW.md">繁體中文</a>
  </p>
  <p>
    <a href="https://github.com/sao-coding/zerorgb/actions/workflows/ci.yml"><img src="https://github.com/sao-coding/zerorgb/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
    <a href="https://github.com/sao-coding/zerorgb/releases"><img src="https://img.shields.io/github/v/release/sao-coding/zerorgb?include_prereleases" alt="Release" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0--or--later-blue.svg" alt="License" /></a>
    <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D6.svg" alt="Platform" />
  </p>
</div>

---

作为笨重官方控制套件（Armoury Crate、L-Connect 3 等）的开源替代方案，`zerorgb` 拥有**约 5 MB 的后台托盘内存占用**与**沙盒化 Luau 插件系统**，社区无需重新编译主程序即可扩展新硬件支持。

> **当前状态：v0.1（积极开发中）。** 下方列出的内置硬件插件均已在真实硬件上实测通过，同时内置内存（RAM）SMBus 灯效支持（通过 PawnIO 可选启用）及虚拟演示设备，无硬件也能完整运行全套功能。

---

## 界面截图

<table>
  <tr>
    <td align="center" width="33%">
      <img src="docs/images/ui-lighting.png" alt="灯光控制" />
      <br /><sub><b>灯光控制</b> — 单设备与全局灯效同步</sub>
    </td>
    <td align="center" width="33%">
      <img src="docs/images/ui-displays.png" alt="实时 LCD 仪表盘预览" />
      <br /><sub><b>实时 LCD 屏幕</b> — 360° 矢量传感器仪表盘与多组件面板</sub>
    </td>
    <td align="center" width="33%">
      <img src="docs/images/ui-fans.png" alt="风扇控制" />
      <br /><sub><b>风扇控制</b> — 温控曲线、安全保护与实时转速</sub>
    </td>
  </tr>
</table>

---

## 设计理念

- **平台与驱动分离。** 核心 Rust crate 不包含任何厂商特定代码，所有设备均由 `plugin.toml` 与沙盒化的 Luau 脚本驱动。官方插件位于主程序旁的 [`plugins/`](plugins) 目录；用户可将第三方插件放入 `%APPDATA%\zerorgb\plugins`（相同 ID 将覆盖内置版本）。详见 [`docs/plugin-api.md`](docs/plugin-api.md)。
- **后台极致轻量。** 关闭主窗口即销毁 WebView，托盘常驻进程内存占用仅约 **5 MB**。
- **统一控制平面。** 桌面 UI、`zerorgb` CLI（`\\.\pipe\zerorgb` 命名管道）、[HTTP + WebSocket API](docs/api.md)、[MQTT 设备适配器](docs/mqtt.md)、[OpenRGB SDK 服务端](docs/openrgb.md) 以及 [Home Assistant 集成](integrations/home-assistant/README.md) 均共享同一套命令与事件模型。
- **主机端安全保护。** 风扇曲线、最低转速下限及传感器失效回退均由 `zerorgb-engine` 统一强制执行。
- **默认无需内核驱动。** USB HID、WinUSB Bulk、NVIDIA GPU I2C（`NvAPI`）以及系统传感器（Win32 CPU/RAM、NVML GPU、HWiNFO 共享内存）全部在用户态运行，无需管理员权限。
- **睡眠 / 唤醒自愈。** 监听 Windows `WM_POWERBROADCAST`，在 S3/S4 睡眠前优雅释放 USB/HID 句柄，唤醒后自动重新枚举设备并恢复灯光、风扇策略与 LCD 画面。

---

## 支持的硬件

| 插件 / 模块 | 支持硬件 | 功能 |
|---|---|---|
| [`plugins/lianli-wireless`](plugins/lianli-wireless) | 联力无线 TX/RX 接收器、TL V2 / SL V3 LCD 风扇 | RGB 灯光、风扇调速、RPM 读取、400×400 LCD |
| [`plugins/lianli-universal-screen`](plugins/lianli-universal-screen) | 联力 8.8" 副屏（`1cbe:a088` / `0416:8050`） | 480×1920 宽屏 LCD + 60 颗 LED 灯环 |
| [`plugins/asus-aura`](plugins/asus-aura) | 华硕 Aura USB 主板 | 多区域 RGB 灯光（净室逆向规格） |
| [`plugins/asus-ene-gpu`](plugins/asus-ene-gpu) | 华硕显卡（NVIDIA GPU I2C ENE 控制器） | 显卡 RGB 灯光（净室逆向规格） |
| [`plugins/asus-tuf-lc3-lcd`](plugins/asus-tuf-lc3-lcd) | 华硕 TUF GAMING LC III 360 ARGB LCD 水冷（`0b05:1c7b`） | 320×320 HID LCD 屏幕 |
| 内置 `zerorgb-ram` | DDR4 / DDR5 内存 SMBus（ENE / Kingston / Corsair） | 内存 RGB 灯光（需配合 [PawnIO](docs/pawnio-and-ram.md)） |
| [`examples/plugins`](examples/plugins) | 虚拟演示灯带、风扇与双 LCD 屏幕 | 无硬件完整测试全栈（`ZERORGB_DEMO=1`） |

---

## 安装与快速上手

前往 [Releases](https://github.com/sao-coding/zerorgb/releases) 下载最新的 Windows x64 版本：
- **安装包（`zerorgb-*-setup.exe`）**：标准 NSIS 安装程序。
- **便携版（`zerorgb-*-windows-x64-portable.zip`）**：解压即可运行 `zerorgb.exe`（内含 `zerorgb-cli.exe` 与内置 `plugins/`）。

### 关于 PawnIO 与管理员权限（仅内存灯效需要）
- **USB / HID / 显卡设备**：**无需安装 PawnIO**，也**无需管理员权限**。
- **主板内存（RAM）RGB**：通过 [PawnIO](https://pawnio.eu/) 访问 SMBus，目前需要**安装 PawnIO** 并**以管理员身份运行 `zerorgb`**。详细配置、免 UAC 开机自启任务计划及关闭 SMBus 探测（`ZERORGB_SMBUS_RAM=0`）请参阅 [`docs/pawnio-and-ram.md`](docs/pawnio-and-ram.md)。

---

## CLI 常用命令

`zerorgb-cli`（`zerorgb`）通过 `\\.\pipe\zerorgb` 与运行中的托盘程序通信：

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

## 仓库结构

| 路径 | 用途 |
|---|---|
| `crates/zerorgb-core` | 设备与能力模型、传输与驱动契约（无 IO） |
| `crates/zerorgb-api` | 控制平面：命令、查询、事件与通信格式 |
| `crates/zerorgb-display` | 屏幕渲染与编码管线（`tiny-skia` + `ab_glyph` 360° 仪表盘与多组件面板、SIMD `jpeg-encoder`） |
| `crates/zerorgb-engine` | 灯光特效与带安全保护的风扇曲线求值 |
| `crates/zerorgb-transport` | HID（`hidapi`）、USB Bulk（`nusb`）、GPU I2C（`NvAPI`）、SMBus（`PawnIO`）与虚拟后端 |
| `crates/zerorgb-ram` | 内置 SMBus 内存 RGB 驱动（ENE / Kingston / Corsair） |
| `crates/zerorgb-plugin-host` | 沙盒化 Luau 插件加载器与 `plugin_run` 测试工具 |
| `crates/zerorgb-runtime` | 设备注册表、`SensorHub`（Win32 / NVML / HWiNFO SM2）、屏幕播放引擎、睡眠/唤醒生命周期 |
| `crates/zerorgb-pipe` | 命名管道服务端（`\\.\pipe\zerorgb`） |
| `crates/zerorgb-http` | 原生 HTTP + WebSocket API 服务端（`zerorgb-http`） |
| `crates/zerorgb-mqtt` | 外部 MQTT Broker 设备适配器（`mqtt_light`） |
| `crates/zerorgb-openrgb` | OpenRGB 兼容 SDK 服务端 |
| `crates/zerorgb-nvapi-i2c` | NvAPI GPU I2C 封装 |
| `apps/zerorgb` | Tauri v2 桌面应用（托盘、`WM_POWERBROADCAST`、React + shadcn UI 及实时 LCD 预览） |
| `apps/zerorgb-cli` | `zerorgb` 命令行客户端 |
| `integrations/home-assistant` | Home Assistant HACS 自定义集成 |
| `plugins/` | 官方内置硬件插件 |
| `examples/plugins/` | 虚拟演示插件 |

---

## 文档导航

- [插件 API 参考](docs/plugin-api.md) — 编写、沙盒限制与测试 Luau 硬件插件
- [系统传感器与实时 LCD 屏幕](docs/sensors-and-displays.md) — `SensorHub`、`Gauge` / `Panel` 渲染与睡眠唤醒自愈
- [原生 HTTP + WebSocket API](docs/api.md) — REST 接口、WebSocket 事件与 OpenAPI
- [MQTT 设备](docs/mqtt.md) — 外部 MQTT Broker 与 `mqtt_light` 协议预设
- [OpenRGB 兼容服务端](docs/openrgb.md) — OpenRGB SDK 服务端与客户端兼容性
- [Home Assistant 集成](integrations/home-assistant/README.md) — HACS 自定义组件安装说明
- [PawnIO 与内存 RGB 权限说明](docs/pawnio-and-ram.md) — 何时需要 PawnIO/管理员权限、自启方案与反作弊说明
- [国际化 (i18n)](docs/i18n.md) — 界面与插件多语言支持
- [硬件与协议逆向文档](docs/protocols) — 净室协议分析与说明
- [贡献与发版流程](CONTRIBUTING.md) — 本地开发、测试与 Knope / Changeset 流程

---

## 本地开发

环境要求：**Rust (stable 1.85+)**、**Node.js 20+**、**WebView2 运行时**（Windows 10/11 已预装）。

```powershell
# 无硬件运行：使用虚拟演示设备
$env:ZERORGB_DEMO = "1"
$env:ZERORGB_PLUGIN_DIRS = "$PWD\examples\plugins"
cd apps/zerorgb; npm install; npx tauri dev

# 在另一个终端中使用 CLI
cargo run -p zerorgb-cli -- devices
cargo run -p zerorgb-cli -- sensors
cargo run -p zerorgb-cli -- light set all --effect rainbow_wave --speed 70
```

运行单元测试与插件数据包测试：

```powershell
cargo test --workspace --lib --bins
bash tools/check-plugins.sh
```

---

## 开源协议

`zerorgb` 采用 [GNU Affero General Public License v3.0 or later](LICENSE)（`AGPL-3.0-or-later`）开源协议。

由于本项目兼容 GPL，来自 GPL-2.0-or-later 项目（如 OpenRGB）的代码与协议知识可直接移植，但需保留原始版权声明并在对应组件的 `NOTICE` / `protocol_provenance` 中记录来源与 commit。严禁复制仅限 GPL-2.0（GPL-2.0-only）的代码。内置插件在来源允许的情况下保留各自宽松协议（`MIT`）。
