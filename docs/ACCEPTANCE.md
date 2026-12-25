# 验收清单（每一条都能用一条命令复现）

> 这份文件的目的：**不让人靠记忆或相信叙述来判断某个结论还成立不成立**。
> 每一行都是「结论 + 数字 + 复现命令」。命令跑不出同样的数字，就当它不成立。
>
> 实测日期：2026-12-06 · 环境：Windows / ArduCopter SITL 4.x / Node 26 / Rust 1.100

## 发布候选验证记录（架构边界加固）

| 日期 | 提交/分支 | 环境 | 检查 | 结果 |
|---|---|---|---|---|
| 2026-12-19 | `codex/next-minor-hardening`（工作树，尚未提交） | Windows x64；Rust offline | `cargo test -p server files_ws::tests --offline` | 7 passed；含通用上传拒绝覆盖；Unix 专属符号链接回归用例本机未执行 |
| 2026-12-19 | 同上 | Windows x64；Rust offline | `cargo test -p agent --offline` | 78 passed；包括危险工具确认 token、参数绑定、重放拒绝、armed 变化复查 |
| 2026-12-19 | 同上 | Node/pnpm 本机依赖 | `pnpm -C web test` | 381 passed |
| 2026-12-19 | 同上 | Node 26 | `node scripts/check-panel-boundaries.mjs` | 通过；64 个 Svelte 文件；3 个有意复合面板组合显式豁免 |
| 2026-12-19 | 同上 | Windows x64 | `cargo fmt --all -- --check` | 通过 |
| 2026-12-19 | 同上 | Windows x64 | `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/pre-commit.ps1` | 9/9 阶段通过：clippy、workspace tests、前端测试/格式/lint/check/build、DSL 与契约检查 |
| 2026-12-19 | 同上 | Windows x64；`RUSTFLAGS=-D warnings` | `cargo check -p gcsd --no-default-features --features edition-core/standard --all-targets --offline`（分别运行） | 两档通过；修复 core 下 `log.rename` 的不可达模式 |

以上不代表本次运行了 Linux/Android 构建、SITL 或真机验证。跨平台/设备结果按 [ARCHITECTURE.md](ARCHITECTURE.md) 的矩阵逐项记录；未执行均为未测。

---

## 0. 前置

```powershell
# 起 SITL（注意两个坑：HOME 必须设；--defaults 的路径不能加引号，见 PITFALLS E5）
$env:HOME = "$env:USERPROFILE\Documents\Mission Planner\sitl\copter"
cd "$env:USERPROFILE\Documents\Mission Planner\sitl"
.\ArduCopter.exe --model "+" --home "47.3977419,8.5455939,488,270" `
    --defaults "$env:USERPROFILE\Documents\Mission Planner\sitl\default_params\copter.parm" `
    --serial0 tcp:0

# 起地面站
gcsd --source tcp:127.0.0.1:5760 --listen 127.0.0.1:8080 --web web/dist
# 成功标志：参数拉取结束 received=1351 total=1351
```

**跑全量回归**（11 项）：
```powershell
node scripts/regression.mjs
```

---

## 1. 阶段 0 · 只读监控器

| 结论 | 数字 | 复现 |
|---|---|---|
| 遥测帧格式与频率正确 | 20 Hz 推送，字段与 proto/frames.md 一致 | `node scripts/verify-e2e.mjs ws://127.0.0.1:8080/ws 3` |
| Raw 通道限流与原始单位 | 4 s 内 ATTITUDE ≤ 10 Hz，单位是弧度/毫秒（未归一化） | `node scripts/raw-probe.mjs ws://127.0.0.1:8080/ws 4000` |
| Raw 前后端契约 | 4 条断言全过 | `node scripts/check-raw-contract.mjs ws://127.0.0.1:8080/ws` |
| 服务端吞吐 | **78 msg/s**（`SET_MESSAGE_INTERVAL` 生效后） | SITL 日志 + gcsd 的 `rx_msgs` |
| 地图 GCJ-02 偏移 | 北京 z=15 偏移 **+145.5 px**，随 z 线性放大 | `node scripts/geo/probe.mjs` → docs/PROVIDERS.md |
| 地图 provider 坐标系 | 实测 5 个端点**全部 xyz**，其中高德为 GCJ-02 | docs/PROVIDERS.md §0 |
| 多客户端不互相拖慢 | 5 客户端 × 45 s，每个都是 **20.0 fps**，内存 17.1→17.3 MB | `node scripts/soak.mjs 45 5` |

---

## 2. 阶段 1 · 参数只读

| 结论 | 数字 | 复现 |
|---|---|---|
| pdef 解析 | **5855 条**，**24.8 ms** | gcsd 启动日志 `参数通道已就绪 meta=5855` |
| 全量拉取 | **1351–1370 条**，**≈800 ms** | gcsd 日志 `参数拉取结束 received=N total=N` |
| 参数表渲染 | 5855 行虚拟滚动 **61 Hz** | 浏览器 Performance 面板 |
| 服务端搜索 | **< 1 ms** | 参数面板输入关键字 |

> 与 MP 逐项零差异：**脚本就绪，缺 MP 导出样本**。
> `node scripts/compare-mp-params.mjs data/mp-params-export.txt`

---

## 3. 阶段 2 · 参数写入 + 10 个面板

| 结论 | 数字 | 复现 |
|---|---|---|
| 单参数写入 | 4/4 成功，飞控回帧值一致 | `node scripts/param-write-probe.mjs ws://127.0.0.1:8080/ws ATC_RAT_RLL_P 0.2` |
| DSL 四类参数写入 | 4/4（number/enum/bitmask/bool） | `node scripts/dsl-write-e2e.mjs ws://127.0.0.1:8080/ws` |
| 串行写入不丢 | 连续 5 条，**163 ms**，done 5 / failed 0 | 参数备份面板导入 |
| 备份导出 | **1352 条 / 34.1 KB** | 参数备份面板「导出」 |
| 电机测试命令 | result=**0 (ACCEPTED)**，32/170/172 ms | 电机测试面板 → 确认 |
| 面板定义 | **10 个**，7 种类型全覆盖，JSON 驱动 | `web/src/studio/panels/defs/*.json` |

---

## 4. 阶段 3 · 任务规划 + 控制动作

| 结论 | 数字 | 复现 |
|---|---|---|
| 任务下载 | 逐条拉齐，含 seq=0 的 home | `node scripts/mission-probe.mjs ws://127.0.0.1:8080/ws` |
| 上传→下载闭环 | **int32 精确相等** | `node scripts/mission-upload-e2e.mjs ws://127.0.0.1:8080/ws` |
| 地图编辑后上传生效 | 拖动航点往返 **60 ms**，坐标一致 | 地图面板拖动 → 上传 |
| 命令白名单 | 9 条放行，185 被拒 | `node scripts/command-probe.mjs ws://127.0.0.1:8080/ws` |
| 上传前必须先下载 | 未下载时**不发任何帧** | 地图面板直接点上传 |

**关键背景**：ArduPilot 的 mission index 0 是 home，飞控**会静默丢弃**对它的写入
（`AP_Mission.cpp:529-533`），所以上传时 schema 从 seq=1 开始（PITFALLS A7）。

---

## 5. 阶段 4 · 日志分析

| 结论 | 数字 | 复现 |
|---|---|---|
| DataFlash .bin | 3 份真实日志：93,772 / 119,204 / 74,736 记录 | `cargo run -p logparse --example report -- <file.bin>` |
| .tlog | **2088 条 / 10 种消息 / 25.6 ms** | `cargo run -p logparse --example tlog_report -- <file.tlog>` |
| 日志通道 WS | list→open→series 三段全通，93772 记录 / 38 ms | `node scripts/log-probe.mjs ws://127.0.0.1:8080/ws sample.bin` |
| **大日志（45 MB / 119 万条）** | 解析 **463 ms**（427 MB/s），WS 往返 656 ms；取 3 条曲线 75 ms | 见下 |
| 曲线绘制 | 3930 点 **0.17–0.23 ms/帧**，60 fps | 日志面板选 ATT 三字段 |
| 回放通道 | play/pause/seek/rate **6/6** | `node scripts/replay-full-probe.mjs`（需 mcap 模式） |


大日志的复现：
```powershell
# 把一份真实日志拼接 10 份 -> 45.5 MB / 1,192,040 条记录
$b = [IO.File]::ReadAllBytes('数据源.bin')
$fs = [IO.File]::Create('data/logs/big-test.bin')
for ($i=0; $i -lt 10; $i++) { $fs.Write($b,0,$b.Length) }; $fs.Close()

cargo run -p logparse --release --example report -- data/logs/big-test.bin
# 解析 106 ms / 427.5 MB/s / 11.20 M 条记录/s

# 走 WS 打开（gcsd --log-dir data/logs）
# log.open -> 1,192,040 条 / 463 ms；log.series(ATT 三字段, max 2000) -> 75 ms
```

> 拼接会让文件带 10 份 FMT 定义，解析器正确识别成 1871 条 FMT 而不是报错——
> 顺带验证了「同一文件里重复定义」的容错路径。

---

## 6. 横向：传输层 / 姿态 / 安全 / CI

| 结论 | 数字 | 复现 |
|---|---|---|
| tcp | SITL 全程使用 | 全量回归 |
| udpin / udpout | 400 条 / 双向通 | `node scripts/transport-e2e.mjs` |
| serial（pty） | **3/3 通过** | `bash scripts/vserial-test.sh`（Linux/WSL） |
| serial（Windows COM） | COM11 能打开（修复前报「指定的路径无效」） | `gcsd --source serial:COM11:9600` |
| **姿态对照** | 最大差异 **0.008°**，1073 对齐样本 | `cargo run -p logparse --example verify_attitude -- a.tlog b.BIN` |
| 安全边界 | **8/8**（路径穿越/坐标越界/危险命令） | `node scripts/security-probe.mjs` |
| CI | 4 个 job 全绿（linux/win/arm64/web） | GitHub Actions |
| Linux 运行时 | x86_64 与 aarch64 都真的启动过、HTTP 200 | WSL / Docker --platform linux/arm64 |

---

## 6.5 资源占用与性能（PLAN 阶段 0 第 3 条 + 阶段 1 第 1 条）

| 结论 | 数字 | 复现 |
|---|---|---|
| **后端 CPU** | **2.0% 单核**（16 核整机 0.12%），远低于 15% 要求 | `node scripts/soak.mjs 60 3` + 任务管理器 |
| 后端内存 | 19.7 MB（5 分钟 3 万帧后 17.4 MB，零增长） | `scripts/mem-sample.ps1` |
| 帧编码（60 字段） | 8.1 μs（debug） | `cargo test -p server --test perf_guard -- --nocapture` |
| 帧编码（60 字段，release） | **317 ns**（criterion 中位数，CI 不定） | `cargo bench -p server --bench frame` |
| dirty 位图扫描（release） | **764 ps** | 同上 |
| 参数搜索（release，5855 条） | `rll` **567 µs** / `ATC_RAT` **11.3 µs** / `batt` **257 µs** | 同上 |
| 参数搜索（5855 条） | 1.64 ms（debug）/ <1 ms（release） | 同上 |
| **前端 CPU** | ✅ **飞行预设 14.9% 主线程**，见 §15 | `node scripts/perf-cpu.mjs` |
| 参数拉取归因 | 808 ms = 227 ms 飞控准备 + 581 ms 传输（其中最后 5 条停顿 400 ms） | `cargo run -p logparse --example param_rate -- <tlog>` |

### 前端 CPU 为什么标黄

同一张地图面板：`--disable-gpu` 51.4%，带 GPU 23.4% —— **差 2.2 倍**。
更关键的是**同一配置连测两次差 8.6 点**（26.9% vs 18.3%），即这套测法噪声 ±8 点。

所以：
- 小于 8 点的差异不能下结论
- PLAN 的「< 20%」需要**真实浏览器**（有硬件合成）才能判定，headless 只能看相对大小
- 逐面板相对值仍有意义：map > scene3d > hud > plot > log > raw > table > params

**方法论**：测一个指标之前，先测这个指标本身的噪声。

### 参数「首次加载 < 200 ms」的归属

```text
gcsd 从发 REQUEST_LIST 到收齐:  808 ms
  tlog 里 PARAM_VALUE 跨度:     581 ms
  差值 ≈ 227 ms                ← 飞控准备时间
中位间隔 84 µs → 按这个速度跑完全表只要 113 ms
最大间隔 100.5 ms，集中在最后 5 条（#1346–#1350），且窗口内无其他消息
```

**没有重传**（加了 Listing→Retrying 的 warn 日志，重跑 SITL 未触发）。
所以 200 ms 在 ArduPilot 上不可达属**协议/固件侧下限**，不是实现缺陷。
如果 PLAN 的 200 ms 指的是 pdef 元数据加载，我们 24.8 ms，达标 8 倍。

---

## 6.6 提交流程门禁

| 结论 | 数字 | 复现 |
|---|---|---|
| 本地门禁与 CI 完全对齐 | 9 项全过 | `powershell -File scripts/pre-commit.ps1` |

9 项 = cargo fmt --check / clippy -D warnings / cargo test / pnpm test（前端单测）/
pnpm format:check / pnpm lint / pnpm check+build / check-dsl-types /
check-proto-types + check-frame-fields（帧名 + 已类型化帧的字段）。

> 2026-12 复核：此前这份表写的是「6 项」，而脚本早就是 8 项；实际跑一遍发现
> `clippy -D warnings` 是**红的**（21 条 warning：transport 2 / server 15 / gcsd 4）。
> 也就是说这条结论当时是假的——文档里的项数与代码里的项数各说各话，而没人真跑。
> 现在三者对齐到脚本的 Step 编号，并已修复到全绿。

> 这条存在的原因：我在同一个坑里踩了三次（clippy 没带 -D warnings、clippy 失败但 commit 照执行、
> fmt 完全没跑），三次都是「本地门禁比 CI 少做一步」。能自动化的就不该靠记性。

---

## 6.7 验证体系本身

| 结论 | 数字 | 复现 |
|---|---|---|
| 提交前门禁 = CI 的 9 项 | 9/9 | `powershell -File scripts/pre-commit.ps1` |
| **前端单测**（解码器 + 校准协议） | **27/27** | `cd web && pnpm test` |
| **探针自检**（不依赖 SITL） | **5/5** | `node scripts/probe-check.mjs` |
| 端到端回归 | 12/12 | `node scripts/regression.mjs`（需 SITL） |

三层独立，任一层失败不会伪装成通过：

| 层 | 失败模式（如果不做这层） |
|---|---|
| 门禁 | 本地绿、CI 红（已发生 3 次） |
| 自检 | 探针一碰就崩，但列表里仍显示"有 12 项"（已发生 1 次，15 轮未发现） |
| 回归 | 功能坏了但没人知道 |

> 探针自检的每个探针都自己起 gcsd（端口 18120–18124），跑完即杀，
> 所以它对环境零要求——这恰恰是它能发现"工具坏了"的原因。

---

## 6.8 契约与实现的一致性（2026-12-06 全量核对）

逐份契约提取 JSON 字段名，再 grep 实现里的同名帧，比对集合差。

| 契约 | 结果 |
|---|---|
| `frames.md` | ✅ 布局 / MAGIC / KIND / `12+6*count` / 4 条规则逐条一致 |
| `command.md` | ✅ queued(id,command) / ack(id,command,result) / error(code,message) |
| `mission.md` | ✅ 修正 2 处（见下） |
| `params.md` | ✅ 修正 1 处（idle） |
| `replay.md` | ✅ 修正 2 处（`t` 而非 `position_s`；补 `replay.state`） |
| `log.md` | ✅ 一致 |

**修正的五处**（代码都没错，全是文档写错）：

| 契约 | 原来写的 | 实际 |
|---|---|---|
| `replay.md` | `replay.seek {position_s}` | `{t}` |
| `replay.md` | 没定义 `replay.state` | seek/rate 的即时回执就是它 |
| `mission.md` | `mission.items` 带 `home` | 不带，前端从 `items[0]` 取 |
| `mission.md` | `mission.error` code 少 `bad_request` | 坐标越界时返回它 |
| `params.md` | stage 无 `idle` | 有，且**不能**映射成 fetching |

> 这类问题的危险在于：**照着契约写探针会得到假通过**。
> `replay.seek` 那个就是——用 `position_s` 发请求，实现读 `t` 得到 0，
> 于是所有 seek 都落回起点，而我当时以为"负数被正确夹紧"。

---

## 7. 明确**没有**验证的（不要当成通过）

| 项 | 缺什么 | 影响 |
|---|---|---|
| 与 Mission Planner 参数零差异 | MP 的 ConfigRawParams 导出文件 | 只能保证「我们与飞控一致」，不能保证「与 MP 一致」 |
| 与 MP 互传航线 | MP 客户端操作 | 我们自测闭环通过，但没和 MP 对过 |
| Jetson Orin 真串口 | 硬件 | 用户态已验证（qemu），硬件层（电平/流控/dialout/供电）未验证 |
| iPad Safari 真机 | 设备 | headless Chrome 的 60 fps 不等于 Safari |
| 固件刷写 / bootloader | 真机 ArduCopter 4.7.3 + PX4 1.18.0 各一次 | **已实现**，见 §29 |

---

---

## 9. 原生 App（Windows）

| 结论 | 数字 | 复现 |
|---|---|---|
| 安装包体积 | **4.56 MB**（含后端 + 前端 + 壳） | `powershell -File scripts/build-desktop.ps1` |
| 后端随包分发 | gcsd 作为 Tauri sidecar（7.4 MB），不再依赖外部二进制 | 同上 |
| 启动链路 | 壳 spawn gcsd → 读到 `HTTP/WS 已启动` → 导航 WebView | `desktop/target/release/rgcs-desktop.exe` |
| 运行时内存 | rgcs-desktop 28.6 MB + gcsd 19.0 MB | 任务管理器 |
| **退出不丢录制** | 收尾后 24,946 → **32,948 字节**，且文件可被 `--source mcap:` 读回 36 帧 | 见下 |

退出收尾的复现：
```powershell
gcsd --source tcp:127.0.0.1:5760 --record data/shutdown-test.mcap --listen 127.0.0.1:18091
# 等 4 秒让它录一点
curl -X POST http://127.0.0.1:18091/shutdown
# 日志应出现「收到 POST /shutdown，开始收尾」-> 「录制已收尾 written=N bytes=M」
gcsd --source mcap:data/shutdown-test.mcap --listen 127.0.0.1:18092   # 能读回 = footer 完整
```

> 对照：直接 kill 进程不会写 mcap footer，文件看起来完好但内容缺一截。
> 这种损坏只在几个月后翻旧日志时才会发现。

---

## 10. 仍缺外部条件的三项

## 8. 复现这套东西的最小成本

```powershell
# 1. 全量回归（需要 SITL + gcsd 在跑）
node scripts/regression.mjs

# 2. 传输层（自己起临时 gcsd，不占 8080）
node scripts/transport-e2e.mjs

# 3. 安全边界
node scripts/security-probe.mjs

# 4. 多客户端浸泡
node scripts/soak.mjs 60 3

# 5. Rust 侧
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

整套跑完约 **3 分钟**。任何一项偏离上表的数字，都应视为回归。
---

## 11. 面板矩阵（24 个，2026-12-07 当时快照；现为 52 个）

这一节是「把地面站做到 MP 水平」这一轮扩张后的**面板级验收**。
每个面板都标了验证方式与**没验证到的部分**——后者比前者更重要。

| # | 面板 | type | 数据来源 | 验证方式 | 没验证到的 |
|---|---|---|---|---|---|
| 1 | HUD | `hud` | 遥测 60 字段 | 截图（地平仪/速度带/高度带/航向带/底部状态全在） | 真实飞行姿态下的可读性 |
| 2 | 地图 | `map` | 遥测 + 任务 + 参数 | CDP 双击加航点 / 截图（航点+航线+围栏圈） | 真机长航时轨迹密度 |
| 3 | 曲线 | `plot` | 快照 78 字段 + 任意消息字段（raw）；raw 间距用机载时间接力 | 截图（`横滚角 rad` 与 `姿态 · roll` 混画两条重合；`LOCAL_POSITION_NED · x` 无竖毛刺）+ CSV 导出实测（列名用稳定序列键） | 多轴同时开关时的性能；raw 曲线与快照曲线的 20–60 ms 到达延迟；消息不带时间字段时的稀疏度 |
| 4 | 原始消息 | `raw` | raw 通道（不限流；环形缓冲 20000 条） | 截图（状态行 `缓冲 N/20000`）+ 实测 288 帧/s、平均 435 B/帧、堆约 18 MB 封顶 | 环形缓冲滚动时的虚拟列表表现；限流丢弃计数与实际发送率的偏差 |
| 5 | 数值表 | `table` | 遥测 5 Hz | 截图 | — |
| 6 | 参数 | `params` | pdef 5855 + paramsFeed | CDP 就地编辑：写 0.16 → ack 回 0.15999999642 → 行显示 0.2（飞控取整） | 大范围批量改写在 UI 上的观感 |
| 7 | 参数备份 | `backup` | paramsFeed | 阶段 2 已有的导出/导入流程 | — |
| 8 | 日志分析 | `log` | DataFlash / tlog | 45 MB / 119 万条：解析 463 ms，取曲线 75 ms | — |
| 9 | 3D 场景 | `scene3d` | 遥测 + 任务 | 阶段 0 已有 | 真机姿态平滑度 |
| 10 | 状态总览 | `status` | 遥测 78 字段 | CDP：链路 0.47s/100%、GPS RTK fixed·10 颗·1.2m、8 项无数据如实标注 | 电池/振动/EKF 项（SITL 无这些传感器） |
| 11 | 动作 | `actions` | 遥测 + commandFeed | CDP：8 个模式按钮 + 解锁/起飞/降落/返航/开始任务；起飞在未解锁时禁用 | **没有真的解锁起飞过**（会改变 SITL 状态） |
| 12 | 遥控通道 | `rc` | raw 通道订阅 RC_CHANNELS | 空状态提示正确（SITL 无遥控接收机） | **有数据时的渲染完全没验证过** |
| 13 | 电机测试 | `motortest` | commandFeed | 勾选「桨已拆除」后按钮解锁；真实发 DO_MOTOR_TEST → result=0 已接受（834 ms） | 电机是否真的转动（SITL 无电机） |
| 14 | PID 调参 | `pid` | pdef + paramsFeed | CDP：15 个滑块，值 = ArduCopter 默认（Roll P=0.2 / Pitch P=0.135 / Yaw P=0.3） | 拖动后写入的完整往返 |
| 15 | 传感器校准 | `calib` | pdef + commandFeed | CDP：加速度计/罗盘/水平三项都判为「已校准」（判据方向修过一次） | **没有真的触发校准**（会改变 SITL 传感器状态） |
| 16 | 地理围栏 | `fence` | FENCE_* 参数 | CDP：ENABLE=0 时警告、TYPE 位掩码=7、RADIUS=150/ALT_MAX=100/MARGIN=2 | 多边形围栏（未实现，需 FENCE_POINT 状态机） |
| 17 | 相机/云台 | `camera` | commandFeed + MNT_* | 校验生效：pitch=200 被拒、param7≠2 被拒 | **两条命令都不回执**（SITL 无相机/云台硬件） |
| 18-24 | DSL 独立面板 ×8 | `def-*` | defs/*.json | 截图：失效保护读到 FS_THR_ENABLE=1、飞行模式读到 FLTMODE1=Circle…FLTMODE6=Stabilize、FLTMODE_CH=5 | 各定义里 cond 条件不满足时的灰显（有渲染，没逐个验） |

### 这一轮修的两个框架级问题

| 问题 | 症状 | 根因 |
|---|---|---|
| `PanelSpec.defaultConfig` 从未被消费 | 「失效保护」面板显示的是空速计的内容 | PanelFrame 只传 `node.config`，新建面板时是空对象，PanelEditor 退回 `ALL_DEFS[0]`（按字母序 = airspeed） |
| `paramsFeed` 需先订阅才能读 | 围栏参数明明写进去了，地图上的圈不出现 | `getParamValue` 依赖 `byName`，而 `byName` 只在 `acquireParams()` 之后才有数据 |

> 两个都是「函数能用，但依赖别处的状态先就绪」——类型检查不会报，
> 只有真正建一个新面板、真正跑一遍才会暴露。

### 面板数量的变化

阶段 2 时 10 个 → 现在 **24 个**（含 8 个 DSL 独立项）。
五套预设（飞行 / 调试分析 / 传感器调校 / 规划 / 日志分析）覆盖了其中的常用组合。

---

## 12. 明确**没有**验证的面板级功能

按纪律单独列出来，避免被当成"已完成"：

1. **遥控通道有数据时的渲染** —— SITL 没有 RC 输入，面板只验证了空状态提示。
2. ~~**动作面板真的解锁/起飞**~~ —— **已改为已验证，见 §13**。
3. **校准命令的完整回路** —— 同上，校准会改变传感器状态。
4. **相机/云台的实际动作** —— SITL 没有这两类硬件，命令发了但飞控不回执。
5. **多边形围栏** —— 需要实现 FENCE_POINT 上传状态机，本轮只做了圆 + 高度。
6. ~~**PID 拖动后写入的完整往返**~~ —— **已改为已验证，见 §16**。

> 这六项都需要真机或需要"愿意破坏当前 SITL 状态"，本轮都停在"代码写完 + 静态可验证"。
---

## 13. 完整飞行链路实测（2026-12-07）

这是本项目第一次在 SITL 上跑通「解锁 → 切模式 → 起飞 → 降落」的完整链路，
四条命令全部 `result=0`，飞机真的离地 10 米并稳定降落。

```
发 COMMAND_LONG command=400 (COMPONENT_ARM_DISARM param1=1)   -> result=0 已接受
发 COMMAND_LONG command=176 (DO_SET_MODE param1=1 param2=4)    -> result=0 已接受   (GUIDED)
发 COMMAND_LONG command=22  (NAV_TAKEOFF param7=10)            -> result=0 已接受
发 COMMAND_LONG command=21  (NAV_LAND)                          -> result=0 已接受
```

### 高度遥测（alt_rel，字段 10）

| 阶段 | 读数 |
|---|---|
| 起飞后 1–5 s | 9.99 → 10.00 m（稳定悬停在目标高度） |
| 发 NAV_LAND 后 | 9.98 → 9.53 → 9.01 → 8.46 → 7.97 → … → 4.47 m |
| 下降速率 | 约 0.50 m/s（ArduPilot LAND 的标准速率） |

### 一个必须先满足的前置条件（踩过）

第一次解锁返回 **`result=4`（MAV_RESULT_FAILED）**。
原因不是代码问题：**SITL 启动后 EKF 需要约 30–40 秒收敛**，
期间飞控拒绝解锁。等待后重试即 `result=0`。

> 这条值得写进任何"自动化测试"的说明里：如果脚本在 SITL 刚起来就解锁，
> 会得到一个假的失败。之前所有涉及控制动作的验证都刻意避开了这一步，
> 正是因为知道它会改变 SITL 状态——现在证明这条路是通的。

### 证据边界

- ✅ 命令被飞控接受（ACK result=0）
- ✅ 飞机姿态/高度确实变化（alt_rel 读数）
- ✅ 降落速率符合预期
- ❌ 没有验证 UI 上按钮点击到命令发出的完整路径（这一次是直接发 WS 帧）

> **2026-12-07 补测：三段已串通。** 详见 §14。

---

## 14. UI 按钮 → 飞控动作 的完整闭环（2026-12-07）

§13 只验证了命令能被接受；这一节把 **UI 点击** 也串进去了。

### 操作与回执

| UI 操作 | 命令 | 回执 |
|---|---|---|
| 点「GUIDED」 | DO_SET_MODE(176) | 模式从 LAND 变成 GUIDED(4) |
| 点「解锁」 | COMPONENT_ARM_DISARM(400) | 已接受 · **9 ms** |
| 点「起飞」（高度 10） | NAV_TAKEOFF(22) | 已接受 · **26 ms** |
| 点「降落」 | NAV_LAND(21) | 已接受 · **25 ms** |

### 状态与遥测（同一时刻的设备状态）

```
起飞后 6 秒采样：  alt_rel = 10.00 m   armed = 1   mode = 4 (GUIDED)
降落 20 秒后：     alt_rel =  0.00 m   armed = 0   mode = 9 (LAND)
```

**落地后飞控自动上锁**（armed 从 1 变 0），说明 LAND 的落地检测也正常工作。

### 一个模式相关的坑（第一次没解锁的原因）

第一次点「解锁」失败，当时模式是 **LAND(9)**。ArduPilot 在 LAND 模式下拒绝解锁。
先点「GUIDED」再点「解锁」就成功了。

> 面板上的提示「飞控处于 STANDBY，可以解锁」只看 `system_status`，
> **没考虑当前模式是否允许解锁**。这是一条可以改进的地方——
> 但错误的模式直接给出 `result=4` + UI 回执，用户能立刻看到，不算静默失败。

### 结论

「UI 按钮 → 控制帧 → 飞控动作 → 遥测变化」这条链**四段全部打通**，
这是地面站最核心的一条路径：用户点一下，飞机真的动。
---

## 15. 前端 CPU 实测（2026-12-07）

**这一节替换掉之前那句「headless 测不准」**——换了个测法之后就准了。

### 方法

用 CDP 的 `Performance.getMetrics` 读 `TaskDuration`（浏览器自己累计的主线程忙时间），
在**进程内**做除法算占比。之前的做法是从外部采样 chrome 进程的 CPU，
受调度、其他进程、采样时机影响，同一配置连测两次差 8.6 个点。

```
node scripts/perf-cpu.mjs http://127.0.0.1:8080/ 8
```

浏览器的启动参数里**刻意不加 `--disable-gpu`**：要测的就是真实浏览器（有硬件合成）。

### 结果（每项 8 秒窗口）

| 场景 | 主线程占用 | busy / 墙钟 |
|---|---|---|
| 空白（单表对照） | 1.4% | 0.11s / 8.0s |
| HUD | 9.5% | 0.76s / 8.0s |
| 地图 | 12.0% | 0.96s / 8.0s |
| 曲线 | 7.9% | 0.64s / 8.0s |
| 3D 场景 | 7.0% | 0.56s / 8.0s |
| **飞行预设（5 面板）** | **14.9%** | 1.19s / 8.0s |

### 噪声检查（这次是真的测了）

```
地图连测两次：10.1% / 9.8%   差 0.4 点
```

**0.4 点**，而之前的外部采样是 8.6 点。差 20 倍——**测法选错了，测多少次都没用**。

### 结论

1. 最重的单面板是**地图 12%**，比 HUD 的 9.5% 还高一点（瓦片解码 + 航点投影）
2. 五面板同开 14.9%，**不是简单的线性叠加**（1.4 + 9.5 + 12 + 7.9 + 7.0 = 37.8 那种算法是错的，
   因为各面板的 rAF 回调共用同一帧）
3. PLAN 的「< 20%」在**真实浏览器**下达成，不再是「headless 下测不准」

> 唯一没覆盖的：这是在 1400×900 的窗口下测的。
> 全屏 2K 下的瓦片数量会翻倍，地图占比可能上升——**没有测，所以不写**。
---

## 16. PID 滑块写入往返（2026-12-07）

### 操作

通过 CDP 在「PID 调参」面板上**用真实鼠标拖动**第一块滑块（横滚 速率 P）：

```
滑块范围 min=0.01 max=0.5 step=0.005，初始值 0.2
按下 -> 分 8 步移到 60% 位置 -> 松手（触发 onchange 才写）
```

### 结果

| 读数来源 | 值 |
|---|---|
| 界面显示 | 0.3050 |
| 写入状态标记 | `OK` |
| **独立回读飞控（params.list）** | **0.3050000071525574** |
| **SITL 重启后再读** | **仍是 0.3050000071525574** |

最后一行是重点：**值被写进了 eeprom**，不是只改了内存。
float32 的 0.305 → 0.3050000071525574 是正常的精度表现。

### 顺带看到的完整 ack 生命周期

恢复默认值（0.2）时抓到了三段：

```
ack queued   0.2
ack pending  0.20000000298023224
ack done     0.20000000298023224
```

三条都到了，说明服务端的参数写入状态机（`queued → pending → done`）在真实链路上是完整的。
之前只测过 `done`，没确认过中间态。

### 结论

「拖动滑块 → 松手写入 → 飞控接受 → 独立回读一致 → 重启后仍在」这条链完整打通。

> 测试完成后已把 `ATC_RAT_RLL_P` 恢复成默认 0.2，SITL 状态干净。
---

## 17. 高级参数（Ctrl+F）与面板栏分组（2026-12-07）

### Ctrl+F 切换高级参数（对齐 MP）

MP 的 Ctrl+F 会显示 `Advanced` / `Dev` 级参数；现在我们也有。

| 状态 | 显示行数 | 按钮文案 |
|---|---|---|
| 默认 | **3043** | 高级参数：隐藏 |
| Ctrl+F 后 | **5855** | 高级参数：显示中 |
| 再按一次 | **3043** | 高级参数：隐藏 |

5855 条里只有 3043 条是 `Standard`——**2812 条（48%）默认被藏起来**。
不分级的话，用户打开参数面板看到的是近六千行，找不到 `ATC_RAT_RLL_P`。

过滤依据是 pdef 的 `user` 属性，服务端经 `params.meta` 的 `user` 字段下发。

实现的两点：
1. 快捷键要 `preventDefault()`，否则浏览器会打开自己的查找框
2. 除了快捷键还放了一个**看得见的按钮**——只有快捷键的功能等于没有功能，
   用户不知道有它

### 面板栏按功能区分组

面板原来平铺在一个 `<select>` 里。现在用 `<optgroup>` 分组：

```
飞行操作      HUD / 地图 / 状态总览 / 动作 / 曲线 / 数值表 / 3D 场景
传感器与调校  遥控通道 / 电机测试 / 传感器校准 / PID 调参
调试          原始消息 / 参数
规划与载荷    地理围栏 / 相机云台
日志与备份    日志分析 / 参数备份
声明式面板    8 个 def-* + 通用面板
```

分组名写死在 `registry.ts` 里而不是由 UI 猜前缀——面板与分区的对应关系是**设计决定**，
不是能从名字推导出来的（比如 `pid` 属于传感器调校而不属于调试）。
---

## 18. 配置约束校验（requires / conflicts）—— 机制就位，但没触发过

### 做了什么

DSL 的 `ItemDef` 新增两个字段：

```ts
requires?: RequireDef[];   // 写入前必须满足
conflicts?: RequireDef[];  // 满足则拒绝（互斥）
```

`RequireDef` 复用 `CondDef` 的五个操作符，但**多一个必填的 `reason`**——
只说"条件不满足"等于没说。

四个写入路径（number / enum / bool / bitmask）都过同一个 `guard()`。

### 一个诚实的发现：**当前没有真实场景需要它**

我本来给 `FS_THR_VALUE` 加了 `requires`（要求 `FS_THR_ENABLE != 0`），
但实测发现：**`cond` 已经先拦住了**——`FS_THR_ENABLE=0` 时那一行是灰的，
根本点不到「应用」，`requires` 永远走不到。

翻了一遍 8 份定义，**所有的"依赖"关系都用 `cond` 表达了**：

| 定义 | 依赖方式 |
|---|---|
| failsafe | FS_THR_VALUE 依赖 FS_THR_ENABLE |
| battery | BATT_CAPACITY/ARM_VOLT/ARM_MAH 依赖 BATT_MONITOR |
| flight-modes | FLTMODE_CH 无依赖 |
| 其余 | 同上，全是 cond |

### 那 requires 什么时候才有用

只有**「可编辑但写了无效」**的场景——`cond` 表达不了、或者表达起来很别扭的：

1. **位掩码组合**：`FENCE_TYPE` 的 bit0 开着但 `FENCE_RADIUS=0` →
   围栏半径是 0，等于没围栏。`cond` 无法表达"某个位是 1"。
2. **枚举值的隐含依赖**：`BATT_MONITOR=4`（电压+电流）但 `BATT_AMP_PERVLT=0` →
   电流永远读 0。

这两种都涉及"参数的某一位/某个枚举值"，而 `CondDef` 只有 eq/neq/in/gt/lt，
做不到按位判断。**要真正用上 requires，得先给 CondDef 加 `bit` 操作符**。

### 所以现在的状态

| 项 | 状态 |
|---|---|
| 类型定义 | ✅ |
| 四个写入路径的 guard | ✅ |
| 拒绝时的原文提示 | ✅ |
| **真实场景触发** | ✅ **已触发（见下）** |

> 机制写好了但没用上，和"做了但没验证"是同一类问题。
> 按纪律记在这里，不写进"已完成功能"。

### 顺带修的一个真问题

`failsafe.json` 里原本引用 `FS_LONG_TIMEOUT`，但这个参数在 ArduCopter 4.x 的
**当前 pdef 里根本不存在**（grep `data/apm.pdef.xml` 无匹配）。
面板上显示"（无元数据）"——之前以为是正常现象，实际是**定义引用了不存在的参数**。
已删除该项。

> `FS_THR_ENABLE` / `FS_THR_VALUE` / `FS_GCS_ENABLE` / `FS_OPTIONS` 都在，
> 只有 `FS_LONG_TIMEOUT` 不在。所以不是 pdef 缺整类，是这一个参数被改名/删除了。
### 补充：加上按位判断后，requires 真的用上了（2026-12-07）

`CondDef` 新增两个字段：

```ts
bit?: number;      // 检查第几位
bitIs?: 0 | 1;     // 期望值，默认 1
```

**为什么必须有**：位掩码类参数的依赖本质是"某一位开没开"。
围栏半径只在 `FENCE_TYPE` 的 bit0（圆形围栏）开着时才有意义，
而 `FENCE_TYPE` 可能是 1/3/5/7（任意组合），`neq 0` 表达不了。

然后新建了 `defs/fence.json`，把围栏参数搬进 DSL 并用上它。

### 实测拦截

把 `FENCE_TYPE` 从 7 改成 6（关掉 bit0）后，尝试写 `FENCE_RADIUS=123`：

```
FENCE_RADIUS · Circular Fence Radius · m · 应用 ·
  校验：FENCE_TYPE 没有打开「圆形围栏」（bit0）。
        半径写下去不会生效——先去上面把圆形围栏勾上。
