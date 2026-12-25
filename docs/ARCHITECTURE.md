# 架构边界与发布验证

本文记录当前有效的模块责任、共享状态所有权和发布验证口径。它是增量开发约定，不要求为满足目录结构而拆分 crate。

## 1. 依赖方向与责任

```text
desktop / web
      │ HTTP + WebSocket（proto/*.md）
      ▼
server ─────► domain crates（mission / params / logparse / firmware / agent …）
      ▲
      │ Hub 与设备能力接口
gcsd ───────► transport / mav-core / telemetry
```

| 层 | 唯一责任 | 不应承担 |
|---|---|---|
| `mav-core`、`transport`、`telemetry` | MAVLink 帧/会话、链路 I/O、遥测聚合 | HTTP、前端布局、磁盘路径策略 |
| 领域 crate | 纯业务模型、解析、算法及设备协议 | Axum 路由、Svelte 状态、应用级目录发现 |
| `gcsd` | 组装设备链路与领域服务，持有进程生命周期，向 server 注入能力 | 解析 HTTP/WS 请求、前端协议适配 |
| `server` | HTTP/WS 接入、鉴权、协议编解码、把请求分发到注入能力 | 自行创建飞控会话、复制领域规则、拥有未受控的常驻任务 |
| `server/src/ws/*` | 每连接 WS 会话（`ClientSession` + select 主循环）、`params.*` 前置与鉴权闸门、96 个控制帧的唯一分发表与按域处理器 | 自行创建飞控会话、复制领域算法、跨连接共享可变状态 |
| `gcsd/src/link/*` | 统一连接管理（`link::supervise` 状态机）：候选规划（`plan.rs` 纯函数）、自动探测、可配置重试/停止、`last_ok`/`recent` 持久化（`store.rs`）、`link.status` 诊断字段 | HTTP/WS 适配、消息泵、MAVLink 帧解析（在 transport / pump） |
| `web/src/studio/*Feed*` | 前端协议解码、状态及请求生命周期 | DOM/面板布局和其他面板内部状态 |
| `studio/panels` | 显示状态、收集用户输入、调用 feed 接口 | 直接操作 WebSocket、导入其他面板内部实现 |

新增后端功能先放领域 crate；只有 HTTP/WS 接入适配放 `server`。跨域组装放 `gcsd`。若现有 crate 违反方向，优先抽出窄接口并逐步迁移，不做无目标的大规模文件搬动。

## 2. 共享状态与后台任务

| 状态/资源 | 创建者与唯一写入者 | 读取者 | 关闭/失败约定 |
|---|---|---|---|
| `Hub` 及实时 armed 镜像 | `gcsd::run` 创建；MAVLink 摄入路径更新 | server、agent bridge、设备命令适配器 | `run` 退出时停止摄入；危险动作读取实时镜像，不使用轮询 UI 快照 |
| 参数句柄 | `gcsd` 建立链路后创建；参数同步任务更新 | params WS/feed、MCP 后端 | 链路关闭或同步超时必须报告阶段/错误；缓存值标记 live/stale/meta-only |
| `LogState` | server 启动时按日志根创建；log WS handler 更新缓存 | 日志 WS handler、文件操作保护 | 解析放 `spawn_blocking`；打开日志期间禁止删除、清理、重命名 |
| 应用设置 | server 启动时加载；settings handler 更新并持久化 | video、签名、其他 server 子系统 | 锁内只做短临界区；I/O 不持有同步 mutex；失败返回错误且不报告保存成功 |
| 常驻后台任务 | 启动该领域服务的 owner | 通过 channel/API 控制 | owner 保存并监控 `JoinHandle`；关机发取消并 await；任务异常记录并更新可观察状态 |

新增 `tokio::spawn` 时必须回答：谁拥有句柄、如何取消、panic/错误如何变成可观察状态。一次性、由请求生命周期约束的任务可局部 spawn，但必须有超时或断连取消路径。禁止用 detached task 持有状态副本充当危险操作的最终判断。

## 3. 危险操作契约

`command.send`、`guided.goto`、`actuator.test` 的服务端/MCP 后端是安全边界，前端禁用按钮仅改善交互，不构成授权。

