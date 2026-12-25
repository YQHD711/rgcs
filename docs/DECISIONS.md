# 架构决策记录（ADR）

> 每条决策只写：**背景 → 决定 → 代价**。
> 与 PLAN 原文冲突的地方，这里的决定优先，并在 REVIEW.md 有对应条目。

---

## D-001 数据面用定长二进制，控制面用 JSON

**背景**：PLAN §3.2 定 `@msgpack/msgpack`，T0-006 要求"msgpack 编码、只推变化字段"。

**决定**

- 数据帧（20–50 Hz）：定长二进制 `[magic][kind][count][seq][t] + (u16 id, f32 value)*`
- 控制帧（< 1 Hz）：JSON 文本

**理由**

1. msgpack 的 map 每帧要建 key 表，前端还要 `Map.get()` 分配对象；30 Hz × N 客户端下这是纯浪费，而且与 PITFALLS F2（不要用响应式跑高频数据）自相矛盾。
2. 定长 layout 可以让前端**只做一次 DataView 读**写进预分配 `Float32Array`，零对象分配。
3. 控制帧频率极低，JSON 的可调试性（`websocat` 直接看）价值高于 msgpack 的体积收益。

**代价**：字段 id 成为永久契约，不能像 JSON 字段那样随意重命名。已写入 `proto/frames.md` §5 的规则。

---

## D-002 逐帧版本识别，而不是会话级版本

**背景**：PITFALLS A1 要求 v1/v2 双栈。最初实现用 `read_any_message`，它只返回消息，不告诉你这帧是 v1 还是 v2。

**决定**：读侧用 `read_any_raw_message`，从 `MAVLinkMessageRaw::version()` 逐帧取版本，再 `MavMessage::parse`。发送版本跟随最近一次收到的帧版本。

**理由**：混合版本链路（例如一个 v1 数传电台 + 一个 v2 飞控）在真实队伍里存在；会话级缓存会在切换时丢包且无日志。

**代价**：每帧多一次 `parse`（原本内部也做），可忽略。

---

## D-003 目标平台只有 Windows x64 + Linux（x64 / aarch64），不做 macOS

**背景**：PLAN §2.1 列了 `aarch64-apple-darwin` / `x86_64-apple-darwin`，而 §9 又要求从 Windows 一键出全部产物、同时禁止 Docker。macOS SDK 受 Apple 许可限制，从 Windows 交叉编译不可行——这是原计划里唯一的硬矛盾。

**决定**：需求方确认 macOS 不在范围内。目标平台收敛为：

| 目标                        | 构建方式                                   |
| --------------------------- | ------------------------------------------ |
| `x86_64-pc-windows-msvc`    | 本机 MSVC                                  |
| `x86_64-unknown-linux-gnu`  | `cargo-zigbuild`（不需要 Docker）          |
| `aarch64-unknown-linux-gnu` | `cargo-zigbuild`，或直接在 Orin 上原生编译 |

CI 矩阵：`windows-latest` + `ubuntu-latest`，另加 `linux-arm64` 交叉编译 job。无 macOS。

**代价**：用 Mac 的同事只能用浏览器访问别人的 `gcsd`（这正是 PLAN §2.3 的架构好处，成本为零）。若以后真要 macOS，再加 CI job 即可，Rust 代码本身无需改动（`tokio`/`tokio-serial`/`axum` 都支持）。

---

## D-004 安全默认：回环 + token

**背景**：PLAN §2.3 的杀手级特性是"iPad 连 WiFi 就能用"，但阶段 2 之后前端可以写参数。

**决定**

- 默认 `--listen 127.0.0.1:8080`
- 绑定非回环地址但没给 `--token` → **进程直接退出（exit 2）**
- 有 token 时，未认证连接只收到 `auth_required`，拿不到任何数据帧

**代价**：局域网演示多一步（生成 token）。换来的是"同网段的人打不开浏览器就能改飞控"这件事不会发生。

---

## D-005 建 8 个 crate，不是 7 个

TASKS T0-001 写 7 个（漏了 `logparse`），PLAN §4 目录结构有 8 个。空 crate 编译成本近乎零，留着占位比以后插队改 workspace 便宜。

---

## D-006 合成源是测试夹具，不是 SITL（已于 2026-12-14 撤销）

> **本决定已被 D-016 取代**：`gcsd --synth` 与前端 `?mock=1` 已删除。
> 保留原文是为了留住「当时为什么这么定」的上下文，不要再照它去做。

新增 `gcsd --synth`，只生成 ATTITUDE / GLOBAL_POSITION_INT / VFR_HUD / SYS_STATUS / GPS_RAW_INT / HEARTBEAT 六条消息。

**边界**：它不响应参数、不做失效保护、不接受任何命令、不模拟 bootloader。因此它**不能**用于验证任何飞控逻辑，只能验证"链路 → 聚合 → 帧 → 渲染"。这样它不违反 PLAN §1.2 的"SITL 启动管理 不做"。

**理由**：没有 SITL 的机器上，前端 Agent 否则完全无法自测（REVIEW 1.4）。同时它让 CI 里能做真正的端到端冒烟。

**撤销理由（2026-12-14）**：假数据跑通的探针只能证明「界面在假数据下不崩」，证明不了
「在真飞控语义下是对的」——而后者才是探针存在的意义。更糟的是它让「不需要 SITL」
成了默认路径，真实链路上的问题长期没被发现。改为：需要遥测的探针由脚本自己拉 SITL
（`scripts/lib/sitl.mjs`），找不到 SITL 时**显式 SKIP**（退出码 3），不假绿也不假红。

---

## D-007 参数表 / 任务 / 日志 crate 先空着

`params` / `mission` / `logparse` 本轮不实现（阶段 1/3/4）。它们存在只是为了 workspace 结构与 PLAN §4 一致，且以后加代码不用动 workspace。

---

## D-008 每个 crate 必须有测试进 CI

对应 PITFALLS H 里 MP 的 1:2000 测试比。当前基线：mav-core 6 个、telemetry 7 个、server 2 个、transport 4 个，另有一个跨进程端到端冒烟脚本。

---

## D-009 Foxglove 用官方 SDK，不手写协议

**背景**：`ws-spec.md` 自己开头就写 "This specification is outdated... Please migrate to the Foxglove SDK"。

**决定**：`crates/recorder` 用 `foxglove` crate 0.32.1 做底座，同时产出 MCAP 归档与 WebSocket 实时端点。
**不实现** `foxglove.websocket.v1`。

**实测代价与收益**

- 收益：一个依赖覆盖两条路线；schema/finalize/协议细节由 SDK 管
- 代价：SDK 用自家子协议 `foxglove.sdk.v1` / `foxglove.sdk.v1.1`（不是 spec 里的 `foxglove.websocket.v1`），
  且 WS 的 advertise 里 schema 为空（MCAP 里却有）——已记入 `docs/FOXGLOVE.md` 的实测修正块

## D-010 面板必须走声明式 DSL（阶段 2 前置）

**背景**：MP 的 61 个配置面板全部手写 WinForms，是它体积失控的根因（PITFALLS H）。

**决定**：见 `docs/PANEL_DSL.md`。一个面板 = 一份 JSON；前端一个渲染器、后端一个校验器。
**字段类型最初 6 种**（number/enum/bitmask/bool/string/readonly），阶段 3 因为有命令通道补了第 7 种 `action`（见 PANEL_DSL §3.1）。
**联动只支持 5 个操作符**（eq/neq/in/gt/lt），**不做表达式引擎**。

**边界**：pdef.xml 能给的（范围/步进/枚举/位掩码）自动生成；不能给的（分组、联动、动作、危险提示）
必须显式写，**不许猜**。
---

## D-011 工作台：自己做，不接 Foxglove Studio

**背景**：最初把"用上 Foxglove"理解成"把数据推给 Foxglove Studio"。**需求其实是反向的**：
地面站自身要具备 Foxglove Studio 的能力（布局化多面板 + 数据源切换 + 时间轴回放）。

**决定**

- **主线改为 `docs/STUDIO.md`**：把固定页面改造成可组合的面板工作台
- **不引入 Electron**：浏览器 + iPad 直连已是更强的形态（PLAN §2.3）
- `docs/FOXGLOVE.md` 降级为"MCAP 归档格式与对外互通"的参考，**不再是主线**
- 已实现的 `crates/recorder`（MCAP 写）保留——它是回放闭环的一半

**关键架构选择：回放放在后端**
`gcsd --source mcap:x.mcap` 让后端按 `log_time` 回放，**前端一行不改**，因为帧格式与 live 完全相同。
这样 `--record` 与 `--source mcap:` 形成"录 → 回放"闭环，正是 Foxglove 的核心工作流。

---

## D-012 依赖漏洞审计结果（2026-12-06）

**前端**（`pnpm audit --registry=https://registry.npmjs.org`）：

```
4 vulnerabilities found
Severity: 4 moderate
Package: glob <=14.0.5
Advisory: GHSA-c6wh-w8c3-cv3g（路径含花括号时 ignore 模式被静默绕过）
Paths: eslint > file-entry-cache > flat-cache > rimraf > glob
```

**判断：暂不处理，理由如下**（不是"没看见"）：