```

**写入被拒，且给出了可操作的下一步。** 测完已把两个参数恢复（7 / 150）。

### 顺带发现一个元数据问题

`FENCE_TYPE` 的位标签渲染出来是 pdef 的版本：

```
bit0 Max altitude
bit1 Circle Centered on Home
bit2 Inclusion/Exclusion Circles+Polygon
```

而 ArduPilot 4.x 实际的位定义是 **bit0 圆形 / bit1 多边形 / bit2 高度 / bit5 自动启用**。

> 也就是说 `data/apm.pdef.xml` 里这一条**与固件不符**（大概率是旧版 pdef）。
> 我在 fence.json 里写的 help 文本是对的，但位标签来自 pdef，所以两个并存看起来矛盾。
> **没有修**：pdef 是外部数据，改成手写会失去"以官方文档为准"的意义。
> 记在这里，等换一份匹配的 pdef 再对齐。
---

## 19. pdef 换源与面板级修复（2026-12-07，第 20–30 轮汇总）

### 最大的一个问题：Copter 段几乎是空的

| | 之前 | 现在 |
|---|---|---|
| `name="ArduCopter:*"` 数量 | **93** | **4691** |
| SERIAL 类 | 0 | 14 |
| SR 类 | 0 | 43 |
| EK3 类 | 0 | 87 |

之前一直说的「6092 个参数」是**所有机型**（Plane/Rover/Sub）的总和。
Copter 那一段是空的，所以很多面板显示「（无元数据）」不是那几个参数特殊，
是整段都没有。

数据来自 Mission Planner 的 `ParameterMetaData.xml`（18586 个，Copter 段 4691 个），
用 `scripts/convert-mp-metadata.mjs` 转成本项目的格式。

### 转换时踩的两个坑

**① `&` 没编码**：XML 解析直接失败
```
entity or character reference not closed: `;` not found before end of input
```
`escAttr` 只转了引号和尖括号，忘了先转 `&`。

**② Values/Bitmask 格式不对**：所有枚举变成空
MP 是 `<Values>1:MAVlink1, 2:MAVLink2</Values>`，
后端要的是 `<values><value code="1">MAVLink1</value></values>`。
原样照抄的结果是**所有**枚举/位掩码的 values/bitmask 都是空数组。

### 面板级 bug

| 问题 | 症状 | 根因 |
|---|---|---|
| `battery.json` 的 id 是 `battery-monitoring` | 电池面板显示的是空速计 | PanelEditor 匹配失败退回 `ALL_DEFS[0]`（字母序 = airspeed） |
| `getParamMeta` 返回 `null` | 状态判定永远走 `ok` 分支 | 写了 `!== undefined`，而实际是 `null` |
| `idle` 被当成 `loading` | 没飞控时说「元数据加载中…」，永远等不到 | 只判了 `stage !== 'done'` |

### 「（无元数据）」拆成五态

这条提示三轮里对应过三种不同根因，已拆开：

```
ok       有元数据
nofc     未连接飞控
loading  元数据加载中…
absent   该固件无此参数
bare     有值但无文档（裸参数）
```

**`bare` 是真实存在的**：飞控有 `ARSPD_TYPE`，但 ArduCopter 的 pdef 里没有它的文档。

### 新增的 DSL 定义（5 份，总数 14）

| 定义 | 内容 |
|---|---|
| `serial` | SERIAL0..6 的协议与波特率 |
| `stream-rates` | SR0/SR1 各类消息频率 |
| `logging` | LOG_BACKEND_TYPE / LOG_BITMASK / 缓冲 |
| `ekf` | EK3 的 20 个关键项（87 个里挑的） |
| `fence` | FENCE_* + 按位 requires |

### 顺带

- `CondDef` 加了 `bit` / `bitIs`（按位判断），`requires` 终于有了真实场景
- `ItemDef` 加了 `bits`（覆盖 pdef 的位标签）与 `notes`（面板级说明）

---

## 20. 明确**没有**验证的（第 20–30 轮新增）

| 项 | 状态 |
|---|---|
| 多边形围栏 | **SITL 拒绝 FENCE_POINT**，`Invalid FENCE_TOTAL`，判据未知（需 ArduPilot 源码） |
| 遥控通道有数据时的渲染 | 只验证过空状态（SITL 无 RC） |
| 校准完整回路 | 只验证了触发命令（会改变 SITL 传感器状态） |
| 相机/云台动作 | 命令发了但飞控不回执（SITL 无硬件） |
| 位标签与固件是否一致 | 用面板 `bits` 覆盖了，但**没有一份匹配 4.x 的 pdef 做交叉验证** |
---

## 21. 「安全设置」预设端到端走查（2026-12-07）

预设不只是布局，它是**一个使用场景**。所以验证不能停在"能渲染"，
要看这一屏是否真的能支撑那个场景。

### 场景
起飞前逐项核对。四块缺一项就不该起飞：
围栏 / 失效保护 / 飞行模式 / 健康度。

### 实测（CDP 真实切换预设）

```
layoutName: "safety"      20 项 · 9 组
absent: 0                 没有"该固件无此参数"
loading: 0                全部加载完成
```

### 逐列内容（真实 SITL 值）

| 列 | 内容 |
|---|---|
| 围栏 | FENCE_ENABLE=开 / TYPE 勾了 4 位（标注"位定义来自面板（非 pdef）"）/ ACTION=1 RTL or Land / RADIUS=150 / MARGIN=2 / ALT_MAX=100 / ALT_MIN=-10 |
| 失效保护 | FS_THR_ENABLE=1 / FS_THR_VALUE=1000 / FS_GCS_ENABLE=0 / FS_OPTIONS 位掩码 6 项 / FS_CRASH_CHECK=1 |
| 飞行模式 | FLTMODE1=7 Circle … FLTMODE6 / FLTMODE_CH=5 |
| 状态总览 | 链路 0.75s·100% / GPS RTK fixed·10 颗·1.2m / EKF / 振动 / 环境 |

### 走查发现的一件事

这四列**确实是起飞前会看的**：围栏范围对不对、失效保护开没开、模式对不、GPS 够不够。
没有一列是多余的，也没有缺一列。

### 探针的一个错误（不是产品问题）

第一版走查用 `s.value = '安全设置'`（**名称**），而 `<option value>` 是 **id**（`safety`）。
于是 `presetById('安全设置')` 返回 undefined，`applyPreset` 直接 return——
界面停在原预设，截图拍到的还是飞行布局。

> 这就是"切换看起来成功（change 事件确实触发了）但布局没变"。
> 只有把 `layoutName` 也一起断言才不会漏——**验证要断言结果，不能只断言动作**。
### 七套预设全量走查（补充）

| 预设 | item 数 | 分组 | 说明 |
|---|---|---|---|
| 飞行 | 0 | 0 | **正常**：5 个都是原生面板（地图/HUD/状态/动作/曲线），没有 DSL 面板 |
| 调试分析 | 14 | 3 | |
| 传感器调校 | 36 | 8 | |
| 规划 | 14 | 5 | |
| 日志分析 | 14 | 2 | |
| 参数调校 | 39 | 12 | 项最多（PID + EKF + 调参 + 串口） |
| 安全设置 | 20 | 9 | |

全部：`name` 与切换的 id 一致 / `errs` 0 / `loading` 0。

> `flight` 的 0 项要特别说明——**没有 DSL 面板不等于空布局**。
> 这个数字来自 `.item`（DSL 渲染的行），原生面板不产生它。
> 第一眼看到 0 会以为布局掉了，实际要用截图或 `[data-panel-type]` 计数确认。
---

## 22. 阶段评估：对照目标逐条（2026-12-07）

目标是「把 rgcs 从 PLAN 五阶段推进到**功能完全体**，面板丰富度与可用性达到 MP 水平（不含固件刷写/bootloader）」。
这里按目标的五个工作分区逐条对照，**结论写在最后**。

### A. 飞行操作 —— ✅ 完成

| 要求 | 实现 | 证据 |
|---|---|---|
| 动作面板（Arm/模式/起降/返航） | `ActionsPanel` | **完整闭环实测**：UI 点击 → ACK 9/25/26 ms → 飞机离地 10.00 m → 降落 armed 归 0（§14） |
| 飞行模式配置 | `def-flight-modes` | FLTMODE1..6 + CH 读到真实值（§21） |
| 状态总览（电池/GPS/EKF 健康度） | `StatusPanel` | 十组（链路/飞控/姿态/高度速度/EKF/电池/GPS/振动/导航/环境）；链路 0.75s/100%、GPS RTK fixed·10 颗·1.2m（§21） |

### B. 传感器与调校 —— ✅ 完成（部分需硬件）

| 要求 | 实现 | 证据 / 限制 |
|---|---|---|
| 振动/IMU 分析 | 曲线面板 + VIBE 字段 | 能画；**振动值 SITL 恒为 0**，未验真实振动 |
| 校准（状态+触发） | `CalibPanel` | 状态判定正确；**触发会改变 SITL 传感器状态，未执行** |
| 遥控通道 | `RcPanel` | 空状态提示正确；**SITL 无 RC，数据渲染未验** |
| 电机测试 | `ActuatorsPanel`（已与舵机测试合并） | 强制勾选「桨已拆除」；DO_MOTOR_TEST 曾实测被接受 834ms；**电机未真的转** |
| 空速计 | `CalibPanel` 的「空速计」项（内嵌 `defs/airspeed.json`） | 面板正常；**Copter 默认无 ARSPD_*** （已加 note 说明）。原 `def-airspeed` 面板已并入传感器校准 |

### C. 调试 —— ✅ 完成

| 要求 | 实现 | 证据 |
|---|---|---|
| MAVLink 检查器（频率表/丢包） | `RawPanel` 双视图 | ATTITUDE 31.9 / VFR_HUD 7.5 / GPS_RAW_INT 3.2 Hz（实测） |
| PID 调参可视化 | `PidPanel` | **拖动往返已验证**：0.2 → 0.305，飞控重启后仍在（§16） |
| 参数树视图 | `ParamsPanel` 两级树 | 156 组 → 展开 80 子模块 → 点 OSD_PARAM 精确到 180 行（§C3） |
| 故障保护 | `def-failsafe` | FS_THR/FS_GCS/FS_OPTIONS 读到真实值（§21） |
| 日志统计 | `LogPanel` | 45 MB / 119 万条：解析 463 ms |

### D. 规划与载荷 —— 🟡 **部分完成**

| 要求 | 实现 | 状态 |
|---|---|---|
| 围栏·**圆** | `FencePanel` + 地图红圈 + 按位 requires | ✅ 参数生效、地图可画（§18、§19） |
| 围栏·**多边形** | 状态机 + 探针已完成 | 🔴 **SITL 拒绝 `Invalid FENCE_TOTAL`**，判据未知（需 ArduPilot 源码） |
| 相机/云台 | `CameraPanel` + 两条命令白名单 | 🟡 校验生效；**命令不回执**（SITL 无硬件） |
| 航点管理增强 | `MapPanel` 列表 + 参数卡片 + 拖拽 | ✅ 动作-坐标规则、纬度/经度/高度/动作/坐标系/p1-p4 |

### E. 系统 —— ✅ 完成

| 要求 | 实现 | 证据 |
|---|---|---|
| 预设覆盖新面板 | **7 套** | **全量走查通过**（§21 补充） |
| 面板 DSL 扩充 | **19 份定义** | 4691 个参数元数据，枚举/位掩码齐全 |
| 面板栏分组 | 6 个功能区分组 | optgroup 渲染 |

### 数量对比（对标 MP）

| 维度 | rgcs | Mission Planner | 评价 |
|---|---|---|---|
| 面板数 | **52** | 20+ 页 | 相当 |
| 参数元数据 | **4691**（Copter 段） | 同源 | 相同 |
| 预设/布局 | **20 套**（含 PX4 日志回顾） | 无（MP 固定布局） | 超出 |
| 参数分级 | Ctrl+F 五态提示 | Ctrl+F | 相当，提示更清晰 |
| 校验 | 按位 `requires` + 服务端白名单 | 无统一校验 | **超出** |

### 结论

**A / B / C / E 四个分区完成并验证；D 分区的圆围栏完成，多边形围栏被 SITL 拒绝。**

目标里的「功能完全体」与「MP 水平」在 **A/B/C/E 达标**，D 有一项明确未完成。

按纪律，**不标记为完成**。剩余缺口：

1. **多边形围栏** —— 需要 ArduPilot 源码定位 `GCS_MAVLINK::handle_fence_point` 的判据
2. **四类硬件相关验证** —— 遥控数据渲染、校准回路、电机转动、相机云台动作
3. **位标签准确性** —— 用面板 `bits` 覆盖了，但没有匹配 4.x 的 pdef 做交叉验证

> 这三项都**不是靠写代码能解决的**（需要源码/硬件/外部数据）。
> 把它们留在桌面上的价值大于假装做完——这也是这个项目从第一天起的纪律。
---

## 23. 长时间稳定性：24 轮预设切换（2026-12-07）

**为什么测这个**：面板块的 `onMount` / `onDestroy` 里各有定时器与订阅，
切换预设会反复挂载卸载。如果哪一处忘了清理，跑一会儿就会累积。

### 方法

循环切换 8 套预设 × 3 轮（每套停留 4 秒），同时采样：
- `gcsd` 进程的 WorkingSet 与 HandleCount
- 浏览器的 `performance.memory.usedJSHeapSize` 与 DOM 节点数

### 两轮的进程指标

| 阶段 | gcsd 内存 | 句柄 |
|---|---|---|
| 第一轮开始前 | 16.8 MB | 102 |
| 第一轮结束后 | 19.0 MB | 105 |
| 第二轮开始前 | 19.0 MB | 105 |
| **第二轮结束后** | **18.9 MB** | **105** |

**第二轮句柄零增长、内存还降了 0.1 MB。**
第一轮那 +3 是首次连接的一次性开销（WebSocket + 日志文件句柄），不是每轮泄漏。

### DOM 节点数（切换回同一预设时应当一致）

| 预设 | 第一次 | 第二次 |
|---|---|---|
| flight | 333 | 333 |
| debug | 1465 | 1465 |
| sensors | 717 | 717 |
| tuning | 1664 | — |

**完全一致**，说明面板卸载时 DOM 清干净了。

### JS heap 波动范围

7 – 27 MB，**没有单调增长**。最大的是 `debug`（1465 个 DOM 节点）与 `tuning`（1664 个）。

### 结论

24 轮切换无泄漏：句柄稳定、内存稳定、DOM 数可复现。

> 没测的部分：这是 96 秒的测试，不是 8 小时。长时间（日志写满、参数反复写）的
> 累积效应**没有覆盖**。真要说"不会泄漏"需要几小时的观察。
---

## 24. 收尾验收走查（2026-12-07，第 50 轮）

把仓库里所有的自检脚本跑了一遍，确认它们仍然全部通过。

### 静态检查（不连飞控）

| 脚本 | 结果 |
|---|---|
| `check-raw-contract.mjs` | **PASS 4/4**（raw.dropped.window_s === 1、GLOBAL_POSITION_INT.alt 是毫米） |
| `check-tiles.mjs` | **ALL PASS 15/15**（含必应 quadkey 官方示例表） |
| `check-dsl-types.mjs` | **OK**（+1 连续量提示 +4 机型不适用提示） |
| `probe-check.mjs` | **ALL PASS 5/5**（探针自检，含 foxglove-probe） |

### 浸泡测试（`soak.mjs 120 3`）

3 个客户端同时连接 120 秒：

```
#0  20.0 fps  1.1 KB/s  帧号 4494..6895  缺口 2
#1  20.0 fps  1.1 KB/s  帧号 4496..6895  缺口 0
#2  20.0 fps  1.1 KB/s  帧号 4495..6895  缺口 1
RESULT: PASS
```

| 指标 | 开始 | 结束 | 增量 |
|---|---|---|---|
| gcsd 内存 | 18.9 MB | 19.1 MB | **+0.2 MB** |
| 句柄 | 105 | 106 | **+1** |

**三个客户端都是 20.0 fps，两分钟里没有下降。** 缺口 0–2 帧是正常的握手期。

### 加上前一轮的 24 次预设切换

两项合计：
- 24 次面板挂载/卸载 → 句柄零增长、DOM 数可复现
- 120 秒 × 3 客户端并发推送 → 帧率稳定、内存 +0.2 MB

### 仍然没覆盖的

- **几小时**级别的累积（日志写满、参数反复写、日志文件轮转）
- 真实网络的丢包重连（本机 TCP 不会丢包）
- 真机的串口抖动

> 这三项都需要外部条件，不写"已验证"。
### 600 秒浸泡（补充，同日）

上一条测的是 120 秒。把时间拉到 **10 分钟**再测一次，并在过程中每分钟采样。

```
time_s,memMB,handles
60,19.7,109
120,19.7,109
180,19.7,109
240,19.7,109
300,19.7,109
360,19.7,109
420,19.7,109
480,19.7,109
540,19.7,109
```

**九次采样完全一致**：内存 19.7 MB 一分不差，句柄 109 一个不加。

结果：

```
时长 600.0 s，客户端 3 个
#0  20.0 fps  1.1 KB/s  帧号 9399..21401  缺口 2
#1  20.0 fps  1.1 KB/s  帧号 9401..21401  缺口 0
#2  20.0 fps  1.1 KB/s  帧号 9400..21401  缺口 1
RESULT: PASS
```

600 秒里推了 **12002 帧**，三个客户端都是 **20.0 fps**，缺口 0–2（握手期的一次性丢帧）。

### 这条证据的强度

不是"跑完没崩"，而是**九次采样的数字完全相同**。
任何持续增长的泄漏——哪怕每秒 1 KB——在 600 秒里都会显形（600 KB ≈ 0.6 MB，能看出来）。

> 仍然不是"几小时"。但 10 分钟恒定比 2 分钟"看着没涨"强得多：
> 采样的分辨率从"两次读数"变成"十次读数的一条水平线"。
---

## 25. 参数连续写入：500 条串行 + 并发约束（2026-12-07）

### 串行写入

```
发起 500 条，收到 500 条终态
done=500  failed=0  busy/拒绝=0
总耗时 9444 ms（19 ms/条）
```

**500 条全部成功，19 ms/条，线性、无累积延迟。**
这个数字直接对应「恢复 1300 条备份约 30 秒」的实际体验。

### 并发为什么不行（这轮查清的）

我原本以为后端有个**容量 4 的队列**。查代码发现更严格：

```rust
// crates/gcsd/src/param_write.rs
let busy_with = g.as_ref().map(|p| p.name.clone());
if let Some(prev) = busy_with {
    // 拒绝："上一条写入（{prev}）还没回执"
}
```

`inner` 是 `Option<Pending>` —— **同时只允许一条在途**。不是容量 4，是 1。

原因（PITFALLS A9 / proto/params.md §6）：`PARAM_VALUE` **没有请求序号**，
飞控回的确认分不清是哪一条的。所以**任何并发都会串号**——不只是同名参数。

### 实测（窗口 3）

```
发起 300 条，收到 300 条终态
done=3  failed=297
RESULT: PASS（正确拒绝，符合设计约束）
```

`done=3` 正好等于窗口大小——第一批 3 条里的第 1 条进去了，其余被拒。

### 顺带修了两个测试脚本的问题

1. `bulk-write-test.mjs` 用同一个参数名测窗口 3，报 `RESULT: FAIL`。
   但那实际上是**正确拒绝**，不是失败。已在脚本里说明并在窗口 >1 时改判。
2. 我一开始想"用不同参数名就能测流水线"——**这个想法是错的**，
   因为串号与参数名无关，是协议层的限制。

> 这条值得单独记：**"队列容量"这个词让我以为可以排队，
> 实际是"一次一个"**。差一个字，结论完全相反。
---

## 26. 契约文档里的「数字声称」逐条核对（2026-12-07）

起因：上一轮发现 `bulk-write-test.mjs` 的注释写着「后端队列容量只有 4」，
而实现是 `Option<Pending>`（**一次一条**）。一个写错的注释让我多绕了一整轮。

于是把所有契约文档里带**具体数字**的声称逐条对着代码核了一遍。

| 声称 | 位置 | 实现 | 结论 |
|---|---|---|---|
| 「写入是串行的，上一条没回执时新请求立刻被拒」 | `proto/params.md:28` | `Option<Pending>`，`Some` 时直接 ack_failed | ✅ 准确 |
| 「`max_hz` 默认 10，上限 50」 | `proto/raw.md:24` | `.unwrap_or(10).clamp(1, 50)` | ✅ 准确 |
| 「3 秒无应答重发，最多 3 次」 | `proto/mission.md:61` | `MAX_RETRIES = 3` + `mission_idle.elapsed() > Duration::from_secs(3)` | ✅ 准确 |

**三处都对。** 错的只有那个脚本注释。

### 顺带补充了 PITFALLS A9

A9 原本只描述「3 条**同名**参数并发会串号」，读起来像是「不同名就可以并发」。
补充了实现层的实际约束：

```rust
let busy_with = g.as_ref().map(|p| p.name.clone());
if let Some(prev) = busy_with { /* 拒绝 */ }   // inner: Option<Pending>
```

并记下我为此绕的一轮（"用不同参数名测流水线" → 实测 `done=3 failed=297` 证伪）。

### 一条方法论

**文档里没有对着代码核过的数字，都只是待验证的声称。**

这条不只适用于这里：`ACCEPTANCE.md` 里每条结论都配了复现命令，
正是因为「读起来对」和「跑起来对」是两件事。


---

## 30. 最新功能验收记录（2026-12-15，v0.3.0 之后）

| 功能 | 验证方式 | 结果 |
|---|---|---|
| MAVLink v2 签名 | `cargo test -p mav-core --test signing` / 设置单测 / 真实 debug gcsd + 假 TCP 飞控冒烟 | 6 项集成测试 + 脱敏 / 自动重连签名帧 / 水位落盘与重启递增通过；并在真实 PX4 1.18.0-rc 上完成同密钥签名联调（见 §33），测试后恢复默认关闭 |
| GNSS_INTEGRITY | `cargo test -p gcsd -- gnss` / `web` `test-gnss.mjs` 16 项 | 解析、状态分类、过期 / 未上报判定通过；未真机接收机验证 |
| SERVO / RELAY 元数据 | 官方 `apm.pdef.xml` 替换 250 个定义；`check-dsl-types` / `check-i18n` | 通过；未真机写入 |
| 串口 / DShot 直通 | `blheli` / `serial_passthrough` / `rawgate` 单测 + 假飞控 WS 冒烟 14 项 + `test-passthrough.mjs` 5 项 | 通过；未真实电调 / 外设验证 |
| 全量回归 | `cargo test --workspace --offline`、`cargo clippy ... -D warnings`、`cd web; pnpm check && pnpm lint && pnpm test && pnpm format:check && pnpm build` | Rust 627 passed / 0 failed；前端 257 passed / 0 failed；0 errors；契约脚本全部通过 |
| 视频 | `test-video.mjs` 20 项；`video-browser-e2e.mjs`（假源 + 真实笔记本摄像头暗光模式） | 28/28 PASS；真实笔记本摄像头 640×480 H.264 约 16 fps；未真实 IP 相机 / 真机验证 |

能力与缺口现状见 [SUMMARY.md](SUMMARY.md) 与 [GAP-MP-QGC.md](GAP-MP-QGC.md)（🟢 20 / 🟡 3 / 🔴 9）。


---

## 31. 内置 ROS 2 数据源验收（2026-12-15，拓展版）

| 项 | 验证方式 | 结果 |
|---|---|---|
| ros2msg 解析 + CDR 解码 | `cargo test -p gcsd --offline --lib -- ros2::` | 基础类型、嵌套 Header/Time、对齐、定长/变长数组、大数组截断、提前结束错误、bounded string、ros2idl 拒绝提示 |
| 假 Foxglove Bridge 集成 | `cargo test -p gcsd --offline --lib -- ros_bridge::tests::end_to_end_with_fake_foxglove_bridge` | 连接 / serverInfo / advertise / 订阅 / CDR+JSON 解码 / 10 Hz 突发节流与 droppedFrames / 解码错误 / ros.get 快照 / unsubscribe / 断开全部通过 |
| 真实 gcsd WS 控制面冒烟 | 假 Foxglove Bridge + `target/debug/gcsd.exe` + 主 `/ws`（`.tmp/ros-smoke.mjs`） | 9 项断言通过 |
| 前端逻辑 | `node --test web/scripts/test-ros.mjs` | 8 项通过（状态/频道/样本快照、数值路径提取、错误、发送封装、富数据类型识别与缓存、长字符串保持） |
| 富数据解码 | `cargo test -p gcsd --offline --lib -- ros2::tests` / 假桥集成测试 | Image 完整像素 base64、LaserScan ranges NaN→null、超大载荷上限错误、未知/JSON 跳过；假桥 Image 频道 `ros.rich` 事件与 Raw 同 seq 通过 |
| 富数据真实浏览器 | Edge headless（CDP）+ 假 Foxglove Bridge + 真实 debug gcsd | 6 项通过：Image 2×2 像素逐点正确；OccupancyGrid 4×3 灰度/未知色正确；LaserScan 绘制蓝色扫描点；PointCloud2 三向投影绘制并可切换 XZ；String 完整文本显示；页面无未捕获异常 |
| 前端检查与构建 | `pnpm check && pnpm lint && pnpm test && pnpm format:check && pnpm build` | 0 errors，273 passed / 0 failed |
| 全量回归 | `cargo test --workspace --offline` / `clippy -D warnings` / `cargo fmt --check` | 660 passed / 0 failed；clippy、fmt 通过 |

边界：仅拓展版；仅 `ws://`；只读订阅；支持 `ros2msg` + CDR 与 JSON，不支持 `ros2idl` / ROS 1；每频道 UI 广播 ≤10 Hz，前端保留最近 300 样本；大数组仅预览；未在真实 ROS 2 / foxglove_bridge 上实测。