1. 请求必须经服务端鉴权与参数校验；危险调用先返回确认要求，不产生设备帧。
2. 确认 token 绑定工具与规范化参数、一次性消费且有过期时间；任何自主级别都不能跳过。
3. 对要求未解锁的操作，在签发 token 前、消费后/发帧前都读取实时 armed 状态；任一阶段已解锁都拒绝且不发帧。
4. 超时、断链、重复 token、参数变化和取消均返回明确结果；不得将“已排队/已发出”表述为飞控已执行。
5. 测试从 `crates/agent` 工具层覆盖 token 与 armed 竞态；`scripts/mcp-probe.mjs` 覆盖本地 HTTP/MCP 确认往返。涉及设备帧 ACK、断链和恢复的改动还须增加 SITL/假飞控契约探针；现有 fake backend 单测不能替代该层验证。

变更危险操作时至少检查：缺 token、错误/过期/重放 token、参数不匹配、armed 在确认期间翻转、发送超时、链路断开、相同请求重试，以及失败后状态/审计是否一致。

## 4. 前端单向边界

- 面板只 import 自己的 feed、共享类型和通用 UI；不得 import 另一个面板组件或读取另一个面板的内部变量。
- 跨面板共享行为提升到 `studio` 级 feed/store，并通过具名函数或类型化状态暴露；组件互相通知使用应用级事件/状态，不建立反向依赖。
- feed 负责 WebSocket 请求、响应解码、超时/断连和订阅释放；面板卸载时必须释放自己的订阅/监听器。
- 修改 WS 消息字段时同步更新 `proto/*.md`、Rust 协议、`web/src/lib/decode.ts`/feed 与契约检查。

## 5. 发布验证矩阵

每个发布候选在 `docs/ACCEPTANCE.md` 记录日期、提交、平台/edition、固件或模拟器版本、命令与结果。没有执行的组合标记“未测”，不能沿用旧记录声称通过。

| 检查层 | Core | Standard | Extended | Windows 桌面 | Linux x64/ARM64 | Android | SITL/假服务 | 真机 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Rust fmt / clippy / workspace tests | 必跑 | 必跑 | 必跑 | CI 主机 | CI 目标构建 | Android 构建 | — | — |
| 前端 check / lint / test / build | 必跑 | 必跑 | 必跑 | CI 主机 | CI 主机 | WebView 包装构建 | 假服务协议测试 | — |
| editions/协议契约检查 | 必跑 | 必跑 | 必跑 | — | — | — | 必跑 | — |
| 启动、连接、日志与断链恢复 | — | — | — | 至少一个目标主机 | 至少一个目标主机 | 至少一个目标设备 | 必跑 | 覆盖涉及的设备协议 |
| 刷写、ESC、guided/命令安全流程 | — | — | — | 目标桌面 | 目标平台按硬件需求 | 支持该能力时 | 假飞控/SITL 必跑 | 发布前按设备/固件版本抽验 |
| ROS 2 / 视频 / BLE 等可选外设 | — | 按 feature | 按 feature | 按支持平台 | 按支持平台 | 按支持平台 | 记录 fake bridge 版本 | 未实测需显式标注 |

CI 通过只证明 CI 执行的构建与测试，不等价于 Android 设备、真实链路或真实飞控验证。当前平台矩阵的每次实际结果应写在验收记录中；本表定义要求，不宣称所有组合已经执行。

## 6. 自动边界门禁与模块预算（2026-12-23）

`node scripts/check-arch-boundaries.mjs`（接入 CI `contract checks`、release 的 `gate-rust` 与 `scripts/pre-commit.ps1`；只用 Node 内建模块 + `cargo metadata --no-deps --locked --offline`，不编译、不联网）：

| 维度 | 规则 |
|---|---|
| 依赖方向 | 12 个领域 crate 不得依赖 `server`/`gcsd`/`axum`/`tower-http`；`server` 不得依赖 `gcsd`；`gcsd` 不得直接依赖 `axum`/`tower-http`；`gcsd` 对 `server` 必须 `default-features = false` |
| edition 预算 | `edition-core` 不带任何 `domain-*` 或 `dep:`；`edition-standard` 只含 `domain-firmware` / `domain-tuning` / `domain-logtools`；`edition-extended` 含 `domain-ai` / `domain-recorder`（`gcsd` 另含 `domain-ros`）；`server` 的每个 optional 依赖必须被某个 `domain-*` feature 以 `dep:` 引用 |
| WS 结构 | `server/src/ws/{mod,session,dispatch}.rs` 必须存在；`lib.rs` 不得再内联 `params.meta-update` / `log.analyze` / `mission.stats` / `command.send` / `guided.goto` 等消息字面量（分发只在 `ws/dispatch.rs` 与域 handler） |
| 模块预算 | `server/src/lib.rs` ≤ 1700 行；`gcsd/src/lib.rs` ≤ 3400 行；`server/src/ws/*.rs` 单个 ≤ 900 行 |
| 源码兜底 | 领域 crate 源码不得出现 `server::` / `gcsd::` / `axum::` / `tower_http::`；`gcsd` 源码不得出现 `axum::` / `tower_http::` |