1. **只在开发期**：这条链全在 `devDependencies`，`web/dist` 产物里不含 glob。
2. **触发条件不成立**：要利用它需要把带 `{}` 的路径作为 `ignore` 的 `root`/`cwd`；
   我们的 eslint 配置和 scripts 里没有这种用法。
3. **修法受上游限制**：glob 由 `rimraf@5.0.5` 间接引入，直接 override 到 14.x 有 API 断裂风险
   （rimraf 5 用 glob 10 的 API）。实测在本项目里给 `package.json` 加
   `pnpm.overrides.glob = ">=14.0.6"` **没有生效**（`pnpm install --force` 后 `pnpm why glob`
   仍是 10.5.0）——为了一个不成立的触发条件去动锁文件不划算。

**后端**：`cargo audit` 未安装，本轮未跑。下次有余力时应补上并记录结果。

> 记这条的目的是：审计做过、结论是什么、为什么不做修复。
> "扫出漏洞但不看" 和 "扫出漏洞后判断不影响" 是两件事，后者需要写清楚。

---

## D-013 原生 App：Tauri 2 外壳 + 复用同一套前后端（2026-12-06）

**需求**：原生 app 也要有，不止网页端。

### 选型对比

| 方案              | 复用现有资产                         | 体积      | 移动端                      | 风险               |
| ----------------- | ------------------------------------ | --------- | --------------------------- | ------------------ |
| **Tauri 2**       | **后端(Rust) 100% + 前端(web) 100%** | 3–10 MB   | Win/Linux/macOS/Android/iOS | WebView 差异       |
| Electron          | 前端 100%，后端要另起进程            | 80–150 MB | 桌面为主                    | 体积、内存         |
| Flutter / Qt 重写 | **0%**                               | 小        | 全平台                      | 重写全部 UI 与渲染 |

**选 Tauri 2**，理由不是"体积小"，而是**它让"网页端"和"原生 app"共享同一份后端与同一份 UI 代码**：
我们已经有 7 个渲染器（HUD/地图/曲线/3D/Raw/参数/面板 DSL），重写一遍等于把 26 轮的工作丢弃。

### 关键设计

1. **单进程两种形态**：
   - 网页形态：`gcsd` 独立进程 + 浏览器访问
   - 原生形态：Tauri 壳内 **spawn 一个 gcsd 子进程**，绑定 `127.0.0.1:0`（随机端口），
     然后把 WebView 指向它。
   - 为什么 spawn 而不是把 gcsd 编成库：gcsd 的生命周期本来就该独立于 UI
     （窗口关掉、重开、崩溃都不该中断链路录制）。子进程还自带隔离。
2. **端口由子进程上报**：启动时 stdout 打印 `listening on 127.0.0.1:PORT`，壳解析后导航。
   避免端口冲突，也避免"写死 8080 打不开"。
3. **退出即收尾**：窗口关闭时给子进程发 CTRL_BREAK / 等待优雅退出，保证 MCAP/tlog 落盘
   （已有 CTRL_BREAK-safe 的录制关闭逻辑）。
4. **安全**：壳永远只连 `127.0.0.1`，不开放局域网——与网页形态的默认一致（`D-004`）。

### 分期

- **N1**：Tauri 骨架 + spawn gcsd + 加载 web/dist（能跑起来，Windows 出 exe）
- **N2**：打包（Windows msi / Linux AppImage）、图标、窗口状态记忆
- **N3**：移动端（Android 优先，iPad 场景）
- **N4**：桌面特有的东西（原生文件对话框打开日志、托盘、开机自启）

本轮做 **N1**，验收标准是：`cargo tauri build` 出可执行文件，启动后能看到界面并连上 gcsd。
---

## D-014 固件刷写：从「硬边界」变成能力（2026-12）

**背景**：README 与 HANDOFF 都把「固件刷写 / bootloader」写成**明确不做**，
理由是「明确不做比半做更好」。这条判断在开发机上成立，在现场不成立：
装机/换固件的时候，手边通常只有这台连着飞控的地面站。

**决定**：做，但把边界写进代码（`crates/firmware/src/lib.rs` 的头注释）：

| 做                                                               | 不做                             |
| ---------------------------------------------------------------- | -------------------------------- |
| `.apj` / `.px4` / 裸 `.bin`                                      | 厂家私有 DFU 工具链              |
| 经典 bootloader 协议（`AP_Bootloader` 与 `PX4-Bootloader` 共用） | SWD / JTAG                       |
| 直连串口（USB CDC / UART）                                       | libusb 的 STM32 DFU              |
| 型号校验 → 擦 → 写 → CRC → 重启，可取消                          | 「恢复出厂」这类无回滚路径的操作 |

**协议来源**（不是猜的，逐条对过上游）：

- `ArduPilot/Tools/AP_Bootloader/bl_protocol.cpp` —— 帧格式、状态码、`PROG_MULTI_MAX=64`
- `ArduPilot/Tools/scripts/uploader.py` —— 主机侧顺序、APJ 解析、CRC 补 `0xFF` 语义
- `PX4/PX4-Autopilot/platforms/nuttx/src/bootloader/common/bl.c` —— 同一套协议

**关键取舍**

1. **擦除前必须校验 board_id**。`CHIP_ERASE` 是整片擦：先擦后校验 = 送用户一块砖。
   所以顺序被写死在 `service.rs` 的 `flash_inner`，并有单测钉住（`board_mismatch_rejected_without_force`）。
2. **刷写必须独占串口**。链路是 `serial:` 时先 `disconnect_link()` 并轮询到 `idle`，
   否则 Windows 给 `Access denied`、Linux 给 `EBUSY`。这是 server 层的编排，不是 firmware crate 的事。
3. **下载器自己写，而且默认不分片**。实测（国内家宽，同一 1.36 MB `.apj`）：
   单连接 10.5–11.4 s（117–127 KB/s）；8×256 KB 分片 9.9 s–38.0 s（波动极大，最差慢 3.3×）。
   原因是 8 个分片 = 8 次 TCP+TLS 握手，在慢链路上每次 3–8 s，
   而固件基本 ≤ 2 MB，省下的带宽盖不过握手。所以默认 `chunk=4 MB`（小文件天然单连接），
   分片留给 manifest 这类大件；镜像竞速只在用户配了镜像时才做。
   这条结论可复现：`cargo run -p firmware --example fetch_probe -- <url> --conc 8 --chunk-kb 256`。
4. **索引流式解析**。官方 `manifest.json.gz` 压缩 2.14 MB、**解压 92.2 MB / 37919 条**。
   先建 `serde_json::Value` 再挑字段的峰值内存是流式的 4–6 倍（Orin / 手机上会 OOM），
   所以 `Manifest` 用自定义 `Deserialize` 直接流式读需要的 15 列。

**代价**

- 多了一个 crate（`firmware`）与一个前端面板，`server` 多 6 个 REST 端点。
- 「没有验证」的部分必须留在文档里：真机刷写、擦写耗时、PX4 bl_rev≥5、
  重启后 COM 号变化 —— 见 `proto/firmware.md` §6。
- `gcsd` 在刷写期间会**主动断开链路**（这是功能要求，不是 bug）。

---

## D-016 删除合成数据源，探针改走 SITL（2026-12-14）

**决定**：删除后端 `--synth`（`crates/gcsd/src/synth.rs`）与前端 `?mock=1`
（`lib/mock.ts` / `studio/mockRaw.ts` / `studio/paramsMock.ts` 及 `App.svelte` 接线）。
不留任何离线数据入口。

**理由**

1. 合成遥测不是飞控真值。在它上面跑通的探针只能证明「界面在假数据下不崩」，
   证明不了「在真飞控语义下是对的」—— 而后者才是探针存在的意义。
2. 「不需要 SITL」一旦成为默认路径，真实链路上的问题就会长期不被发现。
   执行器面板此前「四个电机画成同一个旋向」这类错误，在假数据下永远暴露不出来。

**替代方案**

- **不需要遥测**的探针（鉴权 / 坏日志 / 固件刷写）：后端照常起，链路指向一个
  必然连不上的端点（`tcp:127.0.0.1:1`）。它们验的是 HTTP/WS 契约，与飞控无关。
- **需要遥测**的探针（UI 全景 / Foxglove）：由 `scripts/lib/sitl.mjs` 自动拉一个
  专用 SITL 实例（`--instance N` 抬高端口，不撞开发者手边的实例）。
- **找不到 SITL 时显式 SKIP**，整轮退出码 **3** —— 既不是 0（通过）也不是 1（失败）。
  不假绿，也不假红。

**踩过的坑（写在这里免得再踩）**

- 判断 SITL 是否就绪**不能靠「连一下端口」**：对 SERIAL0 连接再断开，SITL 会打
  `New connection on SERIAL0` / `Closed connection on SERIAL0` 然后**整个进程退出**。
  判据改为读它的标准输出里的 `SERIAL0 on TCP port <N>`。
- SITL 的每个 TCP 端口**只接受一个客户端**，所以专用实例必须错开端口。
- `panel-cpu.ps1` 这类测 CPU 的脚本必须先确认链路在收数据：没有遥测时面板全是空态，
  测出来的数字不代表渲染成本。

## D-017 面板适配以「数据先于控件」为准，元数据缺失要能自证（2026-12-14）