---

## 32. QGC `.plan` / Mission Planner `.waypoints` 任务互导验收（2026-12-15）

| 项 | 验证方式 | 结果 |
|---|---|---|
| Rust 转换单测 | `cargo test -p mission --offline io::tests` | 26 项通过（其中新增 QGC / MP 格式用例 11 项）：QGC SimpleItem 导出结构、7 参数、帧换算、复杂模式 / null 坐标拒绝、doJumpId→本地 seq 映射、围栏/集结点提示；MP 头部 / home 行 / 12 列 / 断号 / 越界 / DO_JUMP 目标校验与往返 |
| 服务端解析单测 | `cargo test -p server --offline mission_cmd::tests` | 13 项通过（新增格式枚举与可选 home 校验） |
| 前端契约单测 | `node --test web/scripts/test-mission-frames.mjs` | 31 项通过（新增 QGC/MP 导出携带已知 home、错格式/错 req_id 不 resolve、导入仅接受同格式结果并还原 seq 1..N） |
| 真实后端 + 真飞控只读 WS 端到端 | `target/debug/gcsd.exe --source serial:COM14:115200` + 实机 PX4 1.18.0-rc Quadrotor + `.tmp/mission-io-e2e.mjs` | 33 项断言通过：QGC/MP 导出与回读、帧 6↔3 / 2 保持、7 参数与 12 列、DO_JUMP、home 占位、ComplexItem/未知格式/越界坐标拒绝；只做纯计算，没有向飞控上传或改参数 |
| Edge 界面端到端 | Edge headless（CDP）+ 真实 debug `gcsd`（同一只读真机连接）+ `.tmp/mission-io-ui-smoke.mjs` | 27 项通过：任务工具→文件弹层显示 QGC/MP 按钮；导入 PX4 官方 `.plan` 样例并显示 note；点击导出 QGC/MP，捕获 WS 答复文本并校验；无已知 home 时界面明示占位；MP 导出文件经界面回导并显示 home 行跳过；页面无未捕获异常。无头模式不把 Blob 下载落盘当验证项，导出文本由测试脚本保存后回输 |
| 前端检查与构建 | `pnpm check && pnpm lint && pnpm test && pnpm format:check && pnpm build` | 0 errors（7 个既有 warning），273 passed / 0 failed，构建通过 |
| 全量回归 | `cargo test --workspace --offline` / `clippy -D warnings` / `cargo fmt --check` | 660 passed / 0 failed（2 个既有 ignored）；clippy、fmt 通过 |

边界：QGC `.plan` 只支持 fileType=Plan/version=1/mission.version=2 的 SimpleItem；`ComplexItem`（Survey / CorridorScan / StructureScan 等）明确报错。MP `.waypoints` 只支持 QGC WPL 110，要求连续 index 和首行 home。两种格式只转换任务命令项，不导入/导出围栏、集结点、planned home；仅修改本地草稿，生效仍需用户手动上传。未在真实 QGC / Mission Planner 客户端打开导出文件验证（结构对照官方文档、QGC master 序列化源码与 PX4 官方样例）。

---

## 33. MAVLink v2 离线帧验签与前端签名面板验收（2026-12-15）

| 项 | 验证方式 | 结果 |
|---|---|---|
| mav-core 离线验签 | `cargo test -p mav-core --offline signing::tests` | 7 项通过（新增 2 项）：同密钥有效、错密钥/篡改载荷/篡改签名无效、未签名 v2 帧解析、v1/截断/多帧/坏 STX/未知 incompat flags/奇数位/非十六进制/密钥格式拒绝、空白与大写十六进制 |
| 实际后端 WS | 真实 `target/debug/gcsd.exe`（只读连接真机 PX4 1.18.0-rc）+ `.tmp/signing-verify-e2e.mjs` | **39 项断言通过**：`signing.get` 默认关闭；有效演示帧；空白/大写；错密钥；篡改载荷/签名；未签名帧；v1/截断/多字节/两帧/坏 STX/坏 flags/缺字段/坏密钥全部回 `signing.error` 且 `req_id` 回显；响应不含密钥 |
| 前端单测 | `node --test web/scripts/test-signing.mjs` | 9 项通过：`signing.verify` 请求只带 frame/key/req_id、`req_id` 关联、结果归一化（未签名强制 false、丢弃额外密钥字段）、`signing.error` 拒绝、超时清 pending、单 pending、客户端预校验、时间戳换算；`buildSigningConfigPatch` 的密钥留空保持/新密钥规范化/清除/启用无密钥拒绝/Link ID 范围校验 |
| Edge 真实界面（离线验签） | Edge headless（CDP）+ 真实 debug `gcsd` + `.tmp/signing-ui-smoke.mjs` | **22 项断言通过**：实时状态默认未启用/计数卡；「填入有效示例」→签名有效与全部明细；「填入篡改示例」→签名无效；全 0 密钥客户端拦截；v1 帧后端错误；未签名帧判定；清空；密钥不入 `localStorage`；无未捕获异常 |
| **真实飞控同密钥签名联调** | 真机 PX4 1.18.0-rc Quadrotor（COM14）`SETUP_SIGNING` + 已安装 RGCS 后端 `127.0.0.1:47823` + Edge 实时签名面板 | **通过**：确认未解锁且未签名后 provision 随机 32 字节密钥；RGCS 严格模式 `link_id=1` 重连后 8s 内 `rx_signed=3436`、`tx_signed=24`、`rx_unsigned=0`、`rx_bad=0`、`rx_rejected=0`、`state=signed`；实时面板 11 项断言通过且 `rx_signed 6899→7223`、`tx_signed 36→37` 持续增长；测试后已发送签名零密钥 `SETUP_SIGNING` 并复核飞控 `SIGNED_FRAMES=0`，RGCS 设置恢复关闭并清除测试密钥，重连正常未签名 |
| 发行版与预设 | `node --test scripts/test-edition.mjs` / `scripts/test-presets.mjs` | 12 项通过（核心 12 / 标准 41 / 拓展 50，signing 全档标配）；预设 108/108 通过（新增 `signing` 预设，共 21 套） |
| 全量回归 | `cargo test --workspace --offline` / `clippy -D warnings` / `cargo fmt --check`；`pnpm check / lint / test / format:check / build` | Rust **660 passed / 0 failed**（2 个既有 ignored）；前端 **273 passed / 0 failed**；clippy、fmt、svelte-check（0 errors / 7 既有 warning）、eslint、prettier、build 通过 |

| **签名面板内配置（真机 UI 闭环）** | Edge headless + 真实 debug `gcsd`（临时数据目录，COM14 已签名 PX4 1.18.0-rc）+ `.tmp/signing-config-ui-smoke.mjs` | **18 项断言通过**：初始从 `/settings` 读取未启用/无密钥/Link ID 0；非法密钥客户端拦截且不落盘；页面输入随机密钥、勾选启用、Link ID 1、严格模式保存后提示自动重连；后端 `enabled=true/key_set=true/link_id=1/allow_unsigned=false` 且响应不回显密钥；页面实时状态自动变 `signed`，`rx_signed 236→1681`、`tx_signed 16→18` 增长且三类坏/未签计数为 0；同一页面取消启用、勾选清除密钥、Link ID 归 0 保存后恢复 `enabled=false/key_set=false/link_id=0`，实时区提示签名未启用；测试后再次禁用飞控签名并复核 `SIGNED_FRAMES=0`；页面无未捕获异常 |

边界：`signing.verify` 只验证 SHA-256/48 是否匹配给定密钥，**不检查 CRC-16、消息语义、时间戳新鲜度或重放**；这些仍由实时会话层负责。演示密钥 `0xA5×32` 是公开测试向量，不能用于真实飞控。真实 PX4 1.18.0-rc 同密钥签名配置联调已通过，测试后飞控与 RGCS 均恢复未签名默认状态；跨设备时钟偏差仍未专门测试，面板的实时计数依赖会话层已启用签名并收到帧。


---

## 34. 全量数值表验收（2026-12-15）

| 项 | 验证方式 | 结果 |
|---|---|---|
| 纯逻辑单测 | `node --test web/scripts/test-series.mjs` | 12 项通过（新增 `flattenRawFields` 1 项）：数值/0/NaN/布尔/字符串/null/数组每个下标/嵌套对象全部展开、空数组不产生行、浮点噪声收敛且整数不截断 |
| 真实飞控 + Edge 端到端 | Edge headless（CDP）+ 真实 debug `gcsd`（COM14，PX4 1.18.0-rc）+ `.tmp/table-ui-smoke.mjs` | **20 项断言通过**：10 秒内实时出现 11 种消息 / **140 个原始字段（124 个数值字段）**，同时保留 78 项快照；DOM 行数=汇总字段数（默认全部展开、无截断）；数组 `pose_covariance[i]` / `q[i]` 逐项展示；按消息名过滤仅保留 `HIGHRES_IMU`、按字段名 `xacc` 过滤正确；消息组折叠/展开恢复；快照与原始区域独立开关；无未捕获异常 |
| 界面与构建 | `pnpm check / lint / test / format:check / build` | 0 errors（7 个既有 warning），前端 **273 passed / 0 failed**（`test-series` 12 项、`test-signing` 9 项），构建通过 |

截图：`.tmp/table-full-real-fc.png`。边界：原始字段集按实际收到的消息动态生成（未收到的消息类型不会凭空列字段）；原始通道对数值表订阅上限 10 Hz/消息，界面 5 Hz 刷新；原始值保留原始单位，不做归一化；快照字段仍为固定 78 项。

---

## 27. 帧类型与错误码：文档 vs 代码（2026-12-07）

`scripts/check-proto-types.mjs` 双向比对 `proto/*.md` 与 `crates/`：

### 第一轮：帧类型

| 方向 | 数量 | 具体 |
|---|---|---|
| 文档有、代码没有 | 1 | **`raw.error`**（幽灵帧，见下） |
| 代码有、文档没有 | 4 | `link.connect` / `link.switching` / `command.queued` / `raw.unsubscribed` / `log.closed` |

### 第二轮：错误码

| 方向 | 数量 | 具体 |
|---|---|---|
| 文档有、代码没有 | 1 | **`bad_frame`**（实际是 `auth_failed`） |

### 两个真问题

**① `raw.error` 是不存在的帧**

`raw.md` 写着 `{ "type": "raw.error", "code": "bad_request", "message": "max_hz 超过 50" }`，
但 `crates/` 里 grep 零匹配。而且 `max_hz` 越界的实际行为是 `unwrap_or(10).clamp(1, 50)` ——
**静默 clamp，根本不报错**。文档同时描述了一个不存在的帧和一个不存在的错误行为。

**② `error` 帧的 code 写错了**

`frames.md` 写的是 `code: "bad_frame"`，但代码里只用 `auth_failed`。
`bad_frame` 是早期设计稿的名字，实现时改了没同步。

### 脚本自己错了三次（同上一轮同一个毛病）

1. 正则要求 `xxx.yyy` 带点号 → `hello`/`status`/`ping`/`pong` 全判成缺失（8 处假错误）
2. 只认代码块里的 `{ "type": "x" }` → 表格里反引号包裹的帧名不算（4 处假错误）
3. 把 `number`（JSON Schema 类型）/ `frames.md`（文件名）/ `mavlink_version`（字段名）当成帧

### 现状

```
文档里声称的帧类型：51 种      文档里引用的错误码：5 个
OK: 每个都有对应字符串          OK: 每个都有对应字符串
```

已接进门禁第 9 项（`check-proto-types`）。

> 2026-12-08 复核：这一项当时是**红的**（`bad_endpoint` 文档有、代码没有），
> 而没人跑它。修法不是改文档，是补实现——端点语法错误原来只写进 `link.status.error`，
> 用户点「连接」当场没有任何反馈。见 `docs/PROGRESS.md` 的「门禁复核」一节。

---

## 29. 固件刷写（2026-12-09，2026-12-13 补 PX4 与真机结论）

---

## 35. 原生日志分析工具一期验收（2026-12-15，标准版/拓展版）

设计共识、每工具对标口径与来源许可见 [NATIVE-ANALYSIS.md](NATIVE-ANALYSIS.md)；协议见 `proto/analysis.md`、`proto/osd.md`、`proto/firmware.md` §8。**不内嵌 WebTools**：没有快照/iframe/代理/外链 JS 资源；全部为 RGCS 的 Rust 算法/Svelte 视图。

### 35.1 交付范围

- `crates/logtools`：`magfit`、`filter_review`、`pid_review`、`filter_tool`、`hardware_report`、`log_finder`；`logtools::run` + `Ctl`（进度/取消）+ 统一错误码。
- 日志分析面板左栏第 5 页签「工具」：17 项原生工具目录（一期 6 个日志/调参视图 + 二期/三期标注）；`AnalysisToolView` + 6 个视图；MAGFit 提供时间窗/位置/拟合自由度/电机/姿态源/方向检查、结果表格/误差曲线/.param 导出/送入参数确认写入。
- 新增「OSD 屏幕」面板（`standard` 起，加入 `setup` 预设）：离线 JSON/.param 编辑、经 RGCS 链路的读取/写入（差异确认 + 回读校验）；MAVLink OSD_PARAM_* 状态机与 hub/gcsd 链路接线。
- 新增 Rust USB DFU（`crates/firmware/src/dfu*.rs`、`dfuse.rs`、nusb）与固件面板「USB DFU」区：协议/DfuSe/image/取消/回读校验；server API `/firmware/dfu/*` 与 `firmware.progress/result` 帧。
- 分档：`osd` 仅 standard/extended；面板 **12 / 41 / 50**、预设 21；核心版不新增入口。

### 35.2 自动化门禁（2026-12-15 实测）

| 项 | 结果 |
|---|---|
| Rust workspace 全量 | **814 passed / 0 failed / 2 ignored**（原 660 → +154；含 logtools 103、OSD 23、DFU/firmware +33 等） |
| `cargo clippy -p logtools -p server -p firmware -p gcsd --all-targets -- -D warnings` | 通过（OSD 模块对若干纯风格 lint 局部 allow，详见 osd.rs 顶部） |
| `cargo fmt --all -- --check` | 通过 |
| 前端全量 `pnpm test` | **278 passed / 0 failed**（原 273 → +5 `test-analysis.mjs`；edition/presets 更新后 108/108） |
| `pnpm check` / `pnpm lint` / `pnpm format:check` / `pnpm build` | 0 errors（7 个既有 CSS warning）/ lint 通过 / 格式通过 / 构建通过 |
| `node scripts/check-doc-counts.mjs` | 通过：面板 50、声明式 14、defs 19、预设 21 |
| 黄金参考 | 全部真实 WebTools（upstream `6a1e594`）在 Edge headless + CDP 跑出；元数据/日志 SHA-256/容差在 fixtures；数值/导出见 NATIVE-ANALYSIS §7.1 |

### 35.3 真实界面与端到端

- Edge headless + 真实 debug gcsd + `data/logs` 真实日志：日志分析→工具页签 17 项目录；MAGFit（apm-copter.bin）75 ms 出 2 罗盘结果；FilterTool 8 ms；FilterReview（2026-10-05 日志，142–150 s，22 窗）出谱/RMS/候选；PIDReview（RATE_R，按上游口径标 unreliable 并给原因）；HardwareReport 197 ms（3 IMU/2 罗盘/1056 参数/16 路输出）；LogFinder 11 日志/4 组/7 份解析；OSD 面板与固件 USB DFU 区可渲染。
- OSD：mock 飞控 + 真实 gcsd + 真实 WS：`read → write（差异）→ 回读校验 → get` E2E PASS；`not_confirmed`/`stale` 拒绝路径通过。
- DFU：`cargo test -p firmware dfu` 25 passed；无 DFU 设备时设备列表返回 `{ok:true, usb_available:true, devices:[]}` 与中文提示；Windows 上 nusb 后端默认编译通过。

### 35.4 未验证 / 已知限制

- **DFU 真机**（STM32 DfuSe 擦写、WinUSB 驱动、udev）未测；标准 DFU 1.1 非 DfuSe 为尽力支持；真机未测前不要用于救砖。
- **OSD 真机/SITL** 未测（仅 mock + 单元/状态机）；真实固件 OSD_PARAM_* 行为、EN 副作用、typed 槽范围需台架确认；真机写入前先备份 JSON 并确认未解锁。
- FilterReview：batch（ISBH/ISBD）路径为上游 JS 改写 + 合成单测，无真实 batch 日志黄金；RPM/ESC/mode4 dynamic 跟踪未实现（warning 明示）；`.param` 导出与 8 个候选预测已对标。
- PIDReview：Rover / Plane QuadPlane 分支无真实日志黄金；未做 Spectrogram/逐窗阶跃曲线；低采样率下保留上游正则化 quirk（标 unreliable）。
- MAGFit：方向 fix 仅合成单测；`motor=throttle` 是 RGCS 扩展、无参考数值；只处理罗盘实例 0–2；不输出 yaw-change/器件名。
- HardwareReport：未移植 Plotly 图表与 GitHub 版本核对（离线）；`@SYS/storage.bin` 修正上游 NUL bug（输出 65536 B，参考 5974/7414 B）；LogFinder 无地图缩略图/Open In。
- 二期 8 个（StreamStats、RotationCheck、SCurveTool、KinematicTool、AirspeedFit、GeofenceGenerator、ThrustExpo、AnalyticTune）与三期 5 个（AILogAnalyzer、VideoOverlay、TelemetryDashboard、SimpleGCS、SysID）尚未实现；目录中已用“二期/三期”标签标注，点击显示阶段说明。

---

## 36. 原生分析工具二期验收（2026-12-15，标准版/拓展版）

二期 8 个原生工具已实现并在日志分析「工具」页签提供独立原生视图；仍不内嵌 WebTools/WASM，设计/来源许可/逐工具口径见 [NATIVE-ANALYSIS.md](NATIVE-ANALYSIS.md) §3.2、§7.3、§9。

### 36.1 交付

- Rust `crates/logtools`：`stream_stats`、`rotation_check`、`scurve_tool`、`kinematic_tool`（含 `kinematic_tool/ruckig.rs`）、`airspeed_fit`、`geofence_generator`、`thrust_expo`、`analytic_tune`；已接入 `logtools::run` / `TOOLS`。
- 前端 `web/src/studio/panels/analysis/`：`StreamStatsView`、`RotationCheckView`、`ScurveView`、`KinematicView`、`AirspeedFitView`、`GeofenceView`、`ThrustExpoView`、`AnalyticTuneView`，已在 `AnalysisToolView` 注册；目录中移除二期 WIP 标签，保留“二期”阶段标识。
- 无新增面板/分档变化：面板仍 12 / 41 / 50，预设 21；核心版仍不新增入口。

### 36.2 验证（2026-12-15 实测）

| 项 | 结果 |
|---|---|
| Rust workspace 全量 | **933 passed / 0 failed / 2 ignored**（一期 814 → +119） |
| `cargo clippy -p logtools -p server -p firmware -p gcsd --all-targets -- -D warnings` | 通过 |
| `cargo fmt --all -- --check` | 通过 |
| 前端 `pnpm test` | **278 passed / 0 failed**（二期未新增 JS 单测；状态标识更新 +1；视图由 svelte-check/eslint/真实界面覆盖） |
| `pnpm check` / `pnpm lint` / `pnpm format:check` / `pnpm build` | 0 errors（7 个既有 warning）/ 通过 / 通过 / 通过 |
| 文档计数 | 通过：面板 50、声明式 14、defs 19、预设 21 |
| 真实黄金对标 | 二期 8 工具均以真实 WebTools（upstream `6a1e594`，Edge headless）为参考；AnalyticTune 因真实日志无 SIDD/SIDP 用合成合法 DataFlash；细节见 NATIVE-ANALYSIS §7.3 |

**真实界面 E2E（Edge headless + 重建的 debug gcsd + 真实 `sample.bin` + 临时合成 SIDD 日志）**：8 个工具全部从「日志分析→工具」点开运行并显示结果——StreamStats 91 ms；AirspeedFit 43 ms；RotationCheck 自动计算 2 ms；Geofence 示例多边形（`.waypoints`/`fence.polygon.set` 可见）；ThrustExpo；SCurve 85 ms；Kinematic 2 ms；AnalyticTune 在真实 sample 上按预期报缺 SIDD，在合成日志上 44 ms 出候选/指标/曲线。

### 36.3 未验证 / 已知限制

- **AnalyticTune 无真实 SysID 飞行日志**：黄金来自合成合法 DataFlash（真实页面计算），真实 `data/logs` 均无 SIDD/SIDP；指标/候选/建议为 RGCS 扩展（启发式，advisory，须实飞验证）；HNTCH 部分模式/FW 其他轴无黄金；未做全量 Save Parameters。
- StreamStats 仅 `.bin`（未移植 `.tlog`）；RotationCheck 为固定视角 SVG、日志方向为 PARM 末值，自定义朝向/部分方向一致性为合成单测；SCurve 未实现 ARC_WAYPOINT/调速分支（上游页面未暴露）；Kinematic 未做 plane 专用页、无限 jerk 为近似。
- AirspeedFit 真实黄金仅 `sample.bin`（其它本机日志无 ARSP 数据）；未接 Open-Meteo/METAR；多传感器/告警为合成单测。Geofence 不接在线地图/Overpass/Leaflet，输入为文本/JSON（SVG 预览）；`.param` 只含 FENCE_ENABLE/FENCE_TYPE；洞/排除/多圆只能走 `.waypoints`；`rgcs_polygon` 仅单包含多边形；已有 `fence.json` 的 FENCE_TYPE 位说明与 pdef 不一致，需另行核对。
- ThrustExpo 与上游有意差异（`.param` MOT_SPIN_MIN bug、固定 expo 顺序、乱序表）均已留痕；未做真实飞控写入联调。

---

## 37. 工具页状态标识与提示更新（2026-12-15）

原生分析一期、二期全部上线后，工具目录不再用「一期/二期」区分完成度：

- **侧栏**：顶部状态总览 `已上线 14` / `规划中 3`；已上线工具不再显示阶段徽标；仅三期规划项（AI 日志分析、视频遥测回放、系统辨识）显示「规划中」徽标并弱化名称。提示「已上线工具点击即用；规划中工具会显示计划说明与可先用的已上线工具」。搜索无结果时提示可换关键词并显示 17 个工具（已上线 14 · 规划中 3）。
- **主区头部**：已上线工具标 `原生 · 已上线`，移除旧的 `一期/二期` 阶段标签；已上线工具常驻提示「原生本地计算 · 只读分析；导出、送入参数或下发都需要你显式确认，不会自动写飞控」。需要 `.bin` 的工具（MAGFit、FilterReview、PIDReview、StreamStats、AirspeedFit、AnalyticTune）在未打开/非 DataFlash 日志时显示黄色提示（去「文件」页打开 .bin）；可选/纯参数工具不显示。
- **规划项页面**：重写为「『工具名』尚未实现」+ 规划中·三期徽标 + 计划包含清单 + 额外前提说明 + 「可以先用这些已上线工具」按钮（点击直接切换到对应已上线工具）+ 「已上线 14（一期 6 + 二期 8）/ 规划中 3」说明；删除了旧文案「当前先交付一期 8 个」与「计划在三期实现」。
- **测试**：`web/scripts/test-analysis.mjs` 新增第 5 个测试覆盖状态/计数/计划内容/替代工具/日志提示；`pnpm test` **278 passed**。Edge headless 实测：侧栏 `已上线 14 / 规划中 3`、无「二期」字样；MAGFit 无日志黄色提示；AI 日志分析规划页展示计划/提示/替代按钮并可切到硬件报告；搜索空结果提示；流统计头部显示 `原生 · 已上线`。

---

## 38. 工具页时间区间框选与逐工具提示（2026-12-15）

在 §37 的状态标识之上，工具页补齐「选一段日志来分析」和「每个工具怎么用」：

- **时间轴**：以日志绝对时间为基线，显示整段范围与选区（相对飞行起点的起止秒、时长）；在轴上拖拽新建、拖中间平移、拖两端微调，点击过短不产生选区。「清除」按钮与复选框「应用时间区间」分开：关掉开关只停止注入，选区仍保留可见。
- **曲线联动**：日志曲线左键框选放大、平移/滚轮缩放得到的视口实时同步到工具页时间轴；双击回到全览即清空选区。没有曲线数据点时不把 0..1 的占位范围当日志时间发出去。
- **注入边界**：只对支持时间窗的 6 个工具（MAGFit / FilterReview / PIDReview / StreamStats / AirspeedFit / AnalyticTune）发送 `time_start_s` / `time_end_s`；表单里手填的时间优先。换日志/关日志自动清空，其它工具（参数型、目录型、规划中）不会收到这两个参数。
- **逐工具提示**：17 个工具各有一条具体操作提示（前提/输入、重点看什么、结果边界）；时间轴旁明确标出当前工具「将使用此区间」「支持时间窗 · 当前未应用」或「不使用时间窗」。
- **验证**：`web/scripts/test-analysis.mjs` 由 5 项增至 8 项（提示 specificity、区间校验/夹取/整段判定、参数注入三条护栏）；`pnpm test` **281 passed / 0 failed**，`pnpm check` 0 error / 7 既有 warning，`pnpm lint` / `pnpm format:check` 通过。未做真机写入：本功能全程只读，不改变导出的参数文本与确认流程。

---

## 39. 14 个原生分析工具接入 MCP（2026-12-15）

把「日志分析→工具」页的 14 个已上线分析工具，作为独立 MCP 工具对外暴露给 Claude Code / Codex / Cursor 等 agent（按用户选择：逐个独立，不合并成单一 `log.analyze`）：

- **工具面**：新增 14 个 `analysis.<id>`（一期 6 + 二期 8），与基础 15 个合计 **29 个工具**；全部归 `read` 级（只读、不写飞控）。每项 description 复用工具页的具体提示（前提/看什么/边界），inputSchema 写明 `path` 与 `params` 关键字段。原「24 个上限」上调到 38 并在契约记录决策。
- **判据单点**：`crates/agent/src/analysis.rs` 只做机械三件事——解析 `path`→`Arc<LogFile>`、造不取消的 `Ctl` 并收集 stages、把 `ToolError::code()` 原样映射成结构化错误；算法与错误码仍在 `logtools` 一处，未复制。`log_finder` 走 `run_log_finder`、扫后端 `--log-dir`、不接受客户端路径。
- **契约**：新建 `proto/agent.md`（传输/鉴权、分级、14 工具参数表、错误码、审计、安全边界）；`docs/AGENT-MCP.md` 落地状态更新到第 1/4/6 项、数量锚点 15→29、probe 预期改为 20/29；`scripts/mcp-probe.mjs` 增加 14 个调用用例。
- **验证**：`cargo test -p logtools -p agent` 全过（agent 22 项，含工具数=29、14 工具均在 tools/list 且有 schema/描述、未知名/坏参数/缺日志/纯参数工具四类）；`cargo clippy -p agent --all-targets -D warnings`、`cargo fmt --check`、`check-doc-counts`、`check-proto-types` 均通过。stdio 端到端实测 magfit/hardware_report/pid_review 成功（返回 data + stages + elapsed_ms），越界时间窗回 `bad_params`。HTTP probe 20/29 无错：基础 4 个是 `FileBackend` 预期不支持，分析 5 个是样本日志缺 GYR/ARSP/SIDD 或需用户提供几何/推力表——均回结构化 code + 中文原因，属判据生效。
- **未做**：gcsd 内嵌 Backend 仍未落地，故 MCP 此刻只能读日志、不能读实时遥测或控制真机；分析工具全只读，参数导出/围栏/参数文本只生成文本，不上传、不下发。

---

## 40. MCP 对外服务：三端接入配置（2026-12-15）

在 §39 已接入 14 个分析工具之上，补齐「外部 agent 怎么连进来」的交付物（按用户选择：只出接入配置，不实际启动服务、不发布公网）：

- **选型依据**：实测 `agentd` 的 HTTP 是极简实现——`POST /mcp` 一请求一 JSON 回包（带 `Accept: text/event-stream` 仍回 JSON）、`GET /mcp` 回 404（无 SSE 通道）、无 id 通知回 `{}`、协议固定 `2024-11-05`；与标准 Streamable HTTP 客户端存在握手差异。因此 **stdio 定为默认形态**（客户端拉起、无需鉴权、三端全支持），HTTP 仅作跨机备选并在文档明确「接不上就换 stdio，不要调客户端参数」。
- **交付物**：新建 `docs/MCP-CLIENT-SETUP.md`（形态选择表、6 个启动参数语义、对外强制 token 与连接上限约束、Claude Code / Codex CLI / Cursor 三端 stdio+HTTP 两套配置、验证命令、8 条排障）；`docs/mcp-client-examples/` 下三份可直接复制的 stdio 配置模板（`claude-code.mcp.json` / `codex.toml` / `cursor.mcp.json`）。token 一律走客户端的环境变量引用，不写进可入库配置。
- **鉴权口径对齐**：本服务要的是 `x-gcs-token` 头而非 Bearer，文档逐端写清——Claude Code 用 `headers: {"x-gcs-token":"${RGCS_AGENT_TOKEN}"}`、Cursor 用 `${env:RGCS_AGENT_TOKEN}` 插值、Codex 必须用 `env_http_headers` 映射头名到环境变量名并明确**不能**用 `bearer_token_env_var`（会发错头）。
- **验证**：两份 JSON 用 Node 解析、TOML 用 python tomllib 解析，均通过且参数形状正确（command + 5 个 args）；按配置原样以 `target/release/agentd.exe --stdio --log … --params-from …` 拉起，`tools/list` 返回 29 个工具、其中 14 个 `analysis.*`、每个都有 description 与 inputSchema。HTTP 侧实测无 token 回 401、带 token 回正确 initialize、`GET /mcp` 回 404、通知回 `{}` —— 与文档选型依据一致。

---

## 41. 修复 BLE 连上但拉不到参数（2026-12-15，真机 T10）

用户报障：Windows 安装版用蓝牙 `btle:T10_894` 连接，遥测正常但参数一条都拉不到。

