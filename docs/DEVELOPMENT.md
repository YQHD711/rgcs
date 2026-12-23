# 开发说明（RGCS）

> 面向要改这个仓库的人：10 分钟跑起来 → 知道东西在哪 → 不踩已知的坑。
> 想先看"它现在能干什么"，读 [README](../README.md) 与 [SUMMARY](SUMMARY.md)；
> 想先看"哪些是量的、哪些没验证"，读 [ACCEPTANCE](ACCEPTANCE.md)。

## 0. 环境

| 需要 | 版本 / 说明 |
|---|---|
| Rust | 1.85+（edition 2024，`rust-version` 写在 `Cargo.toml`） |
| Node | 20+；前端用 **pnpm**（`web/pnpm-lock.yaml`），`npm run <script>` 同样可用 |
| 串口（Linux） | `libudev-dev` + `pkg-config` |
| 原生打包（Windows） | Tauri 2 CLI（`npx @tauri-apps/cli@^2`）；NSIS 由 Tauri 自动下载；**MSI 另需 WiX 3.14**（见 §7） |
| 可选 | ArduPilot SITL、iPad（局域网访问）、Mission Planner（对照行为） |

## 1. 一分钟跑起来

```powershell
# 前端产物（后端只认目录，不跑 dev server）
pnpm -C web install
pnpm -C web build

# 连 SITL 后端（合成数据源已于 2026-12-14 删除：假数据验不出飞控语义问题）
cargo run -p gcsd -- --source tcp:127.0.0.1:5760 --listen 127.0.0.1:8080 --web web/dist
# 浏览器打开 http://127.0.0.1:8080
```

连真实飞控 / SITL：

```powershell
cargo run -p gcsd -- --source tcp:127.0.0.1:5760 --web web/dist
cargo run -p gcsd -- --source serial:COM7:57600 --web web/dist
cargo run -p gcsd -- --source auto --web web/dist          # 自动枚举所有串口/网口
```

## 2. 架构与数据流

```
 飞控 ──MAVLink──► transport（TCP/UDP/串口/tlog）
                        │
                        ▼
                   mav-core（v1/v2 解析、心跳、广播）
                        │
        ┌───────────────┼────────────────┐
        ▼               ▼                ▼
   telemetry       params/mission        raw
  （60 字段聚合）   （状态机+队列）      （任意消息）
        └───────────────┴────────────────┘
                        ▼
                server（axum + WS）
        定长二进制帧（遥测）/ JSON（控制）
                        ▼
                  web（Svelte 5 + Canvas2D）
```

三个要点：

1. **遥测帧是定长二进制**（`proto/frames.md`）：60 个字段、固定 id、`dirty` 掩码只发变化的字段。
   频率由 `--push-hz`（默认 20）决定，不是渲染帧率。
2. **控制/参数/任务/日志走 JSON**，一条一条消息，前端按 `type` 分发（`web/src/lib/decode.ts`）。
3. **前端不自己算物理量**：单位换算、EK 融合、任务 diff 都在 Rust 侧完成，前端只画。

## 3. 目录地图

| 路径 | 职责 |
|---|---|
| `crates/mav-core` | MAVLink 双栈、心跳、消息广播、`COMMAND_ACK` 等待 |
| `crates/transport` | `Duplex` 抽象、串口枚举、自动连接并发探测 |
| `crates/telemetry` | 60 字段聚合器（SI 单位 + 脏标记） |
| `crates/server` | axum/WS、帧编码、参数通道、瓦片代理、设置持久化 |
| `crates/params` | pdef/px4 元数据索引、拉取状态机、写入队列 |
| `crates/mission` | 任务模型、diff、上下传状态机 |
| `crates/logparse` | DataFlash `.bin` / `.tlog` 解析 |
| `crates/recorder` | MCAP 录制 + Foxglove 端点 |
| `crates/firmware` | bootloader 刷写（AP/PX4 共用协议） |
| `crates/tuning` | 日志参数快照、频域分析 |
| `crates/agent` | 站内 AI / MCP 工具桥 |
| `crates/gcsd` | 主程序（同时是 lib，`gcsd::run` 给原生壳内嵌） |
| `desktop/` | Tauri 2 外壳（sidecar + 原生窗口） |
| `web/src/render` | 地图 / HUD / 曲线 / 3D，全部 Canvas2D 自绘 |
| `web/src/studio` | 面板工作台：布局、预设、注册表、各类 Feed |
| `web/src/studio/panels` | 52 个面板（含 `defs/*.json` 声明式面板） |
| `proto/` | **前后端契约** 20 份（frames / params / raw / mission / command / log / firmware / rtk / tiles / foxglove / video / tracker / console / signing / gnss / passthrough / ros / rally / fence / replay） |
| `scripts/` | 门禁、探针、回归、打包 |
| `docs/` | 本文件 + 验收/坑/决策/进度 |