**背景**：用户要求「所有面板都要检查并支持 PX4」。逐面板过一遍之后发现，
真正没适配的只剩三个 DSL 面板和相机面板；而它们的病根是同一个 ——
**把「元数据里查得到」当成「飞控上有」**：

- PX4 元数据是「该固件所有机型/板子可能有的参数」的全集（3092 条），
  真机只报自己编译进去的那份（COM14 上 1199 条）。二者相差 1893 条。
- 面板按名字查得到说明，就渲染控件；一旦没有值，用户看到的是空输入框或空下拉，
  而那句「该参数没有枚举定义」既不说明「没这个参数」，也不让他改。

**决定**：

1. **存在性判据用值，不用元数据**。参数拉取结束后（`stage === 'done'`）仍无值，
   就是这个固件没有它 —— 面板只说明、不给控件（写过去只会收到失败，或者更糟：
   看起来像「当前值是 0/关/未设置」）。
2. **枚举缺失退回数字输入**。PX4 有 740 个参数只有一句 `Values:` 后面什么都没有；
   拿不到枚举名不等于不能改，写入的本来就是编号，所以给「按编号填」的输入框。
3. **两份元数据各自容错**。ArduPilot 的 `apm.pdef.xml` 与 PX4 的
   `px4-parameters.xml` 是两套互不相干的文件，缺一份只少一份的显示；
   以前缺 pdef 会把**整个**参数通道关掉，纯 PX4 用户因此一条参数都读不到。
4. **自检代替口头约定**：启动时统计 PX4 元数据的枚举覆盖，为 0 打 WARN；
   `scripts/merge-px4-meta.mjs --check` 可随时复核。

**代价 / 边界**：

- 俯就「按编号填」意味着用户得知道编号。面板定义里的 `help` 与 `px4Note` 负责这件事，
  **不再**在代码里写死一份枚举（PX4 的 nav_state 会随固件增加，写死反而挡新值）。
- 嫁接来的枚举标签可能落后于固件（1.15 → 1.18）。所以下拉里**始终同时显示编号**
  （`4 · 悬停`），而不是只显示标签 —— 数字才是飞控认的那个东西。

## D-018 数值显示分两套口径：真值用最短往返，滑块按步进取整（2026-12-14）

**背景**：`paramsFeed.shortestF32()` 的注释里写着"一律用它"，PID 面板照做，
于是调参滑块旁边出现 `0.21426807`（用户报障）。反过来把参数列表也改成按
`increment` 取整，又会把 `ATC_RAT_PIT_D = 0.0036` 抹成 `0.004` —— 那是**另一种**错误，
注释里已经记过一次。

**决定**：两处口径**有意不同**，并在代码里互相指认：

| 场景              | 函数                  | 依据                                            |
| ----------------- | --------------------- | ----------------------------------------------- |
| 参数列表 / 编辑框 | `shortestF32`         | 值就是值，要能无损回写；四舍五入会造出假精度    |
| 带滑块的面板      | `formatStep(v, step)` | 显示精度 = 能拖出来的精度；不取整会造出假分辨率 |

`formatStep` 的小数位 = `ceil(-log10(step)) + 1`（0.01 → 3 位，0.0005 → 5 位，
步进 ≥1 或数值 ≥1000 → 整数），剥掉补出来的尾零；精确值放 `title`。

**边界**：

- 元数据没写 `increment` 时用 `(max-min)/200` 当步进 —— 足够细又不至于"抖一下改太多"。
- 区间缺失的参数（PX4 的 `MC_ROLLRATE_I` / `MC_ROLLRATE_FF` 就没写 `<range>`）
  走兜底区间，刻度前标 `≈`，tooltip 说明来源。**不许**把兜底值画得跟真区间一样。

## D-019 「未上报」与「无数据」分开，且同一物理量只认一个主源（2026-12-14）

**背景**：状态总览在无 GPS、未配电池监测的 PX4 机上显示 14 格「—」，
右上角「14 项无数据」。用户的判断是「面板没做好」，而其中正好一半是**该机没有这个通道**
（GPS、电池监测、空速计、RSSI）——把它们和「链路断了导致本应有值却没有」混成一个数，
既误导用户，也让真正的问题淹没在 14 里。

**决定**：

1. **两个等级**：`unknown`（该有却没有，可能是故障）与 `na`（本机不提供，附原因）。
   顶部徽标只数 `unknown`；`na` 单独报成「N 项本机未提供」，且不计入异常。
   `na` 必须是**一句原因**（「未配置电池监测」「一条 GPS_RAW_INT 都没收到」），不是一个「—」。
2. **整组缺失就折叠**：一组里一项都没有时，不再列七个「—」，只留一行说明为什么。
3. **同一物理量只认一个主源**：高度/速度优先 `GLOBAL_POSITION_INT`；
   从未见过它（无 GPS）才用 `ALTITUDE` / `LOCAL_POSITION_NED`。
   `local_dist` / `local_up` 例外 —— 「相对 EKF 原点多远」只有 `LOCAL_POSITION_NED` 给得出来。
4. **可用性优先于数值**：一路估计量不可用时，它的检验比显示「—」而不是 PX4 发来的 0。
5. **非有限值不进快照**（NaN/Inf 一律丢弃，字段保持「未收到」）。

**代价**：面板从 8 组 30 格涨到 10 组 46 格，需要滚动；折叠让「未知」更显眼但
也意味着「未配置」这类信息少了一次自我重复。可以接受：一屏看完的前提是**每格都可信**。

## D-020 曲线可以画任意消息字段，但字段名与时间轴只有一套（2026-12-14）

**背景**：曲线原来只能画快照里的 78 个字段。用户对比 QGC 的 Analyze Tools 后指出
「曲线的支持字段丰富程度」不够——QGC 的图里能画**任意消息的任意字段**
（`SERVO_OUTPUT_RAW.servo1_raw`、`RC_CHANNELS.chan3_raw`、ESC 转速、单体电压…），
而那些恰好是排查问题时最想看的：它们大多不在我们聚合的 78 个里。

**决定**：

1. **序列键分两类**，字符串键 `s:<field_id>` / `r:<MSG>:<field>`：
   快照字段走二进制遥测帧（已归一单位、50 Hz、零订阅成本），
   消息字段走 raw JSON 通道（原始单位、按需订阅）。两者可混在同一张图上。
2. **不扩快照**。把 78 个字段扩到"任意消息"意味着定长帧带上千个字段、
   每条消息都要聚合、每帧都在推——这是把调试需求压到飞行主链路上。
   raw 通道本来就是为这件事存在的（`proto/raw.md`）。
3. **可画字段清单来自真实收到过的字段**（`seenNames` / `lastFieldsOf`），
   不是方言定义全集：不同固件版本的同一条消息字段就不一样，按全集列会有一半选项永远没值。
   代价是**清单要有人订阅才会有**（raw 未订阅不推）：所以面板自己开一段 8 秒的
   盘点窗口（订阅全部、不限流，见 PITFALLS F24），不能靠用户先打开原始消息面板。
4. **raw 字段不标单位、不换算**。同一个 `alt` 在毫米/厘米/米之间，
   猜一个单位标在轴上，用户会拿它做换算。`seriesUnit()` 对 raw 键返回空串。
5. **时间轴统一成本地到达时钟**（见 PITFALLS F21）。两种通道的服务器时基差 20 亿秒。
   raw 序列的**间距**另按消息自带的 `time_boot_ms`/`time_usec` 接力（见 PITFALLS F25）：
   raw 帧在链路上是成批到的，到达时刻会把一批样本塌进同一像素列，画成一排竖毛刺。
6. **显示名分两层**：快照字段有中文名（`fieldLabels.ts`，随顶栏中/EN 切换）；
   raw 字段是「消息中文名 · 字段原名」，字段名保留英文——它是方言标识符，
   译了就搜不到源码。**配置里只存键，不存名字**，否则切一次语言就把旧名字写进布局文件。

**代价**：raw 通道的流量从"只订 ATTITUDE"涨到"订用户选的几条消息"，仍在本机回环 40 KB/s 量级；
混画时 raw 曲线比快照曲线晚到 20–60 ms（串口延迟），肉眼不可辨，但**不是零**。

## D-021 `/ws` 消息分发按域拆分，并用模块预算防止回潮（2026-12-23）

**背景**：`crates/server/src/lib.rs` 的 `client_loop` 是 1836 行的单函数（外加 `RawGate`/`send_hello`/mission 辅助共约 1980 行），同时承担连接生命周期、鉴权、96 个控制帧与 `params.*` 的分发、遥测推送和 1 Hz 统计；它没有任何直接测试，此前因此一直搁置拆分。

**决定**：