- **定位**：起独立 gcsd（`RUST_LOG=info,transport=debug`）连同一设备抓日志——链路 connected、6 秒 99 帧遥测、`hb_age≈0.35`，但 `params.progress` 为 `fetching/retrying`、`received=0`，`vehicle.info` 同样不可用（AUTOPILOT_VERSION 无应答）。dump 全部 BLE 特征后发现设备是 Microchip BM70 透传服务；原代码按"第一个可写 + 第一个可通知"退化，写选中了配置特征 `...6daa...` 而非透传 RX `...8841...`。写调用返回成功但数据进配置通道，飞控永远收不到 PARAM_REQUEST_LIST。详见 `docs/PITFALLS.md` F27。
- **修复**（`crates/transport/src/ble.rs`）：① 新增 Microchip BM70/BM71/RN4870 透传服务识别，`select_transport_chars()` 按 NUS→HM-10→Microchip→通用退化 排序，写选 `8841`、收选 `1e4d`；② `write_type_for()` 按属性选 WriteType（有 WRITE 用 WithResponse）；③ `poll_write` 队列满时用 `AtomicWaker` 正确注册唤醒（原来返回 Pending 却不注册 = 永久死锁）；④ 整帧入队、写任务内部切片，避免半帧被 CRC 丢弃。
- **真机验证**：修复前 `received=0 / total=0`；修复后 `参数拉取结束 received=1062 total=1062 elapsed_ms=10204`，WS `params.progress {stage:"done", received:1062, total:1062}`、`params.coverage {fw_count:1062, matched:1062, ratio:1}`（覆盖率 100%，无缺失参数）。写特征日志确认选中 `49535343-8841-43f4-a8d4-ecbe34729bb3`。
- **回归**：新增 4 个 BLE 单测（BM70 选对透传特征、write_type 按属性、NUS/HM-10 不回归、无透传特征报错）；`cargo test -p transport` 13/13 通过；`cargo clippy -p transport -p gcsd --all-targets -D warnings` 与 `cargo fmt --check` 通过。
- **交付**：需重新安装/替换 `gcsd` 二进制才对安装版生效（源码改动已就绪）。

---

## 42. PX4 飞行回顾原生实现与 QGC Logs 只读接入（v0.4.0 后新增，2026-12-15）

按用户按钮确认的方案（单工具、完整首版、QGC Logs 只读、本地 pyulog 参考不上传、复用时间区间+JSON）落地；**不内嵌/不代理 logs.px4.io，不向外部上传任何日志**。设计/口径见 NATIVE-ANALYSIS §3.2.1、§7.6、§9；协议见 `proto/analysis.md` §3.2、`proto/log.md`、`proto/agent.md`。

### 42.1 交付

- **`crates/logtools/src/px4_review.rs`**：Rust 原生 PX4 ULog 飞行回顾（约 180KB；11 个模块内单测）；`logtools::run("px4_review")` 经 `require_ulog`（非 `.ulg` → `not_ulog`）。
- **`crates/logtools/tests/px4_review_golden.rs` + `fixtures/px4_review/`**：10 个测试；3 份真实 ULog（`sample.ulg` 旧固件、`px4-log40.ulg` 新固件无 GPS、`px4-log11.ulg` 带 GPS；共 12.7MB）+ `golden.json`（7.78MB，9 cases）+ `reference.py`（pyulog 独立参考）+ README；整段/时间窗/错误参数/not_ulog/no_log/取消/抽稀/非有限/旧新固件/模式/failsafe。
- **`web/src/studio/panels/analysis/Px4ReviewView.svelte`**：原生视图（总览卡片、自动检查、模式、事件、10 组 AnalysisChart、缺数据提示、复制/下载 JSON、PX4 日志只读选择器）；已注册进 `AnalysisToolView`，目录加入 `px4_review`（日志复盘第 2 位），`ULOG_REQUIRED` 提示：DataFlash 工具遇 `.ulg` 会指路到 PX4 飞行回顾；`TIME_WINDOW_TOOLS` 加入 `px4_review`。
- **QGC Logs 只读**：`crates/server/src/log_ws.rs`（自动识别 `RGCS_QGC_LOG_DIR` / `%USERPROFILE%\Documents\QGroundControl\Logs` / `$HOME/Documents/QGroundControl/Logs`；`list_qgc` 只列 `.ulg`、mtime 毫秒降序 ≤500；`open_qgc` 纯文件名+`.ulg`+普通文件校验、只读解析、`log.opened` + `source:"qgc"`；不复制/不移动/不删除/不改原文件）；`crates/server/src/lib.rs` 接线 `log.qgc.list` / `log.qgc.open`；`web/src/studio/logFeed.ts` 新增 `logState.qgc`、`requestQgcList()`、`openQgcLog(name)` 与 `log.qgc.list` 帧处理；`web/scripts/test-qgc-feed.mjs` 11 例。
- **工具页交互**：PX4 日志下拉选 `.ulg` 后保持在「工具」页并自动重跑（`LogPanel` 仅在非 analysis 页签才自动切「消息」）；导出文件名去 `.ulg`（`PX4Review_px4-log11.json`）；`battery.cells=0` 显示“串数未知”。
- **MCP**：新增 `analysis.px4_review`（`crates/agent/src/{analysis,lib,mcp,tools}.rs`、`scripts/mcp-probe.mjs`）；分析工具 14→15、总工具 29→30；`proto/agent.md` / `docs/AGENT-MCP.md` 同步。
- **不改分档/面板**：面板仍 **12 / 41 / 50**；预设当时 21（§44 新增「PX4 日志回顾」后为 **22**）；工具页 **18 项**（已上线 **15** / 规划中 3）。

### 42.2 验证（2026-12-15 实测）

| 项 | 结果 |
|---|---|
| Rust workspace 全量 | **972 passed / 0 failed / 2 ignored**（v0.4.0 的 941 → +31：logtools lib +11、px4 golden +10、server QGC +10；agent 仍 22） |
| `cargo test -p logtools` | 243 passed（lib 152 + 集成 91；其中 px4 lib 11 + golden 10）；`cargo test -p server` 184 + 3 perf；`cargo test -p agent` 22 |
| clippy / fmt | `cargo clippy -p logtools -p server -p agent --all-targets -- -D warnings` 0 告警；`cargo fmt --all -- --check` 通过 |
| 前端 | `pnpm test` **294 passed / 0 failed**（281 → +13：`test-qgc-feed.mjs` 12 项 + `test-analysis` 8→9 项；已更新为 18 工具/15 已上线并新增按日志类型匹配断言）；`pnpm check` 0 errors（7 既有 warning）；eslint/prettier/build 通过 |
| 契约 | `check-doc-counts`（面板 50、defs 19、预设 22，见 §44）、`check-proto-types`（忽略工具/错误码表的误报后）等全部通过 |
| **独立 pyulog 审计**（`.tmp/px4_review_audit.md`） | 自写 pyulog 参考 vs Rust 实际：3 仓库日志整段 + 4 时间窗 + 8 额外 PX4 日志 + 16 边界/参数用例的 summary 全字段/modes/events/12 checks severity/10 charts 每个采样点/抽稀下标/labels/unit/null 列 **0 差异**；golden vs 参考 vs 实际三方 0 差异；13 份唯一 QGC + 3 仓库日志无 panic/NaN/Infinity |
| 真实界面 E2E（Edge headless + 真实 gcsd + PX4 日志，30 PASS/0 FAIL） | QGC log_40（2026-12-02）自动完成 ~0.7–0.9s，15 卡/12 检查/15 canvas，模式 `OFFBOARD #14 → AUTO_LAND #18 → POSCTL #2`；2025 `log_16`（GPS 23–26 颗、eph≤0.67、fix 3·3D）切换自动重跑、18 canvas；`sample.ulg` 旧固件 9 canvas + 缺 battery/GPS/RC 提示；`px4-log11.ulg` 全段 + 时间框选 11.79–21.90s→结果 1446.23–1456.33s（62.4→10.1s，12 检查/18 canvas）；`.bin` 正确提示非 ULog；QGC 选择后留工具页；下载名 `PX4Review_px4-log11.json`；无 console error |

### 42.3 关键口径/审计修正

- **modes 三套枚举分源**：`commander_state.main_state` → commander 表；`vehicle_status.nav_state` 含 `nav_state_timestamp`（PX4 1.14+）→ 新表（14 OFFBOARD、18 AUTO_LAND、15 STAB、10 ACRO…）；否则旧表；修复旧表把 log40 映射成 AUTO_PRECLAND/EXTERNAL2 的错。
- **failsafe**：只以 `vehicle_status.failsafe`（+`failsafe_and_user_took_over`）非零为准；仅字段缺失时才回退 `failsafe_flags` 并排除 `mode_req_*`、`auto_mission_missing`、`offboard_control_signal_lost`、`global/home_position_invalid*`；否则几乎全部真实飞行误报。真实日志仅 log_48 触发 warn。
- **NaN 通道**：`actuator_motors.control[4..]` 常为 NaN；只计有任意有限 |v|>0.001 的通道（log40/log11→4），全部统计先滤非有限；`sample.ulg` 回退 `actuator_outputs` → PWM µs、8 通道全 0。
- **时间/数值**：时间用 `lf.time_range_us()/1e6`（非 pyulog start_timestamp）；`alt=-z`、`vz_up=-vz`；`cells=0` 表示 `voltage_cell_v` 全 0（未知）；`serde_json` 默认解析 1 ULP 往返差 → golden round-trip 改容差比较（不改输出）；clippy 18 条清零、fmt、补 11 个 lib 单测与 README。
- **未验证/限制**：无 GPS 地图/OSD 叠加、无 FFT/PSD/热力图/参数对比/多窗口/PDF 报告/上传；检查阈值属 RGCS 启发式、不替代试飞；仅 `.ulg`；旧固件/回退路径（旧 nav 表、failsafe_flags 回退、manual_control_setpoint 回退、events>50）主要靠合成单测；QGC 49 份日志抽查 13 份；参考为源码级 + 本地 pyulog（未起 Flight Review 服务、未上传 logs.px4.io）；`golden.json` 7.78MB 较大。

---

## 43. 面板接入 + PX4/AP 日志类型自动匹配（2026-12-15，用户追加）

用户要求：「肯定接入面板啊，自动区分匹配日志类型给 px4 和 ap 固件日志」。在 §42 基础上追加：

### 43.1 行为

> **界面命名（本次同步）**：用户要求「QGC 日志应该叫 px4 日志」。所有用户可见文案统一叫 **PX4 日志**（`PX4 日志（只读）`、`PX4 日志选择器/下拉`、`PX4 日志目录` 等）；实际目录仍是 `QGroundControl/Logs`（`RGCS_QGC_LOG_DIR`），WS 命令/字段仍是 `log.qgc.list/open`、`source:"qgc"`，技术标识不改。原「QGC 日志」仅保留在历史技术说明与协议标识中。

- **文件页接入 QGC Logs 只读来源**：`文件` 页签顶部 `RGCS 日志 | PX4 日志（只读）` 切换；PX4 日志列表只读列出本机 `QGroundControl/Logs` 的 **49 `.ulg` + 2 `.bin` = 51** 个日志（mtime 毫秒降序），名称/大小/日期 + 类型徽标（`.ulg`→PX4 ULog、`.bin`→ArduPilot DataFlash；打开后以服务端魔数解析的 `kind` 为准）；只读说明、刷新、空/缺失/错误态；**无勾选/删除/清理**；不复制/不移动/不修改原文件（E2E 校验 51 文件 sha256/size/mtime 前后一致）。QGC `log.qgc.list`/`log.qgc.open` 扩展为 `.ulg`+`.bin`（`.tlog`/`.px4`/大写扩展名仍拒绝，`.bin` 走 `parse_any_file` → `kind=dataflash`/`autopilot=ArduPilot`）。
- **「分析」主视图按日志类型自动匹配**：`showAnalysis` 时 `kind==='ulog'` → 渲染原生 **PX4 飞行回顾**（`Px4ReviewView`）；`kind==='dataflash'`（及 tlog 等）→ 现有 **ArduPilot 飞行概要**（`.an`）。「分析」按钮 title 自动变成「PX4 飞行回顾…」或「飞行概要…」。
- **打开文件后自动显示匹配分析**：从文件页 RGCS 列表或 PX4 日志列表点击打开，保持在「文件」页并自动显示匹配分析（`.ulg` → PX4 回顾自动运行；`.bin` → AP 飞行概要 `log.analysis`），不再需要手动切页/点分析；打开失败清除待显示标记；工具页 PX4 日志下拉/恢复日志等其它路径原行为保持。
- **工具页按日志类型自动筛选 + 自动选中**：`toolsForLogKind`（`analysisCatalog.ts`）——`ulog` → 仅「PX4 飞行回顾」1 项，自动选中并自动出结果；`dataflash` → 17 个 AP 工具（隐藏仅支持 `.ulg` 的 PX4 飞行回顾；已上线 14/规划中 3），自动选中/回退到上次 AP 工具（默认 MAGFit；若当前是 PX4 回顾则回退上次 AP 工具，并写回配置）；tlog/无日志 → 全部 18 项。状态行显示「当前日志：PX4 ULog · 已匹配 1 个工具」/「当前日志：ArduPilot DataFlash · 已匹配 17 个工具」/「未打开日志 · 显示全部 18 个工具」。切换日志类型自动切换工具选择。
- **Px4ReviewView 自带 PX4 日志下拉**：仅列 `.ulg`（49 项，计数含「另有 2 个 .bin」），提示完整 PX4 日志列表（含 AP `.bin`）见「文件」页 → PX4 日志；工具页下拉选 QGC `.ulg` 仍留工具页并自动重跑。

### 43.2 验证（最终，2026-12-15）

| 项 | 结果 |
|---|---|
| Rust workspace 全量 | **972 passed / 0 failed / 2 ignored**（server 184 + 3 perf；logtools 243；agent 22；clippy/fmt 通过；CI 待/已随提交验证） |
| 前端 | `pnpm test` **294 passed / 0 failed**（`test-qgc-feed` 12 + `test-analysis` 9）；`pnpm check` 0 errors / 7 既有 warning；eslint/prettier/build 通过 |
| 真实 E2E `.tmp/px4-panel-e2e.mjs` | **44 PASS / 0 FAIL**（真实 gcsd + web/dist + 真实 QGC 目录 49 ulg+2 bin，全新 profile）：QGC 来源 51 行（49+2 徽标/日期/大小/只读/无勾选）；点 QGC `.ulg` 留文件页自动 PX4 回顾（12 检查/15 卡/18 canvas/GPS 23–26）；点 QGC 两份 `.bin` 自动 AP 飞行概要（ArduPlane V4.7.0-dev，5 卡，无 `.pxv`）；RGCS `.bin` 自动 AP 概要、`px4-log11.ulg` 自动 PX4 回顾；分析按钮开/关/再开；工具页 ulog→1 项 PX4 自动选中/出结果、bin→17 项无 PX4 自动 MAGFit、选 PID 审查→切 ulg→切回 bin 自动回退 PID 审查；QGC 51 文件 sha256/size/mtime 不变；无 console error |
| 真实 E2E `.tmp/px4-panel-binsonly-e2e.mjs` | **16 PASS / 0 FAIL**（`RGCS_QGC_LOG_DIR` 仅含 2 个 `.bin` 临时目录）：未打开日志 18 项/默认 MAGFit/状态「未打开日志 · 显示全部 18 个工具」；PX4 下拉禁用并提示「没有 .ulg 文件（仅 .bin）」；文件页 QGC 2 条 `.bin` 自动 AP 概要；config 写回（`px4_review` ↔ `magfit`） |
| QGC 真实 WS 冒烟 | 15/15：list 51（49+2，无 `.px4`/`.tlog`）；打开 `2026-06-19 18-25-34.bin` → kind=dataflash/autopilot=ArduPilot（74736 记录/179 格式/66 类），原文件不变；`.tlog`/`.px4` → bad_request；`../` → forbidden；缺失 → not_found |

### 43.3 限制/未做

- QGC 只读列表只认小写 `.ulg`/`.bin`（QGC 的 `.tlog` 在 Telemetry 目录，本版未接；`.px4` 固件不列）；只读列表不提供删除/清理/导入。
- 自动匹配以服务端解析出的 `kind` 为准；PX4 日志列表徽标暂按扩展名显示（`.ulg`→PX4、`.bin`→AP），若扩展名与内容不符，打开后主区/工具页按实际 kind 匹配。
- 非目标：仍不做 FFT/PSD/地图/PDF/上传；AP「分析」主视图沿用现有飞行概要（未新增 AP Flight Review 式独立回顾）；PX4 日志 49/51 只读抽查与 E2E 覆盖主要样本，其余同样字段逻辑。

---

## 44. 界面命名统一「PX4 日志」+ 面板预设「PX4 日志回顾」（2026-12-15 用户追加）

用户要求：「QGC 日志应该叫 px4 日志」「做好面板预设」。

### 44.1 命名

- 所有**用户可见文案**统一为 **PX4 日志**：文件页来源按钮 `PX4 日志（只读）`、Px4ReviewView 下拉/目录/错误/空态/提示、工具提示、server `log.qgc.*` 错误文案（「PX4 日志目录（QGroundControl/Logs）…」）、目录/列表/只读脚注等；`catalog` 里「上方「PX4 日志」选择本机 QGroundControl/Logs 里的 .ulg」。
- **技术标识不改**：实际目录仍是 `%USERPROFILE%\Documents\QGroundControl\Logs`（`RGCS_QGC_LOG_DIR` 覆盖），WS 仍是 `log.qgc.list` / `log.qgc.open`、`log.opened.source:"qgc"`、前端 `logState.qgc` / `requestQgcList` / `openQgcLog`、CSS 类 `qgc*`。界面简称 PX4 日志；列表含 `.ulg`（PX4 ULog）+ `.bin`（ArduPilot DataFlash），仍按类型自动匹配。
- 文档同步：README/SUMMARY/STUDIO/DEVELOPMENT/GAP-MP-QGC/MP-PLUGINS-COMPARISON/ACCEPTANCE/NATIVE-ANALYSIS/PITFALLS（F29 命名条）；`proto/log.md` 标题/说明注明「界面统一称 PX4 日志」。

### 44.2 预设「PX4 日志回顾」（第 22 套）

- `web/src/studio/presets.ts` 新增 `id:'px4-log'` / `name:'PX4 日志回顾'` / group `规划与数据`（放在「日志分析」前）；原 21 套（含「日志分析」：log + map + plot，默认 RGCS 来源）保持不变。
- 布局：`row([0.6,0.4], [panel('log', {fileSource:'qgc', analysisTool:'px4_review'}), panel('plot', plotSeries(120))])` → 导出的一屏网格为 **log | plot 两列**；不摆地图：QGC 目录 2026 的 PX4 日志大多没有 GPS topic，空地图占地方；需要看航迹切「日志分析」预设（log + map + plot）。
- `LogPanel` 支持从 `config.fileSource` 读初值（`untrack`；`'qgc'` → `PX4 日志（只读）`来源，否则 `rgcs`）；`analysisTool` 初值沿用 config（预设传 `px4_review`）；挂载即拉 QGC/PX4 列表。选「PX4 日志回顾」预设后直接是 PX4 日志（只读）51 行列表（无需再点来源），点 `.ulg` → 自动 PX4 飞行回顾、点 `.bin` → 自动 AP 飞行概要；「日志分析」预设仍默认 RGCS 来源。
- 计数：**预设 21 → 22 套**；面板仍 50（12/41/50）、工具 18/15/3 不变；`check-doc-counts` 通过（预设 22，14 处）；`test-edition` 12/12（21→22）；`test-presets` 108→**114/114**（新增 PX4 日志回顾专项断言）；前端 `pnpm test` 仍 **294 passed**（预设脚本非 node:test 子测试）。
- 文档：README（22 套预设/列表/当前能力）、SUMMARY、STUDIO 预设表、DEVELOPMENT、GAP-MP-QGC、MP-PLUGINS-COMPARISON、NATIVE-ANALYSIS §7.8；ACCEPTANCE 本 §44。

### 44.3 E2E（真实 gcsd + web/dist + 真实 QGC 目录；改名/预设后）

- `.tmp/px4-panel-e2e.mjs`：**54 PASS / 0 FAIL**（含 6 条预设断言）：改名后按钮 `PX4 日志（只读）`；QGC 51 行（49 `.ulg`+2 `.bin`）；QGC `.ulg`→自动 PX4 回顾；QGC 两份 `.bin`→自动 AP 概要；RGCS `.bin`/`.ulg` 自动匹配；工具页 1↔17 项/回退；关闭/再开分析；预设 `px4-log` 下日志面板直接是 PX4 日志来源并可自动回顾；QGC 51 文件 sha256/size/mtime 不变；无 console error。
- `.tmp/px4-panel-preset-e2e.mjs`：**8 PASS / 0 FAIL**（全新 profile、无日志）：切「PX4 日志回顾」→ 文件页来源= `PX4 日志（只读）`、51 行；点 QGC `.ulg` 自动 PX4 回顾、点 `.bin` 自动 AP 概要；关日志切「日志分析」→ 默认 RGCS 来源。
- `.tmp/px4-panel-binsonly-e2e.mjs`：**18 PASS / 0 FAIL**（`RGCS_QGC_LOG_DIR` 仅 2 `.bin` 目录）：PX4 下拉禁用提示、文件页 2 条 `.bin` 自动 AP 概要、config 写回、未打开日志 18 项。
- 静态：`pnpm check` 0 errors / 7 既有 warning；eslint 0；prettier OK；build OK；`pnpm test` 294 passed；预设 114/114；edition 12/12；`check-doc-counts` 预设 22 通过；Rust 侧未改逻辑（server 错误文案更新，见最终全量门禁）。

---

## 45. 图表单独放大（弹层 + 缩放 + PX4 按视口高分辨率）+ 侧栏裁剪修复（2026-12-15，/grill-me 逐题确认）

### 45.1 用户确认（7 问 + 最终确认，全部按推荐/用户选择）

1. 每张图表右上角放大按钮 ⤢ → **全应用视口遮罩弹层**（约 92vw×86vh）；**不做上一张/下一张**；Esc / × / 点遮罩关闭。
2. **共用 AnalysisChart 一起升级**：PX4 飞行回顾 18 张图 + 所有使用它的 AP 分析工具（11 个视图 61 处）都获得单图放大；AP 工具原图/原逻辑不变。
3. 交互照「日志分析」大曲线 Plot：左键拖拽框选放大、右键/Shift/中键拖拽平移、滚轮以指针为中心缩放、双击复位、触屏单指平移/双指缩放；Y 按当前可见 x 自动适配；鼠标悬浮读数（x + 各序列值）与十字线/数据点；手势提示 + 复位按钮 + 当前 x 范围。
4. **PX4 高分辨率**：缩放/平移/框选释放后防抖 ~220ms，对当前可见时间区间调用同一 `px4_review`（`time_start_s/time_end_s` 夹当前主分析窗口，`max_points=2000`）取高分辨率曲线，**只替换弹层该图**；主界面总览/检查/原分析窗口/主作业不变；复位回主数据；失败保留本地缩放并提示；迟到结果/取消丢弃。
5. 高分辨率只给 PX4 回顾；AP 工具弹层用已加载数据本地缩放（不重跑各自算法）。
6. 顺手修侧栏裁剪（截图里「工具」页签被右侧滚动条截掉）。「图标」确认为图表右上角放大按钮 ⤢。

### 45.2 实现

- **`AnalysisChart.svelte`**（8.3KB→~42KB；主图 draw/原有范围/尺寸逻辑保持，仅新增）：`button.chart-expand`（仅 hasData；绝对定位在 `.chead` 右上、预留 23px）；`.chart-modal`（`role=dialog aria-modal=true`，backdrop+panel、`.chart-modal-title/legend/plot/canvas/hint/close/reset`、`.chart-range`、`.chart-zoom-status`、`.chart-tip`）；新增 props `label`（弹层标题）、`loadRange`、`onmodalclose`、`onreset`；`series` 变化自动关弹层。状态文案：`本地缩放` / `正在获取高分辨率…` / `高分辨率 · N 点` / `高分辨率获取失败，已保留本地缩放`。
- **`chartZoom.ts`**（纯函数）+ **`test-chart-zoom.mjs`**（33 个 Node 单测，已加入 `web/package.json` test 脚本）：`toDomainX/fromDomainX/dataDomain/narrowDomain/minSpanFor/isFullRange/clampDomain/zoomAround/panBy/pixelToDomain/domainToPixel/boxSelectionToRange/nearestSampleIndex/visibleYRange/formatValue/formatTick/trimZeros/formatReadout/formatRange`；xLog 图在 log10 域缩放/平移/框选（读数仍 Hz）；选择框阈值 5px；Y 用可见点 min/max+6% padding（显式 yMin/yMax 作为硬边界，与主图一致）。
- **`analysisFeed.svelte.ts`** 新增辅助请求：`runAuxAnalysis(tool, params) -> {reqId, promise}`、`cancelAuxAnalysis(reqId)`、`AuxAnalysisError`、`AuxAnalysisHandle`。独立 `aux-<tool>-…` reqId + 独立 job 进 `analysisState.jobs`；**绝不改 `current[tool]`、不取消主作业**；显式 params 原样发送（不套全局时间框选 `mergeTimeWindowParams`）；result/error 更新 job 后 resolve/reject；断线 reject `disconnected`；取消 reject `cancelled`；reset 清理；已结束 aux job 仅保留最近 1 个；主流程行为不变。
- **`Px4ReviewView.svelte`**：18 张图 series builder 抽成纯函数（主界面用主 `data.charts`，弹层高分辨率用 aux `data.charts` 同一 builder）；`CHART_LABELS` 18 个中文标题（姿态：实测 vs 设定 / 高度 / 垂速 / 速度 / 电池电压 / 电流 / 功率 / 剩余电量 / 已消耗电量 / 执行器 / accel / gyro / EKF 创新比 / GPS 卫星 / 精度 / fix_type / RC 通道 / RSSI / CPU·RAM）；`LOAD_RANGE` 18 个稳定回调 → `loadAuxRange` 夹主分析窗口 → `runAuxAnalysis('px4_review',{time_start_s,time_end_s,max_points:2000})` → 同 builder 取 series，返回 aux `window.start_s/end_s`；新请求 cancel 旧 aux；弹层关闭/复位/主 `data` 变化（重跑/切日志/时间窗）取消并关闭/复位；只影响弹层。
- **`LogPanel.svelte`**（仅侧栏 CSS，25 行）：`.tabs { gap:1px; min-width:0; flex-wrap:nowrap }`、`.tab { flex:1 1 0; min-width:0; box-sizing:border-box; padding:1px 2px; text-align:center }`（原 `flex:1 1 auto` 内容合计 240px > 224px 内容宽，最后一个「工具」被挤出）；`.srctabs` 可换行、`.srctab { flex:1 0 auto; padding:2px 3px }`。实测 1440×900 / 1280×800 / 896×414：`tabs.scrollWidth=clientWidth=224`、5 页签各 43px、最后右缘 229<231；来源两按钮 79/122 完整；`.side` 无横向溢出。

### 45.3 验证（最终，2026-12-15）

| 项 | 结果 |
|---|---|
| 前端 `pnpm test` | **327 passed / 0 failed**（294 基线 + 33 `test-chart-zoom.mjs`；无 skip/todo；~47s） |
| `test-presets` / `test-edition` | 114/114；12/12（预设 22 套） |
| `pnpm check` / lint / format / build | 0 errors / 7 既有 warning（3 文件既有）；eslint 0；prettier OK；build OK |
| Rust workspace / clippy / fmt | **972 passed / 0 failed / 2 ignored**；`clippy -p logtools -p server -p agent --all-targets -D warnings` 0；`cargo fmt --all --check` 通过（后端逻辑未改） |
| **真实 E2E `.tmp/px4-chart-zoom-e2e.mjs`**（真实 gcsd+dist+QGC log_16；41 PASS/0 FAIL） | 18 个 `.chart-expand`、18 个弹层标题唯一=label、dialog/aria-modal/body 锁、×/Esc/点遮罩关；accel 图滚轮 121.29–209.17→142–186.99，状态 本地缩放→正在获取高分辨率…→**高分辨率 · 6000 点**，aux params `{time_start_s:141.997,time_end_s:186.995,max_points:2000}`，aux vibration.t_s=2000 > 主图全段 1600；右键/Shift 平移、双击/按钮复位、左键框选 152.07–176.67（aux 2000）、悬浮 `.chart-tip` x=163.72 / accel X -1.811 / Y -1.242 / Z -8.795；**主界面全程 mainSnap 深比较不变**（15 卡/12 检查/summary/区间/18 主图 canvas/path/runbar；主 WS 请求/结果各 1 次、payload sha256 不变；aux 全 `aux-` 前缀/2000/显式区间；无主 cancel/error）；滚轮后 <220ms 关闭不发 aux；aux 在途点复位发 cancel 给 aux 且无迟到高分辨率；弹层开着点重新分析→自动关弹层、body 恢复、主结果 1→2 仍 18 图/12 检查；AP 工具（RGCS .bin→流统计 2 图）弹层滚轮/框选/复位纯本地、0 个 log.analyze/cancel 帧；无 console error。 |
| **独立 harness `.tmp/chart-zoom-e2e.mjs`**（Vite mock + Edge 真实鼠标/滚轮/键盘/触摸；**63 PASS/0 FAIL**） | 弹层 92vw×86vh、滚轮锚点、反向框选、右键/Shift/中键平移、双击/按钮复位、悬浮读数格式化、xLog（10 Hz 处 tip≈9.998）、AP 本地缩放、触屏 pinch+单指平移、loadRange 成功(2000 点)/reject/null/slow 迟到丢弃/再次操作 invalidate/重开/卸载/缩回全范围、onmodalclose/onreset、series 变化自动关、主图 canvas 打开前/手势后/复位/失败后 `toDataURL` 完全一致；无 console error。 |
| 辅助请求 harness `.tmp/px4-aux-test.mjs`（view 代理） | 26 PASS/0 FAIL：不改 current/主 job；主 result 不 settle aux；cancel/断线/无连接/reset/迟到忽略/清理/主 cancel 隔离。 |
| 回归 E2E | `px4-panel-e2e` 54 PASS、`px4-panel-preset-e2e` 8 PASS、`px4-panel-binsonly-e2e` 18 PASS（+ 真实图表 41 + harness 63 = **184 PASS/0 FAIL** 本轮复跑；无 console error） |
| 截屏/记录 | `.tmp/px4-chart-zoom-test/`（01–06 png、chart-zoom-e2e.log、SUMMARY.md）、`.tmp/chart-zoom-test/`（01–07 png、SUMMARY.md）、`.tmp/lead-*-e2e.log` |

### 45.4 限制/说明

- 高分辨率仅 PX4 回顾（后端仍只复用 `px4_review`，无新增协议/命令；aux 会完整算一次 px4_review 的 summary/checks 但只取 charts，约 0.1–0.5s/次；防抖 220ms）；AP 工具弹层本地缩放已加载 ≤1600 点，不重跑各自算法（频率/参数轴本地缩放，xLog 在 log10 域）。
- 弹层初始范围 = 该图数据域（若主图有 xMin/xMax 则收窄到该区间；PX4=主分析窗口）；复位回此范围；弹层不做上一张/下一张；不改主界面分析窗口；不新增面板/预设/工具（仍 50 面板/22 预设/18 工具）。
- 触屏手势在 Edge headless 的 Pointer Events 合成下验证；未在真实 Android 设备触摸复测；高分辨率真实失败路径（后端 error/空数据）由 mock harness 覆盖；真实 E2E 未人为制造后端故障。
- 版本：本轮作为本地预览 **v0.4.2** 重打 Windows Extended 安装包并覆盖安装（git tag/GitHub Release 未发）；Android 未重打。

---

## 46. 日志按固件分类 + 列表移除/磁盘删除 + 导入自动识别打开 + 消息关闭分析 + 高缩放下拉修复（2026-12-16，用户追加）

> 本节取代 §42–§45 中「QGC/PX4 只读来源」与「RGCS 日志 | PX4 日志（只读）」来源切换的旧行为：用户要求**不要按地面站/来源区分日志**，日志应以固件类型区分成两个列表；列表可移除，也可选择同时删除磁盘文件。

### 46.1 用户确认