预算只对已知热点设定；新文件超预算应继续按域拆分，而不是调高数字（调高需 ADR）。当前进度：`client_loop` 已拆为 `ws/` 14 个模块（D-021）；`gcsd` 的 7 组内联测试已移到 `src/tests/`（`#[path]` 声明在 crate 根），入口文件从约 4500 行降到约 3100 行；`gcsd` 的 `link/`、`recording.rs`、`pump.rs` 进一步拆分与其余状态所有权缺口见 [MATURITY-2026-12-23.md](MATURITY-2026-12-23.md) 路线图。

---

## 7. 治理状态快照（2026-12-23）

- **已落地**：WS 按域拆分 + `AnalysisJobs` 断连取消；gcsd 关停广播/任务句柄/tlog flush；断链统一清通道与 `submit_*` 诚实失败；`ParamsHandle::link_down` → `agent_bridge` 的 live/stale；settings 原子保存 + `try_load` + 建链 fail-closed；日志查询算法下沉 `logparse::view`；共享测试夹具单一真源；提交规范/DCO 门禁覆盖 PR 与 main；PR/Issue 模板、CODEOWNERS、dependabot、CHANGELOG；前端 `px4Charts.ts` / `missionDraft.ts` 纯逻辑外提与边界门禁扩展。
- **明确未做（下一阶段，见路线图）**：`server::serve_on` 常驻任务注册表与 graceful shutdown；`MavSession` 写任务健康标志与 `shutdown().await`；`transport` UDP closer 竞态；`LogState` opening/ops 原子保护；`settings_post`/`video.configure` 串行化；固件 `BusyGuard`；MCP 与 WS 命令策略统一闸门；gcsd `link/`、`recording.rs`、`pump.rs` 继续拆分；前端面板直写 state 收口与复杂度基线。
- 详细评估、与 QGC / Mission Planner 的对标维度与分阶段路线见 [MATURITY-2026-12-23.md](MATURITY-2026-12-23.md)。

## 8. 统一连接管理（2026-12-24，D-026 / D-027）

- **唯一所有者**：`crates/gcsd/src/link/`（`mod.rs` 状态机/自动探测编排/重试、`plan.rs` 候选规划、`store.rs` 持久化）。`gcsd::run` 只组装 `LinkContext` 并 spawn `link::supervise`；`transport` 负责候选枚举/并发探测/严格 MAVLink 帧校验/进度；`crate::pump` 仍是已建链后的消息泵；`Hub` 是 `link.status` 唯一快照（`LinkMeta` + `set_link_meta`/`set_link_probe`）。
- **状态与命令**：`link.connect <端点|auto>` 设置目标并进入 `connecting`（新命令取消在途探测/重试并复位重试序列）；`link.disconnect` 在 `connected` 断开、在 `connecting`/`disconnected` 取消探测/停止重试，均回 `idle`；重试时 `disconnected`（`retry_attempt`、`retry_in_s`、`retry_interval_s`）；成功建链复位并清 `error`。
- **候选与重试**（D-027）：用户候选 → `last_ok` → 默认枚举，去重、同串口多波特率同组**串行**；preferred 与 fallback **全部候选同时并发**（`buffer_unordered(AUTO_PARALLEL=32)`），首个完整且 CRC 正确的 MAVLink 帧胜出、其余立即 drop；preferred 只决定展示顺序。串口组 3 s 窗口内循环重开/换波特率（1.2 s slice + 120 ms 间隔）、TCP 整窗 1.2 s（SITL 冷启动首帧约 1 s）、UDP 监听 3 s。`--no-serial`：auto 默认枚举跳过本机串口（只留 TCP 5760/5763/5762 + UDP 14550；SITL 探针用来隔离真机）。`settings.link_retry_s`：null=跟 `--reconnect-delay`、0=只一轮、0.5–120=固定间隔。
- **持久化**：`data/link-state.json`（`last_ok`/`recent` 原子写）；旧 `data/last-link.txt` 只读迁移。前端不再保存连接相关的 localStorage / 不再从 `/settings` 读候选表。
- **门禁与测试**：`cargo test -p transport`（探测严格校验/进度/无串口候选，27 项）、`cargo test -p gcsd --lib link::`、`cargo test -p gcsd --test link_lifecycle`（4 个端到端；夹具等 `/healthz` 200、带 `--no-serial`、子进程日志落盘）、`node scripts/link-probe.mjs`（真实 ArduCopter SITL，25 项；`probe-check --only link`）。`check-proto-types.mjs` 已扫描 `crates/gcsd/src/link`。