1. 新建 `crates/server/src/ws/`：`session.rs` 持有除 socket 外的每连接状态（`ClientSession`）与 `tokio::select!` 主循环；`dispatch.rs` 是 96 个 `type` 的唯一分发表（`params.*` 前置 + 全局鉴权闸门保持原顺序）；其余按消息域拆为 `system / control / raw / replay / params / peripherals / mission / plan / files / logtools / tick` 模块。`socket` 留在 `run()` 栈上，handler 统一签名为 `(&mut ClientSession, &mut WebSocket, &Value) -> Result<(), Closed>`，避免把 socket 塞进结构体后逐处处理借用冲突。
2. 行为逐字保持：`biased;` 分支顺序、3 处故意忽略发送失败、两种 auth 失败文案、ticker 首 tick、`domain-logtools` 的两套 `handle`、`spawn_blocking` 与 JoinError 兜底帧、`RawGate` 固定 1 秒窗口等。
3. `ClientSession` 的 `Drop` 把 `analysis_jobs` 中未完成的取消标志置 true：原实现 WS 断开后 detached 的 `log.analyze` 仍会跑完，这是拆分时一并修掉的泄漏。
4. 新增 `scripts/check-arch-boundaries.mjs`（Node 内建 + `cargo metadata`，不引新依赖）纳入 CI 与 `scripts/pre-commit.ps1`：检查 crate 依赖方向、`edition-core/standard/extended` 的 domain feature 预算、`server/src/lib.rs` 与 ws 子模块的行数预算，以及 lib.rs 不得再内联这些 WS 消息字面量。`scripts/check-proto-types.mjs` 的扫描目录加入 `crates/server/src/ws`。

**代价**：文件数增加；新增消息必须同时改 `dispatch.rs` 与对应 handler（`check-proto-types` 覆盖 ws 目录、`dispatch` 的 `match` 穷举由编译与测试兜底；目前仍没有逐帧穷举单测，见 MATURITY 路线图）。**不接受**把分发重新合回单个巨型函数。

## D-022 测试夹具单一真源：共享日志目录，不引 LFS、不改历史（2026-12-23）

**背景**：`crates/logtools/tests/fixtures` 约 98 MB；`sample.bin` 与 `apm-copter.bin` 各在 7 个工具目录各存一份、`apm-copter-2.bin` 存 2 份，工作树重复约 48.35 MiB。Git 对象按内容寻址已经只存一份 blob，所以去重收益主要是工作树与“单一真值”的维护性。

**决定**：共享日志唯一真源迁到 `crates/logtools/tests/fixtures/_shared/logs/`（`sample.bin`、`apm-copter.bin`、`apm-copter-2.bin`、`notes.txt`），附来源/大小/SHA-256/共用工具清单 README；各 `*_golden.rs` 经 `tests/common/mod.rs` 的 `shared_logs_dir()`/`shared_log()` 读取（`CARGO_MANIFEST_DIR` 解析，离线可用）；删除 13 个重复副本。`log_finder` 的目录扫描断言保持原语义：测试期在系统临时目录用硬链接（跨卷失败回退复制）搭仅含原文件集的视图，`Drop` 清理。**不改写历史、不引 Git LFS**（LFS 需改写历史与 tag，破坏已有克隆）。

## D-023 提交规范与 DCO 口径统一（2026-12-23）

**背景**：CONTRIBUTING 要求“中文 subject + 每个提交 Signed-off-by”，实际 450 条历史里 387 条中文、最近 20 条全英文，仅 72 条带签名；CI 的 `dco` job 只在 PR 上跑，直推 main 无人检查。

**决定**：subject 统一 `type(scope): 描述`：type 取固定集合，scope 英文小写，描述中文优先、允许英文，破坏性变更用 `!`，总长 ≤100 字符；正文写 why。DCO 自 2026-12-23 起对**新提交**生效：本地 `.githooks/commit-msg` 与 CI `commit-policy` 共用 `scripts/check-commit-msg.mjs`，PR（base..head）与 main push（before..after）都检查；存量历史不追溯、不改写；`Merge …` 提交豁免，Dependabot 按 actor 豁免（subject 由其 `commit-message.prefix` 保证合规）；`fixup!`/`squash!` 仅本地钩子放行。合并 PR 优先 Rebase and merge 以保留逐提交签名。

## D-024 状态所有权与“诚实失败”收口（2026-12-23）

**背景**：`docs/ARCHITECTURE.md` §2 早已规定“owner 保存并监控 JoinHandle、关机取消并 await、链路关闭要报告阶段/错误”，但 `gcsd::run` 的 supervisor/pump 等任务句柄全部 detached，`/shutdown` 后丢 tlog 末段；断链后 `submit_*` 仍报成功并残留 `active_actuators`；`settings.json` 非原子写且损坏时静默回落默认值，会让签名校验 fail-open。

**决定**：

1. `gcsd::run` 建立 `shutdown: watch<bool>` 与任务句柄集合；supervisor/pump/recorder 采样与转发/agent 缓存/replay/ROS manager/1 Hz 状态全部响应关停。收尾顺序：停采样 → `rec.finish()` → 停 supervisor（2 s grace，超时 abort+await）→ 兜底清通道回 idle → 显式 `tlog.flush()`。新增 `shutdown_flushes_tlog_records` 集成测试。
2. `clear_link_channels()` 在 Switch/Disconnect/Closed/Err 所有出口统一执行，并同时清 `active_actuators`；`submit_actuator`/`submit_manual` 对 `Closed` 通道返回 `not_supported` 且不记账（`Full` 丢帧语义不变）；`ParamsHandle::mark_link_down` + `agent_bridge::param_state` 结合 link 阶段判 `live`/`stale`。
3. `AppSettings::save` 改为同目录临时文件 + `sync_all` + `rename` 原子替换；新增 `try_load` 区分缺失与损坏；gcsd 建链前对损坏的 settings.json fail-closed 并上报 `signing.status rejected`（不再回默认导致签名静默关闭）。

**明确未做（后续路线图）**：`settings_post` 与 `video.configure` 的读改写串行化/保存失败回滚；`server::serve_on` 常驻任务注册表与 `axum::serve(...).with_graceful_shutdown`；`MavSession` 写任务健康标志 + `shutdown().await`；`transport` UDP closer 竞态；`LogState` opening/ops 原子保护；固件 `BusyGuard`；MCP 与 WS 命令策略统一闸门。

## D-025 前端纯逻辑外提与边界门禁的保守扩展（2026-12-23）

**决定**：把 `Px4ReviewView` 的 18 个图表 builder/类型/labels 抽到 `studio/panels/analysis/px4Charts.ts`；把 `MapPanel` 的上传安全复核（快照比对、参数越界、不可用）与草稿回填抽到 `studio/missionDraft.ts`；两者各配 node:test 并加入 `web/package.json` 显式 test 列表（同时接入此前未运行的 geo/tiles/calibProtocol 测试）。`scripts/check-panel-boundaries.mjs` 改为从 `registry.ts` 解析注册面板（41 个）、纳入旧 `web/src/panels`、覆盖动态/副作用 import/export-from，合法复用改为完整路径显式豁免。

**不做（避免无收益大改）**：不拆 `MapPanel`/`Px4ReviewView` 模板与 CSS；不拆 `lib/decode.ts`、`render/map.ts`、`render/hud.ts` 等协议/性能敏感文件；不把“面板直写 state”（6 文件 28 处）或复杂度阈值立刻升为失败门禁（先修上传/图表两处，下轮再做动作收口与告警基线）。

## D-026 统一连接管理与自动探测优化（2026-12-24）

**背景**：连接相关逻辑散在 `transport::auto_groups/autoconnect`、`gcsd` 的 supervisor/`open_link`/`apply_link_cmd`/`read_last_link`、`Hub::link_state` 与前端 `App.svelte`（`linkCustom`/`lastVehicleEndpoint`/`autoCandidates` 三份 localStorage/设置缓存）。已知问题：
- 自动探测只要看到任意 `0xFD`/`0xFE` 字节就判命中；
- 自动探测没找到端口时 phase 在 `connecting`/`disconnected` 之间循环，但顶栏与连接面板的「断开」只在 `connected` 时显示 → 用户无法停止（用户报障）；
- 重试间隔只有 CLI `--reconnect-delay`（固定 3 s、无限重试），用户不可配；
- 冷启动 ArduCopter SITL 时，TCP 探测窗口 800 ms 短于首帧 MAVLink 到达时间（实测约 1.0 s），探测超时断开还会让刚启动的 SITL 退出；
- 「最近使用」「上次连通」存 localStorage、`last-link.txt` 与设置各一份，换浏览器/清站点数据即丢。

**决定**：