- 点击消息的字段 → **自动关闭分析页，回到原有消息视图**（左侧消息列表 + 右侧曲线 + 字段 chip；不新增纯文本原始消息表）。
- 全部日志按**文件内容魔数**自动识别（`dataflash`→ArduPilot、`ulog`→PX4、`tlog`/`mcap`/`unknown`→其它），不靠扩展名/来源；列表显示类型徽标；「导入」成功后自动打开并自动显示匹配分析。
- 文件页改为 **`ArduPilot 日志` / `PX4 日志`** 两个固件列表，**合并**本机日志目录（`--log-dir`）+ `QGroundControl/Logs`；不出现「RGCS 日志」「QGC 日志」「PX4 日志（只读）」文案；tlog/mcap/未识别折叠在下方「其它文件」。
- 删除：勾选后两选项——**仅从列表移除**（本机隐藏，磁盘文件保留，localStorage `rgcs.logHidden.v1`，文件 size/mtime 变了会重新出现；底部「恢复显示」；隐藏当前打开日志会关闭它）或 **同时删除磁盘文件**（不可恢复；app 目录或 QGC 原文件都按此规则；当前打开被服务端拒绝，先关闭再删；部分失败显示原因）。
- 「导入」= 把外部文件复制进本机日志目录；成功后自动刷新、切到对应固件页签、自动打开并显示匹配的 PX4 回顾 / AP 概要。
- 附带修复：**UI 缩放 >100% 时预设下拉被截断**（125%/150%/175%/200% 下弹层超出视口底部、看不到最下面「PX4 日志回顾/日志分析」）。

### 46.2 实现

- **服务端**（`crates/server/src/log_ws.rs`、`lib.rs`）：`sniff_kind(path)`（只读头 16 字节；DataFlash `0xA3 0x95` / ULog 魔数 / tlog 第 9 字节 FD|FE / MCAP 魔数 / unknown）；`log.list` entries 增 `kind`（mtime 秒）；`log.qgc.list` entries 增 `kind`（候选 `.ulg/.bin`，mtime 毫秒，伪装扩展名按内容）；`import_file` 成功响应增 `kind`；新增 `delete_qgc_files`（只 QGC 目录内小写 `.ulg/.bin` 普通文件、路径/越权/当前打开保护），`log.delete` 增可选 `source:"qgc"`（响应 `log.deleted` + `source:"qgc"`；app 响应不变）；`log.clean` 仍只清 app 目录。
- **logFeed/decode**：`LogFileInfo.kind`、`QgcLogEntry.kind`、`LogDeletedFrame.source`；`requestQgcDelete(names)` 发 `{type:'log.delete',names,source:'qgc'}`；`log.deleted` 的 source=qgc 额外 `requestQgcList()`；修复 `log.files`/`log.qgc.list` 回包清掉 `log.deleted` 失败摘要的竞态（显式请求才清 error）；`importFile` 行为保持。
- **共享纯逻辑** `web/src/studio/logCatalog.ts`（+ `test-log-catalog.mjs` 4 项）：`buildCatalog(appFiles,qgcEntries)`（kind 决定 `firmware`；app 秒/QGC 毫秒→秒；key=source:name；hiddenKey=source|name|size|ms）、`visibleEntries`、`entriesForFirmware`、`firmwareLabel`/`kindLabel`、`loadHiddenKeys/saveHiddenKeys`。
- **LogPanel**：两个固件页签（`.fwtab[data-fw=ap|px4]`，含数量；默认 px4，`config.firmware` 优先/legacy `fileSource==='qgc'`→px4/`rgcs.logFirmware`；打开日志按实际 kind 自动切）；合并目录 + 隐藏过滤 + 徽标 + 时/大/名排序 + 按日分组 + 当前高亮；`<details class="otherfiles">` 折叠其它文件；`.hiddenbar` 恢复；移除弹层（`.confirm.removebox`）两选项；旧 doDelete/confirmDel 替换；清理只清本机日志目录并在文案说明 QGroundControl/Logs 不受影响；导入自动打开（`pendingAutoAnalysis` + `openFile`）；消息/字段/＋/叠一组/gname/gx/机载/参数均 `showAnalysis=false`；点消息页签自动选首条；轮询不重开分析。
- **Px4ReviewView**：下拉聚合 `buildCatalog` 中 ulog（app + qgc、过滤 hidden），按 source `openFile`/`openQgcLog`；计数「共 N 个 PX4 日志（本机日志目录 + QGroundControl/Logs）」；AP .bin 提示去文件页→ArduPilot 日志；自动运行/取消/高分辨率 aux/导出未变。
- **预设**：`px4-log` config `{firmware:'px4', analysisTool:'px4_review'}`（summary 改为 PX4 日志列表）；`log` config 增 `{firmware:'ap'}`、summary「ArduPilot 日志列表 + 航迹地图 + 大曲线」；test-presets 断言同步。
- **`fancySelect.ts`**：`placePop` 中 `window.innerWidth/innerHeight` 与 `getBoundingClientRect` 同为视觉 px（已乘 CSS zoom），而 `style.left/top/maxHeight`、`scrollHeight` 是布局 px；原代码未除 `uiScale()`，高缩放下允许高度偏大，弹层渲染再乘 zoom 伸出视口底部且无内部滚动条。改为 `vw=innerWidth/s`、`vh=innerHeight/s` 后弹层始终在视口内并可滚动。
- **analysisCatalog**：PX4 工具提示去掉「只读选择…」改为「选择本机日志目录或 QGroundControl/Logs 里的 .ulg」。

### 46.3 验证（本轮，2026-12-16）

| 项 | 结果 |
|---|---|
| 前端 `pnpm test` | **339 passed / 0 failed**（327 基线 + `test-log-catalog` 4 + `test-qgc-feed` 12→20（+8）= 339） |
| `test-presets` / `test-edition` | 114/114；12/12（预设 22 套；px4-log→firmware px4、log→firmware ap） |
| `pnpm check` / lint / format / build | 0 errors / 7 既有 warning（3 文件既有）；eslint 0；prettier OK；build OK |
| 服务端单测 | `cargo test -p server`：**191 passed + 3 perf**（184→191：sniff/list kind/伪装扩展名/import kind/delete_qgc 正常、越权、当前打开拒绝等）；clippy/fmt 通过 |
| **固件列表 E2E** `.tmp/firmware-lists-e2e.mjs`（真实 gcsd+dist+临时 QGC 拷贝，**67 PASS/0 FAIL**） | 无 RGCS/QGC/只读文案；两页签/聚合/徽标/伪装扩展名按内容分类（ULog 内容 `.bin`→PX4；DataFlash 内容 `.ulg`→AP）；其它折叠；排序/分组；仅列表移除（磁盘仍在、localStorage、重载仍隐藏、恢复、隐藏当前→关闭）；同时删磁盘（app 单删/QGC 单删/混选 app+qgc；当前打开被拒显示原因→关闭后再删成功）；导入失败 `.txt` 保留错误；导入 ULog `.bin`→自动切 PX4 + 打开 + PX4 回顾；导入 DataFlash `.ulg`→自动切 AP + 概览；消息关闭分析（PX4 与 AP：自动首条、另一消息、字段 chip、＋、叠一组、gname、gx、参数/机载关闭、工具→分析恢复）；Px4ReviewView 下拉聚合/隐藏过滤/选 app 与 QGC 日志均自动跑；预设默认页签；chart zoom 高分辨率回归；侧栏 1440×950/1280×800/896×414 不裁剪；测后导入文件清理 |
| **高缩放下拉 E2E** `.tmp/zoom-dropdown-e2e.mjs`（真实 gcsd+dist；**17 PASS/0 FAIL**） | UI zoom 1.25/1.5/1.75/2.0：预设下拉打开后 `rect.bottom ≤ innerHeight`、当前选中项可见、可滚到最底且最后一项完整可点、点选项切换成功关闭；无 console error |
| 真实数据安全 | E2E 的删除只作用于 `.tmp` 的 QGC 拷贝与临时 app 日志测试文件；用户真实 `data/logs` 与 `QGroundControl/Logs` 未被测试写入；QGC 原文件仅在用户显式选择「同时删除磁盘文件」时才会删（真实 open 解析仍不改原文件） |

### 46.4 限制/说明

- 「仅从列表移除」是**本机浏览器 localStorage** 隐藏（不是跨设备/服务端同步）；导入到本机日志目录的文件仍占磁盘，可在恢复显示后手动删除，或再次导入同名覆盖。
- 删除 QGC 原文件不可恢复；无回收站。当前打开的文件拒绝删除（先关闭）。混选 app+qgc 且仅一侧失败时两个 `log.deleted` 回包可能后到覆盖先到的错误摘要（单来源失败正常显示；已记录已知项）。
- 非固件日志（tlog/mcap/未识别）折叠在「其它文件」；tlog 暂无固件归属。QGC 目录里 `.px4` 固件/`.tlog` 不列。
- 旧 `.tmp/px4-panel-*.mjs`、`px4-chart-zoom-e2e.mjs` 引用了已删除的来源切换/旧确认，未逐条更新；关键回归由新 `firmware-lists-e2e` 覆盖（下载/参数表/空 QGC 目录等次要流程未重复）。
- 版本：已随 **v0.4.3** 发布（tag `v0.4.3` / GitHub Release 三档安装包 + Android Extended APK + gcsd/web 归档；见 §47、§48）。

---

## 47. MCP P0：参数状态透明 / 危险动作强制确认 / compat.check（2026-12-16，用户优先级 1、2、5）

用户从实测提出 P0/P1/P2 清单，并明确「如果只做三个，我选 1（参数状态透明）、2（危险命令确认）、5（限值兼容检查）」。本轮**只做这三项**并验证；其余（param 快照/diff/回滚、autonomy.status/ROS2 状态、执行器 ACK/电流、analysis 固件过滤）未做、留后续。

### 47.1 P0.1 参数状态透明

- **问题**：首次 `param.get` 返回 found+元数据但无 value，看似成功；实际参数尚未从飞控拉回（received=0, stage=retrying）。
- **实现**：`ParamsHandle` 增 `last_value_at_ms`（publish 每条 PARAM_VALUE 更新；clear_values 归零；reset_for_new_link 保留旧值→可判 stale）+ `last_values_at_ms()`；`Backend` 增 `param_state()` / `request_params()`（默认 + `HubBackend` 实际状态：available/source/stage/received/total/values_count/meta_count/last_updated/last_updated_age_s/complete/fetching/requires_all/fetch_seq/link）。
- `param.get`：顶层 `source(live|meta-only|stale)`、`ready`、`stage`、`received`、`total`、`last_updated`（epoch ms）、`last_updated_age_s`、`complete`、`state`（完整）；每条 `value`（float 或 **null**）+ `value_state(live|stale|meta-only)`。**全 meta-only → isError=true 的 JSON + hint**（先 `param.sync`）；全 missing → isError；stale 有值 → 正常返回但 `ready:false` + warning；混合 → ready:false + warning。**不再静默省略 value**。
- `param.search`：追加状态与每条 `value_state`（有元数据无值也 `value:null`）；非 live 加 warning；原 `source:meta/value-only` 语义移到 `origin`/`meta_source`。
- 新工具 `param.progress`（不阻塞）、`param.sync`（`timeout_s` 默认 15、0.5..=60、`wait` 默认 true；只发参数读取请求，不写飞控）：触发 `request_all()` 后轮询；**成功必须 source=live、received>0、total>0、received>=total、stage=done 且 last_updated 相对触发前进**（拒绝旧完成态秒回）；超时 isError JSON + 当前 state + hint；1.5s 后链路明确 disconnected/offline/idle 提前 `link_not_connected`；`wait:false` 返回 started。

### 47.2 P0.2 危险动作强制确认 + 安全动作 + 审计

- **`guided.goto` / `actuator.test` / `command.send` 在任何自主级别（含 `full`）都必须 `confirm_token`**：删除所有 `dangerous_allowed()` 绕过；`command.send` **所有命令**都要令牌（不再只限 NEEDS_CONFIRM 子集）。`full` 仅保留兼容，不再扩大危险权限；SettingsDock/`settings.rs`/policy 注释同步（full 提示改为不跳过危险确认）。
- **armed 强制检查**：`actuator.test` 与 `command.send` 的 209/241/42424/246 在发令牌前与消费令牌后/发送前**两次**检查 armed=0（TOCTOU：确认窗口内解锁 → 拒绝且令牌已消费、不发送）；`guided.goto` 不要求 disarmed；其它命令（400/176/511 等）不要求 disarmed 但仍要令牌。
- **`actuator.stop_all`**（Read/安全动作；无令牌、不要求 disarmed）：`Hub::submit_actuator` 跟踪最近执行器测试的非 NaN 功能号（去重、上限 64；NaN 停止帧移除）；调用时对活动功能发 `ActuatorTest{function, value:NaN, timeout_s:0}` 停止帧并清空；可选 `functions` 额外指定；返回 `{status:"stop_sent"|"no_active_tests",functions,sent,note}`；无通道 isError；**sent≠物理停转，仍在转请立即断电**。
- **`cancel_command`**（Read/安全动作；无令牌、不要求 disarmed）：`Hub::cancel_epoch/request_cancel_command`；`CommandSender::poll_cancel` + gcsd 100ms 取消 tick：取 pending 广播 `command.error code=cancelled`、迟到 ACK 忽略、清空 `command_rx` 排队命令（逐条 cancelled）、清 `guided_hold`/排队目标并广播 `guided.cancelled reason=cancelled`；agent 等 ~150ms 返回 `{status:"cancel_requested",cancel_epoch,note}`。**已发到飞控的 COMMAND_LONG 无法撤回**（只是不再等 ACK/不重发）；不自动切模式/悬停；执行器急停用 `actuator.stop_all`。
- **审计** `data/agent-audit.jsonl`（gcsd data dir；stdio 模式 `data/agent-audit.jsonl`）：每行 `ts/ts_ms/who/tool/args/ok/ms/bytes/level/armed_before/executed`；危险动作额外顶层扁平字段：`actuator.test→function,value,timeout_s`、`command.send→command,params[7]`、`guided.goto→lat,lon,alt_m`、`actuator.stop_all→functions`；第一次 confirm_required 记 `executed:false`，带令牌执行记 `executed:true`；`who=mcp`（设置面板 `web-settings`）。写失败不影响工具。

### 47.3 P1.5 `compat.check`

- 新模块 `crates/agent/src/compat.rs`（纯逻辑 + 26 单测），工具 `compat.check`（Read；不写飞控）：输入 EGO `max_vel`/`max_acc`（顶层 / `ego{}` / `yaml` 文本 / `path` 平铺 YAML；显式数字 > ego > YAML；至少给一个；可选 `max_vel_z`/`max_vel_up`/`max_vel_dn`/`max_acc_z`）。
- 读取 PX4 参数：`MPC_XY_VEL_MAX`↔max_vel；`MPC_ACC_HOR` + `MPC_TILTMAX_AIR`↔max_acc：`g=9.80665`，`tilt_accel = g·tan(tilt)`，`effective = min(MPC_ACC_HOR, tilt_accel)`，`binding_param` 指出被谁限住；可选 `MPC_Z_VEL_MAX_UP/DN`↔垂直速度、`MPC_ACC_UP_MAX/DOWN_MAX`↔max_acc_z。
- 输出：`ok/verdict(ok|exceeded|insufficient_data|unsupported_firmware)/ego/fc{firmware,g,tilt_deg,tilt_accel_mps2,params,param_state}/checks[{id,label,ego_value,unit,fc_limit,fc_effective,binding_param,exceeded,over_by,over_pct,binding,severity,recommendation,suggested{lower_ego_to,raise_fc_to,raise_fc_params,required_tilt_deg?,mpc_acc_hor_min?},margin_pct}]/recommendations/warnings/missing_params/unassessed/notes`。
- 实测示例（Mock/真实数据格式）：EGO 0.5/1.5 vs PX4 0.4/1.0/15° → max_vel 超 0.1 m/s（25%，binding MPC_XY_VEL_MAX；建议降 EGO 到 0.4 或提 MPC_XY_VEL_MAX 到 0.5）；max_acc 超 0.5 m/s²（50%，binding MPC_ACC_HOR=1.0 ≤ tilt 2.6277；建议降 EGO 到 1.0 或把 MPC_ACC_HOR 提 1.5，倾角 15° 已够 1.5 → required_tilt 8.7°）。仅倾角限制例（EGO 3.0、MPC_ACC_HOR 3.5、tilt 15°）→ binding MPC_TILTMAX_AIR、effective 2.6277、over 0.3723（14.17%）、`required_tilt_deg=17.01°`（g=9.80665 的 atan(3/g)=17.00965°，向上取整 0.01；17.01° 时 g·tan=3.0002≥3.0；规格≈17.02 是 g≈9.8 的约数）。
- `fc.param_state` 带诚实状态：非 live → warnings 提示先 `param.sync` 仍按已有值计算并标明；所需参数缺失 → `insufficient_data` + `missing_params` + hint；非 PX4 → `unsupported_firmware`、checks=[]、不编造。

### 47.4 验证（2026-12-16）

| 项 | 结果 |
|---|---|
| Rust workspace 全量 | **1046 passed / 0 failed / 2 ignored**（比 972 增 74：agent 22→78（+56：P0 52 + compat 26 等）、params 46、server 194+3 integration、gcsd 141…）；`cargo clippy -p agent -p params -p server -p gcsd -p logtools --all-targets -- -D warnings` 0；`cargo fmt --all -- --check` 通过 |
| agent / compat | `cargo test -p agent` **78 passed**（tools 52 + compat 26 + …）；`cargo test -p agent compat` 26/26；`cargo test -p params` 46 passed（2 ignored）；`cargo test -p server` 194+3；`cargo test -p gcsd` 141 |
| 前端 | `pnpm test` **339 passed / 0 failed**；`test-presets` 114/114；`test-edition` 12/12；`pnpm check` 0 errors / 7 既有 warning；eslint/prettier/build OK |
| 工具计数 | **35 个**（20 基础 + 15 分析）：新增 `param.sync`、`param.progress`、`actuator.stop_all`、`cancel_command`、`compat.check`；`mcp.rs::tools_list_is_stable` 35 断言通过；`proto/agent.md` §1/§1.1–1.4、`docs/AGENT-MCP.md` §5.4、`scripts/mcp-probe.mjs` 同步 |
| E2E | 固件列表 `.tmp/firmware-lists-e2e.mjs` 67 PASS；高缩放下拉 `.tmp/zoom-dropdown-e2e.mjs` 17 PASS（见 §46） |

### 47.5 限制/未做

- 未在真实 SITL/飞控链路复测 `param.sync` 与 `stop_all`/`cancel_command` 的端到端时序（本机无活动飞控链路）；逻辑由 params/handle、agent Mock、server/gcsd 单测覆盖；实机仍需人工确认。`cancel_command` 基于 100ms tick/epoch：极端竞态下 COMMAND_LONG 可能已发出（随后诚实广播 cancelled；已发命令无法撤回）；`actuator.stop_all` 只停「通过 RGCS 执行器测试提交过且未被停止帧移除」的功能号，`sent` 只代表停止帧入队，不等于物理停转。
- `full` 不再跳过任何危险确认（与 `write` 对危险动作等价）；保留字段只为旧设置兼容。
- `param.search` 顶层 `source` 语义改变（状态源；原 `meta`/`value-only` 移到 `origin`/`meta_source`）。
- compat.check 当前仅 PX4 `MPC_*`；ArduPilot 映射未做；YAML 只支持平铺 `key: value`（不支持复杂嵌套）；`required_tilt_deg` 用 g=9.80665 得 17.01°（非 17.02°）。
- 未做：P1.3 参数快照/diff/回滚、P1.4 autonomy.status/ROS2 监控、P2.6 执行器 ACK/电流、P2.7 analysis 固件过滤。
- 版本：已随 **v0.4.3** 发布：Windows Core/Standard/Extended 安装包、Android Extended APK、三档 `gcsd` 归档与 `web-dist` 由 release 流水线/本机构建产出并上传 GitHub Release（见 §48）。

---

## 48. v0.4.3 发布记录（2026-12-16）

- **GitHub Release**：<https://github.com/YQHD711/rgcs/releases/tag/v0.4.3>（已发布，非 draft/prerelease；标题「RGCS v0.4.3」；发布说明为 `.tmp/release-notes-v0.4.3.md` 的内容：亮点/验证/安装包说明/未做列表）。
- **Tag / commit**：`v0.4.3`（annotated，指向 `299cca9 docs: v0.4.3 发布说明`）；此前功能提交 `9361d43`（固件列表/移除/消息/下拉）、`b3fc1f6`（MCP P0+compat）、`08801e9`（§46/§47）、`a5d1023`+`4053ea4`（0.4.3 版本/锁文件）；已推送 `origin/main`。
- **Release 流水线**：run `49700445609`（push tag `v0.4.3`）**completed/success**：gate rust（ubuntu + windows；含 edition core/standard 检查）、gate web + contracts、web-dist ×3、gcsd ×9（core/standard/extended × windows-x64/linux-x64/linux-arm64）全部通过；release job 创建 Release 并上传 12 个流水线产物。main CI run `49700441009`（`299cca9`）**success**；`4053ea4` CI `49700038721` success。
- **本地构建并补传（4 个）**：`RGCS-Core_0.4.3_x64-setup.exe`（8,054,106 B，SHA256 `C845CA1ADDA4A333…`）、`RGCS-Standard_0.4.3_x64-setup.exe`（12,089,823 B，`A4223C00984D0983…`）、`RGCS-Extended_0.4.3_x64-setup.exe`（13,005,370 B，`581DBA975DA61301…`）、`RGCS-Extended_0.4.3_arm64-v8a.apk`（100,329,974 B，`9E91EEE4FC9E6B9A…`；debug keystore 签名，仅自测）。脚本：`scripts/build-desktop.ps1 -Edition <core|standard|extended>`、`scripts/build-android.ps1 -Edition extended -Release`。Release 附件核对与本地文件大小逐项一致。
- **Release 附件共 16 个**：三档 `RGCS-<Core|Standard|Extended>_0.4.3_{windows-x64.zip,linux-x64.tar.gz,linux-arm64.tar.gz,x64-setup.exe}`（4×3）、`RGCS-Extended_0.4.3_arm64-v8a.apk`、`web-dist-{core,standard,extended}.tar.gz`。
- **本机**：`G:\RGCS\.tmp\installed` 已覆盖安装 v0.4.3（RGCS.exe/gcsd.exe 均为新构建，`FileVersion 0.4.3`，gcsd hash = `target/release/gcsd.exe`；安装版 gcsd 启动参数指向 `%APPDATA%\com.rgcs.gcs\data` 与安装目录 `web`）；用户此前运行的 0.4.2 已停止。
- **未做**：Android 仅出 Extended 档（与上一版一致）；未更新 `latest.json`/自动更新源（本项目未配置）；未发 v0.4.4 — 下一次发版从 main 继续；MCP P1.3/P1.4/P2.6/P2.7 仍未做（见 §47.5）。

---

## 49. v0.4.4 本地构建与安装记录（2026-12-18）

- **版本号**：五处升至 `0.4.4`（`Cargo.toml` / `desktop/Cargo.toml` / `desktop/tauri.conf.json` / `web/package.json` / `desktop/package.json`，提交 `0044d45`），锁文件 `Cargo.lock` / `desktop/Cargo.lock` 随构建同步；**未打 tag、未发布 GitHub Release**（README 最新发布仍为 v0.4.3）。
- **内容**：提交 `c03cdfc` —— 内置 AM32 / BLHeli_S 电调调参、三种 4way 传输（ArduPilot AP_BLHeli / PX4 `SERIAL_CONTROL` ESC 通道桥接 / 本机独立串口）、PX4 DShot 配置与 MAVLink 终端滚动修复，以及代码审查四项修复（PX4 shell dshot 拆桨联锁、写入失败 `needsReread`、`escserial.list` 死代码、超时错误提示同步）。
- **安装包**：`dist/desktop/Extended/RGCS-Extended_0.4.4_x64-setup.exe`（13,159,060 B，SHA256 `EAF043D32A0BB6D8…`，Extended 档）。
  构建说明：`scripts/build-desktop.ps1 -Edition extended` 的 [1/4] 前端步骤在脚本内 `pnpm build` 失败（只回显 rollup 堆栈，未定位原因）；单独执行 `VITE_EDITION=extended pnpm build` 成功，本次以 `-SkipFrontend` 复用刚构建的 extended `web/dist` 完成后续 gcsd / Tauri 打包。
- **本机安装**：`G:/RGCS/.tmp/installed` 静默覆盖安装成功（installer exit=0）——注册表 `DisplayVersion=0.4.4`、`RGCS.exe` / `gcsd.exe` 的 `FileVersion` 与 `ProductVersion` 均为 `0.4.4`，`gcsd.exe` SHA256 与 `target/release/gcsd.exe` 一致（`31257C9EFC88371D…`），`gcsd --version` 输出 `gcsd 0.4.4 (edition: extended)`；安装目录 `web/` 为本次 extended 前端产物。
- **未做**：未启动安装版做 GUI 冒烟；未在真实电调 / PX4 硬件上实测电调配置与三种 4way 传输（仍为单测 / 假通道验证）；未打包 Core / Standard 档与 Android APK。

---

## 50. v0.4.5 本机构建与安装记录（2026-12-18）

- **起因**：用户反馈在 PX4 1.18 固件的 MAVLink shell 里执行 `dshot esc_info -m 1` 只得到 `WARN [dshot] unrecognized flag` 与只剩 `start / telemetry / stop / status` 的用法块；以及 PX4 电调配置面板的「ESC 通道」下拉把通道写成「电调 N」，与执行器映射（AUX1→电机 2、AUX2→电机 3、AUX3→电机 4、AUX4→电机 1）不一致，容易选错通道。
- **PX4 dshot 固件命令集适配**：确认 PX4 v1.18/main 的 `dshot` 模块只保留 `start` / `telemetry` / `stop` / `status`（`esc_info` v1.17 起移除；`reverse` / `normal` / `save` / `3d_on` / `3d_off` / `beep1..5` v1.18 起移除；v1.16 仍含全部）。新增前端纯逻辑 `web/src/studio/dshotShell.ts`：从 console 文本最后一次 `Usage: dshot` 用法块识别 `legacyCommands` / `escInfo` / `status`，识别为新固件后：DShot 页禁用失效的旧快捷按钮（`esc_info` 单独按是否列出判断）、显示警告并引导改用 311 指令与 4way 电调配置；默认输入改为 `dshot status`，新增 `param show DSHOT*` / `param show PASSTHRU*` 快捷按钮；终端页同样显示新固件提示并更新快捷命令。同步更新 `ActuatorsPanel.svelte`、`paramNames.ts`、`proto/passthrough.md` §2.5、`proto/console.md`、`proto/command.md`、README、docs/SUMMARY.md。
- **ESC 通道 ↔ 输出 ↔ 电机映射**：核对 PX4 `serialpassthrough.cpp`（`motor_index_of_output(esc_channel)`、报错 `output %d is not assigned to a motor` 用 `esc_channel + 1`）与 PX4 文档：SERIAL_CONTROL 设备 20..27 = ESC 通道 0..7 = 第 1..8 路 FMU 输出（带 IO 板为 AUX1..AUX8，无 IO 板为 MAIN1..MAIN8），不是电机号；执行器映射 AUX1→电机 2 / AUX2→电机 3 / AUX3→电机 4 / AUX4→电机 1 时，电机 1/2/3/4 分别对应通道 3/0/1/2（设备 23/20/21/22）。新增 `web/src/studio/px4EscChannels.ts`，按参数缓存 `PWM_AUX_FUNCn` / `PWM_MAIN_FUNCn`（101..108 = 电机 1..8）解析每路输出当前电机；下拉框改为 `通道 0（设备 20 · AUX1 → 电机 2）`，状态徽标与绑定提示同步显示，并在选择器下方说明通道号不是电机号；`proto/passthrough.md` §2.8 补充映射说明。
- **验证**：新增 `web/scripts/test-dshot-shell.mjs`（5 项）与 `web/scripts/test-px4-esc-channels.mjs`（4 项）；`npm test` **371 passed / 0 failed**；`npm run check` 0 error / 7 既有 warning；`npm run lint`、`npm run build`、`node scripts/check-doc-counts.mjs` 通过。
- **版本与本机安装**：五处版本号升至 `0.4.5`；`VITE_EDITION=extended pnpm build` + `scripts/build-desktop.ps1 -Edition extended -SkipFrontend` 产出 `dist/desktop/Extended/RGCS-Extended_0.4.5_x64-setup.exe`（13,173,580 B，SHA256 `d2bcf369ceff69ed…`）。首次静默安装时安装目录残留的 `gcsd.exe` 进程锁住文件导致 sidecar 未更新（`gcsd --version` 仍为 0.4.4）；停止该进程后重新 `/S /D=G:/RGCS/.tmp/installed` 安装，注册表 `DisplayVersion=0.4.5`、`RGCS.exe` FileVersion 0.4.5、`gcsd.exe` SHA256 与 `target/release/gcsd.exe` 一致（`34aaca0543a558db…`）、`gcsd --version` 输出 `gcsd 0.4.5 (edition: extended)`，安装目录 `web/` 已更新为本次 extended 制品。
- **未做**：未打 tag / 未发布 GitHub Release；未在真实电调 / 飞控 / PX4 硬件上实测通道映射与 4way 桥接；未打包 Core / Standard 档与 Android APK。

---

## 51. PX4 电调直通 `cmd=0x37` 超时排查与诊断（v0.4.6，2026-12-18）

- **现象**（用户截图）：链路 `btle:T10_894`，选通道 3（设备 23 · AUX4 → 电机 1），打开 PX4 电调直通后点「读取电调配置」→「等待电调回复超时（4000 ms，cmd=0x37）」/「通道 3 读取设备签名失败」。
- **根因**（两类叠加）：
  1. **慢链路 + 旧实现步超时过短**：BLE 链路往返可达数百毫秒；旧实现握手每 250 ms 探测一次且下一轮 `exchange` 开头清空 `rx`（迟到/分片 `471…` 被丢），后续 SET_ADDRESS / 读 / 擦写的单步上限也只有 400–800 ms；初始化帧后只等 500 ms 就发数据（PX4 文档与官方桥接脚本要求约 2 s，且这段等待占用了请求超时）。
  2. **PX4 侧 bit-bang 实例可能根本没起**：PX4 `handle_message_serial_control` 对设备 20..27 **没有 ACK**，`startForDevice` 失败（`PASSTHRU_EN` 未在本次开机前置 1 / 固件缺 `CONFIG_SERIALPASSTHROUGH_BITBANG` / 通道未分配电机 / 已解锁 / 引脚被 dshot 占用）时数据被静默丢弃，现象就是任意 4way 请求超时。另：PX4 只在开机 `rcS` 检查 `PASSTHRU_EN` 并随即清回 0，**每次重启后都要重设 1 再重启**；原面板文案「重启后自动复位」有误导。