## 4. 前端结构（改 UI 必读）

模块依赖方向、共享状态所有权、后台任务取消规则和跨发行版验证矩阵见 [ARCHITECTURE.md](ARCHITECTURE.md)。

| 文件 | 作用 |
|---|---|
| `main.ts` | 入口：挂 `startFancySelect()`、应用界面缩放、挂载 App |
| `state/telemetry.ts` | 遥测双缓冲：`commit()` 写、`telemetryView()` 读（渲染循环里零分配） |
| `studio/paramsFeed.ts` | 参数表状态 + 写入队列 |
| `studio/missionFeed.ts` | 任务模型 + 上/下载状态机 |
| `studio/rawFeed.ts` | 任意消息订阅（有缓冲上限） |
| `studio/guidedFeed.ts` | GUIDED 位置目标（ack / error / cancelled） |
| `studio/registry.ts` | 面板注册表（`type` → 组件/配置） |
| `studio/presets.ts` | 20 套预设布局 |
| `studio/layout.ts` / `storage.ts` | 布局树校验、localStorage 存取 |
| `studio/panelMigration.ts` | 旧面板类型迁移（别名替换或直接摘掉） |
| `studio/fancySelect.ts` | 把原生 `<select>` 换成自绘下拉（全局增强器） |
| `studio/SettingsDock.svelte` | 设置浮层（推送频率、缩放、自动连接候选表…） |

**渲染循环都是 rAF + 双缓冲 + 零分配**：不要在 `drawFrame` 里 `new` 对象或读 Svelte 状态。

## 5. 关键约定

1. **契约先行**：新增/修改字段或帧，先改 `proto/*.md`，再改 Rust 编码、`decode.ts`、文档三处。
2. **单位**：内部一律 SI（米/秒/弧度），显示时才换算；不要在中间层混单位。
3. **新面板**：在 `registry.ts` 注册（`type/title/component/defaultConfig/highFrequency`），
   再到 `presets.ts` 决定它进哪套预设；旧枚举删除时要在 `panelMigration.ts` 写迁移。
4. **localStorage 前缀是 `rgcs.*`**、数据目录 `com.rgcs.gcs`：与 RGCS 品牌一致（见 §10）。
5. **i18n**：英文原文对照用 `lib/i18n/zh.generated.ts` + `glossary.ts`，术语保持一致。
6. **错误日志**：Rust 用 `tracing`（带结构字段），前端用 `logFeed` 写进「消息」面板。

## 6. 测试与门禁

```powershell
cargo test --workspace                     # Rust 单测（含 mavlink 编解码、参数解析、任务 diff）
pnpm -C web check                          # svelte-check（类型）
pnpm -C web test                           # 前端逻辑单测（node --test）
pnpm -C web lint

powershell -File scripts/pre-commit.ps1    # 与 CI 对齐的门禁（9 项）
node scripts/probe-check.mjs               # 探针自检 7 项（UI/Foxglove/link 自动拉 SITL，缺则 SKIP，退出码 3）
node scripts/regression.mjs                # 端到端 12 项（需要 SITL + gcsd）
node scripts/transport-e2e.mjs             # 传输层（自己起临时实例）
```

> 门禁里的每一项都对应一个真实故障。新增检查请同时更新 `docs/ACCEPTANCE.md`。

### 6.1 开发磁盘占用与清理

反复调试会积累大量可再生产物，其中 Cargo 构建目录占绝对大头（多 profile、debuginfo、增量缓存；2026-12-19 实测 `target/` + `desktop/target/` 共 249.9 GB、约 32.9 万个文件；同日已清理）。统一用 `scripts/clean-dev.mjs` 查看与 `scripts/safe-remove.mjs` 限速删除，不要手动 `rm -rf`：