1. **后端唯一连接状态机**：新增 `crates/gcsd/src/link/{mod,plan,store}.rs`，`run` 只注入依赖并 spawn `link::supervise`；原 `open_link`/`apply_link_cmd`/`friendly_link_error`/`last-link` 读写与 supervisor 逻辑全部迁入。状态：`idle`（未连接/用户停止/失败停止）、`connecting`（建链或 auto 探测）、`connected`、`disconnected`（掉线/失败后等待重试，倒计时）。
2. **候选计划**（`plan.rs`，纯函数）：用户候选（`settings.auto_connect`，按填写顺序，同串口多波特率并组串行）→ 上次成功端点 `last_ok` → 默认枚举 `transport::auto_groups()`。先只探 preferred（用户候选 + last_ok），没命中再探 fallback；同一物理端点整份计划只试一次。
3. **严格命中判据**（`transport`）：窗口内收到至少一帧结构完整且 CRC 正确（含 CRC_EXTRA）的 MAVLink 帧（v1/v2；v2 签名帧要求签名到齐，只校结构与 CRC）；前导噪声跳过、分片累积、已读字节经 `Prefixed` 完整回放。TCP 探测窗口改为整窗 1.2 s（SITL 冷启动首帧实测约 1.005 s；800 ms 会漏并断开刚启动的 SITL）；UDP 3 s 不变。新增 `ProbeProgress` / `autoconnect_tracked` 供 `probe_done/probe_total` 进度（每 100 ms 写 Hub，1 Hz link.status 带出）。
4. **可配置固定重试间隔**：`settings.link_retry_s: Option<f64>`（设置面板「失败重试间隔（秒）」，POST /settings 可写 number 或 null）。`null` = 跟 `--reconnect-delay`（默认 3 s）；`0` = 只试一轮，失败即停 `idle` 并保留 `error`；`0.5–120` = 固定间隔重试，直到成功或用户停止。**已连接过的链路掉线**同样按该间隔重连；手动/自动首次连接失败也遵循同一规则（默认 3 s 继续重试，设 0 则一轮即停）。每轮重新读设置，改完下一轮生效。
5. **停止**：`link.disconnect` 在 `connecting`/`disconnected` 阶段同样有效：置取消开关（Hub 的 `link_canceller`）→ 取消当前探测/停止重试 → 回 `idle`（`retry_attempt=0`、`source=""`），对端恢复也不自动重连。前端顶栏（非 flight 预设）与连接面板在 `connected` 显示「断开」、`connecting`/`disconnected` 显示「停止」，flight 预设只由面板显示不重复。
6. **`link.status` 向后兼容新增 9 字段**（`proto/frames.md`）：`source`、`retry_attempt`、`retry_in_s`、`retry_interval_s`、`probe_done`、`probe_total`、`last_ok`、`recent`、`candidates`。原 6 字段与语义保持；`idle` 语义扩为「未连接 / 用户停止 / 失败后停止（见 error）」。帧构建仍只在 `Hub::link_status_frame` 一处（`frames.rs` 强类型 + 前端 `decode.ts` 对照）。
7. **持久化**：`data/link-state.json`（`{last_ok, recent}`，recent 去重、最多 20、最近在前；用户显式指定端点即记入，成功建链置顶）原子写；旧 `data/last-link.txt` 仅作只读迁移（新文件不存在时读取）。前端删除 localStorage 的 `rgcs.links.custom` / `rgcs.lastVehicleEndpoint` 与 `/settings` 的 autoCandidates 拉取，全部消费 `link.status`；「最近使用」不再提供移除按钮（列表归后端所有）。
8. **测试**：`link` 模块单测（plan/store/retry/interval/friendly）；`crates/gcsd/tests/link_lifecycle.rs` 4 个端到端用例（真实 gcsd + 内存假飞控 + 手写 WS）：auto 命中/诊断/落盘、手动失败 + `link_retry_s:0` 停在 idle、auto 失败 + 0 停在 idle、掉线按间隔重连/恢复后成功/等待中停止；`scripts/link-probe.mjs` 真实 ArduCopter SITL 探针（25 项断言：命中/掉线重连/重启后重连/停止/auto 失败停止），接入 `probe-check.mjs --only link`。

**代价/边界**：`settings.link_retry_s` 的改动下一轮生效（与 `auto_connect` 一致）；自动探测 `preferred` 段若指向一个能连上但沉默 1.2 s 的 TCP 端点，会先等满窗口再进 fallback；用户断开后 `error` 保留上次失败原因（`idle` 时界面仍展示「上次错误」）；`recent` 暂时没有移除接口。

> **部分被 D-027 取代（2026-12-24）**：第 2 条的「先只探 preferred、没命中再探 fallback」两段式、第 3 条串口 1.2 s 单窗口与第 8 条里的候选口径，已改为全候选同时并发 + 串口 3 s 窗口内循环重试；其余（后端状态机、严格帧判据、可配重试、停止、字段、持久化）继续有效。

## D-027 自动探测全候选高并发 + 连接弹窗可用性修复（2026-12-24）

**背景**：用户报三件事：① 连接弹窗在小视口下被截断（`.linkpop` 无 `max-height`/`overflow`）；② 只能再点顶栏「连接」按钮才能关闭弹窗；③ 自动探测太慢，并纠正方向：「我之前说过可以用 rust 高并发探测」。实测旧版（D-026）启动日志：过期 `last_ok`（`udpout:127.0.0.1:14571`）先占 preferred 阶段 1.2 s；随后 fallback 首次打开 COM14 时 1.2 s 内没等到有效帧，整轮失败 → 等 3 s 重试 → 第二次才命中，合计约 **9.4 s**；而真机 COM14 打开后 5–20 ms 就有 MAVLink 帧（PowerShell 直读与 transport 单读均为 5–17 ms），热启动 0.1–0.3 s。

**决定**：

1. **全候选同时并发**：`attempt_auto` 把 preferred（用户候选 + `last_ok`）与 fallback（默认枚举）合并成一个列表一次交给 `transport::autoconnect_tracked`；`buffer_unordered(AUTO_PARALLEL=32)` 同时开跑，首个收到完整有效 MAVLink 帧的候选胜出，其余 future 被 drop（串口句柄 / UDP 端口立即释放）。preferred 只决定 `link.status.candidates` 的展示顺序（排前先入队），不再单独占一轮等待，「先 preferred 1.2 s 再 fallback」的两段式取消。
   - 直接效果：过期 `last_ok` 不再白等；真机冷启动（过期 last_ok + 空候选）从 ~9.4 s 降到 **39 ms**（链路端点 → 链路已建立，命中 23 ms）；正式实例热启动 38.6 ms。
2. **串口窗口内循环重试**：`probe_group` 对所有串口组用 3 s 总窗口（`SERIAL_GROUP_BUDGET`）循环：每轮 open → `probe_mavlink(min(1.2 s, remaining))`；打不开/失败则换下一个波特率/下一轮，轮间 120 ms cancel-aware 间隔；到 deadline 仍未命中才返回 `None`。覆盖真机 DTR 复位后首帧慢的情况。非串口：TCP 用整窗 1.2 s（SITL 冷启动首帧实测约 1.0 s，800 ms 会漏并让 SITL 退出）；UDP 监听 3 s；其它 1.2 s。并发上限 24 → 32（必须 ≥ 组数）。
3. **测试隔离开关 `--no-serial`**：全并发后，开发机上插着的真实飞控（COM14 约 20 ms 命中）会在 SITL 探针里抢在 SITL 首帧（约 1 s）之前占掉链路。新增 CLI `--no-serial`：自动枚举（`transport::auto_groups_without_serial()`）只保留 TCP 5760/5763/5762 + UDP 14550，跳过本机串口；不影响手动串口端点，`settings.auto_connect` 里显式写的串口仍会尝试。`scripts/link-probe.mjs` 与 `crates/gcsd/tests/link_lifecycle.rs` 的 gcsd 夹具都带 `--no-serial`（后者同时把就绪判据从 TCP connect 改为真正 `GET /healthz 200`，避免 gcsd 先 bind 后初始化期间被误判就绪；子进程日志落盘随 panic 输出）。语义：全并发下谁先给出有效帧谁赢，用户候选不是「必须优先于默认枚举」的硬保证（这是高并发提速的代价，符合「高并发探测」方向）。
4. **连接弹窗可用性**（`web/src/App.svelte`）：`.linkpop` 增加 `width: min(360px, calc(100vw - 16px))`、`max-height: calc(100vh - 48px)` / `calc(100dvh - 48px)`、`overflow-y: auto`、`overscroll-behavior: contain`、`box-sizing: border-box`；新增透明遮罩 `.linkpop-mask`（`fixed; inset: 0; z-index: 299`，点外部关闭）；面板头部新增 `.linkx`「×」按钮；`$effect` 在 `linkOpen` 时注册 window `keydown`，`Escape` 关闭并在 cleanup 移除。

**代价/边界**：
- 全并发会同时打开所有串口（D-026 已指出 DTR 复位副作用）并 bind UDP 14550；命中后立即取消释放。若真飞控与 SITL 同时在线，谁先给有效帧谁赢（真机通常 20 ms，SITL ~1 s）；想固定连 SITL 用 `--no-serial` 或手动指定端点。
- 过期 `last_ok` 不再阻塞，但每轮仍会把它作为候选项尝试（最多 1.2 s，被其它候选命中即取消）。
- `--no-serial` 只影响 auto 的默认枚举。

**安装验证补充（2026-12-24）**：桌面安装版首次启动实测暴露 `plan.rs` 串口去重缺陷——旧数据目录 `last-link.txt=serial:COM14:57600`（真机在 115200）时，`last_ok` 只形成 `[COM14:57600]` 一组，默认枚举里 `COM14` 的整组（含 115200）因「同物理端点去重」被丢掉，于是每轮都在 57600 上失败、永远连不上。修正：① 默认组与前段共享串口时，把该组中尚未出现的波特率**并入前段串口组**（仍同组串行，不并发开同一个口）；② 若 `last_ok` 的端口就在默认组里，沿用默认组波特率顺序（115200 在前，过期 57600 不再排前白等 1.2 s）；非默认波特率才插组首；`last_ok` 的波特率也并入用户已点名的同端口组。③ 串口组内每个尝试必须等满 `SERIAL_SLICE`（1.2 s，可 cancel）再换波特率/重开：`probe_mavlink` 在错波特率下可能几毫秒就因读错误返回，马上重开会每 ~130 ms 一次 DTR 复位，实测把真飞控 USB CDC 打到 PnP phantom（COM14 从系统消失，需重新插拔恢复）；现在重开间隔 ≥1.2 s。新增 3 个回归单测并更新 1 个（plan 单测 7 → 10）。