- **修复**：
  - `crates/gcsd/src/px4_esc.rs`：打开后 2 s 启动等待（`ready_at`，`state.settling=true`，请求先排队不计超时）；握手按 300 ms 周期重发并持续累积解析迟到/分片回复；删除所有单步超时（统一等到整条请求截止）；协议错误仍立即回 `ACK 0x0F`，`link_down` 独立上报。
  - `web/src/studio/escConfig.ts`：放宽前端超时（Reset 2500 / InitFlash 6000 / Read 6000 / PageErase 5000 / Write 8000 ms）。
  - `web/src/studio/px4EscChannels.ts`：`known` 标记、`parseSerialPassthroughStatus`（按所选 `device_id = 20 + 通道` 判定 `instance/other/none/unknown`）、`isPassthroughLogLine` / `filterPassthroughLog`。
  - `web/src/studio/passthroughFeed.ts` / `PassthroughPanel.svelte`：`px4Esc.settling` 状态；打开前前提行（解锁状态 / `PASSTHRU_EN` 读数 / 通道→电机映射）与拦截原因（已解锁、`PASSTHRU_EN==1` 还没重启、未分配电机）；打开后自动 `serialpassthrough status` 诊断，「检查 PX4 状态」「查看 PX4 日志」（`dmesg` 过滤）按钮；等待期间禁用请求；修正 `PASSTHRU_EN` 文案。
- **验证**：`cargo test -p gcsd -p server` 150 + 203 + 3 passed；`cargo test -p gcsd px4_esc` 9 passed（新增迟到/分片握手、ACK 拖 700 ms 两条，另 2 条加 2 s 断言）；`cargo fmt --check`、`cargo clippy --all-targets -p gcsd` 0；`npm test` **373 passed / 0 failed**（`test-px4-esc-channels.mjs` 6 项、`test-passthrough.mjs` 加 `settling` 断言）；`npm run check` 0 error / 7 既有 warning；`npm run lint`、`VITE_EDITION=extended pnpm build`、`node scripts/check-doc-counts.mjs` 通过。
- **版本与本机安装**：五处版本号升至 `0.4.6`；产出 `dist/desktop/Extended/RGCS-Extended_0.4.6_x64-setup.exe`（13,185,658 B，SHA256 `1199dac8314c46b3…`）；停止 `G:/RGCS/.tmp/installed` 下运行中的 RGCS/gcsd 后 `/S /D=G:/RGCS/.tmp/installed` 静默安装 exit=0：注册表 `DisplayVersion=0.4.6`、`RGCS.exe` FileVersion 0.4.6、`gcsd.exe` SHA256 与 `target/release/gcsd.exe` 一致（`b2f48a260e160a11…`）、`gcsd --version` 输出 `gcsd 0.4.6 (edition: extended)`。
- **未做**：未在真实 PX4 硬件上复测；若诊断显示 `no instances running`，需设置 `PASSTHRU_EN=1` → 重启 → 不再重设直接打开；未打 tag / 未发 Release；未打包 Core / Standard 与 Android。
- **2026-12-18 追加（真机反馈）**：用户飞控 shell 实测 `serialpassthrough status` → `nsh: serialpassthrough: command not found`，`dmesg` 无任何 serialpassthrough / bitbang 日志 → 该固件**未编译 `serialpassthrough` 驱动**（`CONFIG_DRIVERS_SERIALPASSTHROUGH` 未开启；PX4 v1.18 默认固件仅部分板型带 ESC bit-bang），这才是通道 3 `cmd=0x37` 超时的直接原因（PX4 静默丢弃 SERIAL_CONTROL）。前端 `parseSerialPassthroughStatus` 新增 `missing` 诊断类型（匹配 `command not found`），面板直接给出原因与两条出路（刷带 `CONFIG_DRIVERS_SERIALPASSTHROUGH=y` + `CONFIG_SERIALPASSTHROUGH_BITBANG=y` 的 v1.18+ 固件；或改用「独立串口」4way）；`dmesg` 过滤为空且为 `missing` 时备注「与固件未包含该驱动一致」。`test-px4-esc-channels.mjs` 增加 `missing` 断言（6 项内）。
- **v0.4.7 本机安装**：五处版本号 0.4.7；`dist/desktop/Extended/RGCS-Extended_0.4.7_x64-setup.exe`（13,185,131 B，SHA256 `b2cda0d9…`）静默安装到 `G:/RGCS/.tmp/installed`（安装前停止运行中的旧版 RGCS/gcsd），注册表 `DisplayVersion=0.4.7`、`RGCS.exe` FileVersion 0.4.7、`gcsd --version = 0.4.7 (edition: extended)`、`gcsd.exe` SHA256 与 `target/release` 一致（`eb5aba17…`）。
---

## 52. BLE 遥测断断续续：降速流表 + 节奏化参数拉取（2026-12-18，v0.4.7 真机 T10_894）

- **现象**：Windows 安装版 v0.4.7 用 `btle:T10_894`，用户反馈遥测断断续续；本次同时插着 USB 直连飞控（系统枚举为 USB 串行 COM14，未起第二个 GCS 会话）。
- **真机复现**（独立 `target/release/gcsd.exe --source btle:T10_894 --record-tlog`，120 s tlog）：首轮 08:51:53 建链，08:52:29 报 `5 秒没有心跳，判定链路失效 hb_age_s=5.577` → 断链重连。参数同步期间（08:54:38–46）总吞吐 ~150 msg/s / ~5.8 KB/s，ATTITUDE 从 50 Hz 压到 15~20 Hz；修复前补发阶段更低到 2~6 Hz，心跳出现 3.179 s / 1.995 s 空窗（120 s 稳态 tlog），`--no-params` 时 50 Hz 姿态 72 s 基本稳定（72 个心跳无一 >1.5 s 间隔）——洪峰来自参数拉取与满速流表叠加。
- **根因**：T10（BM70）BLE 有效下行约 5.7 KB/s。原 `STREAM_RATES` 90 msg/s ≈ 3.5 KB/s 已在极限；`PARAM_REQUEST_LIST` 让 PX4 一次喷出 ~70 msg/s 的 `PARAM_VALUE`，把链路打满，姿态/心跳被随机丢；心跳是 1 Hz 短帧，连续丢 4~5 个就 >5 s，看门狗断链重连后又从头拉参数 → 用户看到「断断续续」。只降流表不够：实测 09:02 那次用 37 Hz 表后补发拉长到 29.2 s，期间 ATTITUDE 仍只有 2~6 Hz、心跳空窗 1.9/2.5 s。
- **修法**：
  - `crates/mav-core/src/streams.rs`：新增 `BLE_STREAM_RATES`（14 种消息一个不少、合计 37 Hz / 约 1.4 KB/s，ATTITUDE 15 Hz，其余高频项 5→2~5 Hz、低频项 2→1 Hz）；`stream_table_for` / `stream_request_commands_for`；`SessionConfig.stream_rates` 可指定表（默认仍 `STREAM_RATES`）。
  - `crates/gcsd/src/lib.rs`：仅 `Endpoint::Ble` 换 `BLE_STREAM_RATES`（加一行 total_hz=37 的 INFO）；BLE 看门狗改用 `Counters::any_age_s`（任一合法 MAVLink 报文新鲜度）>5 s 才断链，心跳年龄照常显示——1 Hz 心跳偶尔连丢不再主动断掉还能用的链路；BLE 自动/手动全量拉参数走新 `ParamService::request_all_paced(800)`：只发一条 `PARAM_REQUEST_READ(index=0)` 探明 `param_count`，800 ms 后转原有逐条补发并设 `max_inflight=8`（默认 12），不再发 `PARAM_REQUEST_LIST`。有线链路流表/看门狗/12 条窗口全不变。
  - `crates/params/src/service.rs`：`request_all_paced`（`list_deadline_ms` 用 800 ms bootstrap 等待）；`crates/server/src/lib.rs`：`hello.streams` 在 `btle:` 端点返回 BLE 表，前端看到的目标频率与实际一致。
- **验证**：
  - 单测：`cargo test -p mav-core streams::tests` 5 passed（含 BLE 同消息集/≤40 Hz 预算/15 Hz 间隔）；`cargo test -p params paced_request_probes` 1 passed（index0→窗口 2 条，不再出现 RequestList）；`cargo test -p gcsd watchdog_tests` 2 passed（BLE 看任意报文、有线仍看心跳）；`cargo clippy -p mav-core -p params -p gcsd -p server --all-targets -- -D warnings` 0 告警；`cargo test -p mav-core -p params -p gcsd -p server` 全过（0 failed）；`cargo fmt --all`。
  - 真机最终构建：09:07:48 建链 → 09:08:32 `参数拉取结束 received=1062 total=1062 elapsed_ms=43211.69`；120 s tlog：`all-message gaps >300ms = 0`、HEARTBEAT 135 个无一 >1.5 s 间隔、ATTITUDE 2032 个全程 ~15.3 Hz（参数同步中也是 14~16 Hz，不再掉到 2~6 Hz）。WS 120 s `link.status` 全程 connected、hb_age≈0.09 s、`drop_frames=0`、无断开/重连；`hello.streams` 实测第一条为 id 30 ATTITUDE 15 Hz、共 14 项。 重构去掉 pump 第 8 个参数（改从 `hub.link_endpoint()` 的规范化 `btle:` 前缀判定，clippy 0 告警）后的**最终二进制**复测：09:14:45 建链 → 09:15:25 `received=1062 total=1062 elapsed_ms=38603.11`；tlog `all-message gaps >300ms=0`、HEARTBEAT 54 个无一 >1.5 s、ATTITUDE 807 个 ~15 Hz、心跳/姿态均无 gap，`BLE 慢链路` 与 `单读 index 0` 日志确认分支生效。
- **代价**：BLE 首次全量参数同步 10.4 s → 38.6~43.2 s（为不打满窄带/保住姿态与心跳而限速）；USB/TCP/UDP 仍有原 10 s 级速度。
- **未做**：未重建桌面安装包，也未替换 `G:/RGCS/.tmp/installed/gcsd.exe`（仍为 v0.4.7 旧哈希 `EB5ABA17…`）；本轮只更新源码与 `target/release/gcsd.exe`（SHA256 `54C2D7A4…`）。未真机复测 USB 串口（路径判定与默认配置未改；有线看门狗由单测钉住）。
---

## 53. 顶栏：真实 MAVLink 上下行流量 HUD（2026-12-18，用户逐项确认）

- **起因**：用户说旧串 `8 fps · seq 5241 · 丢 1 · 字段 53` 太难理解；8 Hz 是页面快照刷新率（`stats.fps`），不是链路帧率，没有参考价值。用户要看到链路的上下行流量和发包频率。
- **确认口径**：MAVLink 报文层、全部消息类型（心跳/参数/命令/遥测）；流量是线缆字节（v1/v2 真实帧长，含 header/CRC/签名）；最近 1 秒窗口、1 Hz 刷新；`KB/s` 用 1024 字节、1 位小数（非零但不足 `0.1` 显示 `<0.1`，避免心跳被舍成 `0.0`），`帧/s` 取整；链路无数据/回放显示 `—`；不做阈值告警；旧页面指标撤出顶栏，留在悬停详情与「消息流速率」面板。
- **UI**：顶栏原来的四个数字替换为双行 HUD：`下行 ↓ 10.8 KB/s · 256 帧/s` / `上行 ↑ <0.1 KB/s · 1 帧/s`（下行=飞控→地面，上行=地面→飞控）。悬停 title 给出口径+完整旧页面指标；「更多」内新增「链路流量 · 最近 1 秒 · MAVLink」并原「运行指标」改名「页面诊断」；地图 Canvas HUD 的旧 `seq/Hz/drop` 同步换为同口径流量（`statusLink` 提示改为“上下行 KB/s · 帧/s”）；「消息流速率」面板的“整体 RX”改用真 MAVLink 接收帧率，底部增加页面诊断行。
- **实现**：`mav-core/counters.rs` 新增 `rx_bytes_last_second`/`tx_last_second`/`tx_bytes_last_second` 及 TX 窗口原子，`on_tx(bytes)`；`mav-core/session.rs` RX 用 `raw_bytes().len()` 的真实 v1/v2 长度（旧 `payload+12` 对 v1 多算 4 字节），TX 序列化后 `write_all` 成功才计数（签名帧返回实际长度；raw 直通不算）；`gcsd` 的 sec tick 调 `hub.set_link_traffic`；`server/hub.rs` 四个字段+断链清零；server 的 `stats` JSON 发 `rx_bytes_per_s/rx_frames_per_s/tx_bytes_per_s/tx_frames_per_s`。前端：新增 `web/src/lib/linkTraffic.ts` 纯函数（`kbPerSecond`/`framesPerSecond`/`trafficTooltip`），`decode.ts` 可选解析四字段（旧服务端缺字段不崩），`state/telemetry.ts` 存窗口字段，`App.svelte`/`render/hud.ts`/`StreamRatesPanel.svelte` 按上述显示；`proto/frames.md` 补 stats 契约。
- **验证**：Rust `cargo test -p mav-core`（新增 1 个窗口单测 + 2 个真实 v1/v2 rx 长度/TX 序列化字节集成测试；13+2+6+6 passed）、`cargo test -p gcsd -p server`（152+203 等，0 failed）、`cargo clippy -p mav-core -p params -p gcsd -p server --all-targets -- -D warnings` 通过；前端 `pnpm test` 377 passed（新增 `test-link-traffic.mjs` 的 KB/s/帧/s/悬停断言 + `test-decode.mjs` 新 stats 字段/旧字段兼容断言）、`pnpm check` 0 errors/7 既有 warning、`pnpm lint`、`VITE_EDITION=extended pnpm build` 通过。
- **真机实测**：T10 此时没有广播（scan 两次没扫到），改用 USB `serial:COM14:115200` 验证统计：WS `stats` 帧出现非零 `rx_bytes_per_s` 9984~12791、`rx_frames_per_s` 232~296、`tx_bytes_per_s` 17/34、`tx_frames_per_s` 1/2（USB 全速流表）；随后安装版接 `serial:COM14:57600`，窗口实际显示 `下行 ↓ 10.8 KB/s · 256 帧/s`、`上行 ↑ <0.1 KB/s · 1 帧/s`，辅助功能树的 HUD title 完整读到口径和旧页面指标（页面刷新 7 次/秒 · 快照序号 666 · 页面丢帧 0 · 已见字段 47）。BLE 的 HUD 用同一套 MAVLink 计数路径，未在本轮再测（T10 不在线；§52 的 BLE 流表/看门狗逻辑未改）。
- **部署**：已替换 `G:/RGCS/.tmp/installed/gcsd.exe`（SHA256 `9A545710…`；上一版 BLE 修复 `54C2D7A4…` 备份在 `nextgcs/.tmp/ble-diag/installed-gcsd-before-flow-hud.exe`）并把 extended `web/dist` 覆盖到 `installed/web`（新 `index-DJapChoI.js`）；旧前端备份在 `nextgcs/.tmp/ble-diag/installed-web-before-flow-hud/`。WebView2 会缓存旧页面：首次启动若仍显示旧串，刷新（F5）后即新 HUD；已实际 F5 后验证。桌面壳 `RGCS.exe` 未重编（仍 0.4.7）。改动未提交 commit。

---

## 54. v0.4.8 发布记录（2026-12-18）

- **内容**：v0.4.3 之后的合集（v0.4.4–v0.4.7 本地预览并入正式发布）——内置 AM32 / BLHeli_S 电调调参与三种 4way 传输（ArduPilot / PX4 SERIAL_CONTROL ESC0–7 / 独立串口）、PX4 DShot 1.18 命令集适配与 ESC 通道映射、PX4 电调直通握手超时修复与固件缺驱动诊断；BLE（T10）遥测断断续续修复（37 Hz 流表 / `any_age_s` 看门狗 / 节流参数拉取）；顶栏真实 MAVLink 上下行流量 HUD（页面快照指标改名「页面诊断」下移）；MAVLink 终端滚动修复；发布说明 `.tmp/release-notes-v0.4.8.md`，README 更新「最新发布 v0.4.8」与新内容、Rust 测试计数 1073。
- **Tag / 提交**：`v0.4.8`（annotated，指向 `a222481 chore(release): 同步 desktop/Cargo.lock 到 0.4.8`）；此前 `5c171d9 feat(telemetry): BLE 遥测稳定化与顶栏 MAVLink 上下行流量 HUD（0.4.8）`、`2dd7e4e chore(release): 版本号 0.4.8 并更新 README 最新发布说明`。`origin/main` 由 `f6956f1` 快进到 `a222481`，tag 已推送。
- **GitHub Release**：<https://github.com/YQHD711/rgcs/releases/tag/v0.4.8>（非 draft / prerelease，标题「RGCS 0.4.8」，自动生成发布说明）。
- **Release 流水线**：run `50308023811`（push tag `v0.4.8`）**completed/success**（21m23s）：plan、gate rust（ubuntu 7m39s / windows 11m39s）、gate web + contracts、web-dist ×3、gcsd ×9（core/standard/extended × windows-x64/linux-x64/linux-arm64）、GitHub Release job 上传 12 个流水线产物（3×3 gcsd 归档 + 3 `web-dist-<edition>.tar.gz`）。
- **本机构建并补传（3 个 Windows NSIS 安装包）**：`RGCS-Core_0.4.8_x64-setup.exe`（9,261,073 B，SHA256 `1d91272e832a81d5…`）、`RGCS-Standard_0.4.8_x64-setup.exe`（12,160,454 B，`58c69478200f1596…`）、`RGCS-Extended_0.4.8_x64-setup.exe`（13,190,927 B，`12d618b515a13575…`），由 `VITE_EDITION=<edition> pnpm build` + `scripts/build-desktop.ps1 -Edition <edition> -SkipFrontend` 依次构建（Core → Standard → Extended，`target/release/gcsd.exe` 最终为 extended）。Extended 打包时 tauri 对 `desktop/target/release/RGCS.exe` 报 `Failed to add bundler type to the binary: os error 32`（文件被占用）警告，安装包仍正常产出；仅影响未配置的自动更新元数据。Release 附件共 **15 个**（12 流水线 + 3 本地安装包）。
- **本机安装**：`G:/RGCS/.tmp/installed` 静默覆盖安装 Extended 0.4.8（installer exit=0）：注册表 `DisplayVersion=0.4.8`、`RGCS.exe` FileVersion `0.4.8`、`gcsd.exe` SHA256 与 `target/release/gcsd.exe` 一致（`88E73D2876100537…`）、`gcsd --version` 输出 `gcsd 0.4.8 (edition: extended)`；安装目录 `web/` 为本次 extended 产物。
- **验证（发布前）**：`cargo test --workspace --offline` **1073 passed / 0 failed / 2 ignored**；`cargo clippy -p mav-core -p params -p gcsd -p server --all-targets -- -D warnings` 0；`cargo fmt --all -- --check` 通过；前端 `npm test` **377 passed / 0 failed**、`svelte-check` 0 errors / 7 既有 warning、eslint / prettier 通过；`check-doc-counts`、`check-proto-types`、`check-frame-fields` 通过。
- **未做**：未打包 Android APK；Core / Standard 安装包未在本机安装验证（仅打包）；未在真实硬件上复测本轮 BLE / HUD 构建（真机验证见 §52/§53，期间 `installed/gcsd.exe` 曾为中间构建）。

---

## 55. 文件管理面板、统一导出、构建优化与开发磁盘清理（2026-12-19）

### 55.1 集中式文件管理面板（标准版 / 拓展版，第 51 个面板）

- **后端** `crates/server/src/files_ws.rs`（`FileStore`，不按 feature 门控）：
  - 固定四个白名单根：`logs`（`data/logs`）、`firmware`（`data/firmware`）、`exports`（`data/exports`）、`tiles`（`data/tiles`）；
  - 文件名消毒 `sanitize_name`（剥离路径前缀、拒绝 `..` / 控制字符 / Windows 非法字符 / 点或空格结尾）、`resolve_named_in` 经 `canonicalize` 校验直接父目录、不跟随越界符号链接；
  - `list` 每根最多列 2000 条（按 mtime 降序），`tiles` 聚合根只统计数量/占用/最新时间；返回 `open` 标记正在解析的日志；
  - `delete` 对 `tiles` 支持子目录递归，逐个报告成功与失败（部分失败不算整体失败）；正在解析的日志（`same_open_file`）拒绝删除；
  - `clean(days)` 按 mtime 清理旧文件：普通根要求 1–3650 天，`tiles` 聚合根允许 0（清空全部）；同样保护打开日志并报告部分失败；
  - `rename` 仅允许同根内改名且扩展名不变；`write_upload` 限制 512 MiB，`.part` 临时文件写入后原子改名，按根限制扩展名（日志 `.bin/.ulg/.tlog/.mcap`、固件 `.apj/.px4/.bin/.fw`、导出不限制）；
  - 阻塞 I/O 全部放进 `spawn_blocking`；`/files/upload`（POST）与 `/files/download`（GET）以回环地址或 `rgcs.token` 鉴权，下载响应带 ASCII 兜底与 RFC 5987 文件名。
- **WS 控制面**：新增 `files.list` / `files.delete` / `files.clean` / `files.rename`（`authed` 门控）与 `log.rename`（等价 `files.rename` logs 根，成功回 `log.renamed`，失败回 `log.error`）；`proto/files.md` 记录根目录表、帧格式、HTTP 接口与导出约定。
- **前端**：
  - `web/src/studio/filesFeed.ts`：单例 feed（200ms 轮询镜像到 `$state`），`files.list/deleted/cleaned/renamed/error` 帧处理，删除 / 清理 / 重命名后自动补发列表；`filesDownloadUrl` 附带 token；`uploadFileToRoot` 走 `/files/upload`；
  - `web/src/studio/panels/FileManagerPanel.svelte`：顶部汇总数量与占用、刷新；按根展示服务端路径 / 数量 / 体积、导入按钮、清理旧文件（或清空瓦片缓存）与确认条；逐文件行提供勾选、`解析中` 标记、大小、日期、下载链接、改名与删除；批量删除二次确认；正在解析的日志不可勾选；
  - `web/src/lib/fileDownload.ts`：统一导出 `downloadBlob` / `exportBlob` / `downloadTextFile` —— 浏览器触发下载，同时尽力 POST 一份到 `data/exports` 作为服务端副本；`App.svelte` 布局导出与 Map / ParamBackup / Plot / OSD / Video / analysisExport 全部改为走它；
  - 注册 `files` 面板（标准版 / 拓展版，`editions.json` standard 在 `log` 后追加 `files`）；「日志分析」预设改为 3 列等分（log + map + files）；面板计数更新为 **核心 12 / 标准 42 / 拓展 51**（预设仍 22 套）。
- **日志面板增强**（`LogPanel.svelte` / `logFeed.ts` / `decode.ts`）：
  - 导入支持多选循环与拖拽到日志侧栏（`dragmask` 提示）；筛选新增时间（0/7/30/90 天）与大小（0/100KB/1MB/10MB）两档；
  - 选择栏新增「导出所选」（逐个走 `filesDownloadUrl`）与单个本机日志「重命名…」（确认条校验空名 / 路径分隔符 / `..`，成功后刷新并提示）；`LogRenamedFrame` 加入控制帧联合类型。

### 55.2 构建体积与运行时优化

- **前端拆分**：`vite.config.ts` 的 `manualChunks` 将 `zh.generated.ts` 拆为独立 `zh-dict` chunk；sourcemap 默认关闭，仅当 `RGCS_SOURCEMAP=1` 时生成。实测构建：
  - 主入口 `index-*.js` **585.49 kB**（gzip **212.03 kB**；优化前约 2.17 MB）；
  - `zh-dict-*.js` 1,594.92 kB（gzip 463.88 kB，独立缓存）；
  - `web/dist` 约 3.4 MB（优化前约 10 MB，且不再产出 `.map` 文件）。
- **后端**：`tower-http` 启用 `compression-gzip` + `compression-br`，在静态资源与路由之后套 `CompressionLayer`；`Cargo.toml` 新增 `[profile.release]`：`lto = "thin"`、`codegen-units = 1`、`strip = "symbols"`；`scripts/build-android.ps1`、`scripts/build-edition.mjs`、`desktop/src/lib.rs` 移除旧的 `RGCS_NO_SOURCEMAP` 逻辑，统一为默认关闭。

### 55.3 开发磁盘占用治理

- 实测占用（`node scripts/clean-dev.mjs --json`，2026-12-19）：G: 盘 684 GB 已用 623 GB / 剩余 62 GB。
  - Cargo 构建产物 **249.9 GB**（`nextgcs/target` 211.9 GB、`desktop/target` 38.0 GB，329,450 个文件）；
  - 临时目录 **11.6 GB**（`G:/RGCS/.tmp` 与 `nextgcs/.tmp`：探针脚本、日志、截图、Android SDK 缓存等）；
  - 仓库根散落 `*.log`（`ftp-speed-run.log` 3.5 MB 等 18 个）、`web/dist` / `web/.vite`、`data/tiles` 116 MB、Android 忽略的构建目录。
- 新增 `nextgcs/scripts/clean-dev.mjs`（Node ESM，零依赖）：
  - 默认只读报告，列出每类占用 / 文件数 / 提示；`--clean` 清理安全项（仓库根 `*.log`、仓库 `.tmp/`、`web/dist`、`web/.vite`、`data/tiles`、`desktop/gen` 下被 `.gitignore` 忽略的构建目录）；`--cargo` 额外清理 `target/` 与 `desktop/target/`；`--scratch` 额外清理工作区根 `../.tmp`；`--all` = 三者合并；
  - `data/logs` 默认不动、`--all` 也不包含，必须显式 `--data-logs`（保留 `.gitkeep`，且提示可能是真实飞行日志）；
  - 支持 `--dry-run`、`--json`、`-h/--help`；只按固定白名单路径操作、不跟随符号链接、不触碰 Git 跟踪文件、不动 `node_modules`；删除 `.tmp/` 内容后保留空目录。
- 执行 `node scripts/clean-dev.mjs --clean --all` 后复核（清理前后对比见交付说明；`target` 与 `.tmp` 均已删除，下次编译需重新构建）。

### 55.4 验证

- Rust：`cargo test --workspace --offline` **1080 passed / 0 failed / 2 ignored**（新增 `files_ws` 7 项单测）；`cargo clippy --workspace --all-targets --offline -- -D warnings` 通过；`cargo fmt --all -- --check` 通过；`cargo check -p gcsd --no-default-features --features edition-core` / `edition-standard` 通过。
- 前端：`pnpm test` **381 passed / 0 failed**（含 `test-files.mjs` 5 项、`test-edition.mjs` 含 12/42/51 断言）；`svelte-check` 0 errors / 7 个既有 warning；`eslint`、`prettier --check`、`VITE_EDITION=extended pnpm build` 通过。
- 真实后端冒烟：`target/debug/gcsd.exe`（独立临时 data-dir + `--no-params` + `web/dist`）HTTP/WS **9 项断言通过**：预置导出下载、`POST /files/upload`（200、size=10）并落盘、`GET /files/download` 内容与 `Content-Disposition`、路径越界下载拒绝、固件根拒绝非固件扩展名（400）、WS `files.list` 返回四个根且含新上传文件。
- 契约与文档：`check-doc-counts`（面板 51 / 声明式 14 / defs 19 / 预设 22）、`check-proto-types`、`check-dsl-types`、`check-cmd-numbers`、`check-panel-aliases`、`check-frame-fields`、`check-i18n` 全部通过。
- 未做：未用真实浏览器对文件管理面板做 UI 端到端冒烟（接口与逻辑已由 Rust 单测 + 前端逻辑测试 + 真实 gcsd HTTP/WS 冒烟覆盖）；桌面安装包与 Android APK 未在本轮重新打包。

---

## 56. v0.4.9 发布记录（2026-12-19）