```powershell
node scripts/safe-remove.mjs --help        # 限速删除：逐文件 unlink（不进回收站），每批停顿，路径白名单
node scripts/clean-dev.mjs                 # 只读报告（默认，不删任何文件）
node scripts/clean-dev.mjs --clean         # 安全项：仓库根 *.log、.tmp/、web/dist、web/.vite、data/tiles、忽略的 Android 构建目录
node scripts/clean-dev.mjs --clean --cargo   # 额外清理 target/ 与 desktop/target/（删除量大，见下）
node scripts/clean-dev.mjs --clean --scratch # 额外清理工作区根 ../.tmp（会话探针脚本/日志）
node scripts/clean-dev.mjs --all           # 等价于 --clean --cargo --scratch（仍不含 data/logs）
node scripts/clean-dev.mjs --all --data-logs # 显式清理 data/logs（保留 .gitkeep；可能是真实飞行日志，先确认）
# 加 --dry-run 只打印将删除的路径；--json 输出机器可读报告
```

约束与约定：

- 只按白名单路径操作，不跟随符号链接，不删 Git 跟踪文件，不动 `node_modules`；
- **禁止一次性递归删除 `target/`、`desktop/target/`、`../.tmp` 这类海量文件目录**：同步一锅端会打满磁盘 I/O 把整机卡死，早先还因进回收站把 G 盘回收站塞到 21 万文件。`clean-dev.mjs` 默认对超过 5000 个文件的删除直接拒绝（`--force-big` 才能越过，仅确认过再考虑）；真要清构建缓存优先 `cargo clean -p <crate>` / `cargo clean`，或直接用 `scripts/safe-remove.mjs <path> --batch 150 --pause 18`（只允许仓库/工作区根、各盘 `$Recycle.Bin`、系统临时目录，支持 `--contents` 只清内容）；任何清理前先向用户列出清单与文件数并确认；
- `data/logs` 默认不清理、`--all` 也不包含，必须显式 `--data-logs`（日志库可能含真实飞行日志与正在分析的样本）；
- 清理 `--cargo` 会删除 release 可执行文件（如 `target/release/gcsd.exe`）与 sidecar 副本，需要重新 `cargo build` / `scripts/build-edition.mjs`；桌面安装包需要重新走 `scripts/build-desktop.ps1`；
- `web/dist` 是 `pnpm build` 产物，删后运行前端需先重新 `pnpm -C web build`；
- 前端 sourcemap 默认关闭（需要排查时设 `RGCS_SOURCEMAP=1`）；`zh.generated.ts` 被拆成独立 `zh-dict` chunk，主入口不再携带整本中文词典；后端静态资源经 gzip / brotli 在线压缩。

## 7. 打包与发布

### 版本号（**五处**，少一处安装包就会不一致）

```
Cargo.toml            [workspace.package] version
desktop/Cargo.toml    version
desktop/tauri.conf.json  version（决定安装包文件名）
web/package.json      version
desktop/package.json  version
```



### 打安装包（三档发行版）

```powershell
# -Edition core | standard | extended（默认 extended）；前端 VITE_EDITION、gcsd sidecar、Tauri 壳同档构建
powershell -File scripts/build-desktop.ps1 -Edition core                  # NSIS
powershell -File scripts/build-desktop.ps1 -Edition standard -Targets nsis,msi
powershell -File scripts/build-desktop.ps1                                # 默认 extended（nsis）
```

产物：Tauri 原始输出在 `desktop/target/release/bundle/{nsis,msi}/`（三档共用同名文件 `RGCS_<ver>_x64-setup.exe` / `RGCS_<ver>_x64_en-US.msi`）；脚本最后按本次 `-Targets` 把它复制为 `dist/desktop/<Core|Standard|Extended>/RGCS-<English>_<ver>_x64-setup.exe`（或 `..._x64_en-US.msi` 等），分发以这份按档归档为准，三档互不覆盖。
脚本四步：前端 `VITE_EDITION=<id> pnpm build` → `cargo build -p gcsd --release --no-default-features --features edition-<id>` → 复制成 `desktop/binaries/gcsd-<triple>.exe`（sidecar）→ `tauri build --features edition-<id> -- --no-default-features`（Tauri CLI 2.13 自身不认 `--no-default-features`，必须放在 `--` 后交给 cargo）。
`-SkipFrontend` / `-SkipBackend` 可复用现有 `web/dist` / `target/release/gcsd.exe`，但须自行确认与 `-Edition` 同档。Tauri CLI 取 desktop 的本地依赖，首次使用先在 `desktop/` 执行 `pnpm install`。