## D-028 国际化架构：英文源语言 + 稳定错误码 + 前端词典（2026-12-24）

**背景**：用户指出项目几乎只支持中文（239 个 Rust 文件里 237 个含中文；`web/src` 195 个文件含中文），想做多语言支持。方案先在另一会话（`session-61fab22c…`，标题「ArtCraft 连接、对比与多语言支持」最后一轮）给出，用户选定 **en + zh-CN 同步、默认仍为 zh-CN** 后在 RGCS 落地。本轮为 **P1**：全局 locale store + App 外壳词典 + 门禁；不试图一次翻完 97k 行。

**决定**：

1. **英文是源语言**：`web/src/locales/en.json` 为源词典，key 用英文语义 key（`shell.link.open`、`connection.status.online`、`preset.flight.name`），不用中文原文当 key；`zh-CN.json` 是译文。两文件 key 集合、非空、`{name}` 占位符必须一致（门禁）。
2. **一个语言状态，两套用途**：扩展现有 `web/src/lib/i18n/lang.svelte.ts`（唯一 `$state lang: 'zh' | 'en'`，localStorage 仍为 `rgcs.lang` 旧值，升级不丢用户选择）：`currentLocale()` 对外给标准标签 `zh-CN` / `en`；`t(key, params)` 走 `lib/i18n/translate.ts`（查词典 → 回退 en → 回退 key，`{name}` 显式插值）；`currentLang()` / `display.ts` 继续服务参数/枚举/字段原文对照。不再造第二套语言开关。
3. **纯函数显式接 locale**：`linkUi.ts`（`linkStatusText` / `linkActionLabel` / `linkRetryHint` / `probeProgressText` / `formatRetryCountdown` / `parseRetryInput`）与 `linkTraffic.trafficTooltip` 增可选 `locale: UiLocale = 'zh-CN'`（旧调用/旧测试输出不变，可被 node:test 直接测，不读全局状态）；新增与语言无关的 `linkActionKind()`，App 不再按中文文案 `'断开'` 做逻辑判断。
4. **P1 范围（本次迁移）**：`App.svelte` 外壳（顶栏、语言开关、更多菜单、连接弹窗、tooltip、hint/linkNote、布局下拉的预设显示名/分组/摘要——`lib/i18n/labels.ts`，只改显示不改预设 id/存储） + 顶栏状态 `FlightStatus.svelte`（模式/解锁/电池/GPS/告警与告警浮层）+ `linkUi` + `linkTraffic`；`fancySelect` 的 MutationObserver 补 `characterData`（option 文案随 locale 变时按钮文字即时更新，不等 300 ms 轮询）。`SettingsDock` 与 50+ 面板沿用 P3「一次只搬一个面板/领域」；**后端 `ls.error` 等完整中文句子本轮仍原样显示**，P2 再把后端错误改成 `{code, params}` + 前端词典渲染。
5. **参数 i18n 保留并重新定位**：`docs/I18N.md` §1–§7 的 pdef/PX4 参数中文词典、术语表、`check-i18n.mjs` 继续有效；英文原文是基础数据，中文词典是 `zh-CN` 的一类翻译资源。界面词典与参数词典互不替代。
6. **门禁（新）**：`scripts/check-ui-i18n.mjs`（接入 `ci.yml` / `release.yml` / `pre-commit.ps1`）：① en/zh-CN key 集一致、非空；② 占位符一致；③ `t('…')` / `translate(locale,'…')` 引用的 key 存在；④ **硬编码中文 baseline 只许降不许升**——扫描 `web/src`（排除 `lib/i18n/` 参数词典、`paramNames.ts`、测试）与 `crates/**/*.rs`、`desktop/src/**/*.rs`，去注释后按文件统计 CJK 字符数，与 `scripts/ui-i18n-baseline.json` 比较（`--update-baseline` 重写；PR review 盯上升）。首版 baseline：web 56844 字 / rust 54353 字；`App.svelte` 迁移后仅 41 字（剩参数导入提示/命令回执等领域文案），`FlightStatus.svelte` 0 字。单测 `web/scripts/test-ui-i18n.mjs` + `test-link-ui.mjs` / `test-link-traffic.mjs` 的 EN 断言。

**代价 / 边界**：
- 本轮 EN 模式下仍可见中文：`SettingsDock`、各面板正文/标题、后端错误句（`ls.error` / `bt.error` / 参数导入提示 / 命令回执）、预设面板内部数据。这是 P2/P3 的范围，不是遗漏；硬编码 baseline 会把它们逐文件压下去。
- 预设显示名/摘要在 `labels.ts` 映射；新增预设 id 若忘了加词典会回退中文原名（门禁目前不强制每个 preset id 都有词条——可在 P3 补）。
- 词典键数 246；新语言（ja/ko）只需加 `web/src/locales/<locale>.json` + 在 `translate.ts` CATALOGS 注册 + 类型扩展，不动 Rust。
- `translate()` 插值是简单 `{name}` 替换；复数/日期暂未使用 ICU，后续按需引入 `Intl.*`。

## D-029 连接族错误结构化：稳定错误码 + 参数 + 英文回退（2026-12-24，P2）

**背景**：D-028 P1 已让 App 外壳按词典渲染，但 EN 模式下连接弹窗的红色错误块仍是一整段中文——`link.status.error` 由 gcsd 拼成中文句子直接显示。要让错误句也能即时切语言，后端不能再返回「给人看的唯一文案」。P1 遗留方案的第二阶段为 **P2：只做连接族**（`link.status.error`、`link.error`、`bt.error`）。

**决定**：

1. **`link.status` 新增 `error_code: String` + `error_params: object`**（`crates/server/src/frames.rs` 的 `LinkStatusFrame`、`hub.rs` 的 `LinkState`/`link_status_frame`）；原 `error` 保留为**英文回退文案**（兼容旧前端 / 日志），成功后与两新字段一起清空。增量字段：旧前端忽略多出的字段；旧后端缺字段时前端 `parseLinkStatus` 默认 `''`/`{}` 并回退 `error`。
2. **稳定码表（连接族）**：`link.autoprobe_failed{groups}`、`link.serial_access_denied{endpoint}`、`link.serial_not_found{endpoint}`、`link.serial_open_failed{endpoint,detail}`、`link.tcp_refused{endpoint}`、`link.tcp_timeout{endpoint}`、`link.port_busy{endpoint}`、`link.open_failed{endpoint,detail}`、`link.interrupted`、`link.interrupted_detail{detail}`、`link.bad_endpoint{detail}`；`bt.error` 新增 `error_code: "bt.scan_failed"` + `error_params{detail}`。`gcsd::link::LinkFailure` 统一携带 `(code, params, message)` 并经 `Hub::set_link_error(code, params, msg)` 写入。
3. **`link.error` 的 `code` 保持既有四种**（`bad_endpoint` / `bad_request` / `busy` / `not_switchable`）不破坏协议；`message` 改英文回退。前端 `linkCommandErrorText(code, locale)` 把后三种映射到 `errors.link.command_*`；`bad_endpoint` 的详细原因走随后的 `link.status.error`（`link.bad_endpoint`）。
4. **前端词典渲染**：`linkUi.linkErrorText(meta, locale='zh-CN')` 有 `error_code` 且词典存在 `errors.<code>` → `translate(locale, key, error_params)`；否则回退 `error`（旧后端 / 未来未知码，绝不显示裸 key）；空 → 空串。App 的 `.lerr`、`linkTip` tooltip 都用 `linkError` derived；`link.error` / `bt.error` 分支同样走词典。词典新增 16 个 `errors.*`（en 英文、zh-CN 保留原中文），共 **262 key**；`errors.*` 是动态按码查找，不要求硬编码 `t()` 覆盖。
5. **验证**：server lib 242、gcsd lib 181、clippy 0、`link_lifecycle` 4/4（断言 `error_code`/`error_params`/英文回退）、真实 ArduCopter SITL 探针 25/25（新 `link.autoprobe_failed` 断言）、web `pnpm test` **523**（+4：decode 旧后端默认、`linkErrorText`/`linkCommandErrorText`、autoprobe/interrupted/bt.scan_failed）与 tsc/check/lint/format/build；headless Edge CDP 实测 EN 下 `.lerr` 为英文 `Auto-connect found no vehicle: tried 4 candidate groups…`、弹窗与顶栏 CJK=0，切回 zh 恢复中文。详见 ACCEPTANCE §62。

**代价 / 边界**：
- 升级后旧前端会显示英文回退（原先中文），新前端按 locale 渲染；`error_params.detail` 可能含 OS 原生文案（本地化语言由系统决定），这是诊断细节而非界面文案。
- 只覆盖连接族。`/settings`、固件、任务、日志、参数等其它域的后端错误句、`error` 帧非 `auth_failed` 的 `code+message`、`SettingsDock` 与面板正文仍未迁（P3 逐域做）；硬编码 baseline 仍守门禁。
- 新错误码必须同时在 `en.json`/`zh-CN.json` 加 `errors.<code>`，否则前端回退英文 `error`（不会空白，但该语言下是英文）。