- **内容**：文件管理面板、统一导出、前端首屏与后端压缩优化、开发磁盘清理；通用上传拒绝覆盖、瓦片清理跳过符号链接、面板依赖门禁、架构/状态所有权/危险操作约定与发布矩阵；修复 Core edition 下 `log.rename` 不可达分支。
- **Tag / 提交**：annotated tag `v0.4.9` 指向 `541b5c1 chore(release): prepare v0.4.9`；前序加固提交 `323f996 fix(server): harden file and edition boundaries` 与文件管理功能提交 `4aac8c4`。`main` 已推送至 `origin/main`。
- **GitHub Release**：[v0.4.9](https://github.com/YQHD711/rgcs/releases/tag/v0.4.9)，非 draft / prerelease；workflow run [50501647010](https://github.com/YQHD711/rgcs/actions/runs/50501647010) **completed/success**：Rust 门禁 Windows/Linux、前端门禁、Core/Standard/Extended × Windows/Linux x64/Linux arm64 的 9 个后端产物与 3 个 web-dist 全部通过。
- **Release 附件（15 个）**：流水线 12 个（9 个 gcsd 归档 + 3 个 web-dist）及本机补传的 3 个 NSIS 安装包：
  - Core `RGCS-Core_0.4.9_x64-setup.exe`，7,990,053 B，SHA256 `B4606B1ABA71A11FF595260DEB7D889380BB645FDCB243AFAB44CA17DE5EE04D`；
  - Standard `RGCS-Standard_0.4.9_x64-setup.exe`，10,023,502 B，SHA256 `422EAEBFC9513C4CD13ABDA9D8EF1DB331163B3669AF912B73A4277002D1C8CF`；
  - Extended `RGCS-Extended_0.4.9_x64-setup.exe`，10,866,139 B，SHA256 `0A36F5B7049975190CDCB04442CC985CC71FF7BE15F623774D30DD58CBD870E3`。
- **本机安装**：Extended NSIS 静默安装到 `G:\RGCS\.tmp\installed`，installer exit=0；`RGCS.exe` FileVersion/ProductVersion 均为 `0.4.9`，`gcsd --version` 为 `gcsd 0.4.9 (edition: extended)`。安装后核对过 sidecar 与 Extended Release 构建 SHA256 一致。
- **验证**：版本升级后完整 `scripts/pre-commit.ps1` 9/9 通过；Rust workspace tests、clippy、fmt，前端 381 项测试、format、lint、svelte-check/build 及全部契约脚本通过；Core / Standard edition 使用 `RUSTFLAGS=-D warnings` 的 `cargo check --all-targets --offline` 通过。
- **未做**：未构建 Android APK；未在 SITL/真机上执行飞控链路或硬件验证；本机仅安装验证 Extended 桌面档，Core / Standard 只构建并上传安装包。

---

## 57. 引导动作补齐与地形跟随规划（2026-12-21）

### 57.1 交付

| 项 | 实现 | 入口 / 契约 |
|---|---|---|
| 引导改高 | 复用当前遥测经纬度，只改相对高度；走 `guided.goto` 位置目标而非 `COMMAND_LONG`，不等待不存在的 `COMMAND_ACK`，本地设 pending 目标 | `ActionsPanel.svelte`、`guidedFeed.ts`、`proto/frames.md` |
| 设 Home | `DO_SET_HOME(179)` 的 `param1=1` 用飞控当前位置；按钮在解锁状态下也可用，提示未解锁更安全 | `ActionsPanel.svelte`、`proto/command.md` §2.5 |
| 暂停 / 继续任务 | `DO_PAUSE_CONTINUE(193)` 的 `param1=0/1`，其余参数必须为 0 | `proto/command.md` §2.6 |
| 绕圈 | `DO_ORBIT(34)`：圆心取遥测当前位置，显式给半径 ±5..500 m、切向速度 1..30 m/s、偏航行为 0..5、圈数 0..100 | `proto/command.md` §2.7 |
| 地形剖面 → 航线 | `mission.follow_terrain` 把剖面 `samples` / `ground` 原样回传，服务端不重查高程；`baked` 抬海拔（相对高度换算需要 Home 海拔），`terrain_frame` 改 frame 10/11、填 AGL + 余量 | `proto/mission.md` 地形跟随章节、`TerrainProfile.svelte` |
| 结果关联 | `req_id` + 草稿指纹双重校验，迟到 / 错配 / 用户已改草稿的结果绝不写回；`mission.error` 按 `req_id` 拒绝对应 Promise | `missionFeed.ts`、`decode.ts` |

### 57.2 安全边界

- 白名单与 `MavCmd` 映射同批更新：34 / 193 在 `command_cmd.rs::ALLOWED` 与 `command_link.rs::mav_cmd_of` 同时存在，避免“放行但没映射”的静默失败。
- `DO_SET_HOME(179)` 指定位置时强制显式存在 `param5/6/7`；缺省不会被当成合法的 `(0,0,0)`（几内亚湾）。
- 地形缺高程的航点保持原高度并计入 `missing`，不估算；动作项（ROI / DO_ 系 / 降落等）不参与重算。
- `baked` 只保证采样点处离地（约 90 m 间隔），段间凸起不保证；`terrain_frame` 需飞控加载地形数据，已在 UI 与契约中明确提示。

### 57.3 验证

- Rust：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --offline -- -D warnings` 通过；`cargo test --workspace --offline` **1106 passed / 0 failed / 3 ignored**。
- 前端：`pnpm test` **411 passed / 0 failed**；`pnpm lint` / `pnpm format:check` / `pnpm check` / `pnpm build` 通过，`svelte-check` 0 errors / 3 个既有 warning，主入口 666.65 kB（gzip 242.36 kB）。
- 契约：`check-proto-types`、`check-doc-counts`、`check-cmd-numbers`、`check-dsl-types`、`check-frame-fields`、`check-i18n`、`check-panel-aliases` 全部通过；`check-proto-types` 把地形跟随的 mode 取值 `terrain_frame` 加入非帧类型忽略表。
- 门禁附带修复：`gcsd/param_write.rs` 的 `PARAM_SET_DATA` 改为初始化式构造（消除 clippy `field_reassign_with_default`）；`agent/audit.rs` 测试临时目录加进程内自增序号，消除并行用例共用同一 JSONL 的偶发失败。
- 验证前停止了两个遗留 gcsd 调试进程（TCP 5760→8080、COM14→8081），以释放 `target/debug/gcsd.exe` 的文件锁，随后完成全量链接与测试。
- 未做：未在 SITL / 真机验证 Orbit、暂停继续、设 Home 与两种地形跟随模式的飞控回执；`baked` 的段间凸起安全性未做实飞验证。

---

## 58. 视频增强（H.265 / HUD 叠加 / 音频）与天线跟踪器（2026-12-21，GAP 5.3 / 5.8）

### 58.1 范围

对 GAP 中标为「半做」的 5.3 视频链路与「未做」的 5.8 天线跟踪器做实现补齐，
均落在标准版 / 拓展版（core 不含新增面板）。面板总数 51 → 52，档位 12 / 42 / 51 → 12 / 43 / 52。

### 58.2 视频增强

| 项 | 实现 | 入口 / 契约 |
|---|---|---|
| H.265/HEVC | `media::h265` 解包单 NAL/AP(48)/FU(49)、VPS/SPS/PPS 捕获；`media::hevc` 生成 hvcC + `hvc1.*` codec 串；server `Assembler` 枚举在 H.264/H.265 间分派，SDP 优先 H.264 回退 H.265 | `crates/media/src/h265.rs`、`hevc.rs`、`crates/server/src/video_rtsp.rs`、`proto/video.md` |
| HUD 遥测叠加 | `videoOverlay.ts` 按字段 id 读遥测快照生成文本行，半透明画布叠加；10 字段可多选、4 位置、不透明度、截图可选含 HUD（离屏合成），localStorage `rgcs.videoOverlay` | `web/src/studio/videoOverlay.ts`、`panels/VideoPanel.svelte`、`web/scripts/test-video-overlay.mjs` |
| 音频 | SDP 识别 PCMU/PCMA → RTSP 第二次 SETUP interleaved=2-3 → channel 2 RTP 过滤 → DV kind=3（8 kHz 时间戳 ×125）→ `G711Sink` Web Audio 播放；默认静音需手势解锁、音量可调，不支持安全降级 | `crates/media/src/g711.rs`、`web/src/lib/videoProtocol.ts`、`web/src/studio/audioSink.ts`、`proto/video.md` |

纪律：无数据的叠加字段显示 `--` 不显示 0；低电量/GPS fix<2 告警色；音频坏包只丢音频不影响视频；
音频帧不受视频关键帧门控；URL 凭据不广播（沿用既有脱敏）。
仍未做：RTSP/UDP、Digest / RTSPS、PLI / NACK、WebRTC / MSE 降级。

### 58.3 天线跟踪器

| 项 | 实现 | 入口 / 契约 |
|---|---|---|
| 指向解算 | `tracker::solve` 球面初始方位角 + Haversine 地面距离 + 曲率修正俯仰 + 斜距；飞行器位置 GPS_RAW_INT 优先、回落 GLOBAL_POSITION_INT；坐标无效（0,0/超范围/NaN）不产出 | `crates/server/src/tracker.rs`、`proto/tracker.md` |
| 控制面 | `tracker.configure`（enabled/lat/lon/alt 部分字段）/ `tracker.get` / `tracker.state` 广播（5 Hz），默认关闭只改内存状态 | `crates/server/src/lib.rs`、`web/src/studio/trackerFeed.ts` |
| 界面 | `TrackerPanel` 罗盘指针 + 俯仰刻度 + 距离读数 + 「用当前 GPS」一键填入；数据过期提示；「差分定位」预设纳入 | `web/src/studio/panels/TrackerPanel.svelte`、`trackerView.ts`、`presets.ts` |

边界：只给「指向目标的角度」，**不驱动舵机/硬件**；要转发飞行器位置给外部跟踪器用「NMEA 输出」面板（UDP）。

### 58.4 验证

- Rust：`cargo test --workspace` **1142 passed / 0 failed / 3 ignored**（media 74 项含 H.265 解包/hvcC/G.711，server 235 项含 tracker 5 项）。
- 前端：`npm test` **459 passed / 0 failed**（新增 test-video-overlay 9 项、test-audio 6 项、test-tracker 6 项、H.265 codec 透传 1 项）；
  `svelte-check` 0 errors / 3 既有 warning；`npm run lint` / `format:check` / `build` 通过。
- 契约：`test-edition`（12/43/52）、`test-presets`、`test-decode`、`test-video` 全通过。
- 未做：未在真实相机 / H.265 流 / 音轨 / 天线跟踪器硬件上人工验证；HUD 叠加与音频在真实浏览器需人工确认可读性与音量。

## 59. 统一连接管理与自动探测优化（2026-12-24）

> 注：本节的两段探测（先 preferred 后 fallback）、串口 1.2 s 单窗口、并发上限 24 已被 §60 / D-027 改为全候选并发 + 串口 3 s 窗口内循环重试；其余内容继续有效。

设计决策见 `docs/DECISIONS.md` D-026；契约见 `proto/frames.md` 的 `link.status` / `link.connect` / `link.disconnect`；架构见 `docs/ARCHITECTURE.md` §8。

### 59.1 实现

| 项 | 实现 | 入口 / 证据 |
|---|---|---|
| 唯一连接状态机 | `gcsd::link::supervise`：idle / connecting / connected / disconnected；命令、探测、重试、停止、参数复位与旧参数值清理都在此收口 | `crates/gcsd/src/link/mod.rs`、`crates/gcsd/src/lib.rs`（run 只组装并 spawn） |
| 候选规划 | 用户候选（`auto_connect`）→ `last_ok` → 默认枚举；同串口多波特率同组串行、整份计划去重；先 preferred 后 fallback | `crates/gcsd/src/link/plan.rs`（7 项单测） |
| 自动探测 | 命中必须是结构完整且 CRC 正确（含 CRC_EXTRA）的 MAVLink 帧（v1/v2/签名帧结构）；噪声跳过、分片、已读字节回放；`ProbeProgress` + `autoconnect_tracked` 进度；**TCP 窗口整窗 1.2 s**（SITL 冷启动首帧实测约 1.005 s，800 ms 会漏并让 SITL 退出） | `crates/transport/src/lib.rs`（26 项测试，新增 13）、`ProbeProgress` |
| 可配置重试 | `settings.link_retry_s`（null=跟 `--reconnect-delay` 默认 3 s；0=只试一轮；0.5–120=固定间隔）；已连接掉线同间隔；成功/新命令复位 `retry_attempt`；每轮重读设置 | `crates/server/src/settings.rs`、`web/src/studio/SettingsDock.svelte`、`crates/gcsd/src/link/mod.rs::RetryPolicy` |
| 停止 | `link.disconnect` 在 connecting（含 auto 探测）/disconnected（等待重试）同样有效；前端顶栏与面板在 connected→「断开」、connecting/disconnected→「停止」 | `crates/gcsd/src/link/mod.rs`、`web/src/App.svelte`、`web/src/lib/linkUi.ts` |
| `link.status` 扩展 | +9 字段：`source`、`retry_attempt`、`retry_in_s`、`retry_interval_s`、`probe_done`、`probe_total`、`last_ok`、`recent`、`candidates`；原 6 字段不变 | `crates/server/src/frames.rs`、`hub.rs`、`web/src/lib/decode.ts`、`proto/frames.md` |
| 持久化 | `data/link-state.json`（last_ok + recent ≤20，原子写）；旧 `last-link.txt` 仅只读迁移；前端删除连接相关 localStorage 与 `/settings` 候选拉取 | `crates/gcsd/src/link/store.rs`（6 项单测）、`web/src/App.svelte` |
| 前端纯逻辑 | `linkStatusText` / `linkActionLabel` / `linkRetryHint` / `probeProgressText` / `formatRetryCountdown` / `parseRetryInput`；`decode.ts` 统一解析 `link.status` 与 `hello.link` | `web/src/lib/linkUi.ts`、`web/scripts/test-link-ui.mjs`（18 项） |

### 59.2 验证（2026-12-24，本机 Windows）

- **Rust**：`cargo test --workspace --offline` → **1239 passed / 0 failed / 3 ignored**（61 个测试目标）；`cargo clippy --workspace --all-targets -- -D warnings` 0 告警；`cargo fmt --all -- --check` 通过。
  - 新增：`transport` 26 项（+13：合法 v2 心跳/前导噪声/随机 magic/截断/坏 CRC/未知 msgid/v1/签名帧/分片/超时/进度/取消）；`gcsd::link` 单测（plan 7、store 6、retry/interval/friendly 6）；`crates/gcsd/tests/link_lifecycle.rs` 4 个端到端用例（真实 gcsd 二进制 + 内存假飞控 + 手写 WS）：auto 命中与诊断落盘、手动失败 + `link_retry_s: 0` 停在 idle、auto 失败 + 0 停在 idle、掉线按 0.5 s 重连/恢复后成功/等待中停止。
- **前端**：`pnpm test` → **510 passed / 0 failed**（+18 项 `test-link-ui.mjs`）；`pnpm exec tsc --noEmit`、`pnpm check`（0 errors，3 条既有 CSS warning）、`pnpm lint`、`pnpm format:check`、`pnpm build` 通过；`check-panel-boundaries` 通过。
- **契约 + 架构**：9/9 通过（`check-dsl-types`、`check-proto-types`（扫描目录已含 `crates/gcsd/src/link`）、`check-frame-fields`（link.status 两端字段一致）、`check-i18n`、`check-cmd-numbers`、`check-panel-aliases`、`check-panel-boundaries`、`check-doc-counts`、`check-arch-boundaries`）。
- **SITL 探针（真实 ArduCopter SITL，instance 14 / tcp:127.0.0.1:5900）**：`node scripts/link-probe.mjs` → **25/25 通过**；`node scripts/probe-check.mjs --only link` → **ALL PASS**（1/1）。覆盖：auto 命中 SITL（endpoint 展开、source=auto、candidates/last_ok/recent、`link-state.json` 落盘、vehicle=true）；杀掉 SITL → disconnected（retry_attempt=1、retry_in_s≈1.0、error=链路中断、retry_interval_s=1.0）；同端口重启 SITL → 自动重连成功（attempt=0、error 清空）；第二次掉线等待中 `link.disconnect` → idle 且 2.5 s 内无重试；auto 指向关闭端口 → connecting（candidates/probe 进度帧 9/13）→ disconnected（attempt=1、error=自动连接没找到飞控）→ 重试中 `link.disconnect` → idle 且 2.2 s 内无新探测。
- **CI 夹具稳定性（ubuntu 偶发 `Ws::connect ConnectionRefused`）**：根因是 `Gcsd::start` 只用 TCP connect 判就绪，而 gcsd 在 `run` 最开头就 bind listener、之后才进入 `serve_on`；慢机上探测成功时 serve 可能还没开始 accept（`ws()` 里又只等 2 s）。修复：就绪改为真实 `GET /healthz` 返回 200；子进程 stdout/stderr 落盘，启动失败/WS 超时的 panic 附带日志尾部；WS 握手 5 s 重试；`link_lifecycle` 夹具也带 `--no-serial`（否则本机 COM14 真飞控会被全并发 auto 探测连上，让「auto 失败停 idle」用例失败）。本地连续 3 轮 `cargo test -p gcsd --test link_lifecycle` 均 4/4 通过。
- **既有 SITL 探针回归**：`probe-check --only ui` → ui-smoke **9/9 通过**；`--only foxglove` → foxglove-probe PASS（messageData received: 40）；`--only auth`、`--only transport` → PASS。

### 59.3 未验证 / 边界

- 未在真飞控（COM 串口 / BLE / 数传）上重跑自动探测与掉线重连；串口探测只由 `transport` 单测（duplex 假流）与旧有 SITL/假飞控测试覆盖。
- 未做浏览器交互截图；前端由 `linkUi.ts` 纯函数单测 + `decode.ts` 解析测试 + tsc/svelte-check/build 与后端协议集成测试（link_lifecycle / SITL 探针）覆盖。
- ArduCopter SITL 单客户端语义：对 SERIAL0 探测超时后断开会让刚启动的 SITL 退出（既有行为）；本轮通过 TCP 探测窗口 1.2 s 覆盖冷启动首帧（约 1.0 s）来避免误杀，未改 SITL。
- 真机 `--reconnect-delay` 与新 `link_retry_s` 的优先级：设置里有值（含 0）时以设置为准；null/缺省走启动参数；设置面板留空 = 跟随启动参数。

## 60. 连接弹窗可用性修复与全候选高并发探测（2026-12-24）

设计决策见 `docs/DECISIONS.md` D-027；契约见 `proto/frames.md` 的 `auto` 探测规则；架构见 `docs/ARCHITECTURE.md` §8。

### 60.1 实现

| 项 | 实现 | 入口 / 证据 |
|---|---|---|
| 弹窗不被截断 | `.linkpop` 宽度 `min(360px, calc(100vw - 16px))`、`max-height: calc(100vh - 48px)` / `calc(100dvh - 48px)`、`overflow-y: auto`、`overscroll-behavior: contain`、`box-sizing: border-box` | `web/src/App.svelte`（`.linkpop`） |
| 多种关闭方式 | 透明遮罩 `.linkpop-mask`（fixed inset:0，点外部关闭）+ 面板右上角「×」`.linkx` + `$effect` 里 window `keydown` 的 `Escape`（cleanup 移除监听）；原「连接」按钮仍可切换 | `web/src/App.svelte`（markup / effect / CSS） |
| 全候选并发 | `attempt_auto` 合并 `preferred + fallback` 一次 `autoconnect_tracked`；`buffer_unordered(AUTO_PARALLEL=32)`；首个完整有效帧胜出，其余 future 立即 drop | `crates/gcsd/src/link/mod.rs`、`crates/transport/src/lib.rs` |
| 串口窗口内循环 | 串口组 3 s 总窗口：每轮 open → `probe_mavlink(min(1.2 s, remaining))`；失败换波特率/下一轮，轮间 120 ms cancel-aware；TCP 整窗 1.2 s、UDP 3 s | `crates/transport/src/lib.rs::probe_group` |
| SITL 测试隔离 | 新增 `gcsd --no-serial`：auto 默认枚举跳过本机串口（只留 TCP 5760/5763/5762 + UDP 14550）；`transport::auto_groups_without_serial()`；`scripts/link-probe.mjs` 启动时带 `--no-serial` | `crates/gcsd/src/main.rs`、`crates/transport/src/lib.rs`（+1 单测）、`scripts/link-probe.mjs` |

### 60.2 验证（2026-12-24，本机 Windows，真实 PX4 1.18.0-rc @ `serial:COM14:115200`）

- **真实飞控冷启动（过期 last_ok + 空候选）**：临时目录 `link-state.json.last_ok=udpout:127.0.0.1:14571`、`settings.auto_connect=[]`、`link_retry_s=0`，`gcsd --data-dir <tmp> --no-params`：日志 `02:03:59.737937 链路端点 endpoint=auto` → `02:03:59.776519 并发探测命中 endpoint=serial:COM14:115200`（23.6 ms）→ `02:03:59.777036 链路已建立`，总 **39 ms**。同一场景旧版（D-026 两段式）在本轮早些的日志 `.tmp/gcsd-dev.log` 为 `01:45:48.519` 开始 → `01:45:57.958` 建链，约 **9.4 s**。
- **真实飞控热启动**：正式数据目录（`last_ok=serial:COM14:115200`）`02:04:13.939962 链路端点` → `02:04:13.978026 命中`（23.3 ms）→ `02:04:13.978563 链路已建立`，总 **38.6 ms**；WS `link.status`：`phase=connected`、`source=auto`、`endpoint=serial:COM14:115200`、`vehicle=true`、12 组候选（并发语义下 `candidates[0]` 为 preferred 的 COM14）。
- **Rust**：`cargo test --workspace --offline` → **1240 passed / 0 failed / 3 ignored**（61 个测试目标，transport 27 项含新增 `auto_groups_without_serial_keeps_tcp_and_udp_only`）；`cargo clippy --workspace --all-targets -- -D warnings` 0 告警；`cargo fmt --all -- --check` 通过。
- **SITL 探针**：`node scripts/link-probe.mjs`（带 `--no-serial`，真实 ArduCopter SITL `tcp:127.0.0.1:5900`）→ **25/25 通过**；`node scripts/probe-check.mjs --only link` → ALL PASS。全并发下 5 个候选（SITL 用户候选 + 5760/5763/5762 + 14550）同时探测，仍验证命中/掉线重试/重启重连/等待中停止/auto 失败停止。
- **前端**：`pnpm test` → **510 passed / 0 failed**；`pnpm exec tsc --noEmit`、`pnpm check`（0 errors，3 条既有 warning）、`pnpm lint`、`pnpm format:check`、`pnpm build` 通过；`web/dist` 已更新。
- **契约 + 架构**：9/9 通过（含 `check-frame-fields`、`check-proto-types`、`check-arch-boundaries`）。
- **既有 SITL 探针回归**：本轮改动前 `probe-check --only ui`（9/9）、`--only foxglove`、`--only auth`、`--only transport` 均通过；改动只涉及 `App.svelte` 弹窗 CSS/事件与 Rust 探测，未触碰这些路径。

### 60.3 未验证 / 边界

- **未做浏览器自动化截图**：弹窗滚动/遮罩/Esc/× 由 `svelte-check`（0 errors）、`build` 与代码审查确认，未在真实浏览器里做像素级回归；如页面仍是旧版请强制刷新以加载新 `web/dist`。
- 全并发下用户候选不再是硬优先：若真飞控（COM14 约 20 ms）与 SITL（首帧约 1 s）同时在线，真机先赢；SITL 探针用 `--no-serial` 隔离。
- 本轮开始前曾观察到一次连续 30 s 自动探测失败（旧二进制、旧进程刚停 COM14 后），随后无法复现（重启/直读 COM14 均 5–24 ms 命中）；串口 3 s 循环重试是对此类首帧慢的兜底，不宣称已定位那次根因。
- 未重新在 BLE/数传/其它串口真机上计时；真机串口路径仅在本机 COM14 验证。

### 60.4 安装验证补充：过期 `last_ok` 波特率不再挡住默认波特率（2026-12-24）

- **现象**：把 main（397547c）安装为 Extended 桌面版并启动后，`link.status` 一直 `disconnected`：`last_ok=serial:COM14:57600`、`candidates[0]="serial:COM14:57600"`；12 组候选里没有 `serial:COM14:115200 → serial:COM14:57600`。桌面数据目录 `%APPDATA%\com.rgcs.gcs\data` 只有旧 `last-link.txt=serial:COM14:57600`（2026-12-21 写入，无 `link-state.json`），而真实 PX4 在 COM14:115200。
- **根因 1（候选丢失）**：`plan.rs` 对「同物理端点整组去重」时，把默认枚举的 `serial:COM14` 组（115200/57600）整个丢掉；`last_ok` 单波特率组因此成了 COM14 的唯一候选 → 每轮只在 57600 上探，永不尝试 115200。D-026 起即存在，直到安装版用真实旧数据才暴露。
- **根因 2（DTR 复位风暴）**：错波特率下 `probe_mavlink` 几毫秒就因读错误/EOF 返回，串口 3 s 循环会立刻重开端口，实测每 ~130 ms 一次；每次 open 触发 DTR 复位，真飞控 USB CDC 最终进入 PnP phantom（`Present=False`、`CM_PROB_PHANTOM`，COM14 从系统端口列表消失，普通重扫无法恢复，需要重新插拔/重新上电）。
- **修复**：① 默认组跟前段共享串口时，把组内未出现的波特率并入前段串口组（仍同组串行）；② 若 `last_ok` 的端口在默认组里，沿用默认组波特率顺序（115200 在前），非默认波特率才插组首；`last_ok` 的波特率也并入用户已点名的同端口组；③ 串口组内每个尝试必须等满 `SERIAL_SLICE`（1.2 s，可 cancel）再换波特率/重开，重开间隔 ≥1.2 s。`plan.rs` 单测 7→10（新增 `stale_last_ok_baud_does_not_hide_default_baud`、`preferred_serial_group_absorbs_default_bauds_instead_of_losing_them`、`last_ok_baud_outside_defaults_still_goes_first`）。
- **验证（2026-12-24 19:15 完成）**：`cargo test -p gcsd --lib link::plan` 10/10、`cargo test -p transport` 27/27、全量 **1243 passed / 0 failed / 3 ignored**、clippy 0、fmt 通过；修复后用 release 实际安装包（`5934042`，`%LOCALAPPDATA%\RGCS`）验证：将飞控 USB 重新插拔后 COM14 恢复（PnP OK），桌面应用自动重连成功——`link.status` `phase=connected`、`source=auto`、`endpoint=serial:COM14:115200`、`vehicle=true`、`retry_attempt=0`，候选首项 **`serial:COM14:115200 → serial:COM14:57600`**，`link-state.json` 写入 `last_ok=serial:COM14:115200`（recent: 115200, 57600），窗口顶栏显示「飞控在线 AUTO.LOITER 已锁定」。
- **升级后仍显示旧界面的坑（已处理）**：旧 v0.5.0 在 WebView2（`%LOCALAPPDATA%\com.rgcs.gcs\EBWebView`）留下旧页面/JS/HTTP 缓存，仍接管同源 `http://127.0.0.1:47823`，所以新装文件已生效但窗口还是旧前端（无 ×/停止）。将 `EBWebView` 改名备份（等价清缓存）并重启 `RGCS.exe` 后恢复新版 UI；用 CUA 可访问性树确认新弹窗有「停止」「关闭连接面板（Esc）」按钮，点击 × 后弹窗关闭。程序/端口侧核对：安装目录 `web/assets/index-B4PTdfbt.js` 与 47823 HTTP 返回的 JS 均含 `linkpop-mask`、`linkx`、`Escape`，`gcsd.exe` 哈希与 release 产物一致，`--version` 为 `0.5.0 (edition: extended)`。

## 61. 全局界面 i18n P1：词典、全局 locale 与门禁（2026-12-24）

设计见 `docs/DECISIONS.md` D-028；使用与边界见 `docs/I18N.md` §0；方案来源：ArtCraft 会话（`session-61fab22c…`）最后一轮「我想做多语言支持，该怎么做好」。用户选择 **en + zh-CN 同步、默认仍 zh-CN**。

### 61.1 实现

| 项 | 实现 | 入口 / 证据 |
|---|---|---|
| 源词典 + 译文 | `web/src/locales/en.json`（源，英文语义 key）与 `zh-CN.json`；**246 key**（shell/connection/preset/errors） | 两份 JSON；`check-ui-i18n` 校验 key 集/非空/占位符一致 |
| 纯函数翻译 | `translate(locale, key, params)`：查词典 → 回退 en → 回退 key；`{name}` 显式插值；零 Svelte 依赖 | `web/src/lib/i18n/translate.ts`、`web/scripts/test-ui-i18n.mjs` |
| 全局 locale | `lang.svelte.ts` 唯一 `$state lang`（localStorage `rgcs.lang` 兼容旧值）：`currentLocale()`→`zh-CN`/`en`、`setLocale()`、`t(key, params)`；保留 `currentLang()/setLang()/toggleLang()`；语言按钮同时切界面与参数/枚举/字段原文 | `web/src/lib/i18n/lang.svelte.ts`、`web/src/App.svelte` 顶栏 |
| 外壳迁移 | App.svelte：顶栏、语言开关、更多菜单、连接弹窗、tooltip、hint/linkNote、布局下拉；`FlightStatus.svelte`：模式/解锁/电池/GPS/告警/告警浮层；`labels.ts`：20 个预设显示名 + 分组 + 摘要（只改显示，id/存储不变）；`EDITION_NAME` 在 EN 显示 `EDITION_ENGLISH` | `web/src/App.svelte`、`web/src/studio/FlightStatus.svelte`、`web/src/lib/i18n/labels.ts` |
| 纯逻辑接 locale | `linkUi.ts` 的 status/action/retry/probe/countdown/parseRetryInput 与 `linkTraffic.trafficTooltip` 增可选 `locale`（默认 `zh-CN`，旧测试/旧调用输出不变）；新增与语言无关的 `linkActionKind()`（App 不再按中文 `'断开'` 做条件）；`parseRetryInput(text, locale)` | `web/src/lib/linkUi.ts`、`web/src/lib/linkTraffic.ts`、`web/scripts/test-link-ui.mjs`、`test-link-traffic.mjs` |
| 自绘下拉 | `fancySelect` MutationObserver 补 `characterData: true`：option 文字随语言切换变化时按钮文案即时更新（实测原先要等 ≤300 ms 轮询） | `web/src/studio/fancySelect.ts` |
| 门禁 | `scripts/check-ui-i18n.mjs`：① en/zh-CN key 集一致、非空；② `{name}` 占位符一致；③ `t('…')`/`translate(locale,'…')` 引用存在（191 个静态引用）；④ 硬编码中文 baseline 只许降不许升（`scripts/ui-i18n-baseline.json`：web 56844 字 / rust 54353 字；`App.svelte` 41 字、`FlightStatus.svelte` 0 字）。接入 `ci.yml` / `release.yml` / `pre-commit.ps1`；README 契约门禁 9→10 项 | `scripts/check-ui-i18n.mjs`、`scripts/ui-i18n-baseline.json` |

### 61.2 验证（2026-12-24，本机 Windows）

- **前端单测**：`cd web; pnpm test` → **519 passed / 0 failed**（510 → 519：`test-ui-i18n.mjs` 4 项 + `test-link-ui.mjs` 新增 linkActionKind/EN 4 项 + `test-link-traffic.mjs` EN 1 项）。
- **静态门禁**：`pnpm exec tsc --noEmit` 0；`pnpm check` 0 errors / 3 既有 CSS warning；`pnpm lint` 0；`pnpm format:check` 通过；`pnpm build` 通过（新 `index-CaDsMv58.js`）。
- **UI i18n 门禁**：`node scripts/check-ui-i18n.mjs` → `[ok] 词典 246 个 key（en/zh-CN 一致，占位符一致）；t() 引用 191 个 key 全部存在；硬编码中文：web 56844 字 / rust 54353 字`。**注入验证**：往 `linkUi.ts` 追加 7 个中文字符 → `[fail] 硬编码中文上升 web/src/lib/linkUi.ts: baseline 0 → 现在 7`，恢复后重新通过。
- **真实浏览器（headless Edge + CDP，1500×950，全新 profile；测试 gcsd 18080 + 新 dist）**：
  - 默认（`rgcs.lang` 未设置）：顶栏「连接/未连接/模式 —/锁定 —/电池 —/GPS —/告警/布局/飞行/编辑布局」中文，预设下拉 20 项为中文（飞行…），语言按钮「中文」。
  - 点语言按钮 → EN：`localStorage.rgcs.lang='en'`；**顶栏（排除弹窗）CJK=0**（`RGCS EN Not connected Mode — Armed — Battery — GPS — Alerts Connect … Extended ☆ Layout Flight … Edit layout`）；预设下拉 20 项 CJK=0（Flight / Attitude & 3D / Build check …）；连接弹窗 `.lerr` 之外 **CJK=0**（Endpoint / Source / Retry interval / Heartbeat / Down / Up / Auto-connect / Manual connect …；`fsel-btn` 为 `Serial / USB` 等英文；状态 `Not connected`）；更多菜单 CJK=0（`Top bar / View / Page diagnostics …`）。
  - 弹窗里的 **`.lerr` 后端错误句仍为中文**（110 个 CJK）：`自动连接没找到飞控：本轮已试过 4 组候选…` —— P2 改 `{code, params}` 前的预期边界（`popCjk=112 → withoutErrCjk=0`）。
  - 再点语言按钮 → 中文恢复（`rgcs.lang='zh'`、按钮「中文」、顶栏/弹窗恢复中文）。
  - 关闭方式：点 × → `.linkpop` 消失；再开 → 派发 `Escape` → 消失。截图：`.tmp/i18n-p1/zh-CN.png`、`.tmp/i18n-p1/en.png`（临时目录，未入库）。
- **参数层旧门禁**：`node scripts/check-i18n.mjs` 仍通过；其余契约门禁（`check-dsl-types` 等）随后全量复跑。

### 61.3 未验证 / 边界

- **未迁移（P2/P3）**：`SettingsDock` 与 50+ 面板正文/标题仍中文（EN 截图里地图工具栏「动作/虚拟摇杆/状态总览/曲线」等仍中文；面板正文未动）；后端 `link.status.error`、`bt.error`、参数导入提示、`commandNotice` 等仍是中文句子。
- 预设显示名/摘要在 `labels.ts` 映射；新增预设 id 忘加词典会回退中文原名（硬编码门禁按文件计数，不逐个强制 preset id）。
- 硬编码 baseline 是「去注释后按字符数」的粗粒度防回退，不是零硬编码证明；`web/src` 中仍大量中文在未迁移的面板与领域数据里。
- 未在真实的手机 WebView / Android / Tauri 桌面重装包上复测本轮 i18n（本轮只在 headless Edge + 测试 gcsd 18080 上验证；旧的已安装桌面版仍是 5934042，不含本轮前端）。
- 未新增语言（ja/ko）；新增语言只需词典 + CATALOGS 注册（见 I18N.md §0.3）。

## 62. 连接族错误结构化：稳定码 + 参数 + 词典渲染（P2 / D-029，2026-12-24）

目标：解决 P1 遗留的「EN 外壳里连接弹窗红色 `.lerr` 仍是中文整句」。只做连接族（`link.status.error` / `link.error` / `bt.error`），后端发稳定 `error_code` + `error_params` + 英文回退 `error/message`，前端按词典渲染（默认 zh-CN，切 EN 即英文）。

### 62.1 实现

| 项 | 实现 | 入口 / 证据 |
|---|---|---|
| 词典 | en/zh-CN 各 **262 key**（+16 `errors.*`：`link.autoprobe_failed`、`serial_access_denied`、`serial_not_found`、`serial_open_failed`、`tcp_refused`、`tcp_timeout`、`port_busy`、`open_failed`、`interrupted`、`interrupted_detail`、`bad_endpoint`、`bt.scan_failed`、`command_bad_request`、`command_busy`、`command_not_switchable`、`command_not_disconnectable`） | `web/src/locales/en.json`、`zh-CN.json`；zh 保留原中文文案，en 英文 |
| Rust 协议 | `Frame::LinkStatus` + `LinkState`/`Hub::link_status_frame` 新增 `error_code: String`、`error_params: Value`；`Hub::set_link_error(code, params, msg)`；`set_link_phase("connected")` 同时清 `error_code/error_params`；`gcsd::link::LinkFailure{code, params, message}` 统一上报 | `crates/server/src/frames.rs`、`hub.rs`、`crates/gcsd/src/link/mod.rs` |
| 产生点 | `friendly_link_error(raw, endpoint)` → serial access denied / not found（含 Windows `Could not find`）/ open_failed；TCP refused / timeout / port busy / open_failed；掉线 `link.interrupted` / `link.interrupted_detail`；auto 失败 `link.autoprobe_failed{groups}`；端点解析失败 `link.bad_endpoint{detail}`（同时 `link.error`) | `crates/gcsd/src/link/mod.rs` |
| 命令错误 | `link.error` 的 `code` 保持 `bad_endpoint`/`bad_request`/`busy`/`not_switchable`；`message` 改英文回退；`bt.error` 加 `error_code=bt.scan_failed`、`error_params={detail}`、英文 `message` | `crates/server/src/ws/system.rs` |
| 前端解析 | `LinkStatusFrame`/`BtErrorFrame` 增必填 `error_code`、`error_params`；`parseLinkStatus` 对旧后端默认 `''`/`{}`；`errorParamsOf` 只保留 string/number | `web/src/lib/decode.ts` |
| 前端渲染 | `linkErrorText(meta, locale='zh-CN')`：有 `error_code` 且词典有 `errors.<code>` → `translate(locale, key, error_params)`；否则回退 `error`（旧后端/未知码）；空 → ''。`linkCommandErrorText(code, locale)` 映射 bad_request/busy/not_switchable（bad_endpoint 走 `link.status`）。App：`linkError` derived 供 `.lerr` 与 `linkTip` tooltip；`link.error`/`bt.error` 分支按词典设 `linkNote` | `web/src/lib/linkUi.ts`、`web/src/App.svelte` |
| 测试/探针 | `link_lifecycle` 断言 `link.tcp_refused`+endpoint、`link.autoprobe_failed`+groups、`link.interrupted`+空 params、重连清空；`link-probe.mjs` auto 失败改断言错误码/参数/英文；`test-link-ui.mjs` +4；Rust 单测更新 | `crates/gcsd/tests/link_lifecycle.rs`、`scripts/link-probe.mjs`、`web/scripts/test-link-ui.mjs`、`crates/gcsd/src/link/mod.rs` |
| 文档 | `proto/frames.md` 字段/错误码表/`link.error`/`bt.error`；本 ADR D-029；I18N §0.5；本文 §62；ARCHITECTURE §9；PITFALLS F37；CHANGELOG；README | 各文档 |