**MSI 需要 WiX 3.14**，Tauri 会去 `%LOCALAPPDATA%\tauri\WixTools-3.14.1` 找 `candle.exe`/`light.exe`；
目录不对它就会联网下 41 MB 的 `wix314-binaries.zip`（国内经常"卡住"）。离线准备：
下载 <https://github.com/wixtoolset/wix3/releases/download/wix3141rtm/wix314-binaries.zip>
完整解压到 `%LOCALAPPDATA%\tauri\WixTools-3.14.1\`。

### 发版

三档自动化发版由 `.github/workflows/release.yml` 负责：推送 `vX.Y.Z` tag（或手动 `workflow_dispatch`，`edition` 可选 `all|core|standard|extended`）后，先跑全量门禁（Rust fmt/clippy/test、前端 tsc/check/test/lint/format/build、契约脚本），再按 `edition × windows-latest / ubuntu-latest / ubuntu-24.04-arm` 构建 `gcsd`，并单独构建三份前端 `web-dist-<id>.tar.gz`。`v*` tag 上的 release job（`contents: write`）用 `softprops/action-gh-release@v2` 创建/更新 GitHub Release 并上传全部 artifacts；`workflow_dispatch` 在分支上只跑门禁+构建并保存 artifacts。

同一 tag 同一版本产出三档（tag `v0.3.0` → version `0.3.0`）：`RGCS-Core_0.3.0_windows-x64.zip`（内含 `RGCS-Core_0.3.0_windows-x64/gcsd.exe`）、`RGCS-Core_0.3.0_linux-x64.tar.gz`、`RGCS-Core_0.3.0_linux-arm64.tar.gz`（内含同名目录/gcsd）、`web-dist-core.tar.gz`；Standard / Extended 同理。

```powershell
# 推荐：打 tag 推送，由 release.yml 自动构建三档并上传 GitHub Release（先按上文完成发布提交）
git tag vX.Y.Z; git push origin vX.Y.Z
# 桌面安装包 / Android APK 需具备工具链的机器本地构建（见下），再补传到本次 Release
powershell -File scripts/build-desktop.ps1 -Edition core
powershell -File scripts/build-android.ps1 -Edition core -Release
gh release upload vX.Y.Z dist/desktop/Core/RGCS-Core_X.Y.Z_x64-setup.exe `
  dist/android/Core/RGCS-Core_X.Y.Z_arm64-v8a.apk
```

### 三端产物：各自在哪台机器上编

| 端 | 谁编 | 说明 |
|---|---|---|
| Windows | 本机 `scripts/build-desktop.ps1 -Edition <id>` | NSIS（默认）或加 `-Targets nsis,msi`；脚本自动按档构建前端与 sidecar，产物归档到 `dist/desktop/<Core\|Standard\|Extended>/` |
| Android | 本机 `scripts/build-android.ps1 -Edition <id> -Release` | 前端 `VITE_EDITION=<id>`；内嵌 `gcsd` 按 `edition-<id>` 裁剪（`--features edition-<id> -- --no-default-features` 经 Tauri 传给 cargo）；在 `desktop/gen/android/app/build/outputs/apk/universal/release/` 生成并用本机 debug keystore 签名（仅自测，正式分发换自己的 keystore），归档到 `dist/android/<Core\|Standard\|Extended>/RGCS-<English>_<ver>_arm64-v8a.apk`（debug 为 `..._arm64-v8a-debug.apk`） |
| Linux x64 / arm64 | **CI**（`release.yml` 的 `build-gcsd` 矩阵；`ci.yml` 仍保留日常构建） | 三档 × 两架构分别打包为 `RGCS-<English>_<ver>_linux-{x64,arm64}.tar.gz`，tag 触发时自动上传到 Release；手动触发只保存 artifacts |
| Web（三档） | **CI**（`release.yml` 的 `build-web` 矩阵） | `VITE_EDITION=<id> vite build` → `web-dist-<id>.tar.gz`；tag 触发时自动上传，手动触发只保存 artifacts |

**Windows 上交叉编译不出 Linux 二进制**：`serialport → libudev-sys` 的 `build.rs` 要求目标平台 sysroot（`PKG_CONFIG_SYSROOT_DIR`），cargo 与 cargo-zigbuild 都会在这里失败。别在本机折腾，交给 CI。