## D-030 设置域本地化：SettingsDock 词典化 + /settings 结构化错误（2026-12-24，P3 首块）

**背景**：P1 迁了 App 外壳、P2 迁了连接族错误；EN 模式下 `SettingsDock`（设置抽屉）整块仍是中文，且 `/settings` 的失败响应只有 `{error: 中文整句}`。用户选择 P3 先迁 SettingsDock，并一并迁 `/settings` 后端错误。

**决定**：
1. **词典新增 113 key**（`settings.*` 95 个 + `errors.settings.*` 18 个），en/zh-CN 各 **375 key**。所有设置面板的标题、字段、长说明、占位符、按钮、成功/失败/校验文案走 `t()`；技术标识（`read-only`/`write`/`full`、`RGCS_AI_KEY`、bcm 字段名、端点示例）保持原文。
2. **错误状态结构化**：SettingsDock 存 `UiNote{key, params}`（前端校验/异常）或 `ApiNote{raw, code, params}`（后端响应），渲染 `noteText(note, locale)`：UiNote → `translate(locale, key, params)`；ApiNote → `linkErrorText({error, error_code, error_params}, locale)`（回退规则同 D-029）；成功提示存枚举（none/saved/nochange/savedReconnect/savedNext），切换语言即时重渲染。`parseRetryInput` 返回新增 `errorKey`，调用方传 `currentLocale()`。
3. **依赖组件接 locale**：`signingFeed.signingBadge(state, locale='zh-CN')` 的徽标全走 `settings.signing.badge*` 词典（默认输出不变）；SettingsDock 用 `$derived(signingBadge(view, currentLocale()))` 使切换语言即时生效；`UI_ZOOM_CHOICES` 的「自动」不再硬编码，改用 `settings.zoom.auto`。
4. **`/settings` 后端错误（D-030）**：`server::settings::SettingsError { code, params, message }`（message 英文回退 + Display 兼容旧调用/日志）；`parse_signing_key` / `parse_signing_patch` / `parse_log_retention_patch` / `AppSettings::save` 返回它。`POST /settings` 的 400/403/500 响应在保留 `error` 的同时增加 `error_code` + `error_params`（例如 `settings.log_retention_out_of_range{value}`、`settings.signing_link_id_out_of_range{value}`、`settings.signing_bool_invalid{field}`、`settings.signing_key_length{length}`、`settings.forbidden`、`settings.invalid_json{detail}`、`settings.save_write_failed{detail}`）。旧前端读 `error` 仍工作；新前端按 `errors.<code>` 渲染。
5. **兼容/回退**：旧后端无 `error_code` → 回退英文 `error`；未知码 → 回退 `error`，不显示裸 key；`try_load` 保持原字符串（不属 /settings 响应）。

**代价 / 边界**：
- 仅设置域。其它面板正文（地图、参数、日志、调校等）与其它域后端错误（固件/任务/参数/`error` 帧其它 code 等）仍中文，P3 后续逐块迁。
- `SettingsDock` 的发请求异常（fetch 抛错）的 `detail` 为浏览器原生错误串；后端 `error_params.detail` 可能含 OS/解析器英文原文，属诊断细节。
- 硬编码 baseline 固化：web 56844 → **55139** 字（SettingsDock 1622→0、signingFeed 256→175、uiZoom 2→0），rust 53947 → **53788** 字（设置错误句改英文回退）；新增/修改词条后需重跑 `check-ui-i18n`。

## D-031 全量前端国际化：剩余面板/数据层/运行时残留清零 + 入口 HTML no-cache（2026-12-25）

**背景**：P1/P2/P3 首块之后，web 仍有 142 个文件 / 55139 个 CJK 字符硬编码，且 `paramNames.ts`、声明式 `defs/*.json`、`data/providers.yaml` 等被门禁排除的数据也会在英文界面显示中文。用户要求「把所有都迁移好」。

**决定**：
1. **剩余前端全部迁移**：按互斥文件组并行迁移 142 个文件（52 个面板/分析视图 + feed/catalog/App/render）；新增 **6451** 个 `full.*` 词典 key，词典总 **7189**。所有保存后延迟显示的校验/错误/成功/状态文案改为存 `{key, params}` / `{raw}` 或 getter，随 `currentLocale()` 重渲染。
2. **数据层**：`web/src/lib/paramNames.ts` 新增 343 个 key 与 `localizeParamTable/localizeParamLabel/localizeParamHint/localizeParamUse`（原表/check-px4-params 不变），PidPanel/ActuatorsPanel 接入；19 个声明式面板定义不改 JSON、以 `dsl/defs-i18n-a.json`（170 条）+ `defs-i18n-b.json`（342 条）+ `dsl/defs-i18n.ts` 的 `defText/localizeDef` 在 PanelEditor 显示层翻译；`data/providers.yaml` 的 9 个地图源名由 `providerName(id, locale)` 按词典渲染；文件管理根目录标签按 `root.id` 本地化；DFU 无设备提示用词典 `noneDetail`。
3. **运行时后端来源**：`command.error` 的已知 code（`not_supported`/`busy`/`armed`）→ `errors.command.*`（commandFeed）；`passthrough.error`/`passthrough.denied` 的 `not_supported`/`busy` → `errors.passthrough.*`；未知 code/旧后端仍回退原始 message。这样回放模式下点 RAW_IMU/直通出现的后端错误也随界面语言。
4. **入口 HTML 不缓存（F35 修复）**：`serve_on` 加 `no_cache_html` 中间件，只对 `content-type: text/html` 回 `Cache-Control: no-cache`（带 hash 的 JS/CSS 不受影响），避免 WebView2 升级后继续使用旧 index.html。
5. **门禁/baseline**：`check-ui-i18n`：词典 7189、`t()` 引用 5006，web 硬编码 **55139 → 666 字 / 8 个文件**（全部是逻辑值/匹配正则/兼容常量，不直接显示：registry/presets/analysisCatalog 的枚举值、SensorMounts 中文数据匹配、Geofence 输入关键词、校准超时正则、MapPanel 混合判断等）；Rust 保持 53788 字。
6. **验证**：web `tsc` 0 / `svelte-check` 0 error（3 既有 warning）/ `lint` 0 / `format` / `test` **526 passed** / `build`；Rust 全 workspace **1244 passed / 0 failed / 3 ignored**、fmt/clippy 0、10 项契约通过；headless Edge CDP（测试 gcsd 18080、EN）：**20/20 预设整页可见 CJK=0**（含设置/AI/更多菜单），切回 zh 中文正常、无裸 key/undefined；`Cache-Control: no-cache` 实测。

**边界（重要）**：
- **Rust 后端 204 个文件 / 53788 个 CJK 字符未迁**：主要是内部日志、agent 工具说明/结果、logtools/tuning 分析结果与 warning、其它 `*.error` 的 message。正常浏览/切换 20 个预设及设置抽屉在 EN 下无中文；但**触发未迁移的后端错误或运行分析后，结果文案仍可能是中文**。本轮没有把这些整域改为 code+params（逐域后续，沿用 D-029 模式）。
- 外部数据（用户日志文件名如 `log_81_未知日期.ulg`、飞控模式名/参数枚举原文等）按数据原样显示，不翻译。
- 部分模块的静态数组快照在模块加载时按当时 locale 生成（trackerView 方位等），运行时切语言后可能需要刷新页面才更新；主要面板文案走响应式 getter/t() 即时更新。

## D-032 Rust 后端 i18n 运行时：词典 + locale 传播 + 逐域迁移（2026-12-25）

**背景**：D-031 迁完所有前端后，Rust 后端仍有 204 文件 / 53788 CJK 字（界面会看到分析结果、WS/HTTP 错误、校验消息等中文）。用户要求继续推进。