## 9. 全局界面 i18n（2026-12-24，D-028）

- **一个状态**：`web/src/lib/i18n/lang.svelte.ts` 的 `$state lang`（`'zh' | 'en'`，localStorage `rgcs.lang` 兼容旧值）同时驱动参数/枚举/字段（`display.ts` / `fieldLabels.ts`）与界面词典；`currentLocale()` 映射为 `zh-CN` / `en`；`t(key, params)` 委托 `lib/i18n/translate.ts`（en 回退 → key 回退，`{name}` 显式插值）。不引 i18n 依赖；词典是两份 JSON（`web/src/locales/en.json` 源、`zh-CN.json` 译）。
- **纯函数接 locale**：`lib/linkUi.ts`、`lib/linkTraffic.ts` 的文案函数带 `locale: UiLocale = 'zh-CN'`（默认保持旧行为，零 Svelte 依赖，node:test 可测）；`linkActionKind()` 与语言无关，取代按中文 label 做条件判断。
- **P1 范围**：App 外壳（顶栏/更多/连接弹窗/提示/tooltip/预设显示名 `lib/i18n/labels.ts`）+ linkUi + linkTraffic；SettingsDock/各面板 → P3。
- **P2 连接族错误协议（D-029）**：`link.status` 增 `error_code` + `error_params`（`error` 保留为英文回退并在 connected 时清空）；`gcsd::link::LinkFailure` 统一上报 `link.*` 码；`link.error` 保持既有 code、message 改英文；`bt.error` 增 `error_code=bt.scan_failed`/`error_params{detail}`。前端 `linkErrorText()` 按 `errors.<code>` 词典渲染（旧后端/未知码回退 `error`），`linkCommandErrorText()` 映射命令错误；App 的 `.lerr`、tooltip、`linkNote` 共用。其它域后端错误仍待 P3。
- **D-032 Rust 后端 i18n（进行中）**：`crates/i18n`（词典嵌入 + `tr!` + `scope`/`with_locale`/`blocking`/`set_global`）；WS `lang.set` 更新 `ClientSession.locale` 并每帧 `i18n::scope`；`spawn_blocking` 统一改 `i18n::blocking`；HTTP `locale_scope`（`x-rgcs-locale`/`rgcs.locale` cookie）；前端 onopen 与切语言时发 `lang.set`、`setLang` 写 cookie。全量：logtools、server（HTTP + WS 控制域）、gcsd、mission、media、telemetry、recorder、firmware、logparse、tuning、transport、params、mav-core、agent（`be.*` 共 2501 key）；mission 模板源改 key 数据；日志/断言/测试/示例英文；rust 硬编码 0 字，web 余 666 字逻辑值。
- **D-031 全量前端**：剩余 142 文件迁完（词典 7189 key）；`paramNames.ts` localize API、`defs-i18n.ts`（19 个 defs 不改 JSON，显示层翻译）、`providerName()`、文件根/DFU 提示/命令与 passthrough 已知错误 code 本地化；`no_cache_html` 中间件给 `text/html` 加 `Cache-Control: no-cache`（F35）。web 硬编码只余 666 字逻辑值；Rust 后端文案未迁（53788 字）。
- **P3 设置域（D-030）**：`SettingsDock` 全块走 `settings.*` 词典（错误状态 `UiNote{key,params}` / `ApiNote{raw,code,params}`，切换语言即时重渲染）；`signingBadge(state, locale)`、缩放「自动」、`parseRetryInput` 的 `errorKey` 接 locale。`/settings` 后端错误由 `SettingsError{code,params,message}` 产出 `error_code`/`error_params`（保留 `error` 英文回退）；前端用 `linkErrorText` 按 `errors.settings.*` 渲染。词典 375 key；web baseline 55139 / rust 53788。
- **门禁**：`scripts/check-ui-i18n.mjs`（key/占位符/引用/硬编码 baseline `scripts/ui-i18n-baseline.json`；`web/src` 排除 `lib/i18n/` 与 `paramNames.ts`，扫描 `crates/**/*.rs`、`desktop/src/**/*.rs`；只许降不许升）已接入 `ci.yml` / `release.yml` / `pre-commit.ps1`；单测 `web/scripts/test-ui-i18n.mjs`（+ link-ui/link-traffic EN 断言）。契约门禁增至 10 项。