如流水线失败需手工补传（`ci.yml` 仍上传 `gcsd-x86_64-unknown-linux-gnu`；`release.yml` 的 artifacts 名为 `gcsd-<edition>-<platform>` / `web-dist-<edition>`，下载后取其中的归档文件上传。artifact 下载在国内可能只有 10 KB/s，留足时间）：

```powershell
gh run list --limit 1
gh run download <run-id> -n gcsd-x86_64-unknown-linux-gnu -D dist/ci
gh release upload vX.Y.Z dist/ci/gcsd-x86_64-unknown-linux-gnu --clobber
```

## 8. 调试手段

| 手段 | 用法 |
|---|---|
| 回放 | `gcsd --source file:x.tlog`：按时间戳回放录制的地面站视角日志，不需要飞控 |
| 地图诊断 | 页面加 `?mapdiag=1`，右下角显示 css 尺寸 / 位图尺寸 / dpr / tileZ |
| 地图句柄 | `window.__rgcsMap`：`readStats()`、`centerOn(lat,lon,z)`、`setGuidedTarget()` |
| 地图日志 | `window.__gcsMapDebug = true`，控制台打印右键/双击的换算结果 |
| CDP | `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9223` 启动原生壳，即可用 Chrome DevTools 协议驱动真实窗口（`scripts/*-probe.mjs` 有现成模板） |
| 回放 | `gcsd --source mcap:data/run.mcap` 或界面里打开日志 |

## 9. 常见任务

| 想做的事 | 改哪里 |
|---|---|
| 加一个遥测字段 | `proto/frames.md` → `crates/telemetry`（FIELDS + 聚合）→ `crates/server` 编码 → `web/src/lib/decode.ts` → 面板 |
| 加一个控制命令 | `crates/server/src/command_cmd.rs`（白名单）→ `proto/command.md` → `web` 的按钮 |
| 加一个面板 | `web/src/studio/panels/` + `registry.ts`（+ `presets.ts`） |
| 加一个声明式面板 | 只写 `web/src/studio/panels/defs/<id>.json`（7 种字段类型见 `docs/PANEL_DSL.md`） |
| 换地图源 | `data/providers.yaml` + `docs/PROVIDERS.md`（坐标系必须实测，GCJ-02 与 WGS84 差约 500 m） |
| 改自动连接候选/顺序 | `crates/gcsd/src/link/plan.rs`（用户候选 → `last_ok` → 默认枚举）；默认枚举见 `crates/transport/src/lib.rs::auto_groups` |
| 改重试/停止/连接状态机 | `crates/gcsd/src/link/mod.rs`；状态字段见 `proto/frames.md` 的 `link.status`；设置 `link_retry_s` 在 `crates/server/src/settings.rs` |
| 改自动探测命中判据/窗口 | `crates/transport/src/lib.rs::probe_mavlink` / `probe_group`（严格 MAVLink 帧 CRC 校验；SITL 探针 `scripts/link-probe.mjs`） |

## 10. 品牌与内部标识

对外品牌已统一为 **RGCS（Rust Ground Control Station）**：仓库、README / 文档、界面标题、Tauri `productName` / 窗口标题 / 可执行文件名、NSIS / APK 产物、Android 包名（`com.rgcs.gcs`）、任务文件格式（`rgcs-mission`）与 `localStorage` 前缀（`rgcs.*`）全部同名。

| 标识 | 现状 | 说明 |
|---|---|---|
| crate 名 / 后端二进制 `gcsd` | 保持 | 守护进程的通用名称，脚本、sidecar 命名与协议契约依赖它 |
| 数据目录 `com.rgcs.gcs` | 与 identifier 一致 | 改名后旧目录中的本机偏好 / 缓存不自动迁移，新身份从干净配置开始 |
| localStorage 前缀 `rgcs.*` | 与品牌一致 | 旧前缀的布局与偏好不自动迁移 |
| Tauri `productName` / `mainBinaryName` | `RGCS` | 安装包与产物归档前缀 `RGCS-` |
| 任务 JSON `format` | `rgcs-mission` | 仅接受该格式，见 `proto/mission.md` |

历史提交记录已用 `git filter-repo` 统一替换为 RGCS 品牌，旧品牌不再出现在仓库历史中。

## 11. 许可与贡献

以 **GPL-3.0-or-later** 发布（见 [LICENSE](../LICENSE)）。提交前请跑 `scripts/pre-commit.ps1`；
提交信息用 `type(scope): 中文描述`（`feat`/`fix`/`docs`/`test`/`chore`），与现有历史保持一致。