### 62.2 验证（2026-12-24，本机 Windows，Rust 1.101.0）

- **Rust**：`cargo test -p server --lib` → **242 passed / 0 failed / 1 ignored**；`cargo test -p gcsd --lib` → **181 passed**；`cargo clippy --workspace --all-targets -- -D warnings` → 0；`cargo test -p gcsd --test link_lifecycle` → **4 passed**（含新字段断言）；`cargo build -p gcsd` 成功。
- **真实 SITL 探针**：`node scripts/link-probe.mjs`（ArduCopter SITL）→ **25/25 PASS**；auto 失败断言 `error_code === 'link.autoprobe_failed'`、`error_params.groups === candidates.length`、`error` 含 `Auto-connect found no vehicle`；掉线 `error` 为英文回退 `Link interrupted (heartbeat timeout or peer p…`。
- **前端**：`pnpm exec tsc --noEmit` 0；`pnpm check` **0 errors / 3 warning**；`pnpm lint` 0；`pnpm format:check` 通过；`pnpm test` → **523 passed / 0 failed**（519 → 523：+decode 旧后端默认 + `linkErrorText` zh/en/未知码 + autoprobe/interrupted/bt.scan_failed + `linkCommandErrorText`）；`pnpm build` 成功。
- **UI i18n 门禁**：`node scripts/check-ui-i18n.mjs` → `[ok] 词典 262 个 key；t() 引用 191 个 key 全部存在；硬编码中文：web 56844 字 / rust 53947 字`（rust 已从 54353 固化下降；`link/mod.rs` 215 字）。
- **真实浏览器（headless Edge + CDP，1500×950，新 profile，`--no-serial` 测试 gcsd 18080 + 新 dist + `link_retry_s: 0`）**：
  - 默认/中文：`.lerr` 为「自动连接没找到飞控：本轮已试过 4 组候选（…」；截图 `.tmp/i18n-p2/zh-p2.png`。
  - 切 EN：`rgcs.lang=en`；`headerCjk=0`、**`popCjk=0`（含 `.lerr`）**；`.lerr` = `Auto-connect found no vehicle: tried 4 candidate groups (configured candidates, last successful endpoint, every local serial port at 115200/57600, TCP 5760/5763/5762 and UDP 14550)…`；`lerrCjk=0`、含英文与 4 组；pill title tooltip 末尾也是同英文错误；截图 `.tmp/i18n-p2/en-p2.png` 已目视确认为英文红字。
  - 切回 zh：`.lerr` 恢复中文含「4 组候选」；× 关闭弹窗正常；测试 gcsd 与 headless Edge 进程均已清理。

### 62.3 边界 / 未验证

- **仅连接族**。`/settings`、固件、任务、日志、参数导入提示、`commandNotice`、`error` 帧其它 code 的后端错误句仍是中文；`SettingsDock` 与面板正文（P3）未迁；`parseRetryInput` 仍默认 zh-CN。
- 新增错误码若忘了加词典条目，新前端回退英文 `error`（不空白但不本地化）；`error_params.detail` 是 OS 原生诊断文本，语言由系统决定。
- `t()` 静态引用仍是 191（`errors.*` 动态查找，不计入）；硬编码 baseline 只降不升。
- 未重装桌面版：已安装的 `%LOCALAPPDATA%\RGCS` 仍是 `5934042` 旧构建，不含 P1/P2 前端；本轮只在测试 gcsd + headless Edge 验证。

## 63. 设置域本地化：SettingsDock 词典化 + /settings 结构化错误（P3 首块 / D-030，2026-12-24）

目标：EN 模式下打开设置抽屉整块无中文；`/settings` 后端失败也能按当前语言显示。范围：SettingsDock + signingBadge + UI 缩放档位 + parseRetryInput locale + `/settings` POST 错误；其它面板/域后续。

### 63.1 实现

| 项 | 实现 | 入口 / 证据 |
|---|---|---|
| 词典 | en/zh-CN 各 **375 key**（+113：`settings.*` 95 + `errors.settings.*` 18） | `web/src/locales/en.json`、`zh-CN.json` |
| SettingsDock | 全部标题/字段/长说明/占位符/按钮/提示改 `t()`；错误状态 `UiNote{key,params}` / `ApiNote{raw,code,params}` + `noteText`；成功提示存枚举，切换语言即时重渲染；`parseRetryInput(retryText, currentLocale())` 存 `errorKey` | `web/src/studio/SettingsDock.svelte` |
| 依赖 | `signingBadge(state, locale='zh-CN')` 全走 `settings.signing.badge*`；SettingsDock `$derived(signingBadge(view,currentLocale()))`；`UI_ZOOM_CHOICES` 的自动改 `settings.zoom.auto`；`RetryInputResult` 增 `errorKey` | `web/src/studio/signingFeed.ts`、`lib/uiZoom.ts`、`lib/linkUi.ts` |
| 后端错误 | `SettingsError{code,params,message}`（英文回退 + Display）；`parse_signing_key/parse_signing_patch/parse_log_retention_patch/AppSettings::save` 返回它；`POST /settings` 的 400/403/500 响应新增 `error_code`/`error_params`（保留 `error`）；18 个码如 `settings.log_retention_out_of_range{value}`、`settings.signing_link_id_out_of_range{value}`、`settings.signing_bool_invalid{field}`、`settings.signing_key_length{length}`、`settings.forbidden`、`settings.invalid_json{detail}`、`settings.save_write_failed{detail}` | `crates/server/src/settings.rs`、`lib.rs` `settings_post` |
| 测试 | Rust 新增 `settings_errors_carry_code_params_and_english_fallback`（server lib 242→243）；web 新增 `test-ui-i18n` P3 词条/错误码覆盖（扫描 `settings.rs`+`lib.rs`，至少 18 码均对应 `errors.settings.*`）、`test-signing` EN 徽标、`test-link-ui` `errorKey` + settings 错误码渲染 | 各测试文件 |
| 门禁/baseline | `check-ui-i18n`：词典 375 key、`t()` 引用 266、硬编码 web **56844→55139**（SettingsDock 1622→0、signingFeed 256→175、uiZoom 2→0）/ rust **53947→53788** | `scripts/ui-i18n-baseline.json` |

### 63.2 验证（2026-12-24，本机 Windows）

- **Rust**：`cargo fmt --all -- --check` 0；`cargo clippy --workspace --all-targets -- -D warnings` 0；`cargo test -p server --lib` **243 passed / 1 ignored**；`cargo test -p gcsd --lib` **181 passed**。
- **前端**：`pnpm exec tsc --noEmit` 0；`pnpm check` 0 errors / 3 warnings；`pnpm lint` 0；`pnpm format:check` 通过；`pnpm test` **526 passed / 0 failed**；`pnpm build` 成功。
- **headless Edge CDP（1500×1000，新 profile，测试 gcsd 18080 + 新 dist + `--no-serial`）**：
  - 默认 zh：打开设置抽屉（标题「设置」）CJK=1208；「自动」档位、中文说明正常；`zh-p3.png`。
  - 切 EN：**设置抽屉整块 CJK=0**（`hasSettings/MCP server/Low-battery threshold/Auto-connect/Save` 均 true）；chips = `Auto, 100%, …, 200%`；签名徽标 `Disabled`；`en-p3.png`。
  - 四类前端校验（EN，均 CJK=0）：语音阈值 999 → `Low-battery threshold must be an integer percentage between 5 and 90`；保留天数 9999 → `Retention days must be an integer between 0 and 3650 (0 = off)`（`.err` 与就地块）；重试间隔 0.25 → `Retry interval must be 0 (one attempt only) or 0.5–120 seconds; leave blank to follow the startup option`；签名密钥 `zz` → `The signing key must be 64 hexadecimal characters (0-9 a-f, A-F allowed) and must not be all zeros`。
  - 切回 zh：同一错误即时变中文（如 `重试间隔只能是 0（只试一轮）…`、`保留天数必须是 0–3650 的整数（0 = 关闭）`），徽标「未启用」、档位「自动」。截图 `en-p3-voice.png`、`en-p3-retention.png`、`en-p3-retry.png`、`en-p3-signing.png`、`zh-p3-signing.png`（`.tmp/i18n-p3/`，未入库）。
  - 真实 `POST /settings` 400 响应：`{log_retention_days:9999}` → `error_code=settings.log_retention_out_of_range, error_params={value:9999}, error="log_retention_days is out of range: 9999 (expected 0..=3650)"`；`mavlink_signing_link_id:300` → `settings.signing_link_id_out_of_range{value:300}`；`mavlink_signing_enabled:"yes"` → `settings.signing_bool_invalid{field:...}`；坏 JSON → `settings.invalid_json{detail}`；`{log_retention_days:0}` 200 ok。测试 gcsd 与 headless Edge 已清理。

### 63.3 边界 / 未验证

- 仅设置域。其余 50+ 面板正文、`SettingsDock` 之外的部件与其它域后端错误仍中文（P3 后续逐块）。
- 后端 `error_params.detail` 可含 OS/JSON 解析器英文原文（诊断细节）；fetch 异常 `detail` 为浏览器原生字符串。
- 未重装桌面版；验证在测试 gcsd + headless Edge。
- 提交前全量门禁通过：Rust 全 workspace **1244 passed / 0 failed / 3 ignored**、fmt/clippy 0；web tsc/check/lint/format/test **526**/build；10 项契约门禁通过。CI 结果见提交后记录。

## 64. 全量前端国际化收尾：剩余面板、数据层与运行时残留（D-031，2026-12-25）

目标：P3 首块之后把剩余全部前端界面/数据层迁完，EN 下 20 个预设的静态界面无中文，英文/中文可即时切换。

### 64.1 实现

| 项 | 实现 | 入口 / 证据 |
|---|---|---|
| 剩余面板/模块 | 8 组互斥并行迁移 142 文件；新增 6451 key（`full.<group>.*`），词典合计 **7189 key**；状态/校验/提示改 `{key,params}` 或 getter | `web/src/studio/panels/**`、`studio/*.ts`、`App.svelte`、`render/*`、`lib/*`、`web/src/locales/{en,zh-CN}.json` |
| 参数名数据 | `paramNames.ts` +343 key；`localizeParamTable/localizeParamLabel/localizeParamHint/localizeParamUse`（保留原表/测试）；PidPanel/ActuatorsPanel 接入 | `web/src/lib/paramNames.ts`、`PidPanel.svelte`、`ActuatorsPanel.svelte` |
| 声明式定义 | 19 个 `defs/*.json` 不改；`defs-i18n-a.json` 170 条 + `defs-i18n-b.json` 342 条中文→英文映射，`defs-i18n.ts`（`defText/localizeDef`），PanelEditor 全部显示点接线 | `web/src/studio/panels/dsl/` |
| 其它数据/后端来源 | `providerName(id, locale)` 本地化 `data/providers.yaml` 9 个地图源名（MapPanel/OfflineMap）；FileManagerPanel 根标签按 id；DFU 无设备提示 `noneDetail`；`command.error` 已知 code（not_supported/busy/armed）→`errors.command.*`；`passthrough.error/denied` →`errors.passthrough.*` | `web/src/lib/providers.ts`、`FileManagerPanel.svelte`、`DfuPanel.svelte`、`commandFeed.ts`、`passthroughFeed.ts` |
| 入口缓存 | `no_cache_html` 中间件：`text/html` 响应加 `Cache-Control: no-cache`（F35） | `crates/server/src/lib.rs`；测试 gcsd `/` 响应头实测 `no-cache` |
| 跨模块接线 | `writeParamChanges(..., currentLocale())`（4 个分析视图）；Px4ReviewView 图表 builder/chartLabels 传 locale；AnalysisToolView/LogPanel 用 `localizeAnalysisTool`/`phaseLabel`/`statusLabel`；MapPanel 用 `cmdName/frameName/paramLabels/actionGroups`；RateTracking/DfuPanel `stageText(...,currentLocale())`；Calib/AccelCalib 用 `sideLabel/sideHint`、`calibrationBlock(currentLocale())`；Passthrough `fieldErrorText/read/writeEscConfigFrom/To(...,currentLocale())`；escConfig 内部 `resolveEscHardware(init, locale)`；PidPanel/Actuators 本地化参数表 | 各面板与 `lib/linkUi`、`escConfig`、`px4Charts`、`analysisParamApply`、`calibProtocol`、`firmwareFeed`、`osdFeed`、`commandFeed` 等 |

### 64.2 验证（2026-12-25，本机 Windows）

- **前端**：`tsc --noEmit` 0；`svelte-check` **0 errors / 3 warnings**（RtkPanel 2、SettingsDock 1 既有 CSS）；`eslint` 0；`format:check` 通过；`pnpm test` **526 passed / 0 failed**（修复过程曾发现 1 个自写测试的 `errors.` 前缀问题，已改）；`pnpm build` 通过。
- **i18n 门禁**：`check-ui-i18n`：词典 **7189 key**（en/zh 一致、占位符一致）、`t()` 引用 **5006** 全部存在；web 硬编码 **55139 → 666 字**（8 文件，全为逻辑值/匹配正则/兼容常量：registry 284、presets 146、analysisCatalog 126、SensorMounts 97、Geofence 7、AccelCalib 2、CompassCalib 2、MapPanel 2）；rust 保持 53788 字。
- **Rust**：全 workspace **1244 passed / 0 failed / 3 ignored**；fmt/clippy 0；10 项契约门禁通过。
- **真实浏览器（headless Edge + CDP，1500×1000，新 profile，测试 gcsd 18080 + 新 dist + `--no-serial`）**：
  - `/` 响应头 `Cache-Control: no-cache`。
  - EN 默认视图：`cjk=0`；20 个预设逐一选择并读取整页 `body.innerText`：**20/20 预设 `cjk=0`**（含 Flight/Planning/Params & backup/Preflight/Attitude & 3D/Build check/Actuators & frame/Sensor calibration/Tuning/Vibration & spectrum/Link diagnostics/Serial & passthrough/ROS 2 data/Debug analysis/MAVLink signing/Safety settings/Camera & gimbal/RTK/PX4 log review/Log analysis）；无 `full.full-*` 裸 key、无 undefined/[object Object]。
  - EN 设置抽屉 `cjk=0`；AI 抽屉 `cjk=0`；更多菜单 `cjk=0`；切回中文：`rgcs.lang=zh`、CJK=552（中文界面正常）、无裸 key。
  - 巡检过程中由动态后端来源暴露并已修复：回放模式 `RAW_IMU` 命令 `not_supported` 中文错误（→`errors.command.not_supported`）、文件管理根标签（日志/固件缓存/导出文件/瓦片缓存）、DFU 无设备提示、passthrough `not_supported` 错误、`Esri 混合` 地图源名。截图：`.tmp/i18n-p4/en-settings.png`、`en-ai.png`、`en-more.png`、`zh-planning.png`、`en-home.png`（部分为修复前，仅作过程记录）。
  - 测试 gcsd/Edge 随后清理（见交付说明）。

### 64.3 未迁 / 边界

- **Rust 后端文案未迁**：204 文件 / 53788 CJK 字（日志、agent 工具说明/返回、logtools/tuning 分析结果与 warnings、各 `*.error` 的 message 等）。正常浏览、切 20 预设、设置/AI/更多菜单在 EN 下为英文；**触发未迁的后端错误或运行分析后，结果仍可能显示中文**（例如 analysis 结果 reason/warnings、文件/固件其它错误）。本轮未把这些域全部改为 code+params。
- 外部数据原样显示（用户日志文件名如 `log_81_未知日期.ulg`、地图/参数元数据原文等）。
- 部分静态数组快照在模块加载时按语言生成（trackerView 方位、messagesFeed severity 等），切换语言后可能需刷新；主要界面文案即时更新。
- 未在真机/Android 上复测；桌面版安装结果见最终说明。

## 65. Rust 后端 i18n（D-032，2026-12-25，进行中）

目标：后端生成的错误/分析结果也能随界面语言（EN/中文）切换。

### 65.1 实现

| 项 | 实现 | 证据 |
|---|---|---|
| i18n crate | `crates/i18n`：词典嵌入、`Locale`、`tr!`、`scope`/`with_locale`/`blocking`/`set_global` | `crates/i18n/src/lib.rs`、`locales/{en,zh-CN}.json`（1403 条 `be.*`） |
| 传播 | WS `lang.set`（onopen + 切语言）、cookie `rgcs.locale`、HTTP `locale_scope` 中间件、`ClientSession.locale`、`session.rs` 每帧 scope、server 35 处 `spawn_blocking`→`i18n::blocking` | `web/src/lib/ws.ts`、`web/src/lib/i18n/lang.svelte.ts`、`web/src/App.svelte`、`crates/server/src/ws/{dispatch,session}.rs`、`crates/server/src/lib.rs` |
| 迁移 | ✅ logtools 全量（5 组：review/filter/tune/geo/kin、含 stream_stats 等） ✅ server HTTP 域 24 文件 ✅ gcsd 15 文件 🟡 server WS 控制域部分 ⏳ mission/firmware/logparse/tuning/transport/params/mav-core/media/telemetry/recorder 未迁；agent 6.6k 不属界面（LLM/MCP 工具协议） | 词典片段 `.tmp/be-i18n-frags/*.json` → `crates/i18n/locales/*`；`crates/i18n/locales` 见 `be.*` |
| 门禁 | `scripts/check-rust-i18n.mjs` 接入 ci.yml / release.yml / pre-commit.ps1（第 11 项） | 词典一致 + key 引用存在；通过 |

### 65.2 验证

- **Rust**：`cargo test --workspace --offline` **1250 passed / 0 failed / 4 ignored**（含 i18n crate 5 项 + logtools 新增 `messages_follow_locale`）；`cargo clippy --workspace --all-targets -- -D warnings` 0；`cargo fmt --all -- --check` 0；`cargo test -p logtools --lib` 179、`-p server --lib` 243（1 ignored）、`-p gcsd --lib` 181。
- **前端**：`pnpm test` 526/0；tsc、svelte-check（0 error/3 既有 warning）、lint、format、build 全过。
- **门禁**：`check-ui-i18n`：web 666 字 / 8 文件，rust **37491** 字（53788 → 37491，↓16297）；`check-rust-i18n`：1403 key、引用全部存在；11 项契约全过。
- **WS 运行时实测（debug gcsd 18080，新数据目录，`--no-serial --no-params`）**：连接后默认 zh-CN：`log.analyze{px4_review}`（无打开日志）→ `{"code":"no_log","message":"还没有打开日志"}`；发 `{"type":"lang.set","locale":"en"}` → ack `{"type":"lang.set","locale":"en"}`；再次 `log.analyze{px4_review}` → `"No log is open yet"`；未知工具 → `"Unknown or not-yet-implemented tool: no_such_tool"`；切回 `zh-CN` → 未知工具消息恢复中文 `未知或尚未实现的工具：no_such_tool`。

### 65.3 未迁 / 边界

- **剩余未迁**（EN 下仍可能显示中文）：server WS 控制域的 osd.rs（OSD 类型名）、command_cmd.rs（命令参数校验）、log_ws.rs、files_ws.rs、ws/logtools.rs、hub.rs、ws/peripherals.rs、params_ws.rs 等（约 2.8k 字）；mission（约 1.9k）；firmware/logparse/tuning/transport/params/mav-core/media/telemetry/recorder（约 3.1k）；`crates/agent`（6.6k，工具说明/结果，给 LLM 读）。另 `SIGNING_KEY_PLACEHOLDER`（“已设置，留空保持不变”）为协议占位串未改。
- 迁移期间（2026-12-25 10:30–11:00）子代理运行环境多次 `AUTH; HTTP status: 403` 中断，剩余分组未能派发；已完成的 logtools/server HTTP/gcsd 经测试与运行验证。
- 进程级全局 locale 回退为单用户本机假设；已生成的历史结果不回溯语言。

### 65.4 收尾（2026-12-25 下午）

- **补齐迁移**：server WS 控制域（osd/command_cmd/log_ws/files_ws/ws-logtools/hub/peripherals/params_ws/ws-control/params/dispatch/lib，240 key）；mission/media/telemetry/recorder（258 key）；firmware/logparse/tuning/transport/params/mav-core（338 key）。`be.*` 词典合计 **2239 key**（全部被源码引用）。
- **全量门禁**：`cargo fmt --check` 0；`cargo clippy --workspace --all-targets -- -D warnings` 0；`cargo test --workspace --offline` **1250 passed / 0 failed / 4 ignored**；`check-ui-i18n`：web 666 字 / 8 文件、rust **29690** 字（53788→29690，↓24098）；`check-rust-i18n`：2239 key 引用全部存在；11 项契约全过；前端未改（ad0d704 后）仍为 526 tests。
- **WS 运行时实测**（debug gcsd 18080，新数据目录）：`lang.set en` → `guided.goto`（lat=999）返回 `guided.error.no_telemetry` 英文 `No flight controller heartbeat received yet; cannot confirm the flight mode`；`command.send`（command=183，params msgid=0）返回 `command.error` 英文 `DO_SET_SERVO channel must be an integer within 1..32, got 0`；`lang.set zh-CN` 后同帧恢复中文 `DO_SET_SERVO 通道号必须在 1..32 的整数范围内，收到 0`；`log.analyze` 无日志错误同样中/英切换。
- **剩余**：`crates/agent` 6.6k（LLM/MCP 工具协议侧说明/结果）；tracing 日志、assert/expect/panic、测试与 examples；`mission/src/template.rs` 的 627 字中文为静态词典源文本（EN 输出经 `serialize_localized`/`localized()` 翻译，测试断言原文）；desktop/gcsd CLI stdout/stderr 诊断、OS 错误关键词匹配、`SIGNING_KEY_PLACEHOLDER` 协议占位。界面/生产用户可见文案已无未迁项。

## 66. 全量清零：Rust 残余中文归零（D-032 收尾，2026-12-25）

目标：把 D-032 剩余的非界面边界（`crates/agent`、`mission/template.rs` 静态词典源、诊断、tracing 日志、断言、测试/示例）全部处理，Rust 硬编码中文基线归零。

### 66.1 实现

| 项 | 实现 | 证据 |
|---|---|---|
| agent crate | 工具说明/MCP 指令/LLM prompt 与错误/策略与兼容错误走 `be.agent.*`；`#![recursion_limit="512"]`；新增 i18n 依赖 | `crates/agent/src/{lib,tools,compat,analysis,mcp,llm,policy,bin/agentd}.rs`、`.tmp/zero-i18n-frags/*` → `crates/i18n/locales` |
| mission 模板源 | `template.rs` 静态中文目录改 `be.*` key 源数据，`localized()/serialize_localized` 按 locale；zh 输出不变，EN 英文；测试改 En 断言 | `crates/mission/src/template.rs` |
| 日志/断言/测试/示例 | 169 个文件中残余的 tracing/stdout/stderr 消息、assert/expect/panic、tests/examples 中文全部改英文（深色诊断不进词典） | 169 文件；`scripts/ui-i18n-baseline.json` rust 0 |
| 哨兵/占位 | `firmware/source.rs` 取消哨兵 ASCII；`gcsd/link/mod.rs` OS 关键词改 `\u{…}` 转义；`settings.rs` 占位串英文并 `is_signing_key_placeholder()` 兼容 zh/en/旧 ASCII | 对应源码 |
| 词典 | `be.*` **2501 key**（+262），en/zh 一致、全部被引用；`check-ui-i18n` baseline rust 0 文件/0 字；web 保持 666 字逻辑值 | `crates/i18n/locales/*.json`、`scripts/ui-i18n-baseline.json` |

### 66.2 验证

- `cargo fmt --all -- --check` 0；`cargo clippy --workspace --all-targets -- -D warnings` 0。
- `cargo test --workspace --offline` → **1250 passed / 0 failed / 4 ignored**（63 个测试二进制，exit 0）。注：首次全量测试时旧测试二进制/并发构建卡在 `gcsd/tests/shutdown.rs::shutdown_flushes_tlog_records`，单独重跑该测试 0.34s 通过，全新构建后全量通过。
- `node scripts/check-ui-i18n.mjs` → `[ok] 词典 7189 个 key…硬编码中文：web 666 字 / rust 0 字`；`node scripts/check-rust-i18n.mjs` → `be.*` 2501 key、引用 2501 全部存在；11 项契约门禁全过；文档计数通过。
- **WS 运行时复测**（debug gcsd 18080）：zh 默认 → `log.analyze`=`还没有打开日志`、`guided.goto`=`还没收到飞控心跳，无法确认飞行模式`、`command.send`=`DO_SET_SERVO 通道号必须在 1..32 的整数范围内，收到 0`；`lang.set en` → `No log is open yet`、`No flight controller heartbeat received yet; cannot confirm the flight mode`、`DO_SET_SERVO channel must be an integer within 1..32, got 0`；切回 `zh-CN` → 原文中文。
- 前端未改（自 `ad0d704` 后）：仍为 526 tests、tsc/svelte-check 0 error/lint/format/build 通过；测试 gcsd 已清理。

### 66.3 剩余

- **web 666 字 / 8 文件**：全部是内部逻辑值/匹配模式，不显示给用户（registry/presets/analysisCatalog 的分类枚举值、SensorMounts 匹配模式、Geofence 输入关键词、校准超时正则、MapPanel 混合判断等）；不改语义，保留于 baseline。
- Rust 侧硬编码中文 baseline 已归 0；注释保留中文（不计入 gate）。

## 67. 发布 v0.6.0（2026-12-25）

### 67.1 版本与提交

- 版本 **0.6.0**（上一版 v0.5.0）：五处版本号同步（`Cargo.toml`、`desktop/Cargo.toml`、`desktop/tauri.conf.json`、`desktop/package.json`、`web/package.json`）+ `Cargo.lock` / `desktop/Cargo.lock`；CHANGELOG 的 `[Unreleased]` 归入 `[0.6.0] - 2026-12-25`；README 的「最新发布」改为 v0.6.0 并新增「v0.6.0 新内容（相对 v0.5.0）」。发布提交 `6781a48 chore(release): prepare v0.6.0`。
- 打 tag 后发现 Android 编译失败：`desktop/src/lib.rs` 的 `#[cfg(mobile)]` 分支构造 `gcsd::RunConfig` 时缺 D-026 新增的 `no_serial` 字段（E0063；桌面端与 CI 不走 mobile cfg，之前未暴露）。修复提交 `4aaa5aa fix(android): mobile 端 RunConfig 初始化补 no_serial 字段` 已推 main；annotated tag `v0.6.0` 强制移动到 `4aaa5aa`（旧 tag 的 release run `51772984780` 已取消）。

### 67.2 GitHub Release

- <https://github.com/YQHD711/rgcs/releases/tag/v0.6.0> ，名称 `RGCS 0.6.0`，draft=false、prerelease=false，**14 个附件**；记录时 `main` 与 `origin/main` 同步于 `4aaa5aa`。
- release workflow run `51774562550`（head `4aaa5aa`）**全 17 个 job success**：plan、gate rust ×2、gate web + contracts、web-dist ×3、gcsd ×9、GitHub Release。自动上传 12 个：三档 gcsd × {windows-x64.zip、linux-x64.tar.gz、linux-arm64.tar.gz} + web-dist-{core,standard,extended}.tar.gz。
- 本地构建后补传 2 个（`gh release upload --clobber`）：
  - `RGCS-Extended_0.6.0_x64-setup.exe`：12,016,095 B，SHA256 `62BD64345D6452DE…`（`scripts/build-desktop.ps1 -Edition extended`，NSIS）。
  - `RGCS-Extended_0.6.0_arm64-v8a.apk`：56,677,928 B，SHA256 `FA61F611F4DEF4F6…`（`scripts/build-android.ps1 -Edition extended -Release -SkipFrontend`；ARM64 拓展版，沿用 Android Debug 证书）。
- 发布说明：`gh release edit v0.6.0 --notes-file .tmp/release-notes-v0.6.0.md`（要点概要 + compare 链接 + 附件说明）。

### 67.3 本机安装

- 已用上述 Windows Extended 安装包静默覆盖安装到 `%LOCALAPPDATA%\RGCS` 并重启：`gcsd --version` = `gcsd 0.6.0 (edition: extended)`，`RGCS.exe` ProductVersion `0.6.0`；入口 `assets/index-FXUNCJP2.js`，`Cache-Control: no-cache`。

### 67.4 验证

- release workflow 全部门禁（Rust fmt/clippy/test、前端 tsc/check/test/lint/format/build、契约门禁）；Windows 安装包 `BUILD_DESKTOP_EXIT=0`；Android 修复后重新构建并经 zipalign + apksigner 产出已签名 APK。
- 本地 Windows 安装包 / Android APK 为本地构建后补传，不在 release workflow 内；三档 gcsd 与 web-dist 由 workflow 构建。