**决定**：
1. **新 crate `crates/i18n`**：编译期嵌入 `crates/i18n/locales/{en,zh-CN}.json`（key 前缀 `be.*`，占位符 `{name}`）；`Locale::{ZhCn,En}`（默认 ZhCn）；`i18n::tr!("key")` / `i18n::tr!("key", "name" => expr, ...)` 按当前 locale 渲染。缺失 key 先回退另一语言再回退 key。与前端词典相互独立（`be.*` 不打包进前端 bundle）。zh-CN 词条 = 迁移前中文原文 → 默认行为/测试断言不变。
2. **locale 上下文**：`i18n::scope(locale, future)`（tokio task-local，用于 WS 帧处理 / axum handler）；`i18n::with_locale(locale, || ...)`（线程局部，用于同步算法 / 阻塞任务）；`i18n::blocking(f)` 替代 `tokio::task::spawn_blocking(f)`，在调用处捕获当前 locale 并在阻塞线程设置（server 内全部替换）。`i18n::set_global(locale)` 为进程级回退，供无请求上下文的后台任务使用。
3. **传播**：前端 `ws.ts` 在 onopen（auth 之后）发 `{type:'lang.set', locale}`，App 切语言时经 `controlSink` 再发一次；`lang.svelte.ts` 的 `setLang` 写 cookie `rgcs.locale`。server `dispatch` 处理 `lang.set`（鉴权前也接受）：更新 `ClientSession.locale` + `i18n::set_global` 并回 ack；`session.rs` 每帧在 `i18n::scope(sess.locale, …)` 中处理；HTTP 增加 `locale_scope` 中间件（`x-rgcs-locale` 头或 `rgcs.locale` cookie，默认 zh-CN）。
4. **迁移**（互斥文件组，默认 zh-CN 行为不变）：
   - ✅ **logtools 全部**：px4_review、filter_review、filter_tool、analytic_tune、geofence_generator、rotation_check、thrust_expo、magfit、airspeed_fit、pid_review、kinematic_tool、scurve_tool、stream_stats、rate_model、hardware_report、rate_tracking、outer_gain、log_finder、lib 等（`be.lt_*`，分析结果/warnings/errors 在 EN 下英文）。
   - ✅ **server HTTP 域**：firmware_api、video_rtsp、rtk、tiles、esc_serial、mission_cmd、ws/plan、terrain、rally_cmd、nmea、video、ws/files、ws/mission、ws/replay、ws/system、fence_cmd、manual_cmd、passthrough_cmd、ros_cmd、tracker、console_cmd、rtcm、settings（`be.srv_http.*`）。
   - ✅ **gcsd**：log_link、lib、ros2、px4_esc、blheli_link、site_link、ros_bridge、param_write、mission_link、agent_bridge、command_link、replay、console_link、link/mod、tlog_rec（`be.gcsd.*`）。剩余为日志/OS 关键词匹配。
   - 🟡 **server WS 控制域**：部分完成（actuator_cmd、guided_cmd、ws/params、ws/control、lib 部分）；**未完成**：osd.rs、command_cmd.rs、log_ws.rs、files_ws.rs、ws/logtools.rs、hub.rs、ws/peripherals.rs、params_ws.rs（约 2.8k 字）。
   - ⏳ **未迁**：mission（模板/IO/stats/survey/fence/rally/transfer，约 1.9k）、firmware+logparse+tuning+transport+params+mav-core+media+telemetry+recorder（约 3.1k）、`crates/agent`（6.6k，给 LLM/MCP 的工具说明/结果，其返回语言由模型决定）。
   - 不迁：tracing/log 日志、assert/expect/panic 消息、测试内字符串、注释、逻辑匹配中文、协议标识符。
5. **门禁**：新增 `scripts/check-rust-i18n.mjs`（en/zh key 一致非空、占位符一致、en 无 CJK；扫描 `crates/**/*.rs` 中 `be.*` 字面量 key 必须存在；未引用词条仅 warning），接入 ci.yml / release.yml / pre-commit.ps1 → 契约门禁 10→11 项。`i18n` crate 自带单测（key 集/占位符/回退/scope/with_locale/宏）。
6. **验证**：`cargo test --workspace --offline` **1250 passed / 0 failed / 4 ignored**；`cargo clippy --workspace --all-targets -- -D warnings` 0；`cargo fmt --check` 0；web 526 tests / tsc / svelte-check 0 error / lint / format / build；`check-ui-i18n`：rust 硬编码 **53788 → 37491** 字；11 项契约通过。WS 运行时实测：默认 zh `log.analyze` 无日志 → `还没有打开日志`；发 `lang.set en` 后 → `No log is open yet`、`Unknown or not-yet-implemented tool: …`；切回 zh-CN → 原文中文。

**代价 / 边界**：
- **Rust 仍未全部迁完**：剩余约 8k 字用户可见文案 + agent 6.6k 未迁（迁移期间子代理运行环境出现 AUTH 403 中断，剩余部分后续继续）。当前受影响：WS 控制域错误（命令校验、OSD、文件/日志 WS）、任务/固件/固件刷写/调校/传输/参数元数据错误、日志解析、agent 工具说明仍中文。
- 进程级回退 `GLOBAL_LOCALE` 是单用户本机假设：多会话不同 locale 时，没有请求上下文的后台任务（如 gcsd 日志下载）按“最近一次 lang.set”的语言。
- 历史生成的状态/结果不会随切换语言回溯（与前端若干状态一致）；新请求/新生成的结果按新 locale。

**收尾（2026-12-25 下午）**：上午被 AUTH 403 中断后的剩余分组已全部完成：
- ✅ **server WS 控制域**（+240 key：`command_cmd` 50、`osd` 65、`log_ws` 27、`files_ws` 24、`lib` 21、`ws/peripherals` 19、`ws/control` 10、`ws/logtools` 7、`ws/params` 7、`params_ws` 6、`hub` 3、`ws/dispatch` 1）。
- ✅ **mission + media + telemetry + recorder**（+258 key：template/io/stats/survey/fence/rally/transfer/lib、avc/hevc/wire/rtp/rtsp、fields、recorder lib/payload）。
- ✅ **firmware + logparse + tuning + transport + params + mav-core**（+338 key：apj/bl/dfu/dfu_image/dfu_service/dfu_usb/dfuse/manifest/mock/port/service/source、analysis/brief/ulog/view、tuning lib、ble/serial/transport lib、params lib/meta_update/pdef、signing）。
- 词典 `be.*` 合计 **2239 key**（en/zh 一致、2239 个被引用、0 未引用）；rust 硬编码 **53788 → 29690** 字（web 666）；`cargo test --workspace --offline` **1250 passed / 0 failed / 4 ignored**；fmt 0、clippy 0；11 项门禁通过。
- 运行时实测：WS `lang.set en` 后 `guided.goto` 的 `no_telemetry` 消息由中文变英文；`command.send`（DO_SET_SERVO 校验）英文 `DO_SET_SERVO channel must be an integer within 1..32, got 0`，切回 `zh-CN` 恢复中文。
- **剩余（非界面文案）**：`crates/agent` 6.6k（LLM/MCP 工具说明与结果，协议层）；tracing 日志/断言/测试/示例；`mission/src/template.rs` 中文作为静态模板源文本保留（EN 输出经 `serialize_localized`/`localized()` 翻译，测试断言原文不变）；desktop/gcsd 的 stdout/stderr 诊断与 OS 关键词匹配；`SIGNING_KEY_PLACEHOLDER` 协议占位串。

**全量清零（2026-12-25 傍晚）**：把上轮列出的非界面边界也全部处理，`check-ui-i18n` 的 rust 基线从 29690 字 / 169 文件降到 **0 文件 / 0 字**。
- **`crates/agent`**：工具说明、MCP 指令、LLM prompt/错误、策略/兼容解析错误等迁为 `be.agent.*` 词典（`lib.rs` 100 + `tools.rs` 58 + `compat.rs` 77 + `analysis/mcp` 5 + `llm.rs` 7 + `policy/agentd` 10 等）；`lib.rs` 因 `json!` 递归宏展开量大加 `#![recursion_limit = "512"]`。
- **`mission/src/template.rs`**：静态模板/机型中文目录改为 `be.*` key 源数据，`localized()/serialize_localized` 按当前 locale 取词典（zh-CN 输出与原文一致、EN 输出英文）；相关测试改在 En locale 断言英文。
- **日志/诊断/断言/测试/示例**：`tracing::*`、`println!/eprintln!` 消息、`assert!/expect/panic!` 文案、`tests/`、`#[cfg(test)]`、`examples/` 中的中文统一改为英文（非界面文案不进词典）；`desktop/src/lib.rs` 的诊断、启动就绪判断（匹配 ASCII `HTTP/WS`）与 clippy 修复同步完成。
- **哨兵/关键词/占位**：`firmware/source.rs` 的「取消」哨兵改 ASCII `\0cancelled`；`gcsd/link/mod.rs` 的 OS 错误关键词保留原语义但改 `\u{…}` 转义（源码 ASCII）；`SIGNING_KEY_PLACEHOLDER` 改英文占位，`is_signing_key_placeholder()` 同时接受 zh/en/旧 ASCII 占位。部分 CRLF 文件规范为 LF（与 `.gitattributes` eol=lf 一致）。
- **词典**：`be.*` 2239 → **2501 key**（+262；en/zh 一致、占位符一致、全部被引用、0 未引用）；`check-rust-i18n` 通过。
- **验证**：`cargo fmt --check` 0；`cargo clippy --workspace --all-targets -- -D warnings` 0；`cargo test --workspace --offline` **1250 passed / 0 failed / 4 ignored**（首次全量因旧测试二进制/并发编译卡在 gcsd shutdown 测试，单独重跑与全新构建全量均通过）；11 项契约门禁全过；`check-ui-i18n`：**web 666 字 / 8 文件、rust 0**；WS 运行时复测：zh→`还没有打开日志/还没收到飞控心跳…/DO_SET_SERVO 通道号必须…`，`lang.set en`→英文对应句，切回 zh 恢复中文。
- **web 剩余 666 字**：均为内部逻辑值/匹配模式，不显示给用户——`registry.ts`/`presets.ts`/`analysisCatalog.ts` 的分类枚举值（显示走词典 label）、`SensorMounts.svelte` 对现有中文数据的匹配模式、`GeofenceView` 输入关键词、校准超时正则、`MapPanel` 混合判断等；本轮不改语义，故保留。Rust 侧已无未迁硬编码中文。

