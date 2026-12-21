# 视频链路（RTSP → Rust 转封装 → `/video/ws` 二进制帧）

> 实现：`crates/media/**`（纯协议/流处理，无外部依赖）、`crates/server/src/video.rs`（管理器 + 状态/持久化）、
> `crates/server/src/video_rtsp.rs`（RTSP over TCP 客户端 + 保活 + 重连）、`crates/server/src/video_ws.rs`（`/video/ws` 鉴权与分发）。
> 界面对照：`web/src/studio/panels/VideoPanel.svelte`（WebCodecs 解码）、`web/src/lib/videoProtocol.ts`（DV 解析）、
> `web/src/studio/videoFeed.ts`（状态 + `video.configure` / `video.get`）。
> 视频不做 edition feature 门控：core / standard / extended 三档都编译并可用。

## 1. 数据流总览

```text
IPC(相机/测试发布器) --RTSP/TCP(interleaved RTP, H.264)--> video_rtsp 连接任务（每 URL 一个）
        └─ H264Assembler：RTP → 单 NAL / STAP-A / FU-A → 完整 AU；SPS/PPS → avcC
                │ publish_config / publish_frame（一次编码，Arc 共享）
                ▼
        VideoManager：tokio broadcast（容量 128）+ 当前 config 快照 + video.state（hub.broadcast_control）
                │
                ├─ /ws（JSON 控制面）：video.configure / video.get
                └─ /video/ws（二进制数据面）：每个客户端一个发送循环，多客户端共享同一路上游
```

* 每个配置的 URL 只有一个上游连接任务；所有 `/video/ws` 客户端收到的是同一份编码后的 `Bytes`。
* 空 URL = 停止并断开；换 URL = 取消旧会话（尽量发 TEARDOWN），清空 config，广播 `Media::Reset` 后启动新会话。
* 管理器任务随服务生命周期回收：supervisor 只持有 `Weak<Inner>`，`serve_on` 返回 state 被丢弃后命令通道关闭，
  连接任务被取消；`serve_on` 被单测多次调用时各自独立（无 URL 时保持 idle，不发起任何网络 I/O）。

## 2. 控制面（复用现有 `/ws` JSON 帧）

| 方向 | 帧 | 说明 |
|---|---|---|
| 客户端 → 服务端 | `{"type":"video.configure","url":"rtsp://..."}` | `url` 必须是字符串（否则回 `{"type":"error","code":"bad_request",...}`）。首尾 trim。空字符串 = 停止/断开。 |
| 客户端 → 服务端 | `{"type":"video.get"}` | 请求当前状态：**只回给请求者**一条 `video.state`（不广播、不触发上游动作）。 |
| 服务端 → 全部已鉴权客户端（广播） | `video.state`（见下） | 状态变化时广播；收到 `video.configure` 会立即广播一次 `connecting`/`idle`。 |

两条指令都需要已鉴权（与其它控制帧相同：未鉴权时走统一的 `auth_failed` 前置检查）。

### 2.1 `video.state` 形状

```json
{"type":"video.state","state":"idle|connecting|streaming|error|unsupported","detail":"...","codec":"avc1.42C016","width":640,"height":360,"url_set":true}
```

| 字段 | 含义 |
|---|---|
| `state` | `idle` 未配置上游；`connecting` 正在连接/握手；`streaming` 已有完整帧在分发；`error` 配置/连接/认证错误（可重试错误会按退避重连）；`unsupported` 非 H.264 等不可恢复的不支持。 |
| `detail` | 人类可读说明；**已脱敏**：只含 `scheme://host[:port]/path`，不含 `user:pass@`、query、fragment。 |
| `codec` | `avc1.PPCCLL`（SPS 去 NAL 头后前三字节：profile_idc / constraint flags / level_idc，大写十六进制）；非 streaming 时为 `""`。 |
| `width` / `height` | 从 SPS 解析出的显示宽高（已应用 frame cropping）；解析失败或非 streaming 时为 0。 |
| `url_set` | 可选字段：当前是否配置了非空 URL（从不回显 URL 本身）。 |

`connecting` 时 `detail = "正在连接 rtsp://host[:port]/path"`；`streaming` 时 `detail = ""`，流运行中 SPS/PPS 更新导致
codec/宽高变化会重新广播 `video.state`。`error` 的 `detail` 示例：`连接 127.0.0.1:554 失败：...`、`OPTIONS 认证失败（401，服务器拒绝了 Basic 凭据）`。

### 2.2 持久化与凭据

* `AppSettings` 新增 `video_url: String`（默认空）。`normalize()` 只做 trim；scheme/格式校验在连接时做，
  非法地址以 `video.state: error` 报告（比悄悄清空更利于排错）。
* `POST /settings` 接受局部补丁 `{"video_url":"..."}`：保存到 `settings.json`，并立即通知视频管理器切换上游
  （与 `/ws` 的 `video.configure` 等效，同样会 trim）。
* `/ws` 的 `video.configure` 会更新内存设置并落盘到 `settings.json`（复用 `AppSettings::save`）；落盘失败只记 warn，内存配置仍生效。
* 服务启动（`serve_on`）时读取 `settings.json`：`video_url` 非空则自动开始连接，为空则 `idle` 且不发起任何网络连接。
* **凭据只在两处保存**：`settings.json` 与进程内连接任务；`hello`、所有 `video.state` 广播、`detail`、日志都不含凭据。
* `GET /settings` 与 `POST /settings` 的响应：未设 token 的本机模式、或请求头 `x-gcs-token` 正确的调用方
  能看到原始 `video_url`（设置面板需要编辑）；其余调用方看到的 `video_url` 为 `""` 且带 `"video_url_redacted": true`。

## 3. 数据面：`GET /video/ws`

### 3.1 连接与鉴权

与 `/ws` 同一套 token（`ServerConfig.token` / `gcsd --token`）：

* 未配置 token（仅回环的本机模式）：直接通过，立即开始收二进制帧。
* 配置了 token：以下两种方式**任一**通过即可：
  1. 连接 URL 带 query：`ws://host:port/video/ws?token=<encodeURIComponent(token)>`（前端 `VideoPanel` 的用法）；
  2. 连接后发送文本帧 `{"type":"auth","token":"..."}`。
* 已鉴权之后收到的 `auth` 文本帧（例如 query token 已通过、onopen 后又发一次）**被安全忽略**：不断开、不降级、不重复下发 config。
* 鉴权通过前不发送任何媒体数据；token 不正确时回一条文本 `{"type":"error","code":"auth_failed","message":"token 不正确"}`，连接保持，可再发正确的 `auth` 帧。
* 鉴权通过后服务端**只发二进制帧**；客户端发来的文本/二进制/Ping 均被忽略（仅用于认证的那条 `auth` 文本例外）。

前端连接步骤（与 `VideoPanel.svelte` 一致）：

```ts
const ws = new WebSocket(token ? `ws://${location.host}/video/ws?token=${encodeURIComponent(token)}` : `ws://${location.host}/video/ws`);
ws.binaryType = 'arraybuffer';
ws.onopen = () => { if (token) ws.send(JSON.stringify({ type: 'auth', token })); };
ws.onmessage = (ev) => { if (typeof ev.data !== 'string') decode(parseVideoPacket(ev.data)); };
```

### 3.2 二进制帧格式（DV）

每条 WebSocket 二进制消息 = **16 字节头 + payload**：

| 偏移 | 长度 | 字段 | 说明 |
|---|---|---|---|
| 0..2 | 2 | magic | ASCII `'D','V'`（0x44 0x56） |
| 2 | 1 | version | 1 |
| 3 | 1 | kind | 1 = config，2 = frame，3 = audio |
| 4 | 1 | flags | frame：bit0 = 1 表示关键帧（AU 含 IDR slice）；audio：bit0 = 0 为 PCMU / 1 为 PCMA；其余位保留 0。config：恒 0 |
| 5..8 | 3 | reserved | 恒 0 |
| 8..16 | 8 | timestamp_us | u64 **小端**；视频为 90 kHz 时间戳换算的微秒（`(ts*100+4)/9`，四舍五入），音频为 8 kHz 时间戳换算的微秒（`ts*125`）；config 恒 0 |

**kind=1 config payload**：

```text
u16 LE codec_len | codec（ASCII/UTF-8，如 avc1.42E01F 或 hvc1.1.6.L120.B0） | u16 LE desc_len | description（avcC 或 hvcC）
```

avcC（ISO/IEC 14496-15）布局：`01 | profile_idc | profile_compatibility | level_idc | FF | E1 | u16BE sps_len | SPS | 01 | u16BE pps_len | PPS`；
`0xFF` 表示 `lengthSizeMinusOne = 3`（4 字节长度前缀）。SPS/PPS 均为含 1 字节 NAL 头的原始 NAL。
H.265 的 hvcC 为固定 23 字节头（profile/tier/level + constraint + `lengthSizeMinusOne=3`）+ VPS/SPS/PPS 三组数组，`hvc1.*` codec 串由 SPS 的 profile_tier_level 生成。

**kind=2 frame payload**：AVCC 访问单元——每个 NAL 前 4 字节**大端**长度。只包含视频编码 NAL（H.264 VCL slice type 1..=5 含 IDR=5；
HEVC VCL type 0..=31 含 IDR 19/20）；SPS/PPS/VPS 与 SEI/AUD 不进入 frame payload。参数集更新时先广播新 config，再发后续帧。

**kind=3 audio payload**：G.711 编码字节流（每字节一个 8 kHz 采样），`flags&1` 区分 PCMU（μ-law）/PCMA（A-law）。
音频帧独立解码，**不受视频关键帧门控影响**；前端用 Web Audio 播放，默认静音需用户手势解锁。

帧时间戳来自 RTP 时间戳（同一 AU 的所有包同戳）；不包含 SPS/PPS 的访问单元、丢包后残缺的访问单元都不会下发。

### 3.3 新连接、关键帧对齐与慢客户端

* 新连接鉴权通过后：若当前已有 config（SPS/PPS 已捕获），**立即**单独发送一条 config 帧；之后只转发关键帧及其后的帧
  （`need_keyframe=true` 时丢弃 delta；keyframe = AU 含 IDR slice 且完整）。
* 上游切换/停止时广播内部 `Reset`：所有客户端清空已发送 config 记录并重新等待 config + 关键帧；连接本身保持不断开。
* 内部 `broadcast` 容量 128 帧；客户端落后（`Lagged`）时丢弃积压帧，**立即重发当前 config**，然后重新等待下一个关键帧。
  （广播层只保留最新 128 条，内存有界；发送失败即结束该客户端循环。）
* 同一 config id 对同一连接只发送一次（避免重复 configure 解码器）；新 config（SPS/PPS 变化）会分配新 id。

## 4. RTSP 拉流（`video_rtsp.rs`，纯 Rust tokio TCP）

### 4.1 URL

`rtsp://[user:pass@]host[:port]/path[?query]`，默认端口 554；支持 IPv6 字面量 `[addr]:port`。
凭据只用于 `Authorization: Basic base64(user:pass)`，请求行 URI 不含 userinfo（密码按 URL 原文使用，不做百分号解码）。
`rtsps://`（需要 TLS）、`http://` 等其他 scheme → `video.state: error`（不重试）。

### 4.2 握手

1. TCP 连接（超时 8s）→ `OPTIONS rtsp://host:port/path RTSP/1.0`。
2. `DESCRIBE`（`Accept: application/sdp`，响应等待 10s）。
3. 响应 `401 Unauthorized`：若 `WWW-Authenticate` 列表里有 `Basic` 且 URL 带凭据 → 自动加 `Authorization: Basic ...` 重发；
   若只提供 `Digest` 等 → `error`（当前仅实现 Basic）；若未带凭据 → `error` 提示在 URL 写 `user:pass@`。
   认证头设置后，后续 SETUP/PLAY/保活/TEARDOWN 都自动携带。
4. 解析 SDP 选视频轨：优先 H.264（`m=video` + `a=rtpmap:<pt> H264/90000`，优先 `packetization-mode=1`），
   没有 H.264 时回退 H.265/HEVC（`a=rtpmap:<pt> H265|HEVC/90000`）。两者都没有时返回 `video.state: unsupported`，
   `detail` 列出实际视频编码（如 `不支持的视频编码：VP8（仅支持 H.264 / H.265）`）；只有音频轨同理。
   SDP 里若有 G.711 音频轨（`PCMU/8000` 或 `PCMA/8000`，PCMU 优先）则记录其 control URL，供第 5.5 步使用。
5. `SETUP <control URL>`，`Transport: RTP/AVP/TCP;unicast;interleaved=0-1`；取 `Session:` 的 id 与可选 `timeout=`。
   控制 URL：SDP 媒体级 `a=control:` 为 `*`/空时用聚合 URL，绝对 URL 直接使用，否则拼到 `Content-Base`（或 `Content-Location`，再否则聚合 URL）之后。
5.5 若第 4 步识别到 G.711 音频轨，用同一 `Session` 再 `SETUP <audio control URL>`，`interleaved=2-3`。
   音频 SETUP 失败只记日志、本次会话不播放音频，不影响视频 SETUP/PLAY。
6. `PLAY <聚合 URL>`，`Range: npt=0.000-`，`Session: <id>`。

### 4.3 媒体读取

* TCP 字节流里：`'$' channel u16BE length payload` 为 interleaved 帧——channel 0 = 视频 RTP（送重组器），channel 1 = 视频 RTCP（忽略，仅刷新活跃时间），
  channel 2 = 音频 RTP（G.711，送音频发布），channel 3 = 音频 RTCP（忽略）。
  夹在中间的 RTSP 文本响应（保活请求的响应）/服务器请求按 `Content-Length` 定界后消费；其它垃圾字节逐字节重同步。
* RTP：版本必须为 2；跳过 CSRC、扩展头与 padding；只接受 SDP 选中的 payload type。
* **H.264 depacketizer**：单 NAL（1..=23）、STAP-A（24）、FU-A（28）；其余（STAP-B/MTAP/FU-B/保留）视为不支持并丢帧等 IDR。
* **H.265/HEVC depacketizer**：单 NAL（0..=31，含 IDR_W_RADL=19/IDR_N_LP=20）、AP（48）、FU（49）；
  VPS(32)/SPS(33)/PPS(34) 捕获为配置；AUD/SEI 等非 VCL 忽略。HEVC NAL 头为 2 字节。
* 完整性：序列号正向跳变 = 丢包；FU-A/FU 缺起始片/被打断、STAP-A/AP 长度畸形、RTP 头解析失败 → 当前 AU 作废，**丢弃后续非 IDR 帧直到下一个完整 IDR**。
  负向序列号变化（迟到/重复包）直接忽略，不触发丢包判定。
* AU 边界：marker 置位或时间戳变化（上一帧收尾）。AU 收尾时若含未完成的 FU，则整帧丢弃。
* 参数集捕获：H.264 保留最近一组 SPS+PPS → 生成 avcC（`avc1.PPCCLL`，宽高尽力从 SPS 解析，失败则 0）；
  H.265 保留最近一组 VPS+SPS+PPS → 生成 hvcC（`hvc1.*`，宽高填 0，前端以实际解码帧为准）。首次到齐或内容变化发布 config。
  只送完整帧：没有参数集之前不产出 AU；恢复阶段只接受含 IDR 的 AU。
* **音频**：channel 2 的 G.711 RTP 按 payload type 过滤（PCMU=μ-law 或 PCMA=A-law），8 kHz 时间戳换算微秒，
  原始 G.711 字节流封装为 DV kind=3 帧广播；坏包直接丢，不影响视频。音频帧不要求关键帧对齐。
* 保活：每 20s（若 `Session: timeout=N` 则取 `clamp(N/2, 5, 20)` 秒）发送一条带 `Session` 的 `OPTIONS`（请求行用聚合 URL）。
* 停滞检测：超过 15s 未收到任何 RTP/RTCP 视为断流；服务器关闭连接 / 读取或写保活失败均进入重试。
* 退出（取消、断线、出错）都尽力发送 `TEARDOWN`（最多等 300ms）；换 URL 时 supervisor 先给 400ms 优雅退出时间，否则 abort。

### 4.4 状态机与重连

```text
idle --configure(url)--> connecting --握手成功且出帧--> streaming
connecting/streaming --可重试错误(连接失败/超时/EOF/停滞/5xx/协议异常)--> error --退避 1s→3s→5s--> connecting ...
connecting --非 H.264/H.265--> unsupported（停止，等下一条 configure）
configure(其他致命错误: URL 非法 / rtsps / 认证失败或被拒 / 4xx)--> error（停止，等下一条 configure）
任意状态 --configure("")--> idle
```

* 退避序列固定 `[1s, 3s, 5s]`，之后保持 5s；本次会话真正出过画面（`streamed`）则下一次失败从 1s 重新开始。
* 每次重试开始都会重新发布 `connecting` 状态；`error` 状态保留完整退避间隔（便于界面看到原因）。

## 5. 能力边界 / 未实现（如实）

* **仅 H.264 / H.265/HEVC**；MJPEG、VP8、AV1 等 → `unsupported`。
* **音频仅 G.711（PCMU/PCMA）**：其它音频编码（AAC、Opus、MPEG4-GENERIC 等）忽略，不播放。
  Web Audio 在部分 WebView 不可用或需用户手势解锁：面板默认静音，点「音频开」才播放；不支持时安全降级。
* **仅 RTSP over TCP interleaved（`RTP/AVP/TCP`）**；未实现 UDP 传输与组播。
* **认证仅 Basic**（每次 401 自动重发一次）；Digest 未实现（无 MD5 依赖），遇到仅 Digest 的相机报 `error` 并说明原因。
* **`rtsps://`（TLS）未实现**（不引入新 TLS 依赖）→ `error`。
* 未实现 RTP 重排缓冲：乱序包按丢包处理（丢弃当前 AU 并等 IDR）；重复/迟到旧包忽略。
* 不使用 SDP 的 `sprop-parameter-sets`；完全依赖流内 SPS/PPS。若相机只在 SDP 里给参数集而流内从不重发，将收不到 config（`connecting` 持续或按停滞/超时重连）。
* SPS/PPS 只保留最近的一组（忽略 SPS id 映射与多 PPS 列表）；正常单路视频适用。
* 不解析/不使用 RTCP（SR/RR/PLI/FIR/NACK 都不发）；不向相机请求关键帧，关键帧间隔由编码器决定。
* SEI（含 H.264 时间戳 SEI）、AUD、Filler 等非 VCL NAL 不下发；WebCodecs 的解码时间戳就是 RTP 换算的微秒。
* URL 的 userinfo 按原文字节做 Basic base64（不做 `%XX` 解码）；主机名只接受 ASCII 字符（不做 IDN 转换）。
* 保活固定用 `OPTIONS`（带 Session）；个别只认 `GET_PARAMETER` 的相机可能在 Session 超时后断流并触发重连。
* `video.state` 中的 `width/height` 依赖 SPS 解析（已支持 baseline/main/high 常见语法与裁剪），解析失败时为 0，前端从解码帧拿实际尺寸。
* `/video/ws` 连接数、丢帧数暂无指标上报（仅 debug 日志）；慢客户端按 `broadcast` 容量自然丢弃。

## 5.5 HUD 遥测叠加（前端，纯展示）

`VideoPanel` 提供可开关的 HUD 叠加（对标 QGC / MP 的 HUD 视频）：在视频帧之上再画一层半透明画布，
按字段 id（`web/src/lib/fields.ts`）从遥测快照读取高度/地速/空速/升降/航向/油门/电量/GPS/模式/姿态并格式化为文本行。
没有数据的字段（`hasSeen=false` 或 NaN）显示 `--`，**不显示 0 冒充真实值**；低电量（<20% 或 <10V）与 GPS fix<2 以告警色显示。

配置（localStorage `rgcs.videoOverlay`）：显示字段（10 选 N）、位置（左上/右上/左下/右下）、不透明度（0.3..1）、截图是否含 HUD。
截图默认只导出视频帧；勾选「截图含 HUD」时用离屏 canvas 合成视频画布 + 叠加画布再导出 PNG（不影响屏幕显示）。
纯逻辑在 `web/src/studio/videoOverlay.ts`（`buildOverlayLines` / `drawOverlay`），`web/scripts/test-video-overlay.mjs` 9 项单测。

## 6. 测试与验证

### 6.1 单元测试（纯逻辑，`crates/media`）

```powershell
cargo test -p media --offline
cargo test -p server --offline --lib
cargo clippy -p media -p server --all-targets --offline -- -D warnings
cargo check -p gcsd --no-default-features --features edition-core --offline
cargo fmt --all -- --check
```

`crates/media` 覆盖：RTP 头解析边界（短包/版本/CSRC/扩展/padding/零长载荷）、单 NAL、STAP-A（含畸形截断）、
FU-A 分片重组与重建 NAL 头、丢包/乱序/重复包/缺起始片/打断/时间戳变化收尾、SPS/PPS 捕获与更新、
avcC 字节布局、codec 字符串、SPS 宽高解析（640×360 裁剪 / 1280×720 / High 1920×1080 / 防竞争字节）、
SDP 选 H.264（pt 优先级、H265-only、大小写、时钟非 90000、无 rtpmap）、RTSP 响应解析/定界/Basic challenge/Session、
DV 头字段偏移与小端时间戳、config 载荷布局、AVCC 长度前缀打包/校验。
`crates/server` 另含视频管理器单测（状态广播脱敏、落盘、空 URL idle、非法 URL → error、settings_url 不重写设置）与 `video_rtsp` URL/请求格式化单测。

### 6.2 端到端手测（无 ffmpeg；用 GStreamer 生成 H.264 + 自带测试发布器）

生成一段短 Annex-B 文件（45 帧 640×360@15，openh264enc）：

```powershell
New-Item -ItemType Directory -Force G:/RGCS/.tmp/video-test | Out-Null
& 'C:/Program Files/gstreamer/1.0/msvc_x86_64/bin/gst-launch-1.0.exe' `
  videotestsrc num-buffers=45 ! video/x-raw,width=640,height=360,framerate=15/1 ! openh264enc ! h264parse `
  ! filesink location=G:/RGCS/.tmp/video-test/test.h264
```

启动极简 RTSP-over-TCP 测试发布器 `scripts/video-test-rtsp.mjs`（零依赖 Node ≥ 22）：解析 Annex-B 成 NAL/AU，
只取 VCL 发 RTP（小包单 NAL、大包 FU-A；SPS/PPS/AUD 以单 NAL 包原样发送），90 kHz 时间戳、marker 界定 AU，interleaved channel 0 循环推送；
实现 OPTIONS / DESCRIBE / SETUP / PLAY / GET_PARAMETER / TEARDOWN，可选 Basic 认证：

```powershell
node scripts/video-test-rtsp.mjs --h264 G:/RGCS/.tmp/video-test/test.h264 --port 8554
# 需要验证 Basic 认证时：
node scripts/video-test-rtsp.mjs --h264 G:/RGCS/.tmp/video-test/test.h264 --port 8555 --user camuser --pass camsecret
```

启动 gcsd（独立数据目录，避免污染仓库 data/）：

```powershell
cargo build -p gcsd --offline
target/debug/gcsd.exe --listen 127.0.0.1:18080 --token <TOKEN> --data-dir G:/RGCS/.tmp/video-test/data `
  --web G:/RGCS/.tmp/video-test/no-web --no-params --source udpin:127.0.0.1:0
```

用任意 WebSocket 客户端（或前端视频面板）验证：

1. 连 `ws://127.0.0.1:18080/ws`，发 `{"type":"auth","token":"<TOKEN>"}`，收到 `hello`；
2. 发 `{"type":"video.get"}` → 收到 `video.state`：`state=idle, codec="", width=0, height=0, url_set=false`；
3. 发 `{"type":"video.configure","url":"rtsp://camuser:camsecret@127.0.0.1:8555/live"}` → 依次收到 `connecting`（detail 脱敏）、`streaming`
   （示例：`codec=avc1.42C016, width=640, height=360, url_set=true`）；
4. 连 `ws://127.0.0.1:18080/video/ws?token=<TOKEN>` 并发送 `{"type":"auth","token":"<TOKEN>"}`（重复 auth 被忽略）：
   首条二进制为 kind=1 config（avcC 含 SPS/PPS、`0xFF`/`0xE1`），之后 kind=2 frame，首帧 `flags&1=1`（关键帧），
   帧载荷 AVCC 长度前缀闭合、NAL 类型仅 1..=5、`timestamp_us` 严格递增；
5. 只发首帧 auth（URL 不带 token）也能通过；中途加入的客户端先收 config，其第一帧必为关键帧；错误 token 只收到文本 `auth_failed` 且无二进制；
6. 发 `video.configure` 空串 → `idle`；`/video/ws` 连接保持，重新 configure 后同一连接先收到新 config 再收到关键帧；
7. `settings.json` 中 `video_url` 已持久化；重启 gcsd 后无需 configure 即自动 `streaming`；
8. `GET /settings` 不带 `x-gcs-token` 时 `video_url` 为空串且 `video_url_redacted=true`；带正确 token 时返回原值；
9. 仅 H.265 的 SDP → `state=unsupported, detail="不支持的视频编码：H265（仅支持 H.264）"`；错误口令 → `state=error`，detail 含 401 且不含口令。

### 6.3 本次实现实测结果（本机 Windows）

* `cargo test -p media --offline`：58 passed，0 failed。
* `cargo test -p server --offline --lib`：139 passed，0 failed（含既有测试与新增视频管理器/RTSP 单测）。
* `cargo clippy -p media -p server --all-targets --offline -- -D warnings`：通过，无警告。
* `cargo check -p gcsd --no-default-features --features edition-core --offline`：通过。
* 端到端（GStreamer 样本 + 测试发布器 + gcsd 18080）：上述 §6.2 第 1–9 步全部通过；
  观测到 `video.state`：`connecting → streaming (avc1.42C016, 640×360)`；config `avcC` 校验通过；
  `/video/ws` 20 帧约 156 KB，首帧关键帧、时间戳递增；中途加入客户端首帧为关键帧；重启自动连接成功。

### 6.4 真实浏览器端到端验证（Microsoft Edge headless + CDP，2026-12-14）

**脚本**：§6.1–6.3 是纯逻辑/后端端到端；本节用真实浏览器验证「前端 WebCodecs 解码 + Canvas 上屏 + 断开/重连」整条链路。
脚本 [video-browser-e2e.mjs](../scripts/video-browser-e2e.mjs) 为零依赖 Node 脚本（只用 Node 内置模块 + 全局 `WebSocket`/`fetch`，要求 Node ≥ 26），在 `rgcs` 目录下运行：

```powershell
node scripts/video-browser-e2e.mjs                 # 完整跑一遍；结束时删除本次临时 run 目录
node scripts/video-browser-e2e.mjs --keep          # 保留 G:/RGCS/.tmp/video-e2e/run-*/（report.json、streaming.png、*.log）
node scripts/video-browser-e2e.mjs --build         # 可选：先 cargo build -p gcsd --offline（默认不构建）
# 其它开关：--no-basic（发布器不开 Basic）、--disable-gpu（额外传给 Edge，默认不传）、
#           --port N / --rtsp-port N / --debug-port N（默认都取随机空闲回环端口）、--help
```

脚本做的事（全部断言共 28 项，PASS/FAIL 摘要打印到 stdout，退出码 0/1）：

1. 复用 `G:/RGCS/.tmp/video-test/test.h264`（缺失或过小时用 GStreamer `videotestsrc num-buffers=45 … openh264enc ! h264parse ! filesink` 现场生成到 `.tmp/video-e2e/generated/test.h264`）。
2. 启动 `scripts/video-test-rtsp.mjs`（默认 `--user camuser --pass <随机>` 启用 Basic 认证，RTSP URL 带凭据；`--no-basic` 可关）；启动 `target/debug/gcsd.exe`（`--listen 127.0.0.1:<随机> --token <随机> --data-dir <run>/data --web <repo>/web/dist --no-params --source udpin:127.0.0.1:0`）。gcsd 不存在时提示先构建；**不会默认触发 cargo build / pnpm build**，但会对比 `web/src` 最新修改时间与 `web/dist/index.html` 并提示 dist 是否可能过旧。
3. 仅以 `--headless=new --remote-debugging-port=<随机> --remote-allow-origins=* --user-data-dir=<run>/edge-profile --no-first-run --no-default-browser-check …` 启动系统 Edge（独立 profile 与调试端口，不碰用户已开的 Edge）；Node 通过 `fetch /json/version`、`/json/list` 拿 page target 的 `webSocketDebuggerUrl`，用全局 `WebSocket` 走 CDP（`Runtime.enable` / `Page.enable` / `Log.enable` / `Network.enable` / `Page.navigate` / `Runtime.evaluate` / `Input.dispatchMouseEvent` / `Page.captureScreenshot`）。
4. 页面 URL 为 `http://127.0.0.1:<gcsd端口>/?token=<token>&layout=<base64url>`，其中 layout 是合法的最小布局 `{"version":1,"name":"video-e2e","root":{"kind":"panel","id":"v-e2e-1","type":"video","config":{}}}`（与 App `validateLayout` / `?layout=` 机制一致；App 加载后会从地址栏摘掉 layout，token 保留）。等 DOM 出现 `.vp`、`input[aria-label="RTSP 视频地址"]` 不再 disabled（主 `/ws` 已连接）并确认 `localStorage['rgcs.token'] === token`。
5. 用 `HTMLInputElement.prototype.value` 原生 setter + `input` 事件填入 RTSP URL；**用 CDP `Input.dispatchMouseEvent`（mouseMoved/mousePressed/mouseReleased）真实点击「连接」**，点击前用 `document.elementFromPoint(中心点)` 做命中测试（命中的元素文字必须等于按钮文字，否则直接报错并指出遮挡者）。
6. 等面板 `data-state="streaming"`（服务端 `video.state`）并等 rAF 探针在 `canvas[aria-label="视频画面"]` 上读到首帧彩色画面（最多 12 s，见下方关键帧等待说明），然后连续 2.8 s 每 200 ms 读取面板的 codec / 尺寸 / 「解码 N fps」，同时汇总探针像素统计。
7. 注入的 rAF 探针每帧 `getImageData(0,0,canvas.width,canvas.height)`：统计非黑（max(r,g,b)>24）、非白（min<240）、饱和像素（max−min>32）、量化色桶数、平均 RGB、采样签名（20×12 网格量化 5-bit 的 FNV 签名）与彩色帧数（判定：非黑比例>0.2 且非白比例>0.2 且量化色桶 ≥16 且饱和像素比例>0.02）。探针只存在于测试页面，不进产品代码。
8. 检查已上屏后「截图」按钮存在且 enabled、「全屏」按钮存在；检查 CDP `Network.webSocketCreated` 里数据面 URL 为同源 `/video/ws?token=<token>`；检查 `Runtime.exceptionThrown` / `Runtime.consoleAPICalled(type=error)` / `Log.entryAdded(error/warning)` 中 video 相关条目为 0。
9. 真实点击「断开」：等 `data-state="idle"`、文字「空闲」、canvas 回到 1×1、解码 0 fps、overlay 回到未连接提示、按钮状态恢复、URL 仍保留；清空后等 1.3 s 再对比探针 `sampled` 增量必须为 0；确认面板主动关闭数据面 WebSocket。
10. 同一页面不刷新再真实点击「连接」：等恢复 streaming、canvas 640×360、探针彩色帧相对断开后的基线重新增长 ≥10、fps>0、第二个 `/video/ws` 建立；最后再次点「断开」等回 idle 清空。清理阶段先发 CDP `Browser.close`，3.5 s 未退才 `taskkill /PID <自己的Edge主进程> /T /F`；gcsd 与发布器也只按自己启动的 PID 树结束；报告中的 token / RTSP 口令已脱敏，`report.json` 不含明文凭据。

**真实测试环境（本次实测）**

| 项 | 值 |
|---|---|
| OS / Shell | Windows，PowerShell（Node v26.13.1，pnpm） |
| 浏览器 | 系统 Microsoft Edge `C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe`，**159.0.4402.55**；`/json/version` 报 `Edg/159.0.4402.55`；`--headless=new`，**未加 `--disable-gpu`** |
| 前端 | `pnpm build` 生成的默认 extended `web/dist`（本次修复后的 `assets/VideoPanel-D5PLbZBK.js` / `index-BzEk4y4K.js`）；由 gcsd `--web` 直接托管，不经 Vite |
| 后端 | 现有 `target/debug/gcsd.exe`（本次未改 Rust、未重建后端）；随机回环端口 + 随机 `--token`（带 token 鉴权）；`--no-params --source udpin:127.0.0.1:0` |
| H.264 素材 | 复用 `G:/RGCS/.tmp/video-test/test.h264`：349 547 bytes，45 AU，640×360@15 fps，openh264enc baseline（`types={"1":44,"5":1,"7":1,"8":1,"9":45}`，每 45 帧只有 1 个 IDR） |
| RTSP 发布器 | `scripts/video-test-rtsp.mjs --fps 15`，Basic 认证开启（`camuser` + 随机口令；前端填的是带凭据的 `rtsp://camuser:<pass>@127.0.0.1:<port>/live`） |

**最终实测结果（`node scripts/video-browser-e2e.mjs --keep`，退出码 0；默认清理模式也跑过一次，同样 28/28 且删除 run 目录）**

* **总判定**：`28 passed, 0 failed, fatal=no` → `RESULT: PASS`。产物保留在 `G:/RGCS/.tmp/video-e2e/run-2026-12-14T15-00-51-455Z-33984/`（`report.json`、`streaming.png`、`gcsd.log`、`rtsp.log`、`edge.log`、`edge-version.txt`）。
* **WebCodecs 能力**：`typeof window.VideoDecoder === 'function'`、`EncodedVideoChunk === 'function'`、`VideoFrame === 'function'`，`isSecureContext === true`（127.0.0.1 属安全上下文），页面无 WebCodecs 不支持告警。
* **控制面与鉴权**：`/ws` 连接成功，`?token=` 写入 `localStorage(rgcs.token)`（值比对一致）；`/video/ws?token=***` 由面板建立，gcsd 日志 `video ws 客户端已连接 authed=true`；无 `auth_failed`、无本地/服务端错误横幅（`warns=[]`、`detail=""`）。
* **状态 / codec / 尺寸**：面板 `data-state="streaming"`（「播放中」）；`codec avc1.42C016`；面板显示 `640×360`；canvas bitmap `640×360`；loading overlay 消失（`""`）；CDP 记录到的数据面帧头为 `44 56 01 01 00 …`（config）/ `44 56 01 02 01 …`（关键帧，flags bit0=1）/ `44 56 01 02 00 …`（delta）。
* **关键帧等待（不是 bug）**：本次 CDP 记录到 42 条二进制帧（0 条文本）；config 帧在面板进入 streaming 前约 78 ms 到达，**第一个关键帧在 streaming 后约 3260 ms 才到达**，之后帧间隔约 73–77 ms。原因是样本只有 1 个 IDR、45 帧/循环（3 s），而新 `/video/ws` 连接只会拿到当前 config + **下一个**关键帧（§3.3）；期间面板正确显示「已连接，等待关键帧…」。脚本因此先等首帧彩色画面（本次 streaming 后 3333 ms），再做 2.8 s 统计，不在等待关键帧期间误判。重连时能更快出画（已有 config，等下一个 IDR）。
* **解码 / fps**：首个彩色采样后 2.8 s 内 14 次面板读数（每 200 ms）为 `[0,4,4,14,14,14,14,14,12,12,14,14,14,12]`，13/14 非零，峰值 14 fps（面板 fps 为每 500 ms 窗口统计，源流 15 fps；与 12–14 fps 相符）。
* **Canvas 像素（rAF 探针，安装至断开前累计）**：`sampled=456` 次有效读取（canvas>1×1），`colorful=428`，`black=28`（均为 config 到达前的初始 300×150 默认空画布阶段；config 到达后画布被置 1×1 等待关键帧，不计入 sampled），`white=0`，`readErrors=0`；最后一帧 `640×360`，平均 RGB `[127,124,144]`，非黑像素比例 `0.900`、非白比例 `0.852`、高饱和像素比例 `0.695`，量化色桶 **105** 种，采样签名 **41** 个不同值（2.8 s 窗口内颜色时间线跨度 2799 ms，12 个时间点）——画面非全黑、非全白，是随时间变化的彩色测试图（截图里是 640×360 SMPTE 彩条 + 噪声块）。`getImageData` 无异常。
* **按钮**：streaming 时「截图」存在且 `disabled=false`，「全屏」存在且 `disabled=false`；未在 headless 中强制进入 fullscreen。截图触发下载未作断言。
* **浏览器错误**：video 相关未捕获异常 / console.error / Log error 为 **0**。Log.entryAdded 仅有 2 条 warning：页面既有的 `apple-mobile-web-app-capable` meta 弃用提示；以及**测试探针**读 `getImageData` 触发的 `willReadFrequently` 性能提示（产品代码不读回 canvas 像素）。
* **断开**：真实点击「断开」→ `data-state="idle"` / 「空闲」；canvas `1×1`；「解码 0 fps」；overlay「未连接：输入 RTSP 地址后点「连接」」；按钮状态：截图 disabled、全屏 enabled、连接 enabled、断开 disabled；输入框保留原 URL。自画布清空起再等 1.3 s，探针 `sampled` 增量 **0**（无新帧再绘制）。CDP 记录该次 `/video/ws` 已关闭（created=1 / closed=1，gcsd 日志「video ws 客户端断开」）。
* **重连（同一页面不刷新）**：再次点击「连接」→ `streaming` / 播放中，`avc1.42C016`、`640×360`、canvas 640×360、fps 14、overlay 空；探针相对断开后基线 `+135 sampled / +135 colorful`（全部为彩色帧），CDP 记录到第 2 个 `/video/ws` 连接；再次点击「断开」→ 回 idle 且 canvas 1×1。
* **清理**：最终 `--keep` 运行后无本脚本启动的 `msedge.exe` / `gcsd.exe` / RTSP 发布器残留进程（用户已开 Edge 全程未动）；默认运行日志末尾为「已清理临时目录: …\run-…」。

**本次真实浏览器暴露并修复的问题（唯一产品代码改动：`web/src/studio/panels/VideoPanel.svelte` 样式）**

* **现象**：修复前真实鼠标点击「连接」后状态一直 `idle`，`video.configure` 未生效，gcsd 无 `/video/ws` 连接，画面不出现；`el.click()` 之类的程序化点击却能绕过，所以纯 DOM 冒烟/rAF 测试发现不了。
* **根因**：右下角全局 `SettingsDock.svelte`（⚙）与 `AiDock.svelte`（AI）的悬浮按钮是 `position: fixed; z-index: 60` 的 46×46 圆钮（桌面：⚙ `right:74px; bottom:18px`，AI `right:18px; bottom:18px`；`max-height:520px` 时 38px 贴边）。单格铺满的 VideoPanel 输入行在面板底部，连接/断开按钮正好落在悬浮钮下方；修复前 `elementFromPoint` 在「连接」按钮中心（约 x=1168, y=674）命中的是 `BUTTON.fab`「⚙」，CDP 派发的真实 mousePressed/mouseReleased 因此点到设置钮，事件根本没到「连接」。这是用户真实会遇到的遮挡 bug，与 headless 无关（真实窗口只要视频面板铺到右下角同样命中）。
* **修复**（仅 VideoPanel.svelte）：给 `.inrow` 增加横向安全区 `padding-right: 120px`（桌面两悬浮钮占用距窗口右侧 74..120 与 18..64，加面板自身 8px padding 后按钮右缘落在悬浮区之外），横屏小高度 `@media (max-height: 520px)` 下 `padding-right: 96px`（两钮缩为 38px、占用距右约 94px）。不改全局悬浮钮组件（不在本次可改范围），其他面板的同类遮挡留给各自负责人；输入框 `flex:1; min-width:0` 自适应变窄。E2E 脚本每次点击前都做 `elementFromPoint` 命中断言，该类遮挡回归会直接报「被其他元素遮挡」。
* **验证**：修复后重建 `web/dist`，真实鼠标点击「连接」/「断开」全部生效，最终 28/28 PASS（截图可见按钮已左移到 ⚙/AI 左侧）。`videoFeed.ts`、`videoProtocol.ts`、`App.svelte`、Rust 后端本次均**没有**发现需要修改的问题，未改动；测试发布器仅用于 E2E，产品代码未注入任何模拟视频/假数据。

**本次前端校验（`web/` 目录下，修改后执行）**

| 命令 | 结果 |
|---|---|
| `pnpm exec prettier --write src/studio/panels/VideoPanel.svelte ../scripts/video-browser-e2e.mjs` | 成功（脚本被重排为 120 列风格；VideoPanel 已符合格式） |
| `pnpm check` | exit 0：`svelte-check found 0 errors and 7 warnings in 3 files`（告警为 MapPanel / RtkPanel / SettingsDock 既有项，与视频无关） |
| `pnpm lint` | exit 0，无输出告警 |
| `pnpm test` | exit 0：`tests 232, pass 232, fail 0` |
| `pnpm build` | exit 0，`✓ built in 6.97s`（仅既有大 chunk 提示与其它面板 Svelte 告警；生成默认 extended dist） |

### 6.5 真实笔记本摄像头暗光实时流实测（2026-12-14）

**目的与夹具**：用真实摄像头实时流验证同一套浏览器 E2E（面板 `streaming` → Canvas 上屏 → 断开清理 → 同一页面重连）。摄像头为笔记本内置 **USB2.0 HD UVC WebCam**，由临时测试夹具转码/转发（不属于产品代码，未改任何 Rust/前端）：

```text
mfvideosrc (640×480@30 NV12) → videoconvert (I420) → videorate (15fps) → openh264enc gop-size=15
  → h264parse config-interval=1 → rtph264pay config-interval=1 → UDP 127.0.0.1:5006
  → G:/RGCS/.tmp/webcam-relay.mjs → RTSP rtsp://127.0.0.1:8578/live
```

GStreamer 管道（PID 9000）与 Node 中继脚本（PID 34284）在测试前已由外部启动，实测全程未由 E2E 脚本启动或终止它们；E2E 只管理自己启动的 `gcsd.exe` / Edge（以及默认模式下的内置测试发布器）。

**脚本适配（仅 `scripts/video-browser-e2e.mjs`，彩色模式默认行为不变）**：

* 新增 `--rtsp-url URL`（已有选项，本次沿用）：使用外部实时 RTSP 源，不再启动内置 RTSP 测试发布器。
* 新增 `--allow-dark`：暗光/单色真实摄像头模式。rAF 探针仍采集与原来完全相同的原始统计（`colorful` / `black` / `white` / `distinctColors` / `meanRGB` / `nonBlackRatio` / `satRatio` / 签名等，暗光下 `colorful` 如实为 0，不伪造）。暗光分支只改变“有效画面上屏 / 重连后重新出画”的判定：`readErrors===0`、`sampled>=10`、`latest` 尺寸等于期望尺寸，且 `(latest.distinctColors>=2 && latest.nonBlackRatio>0) || latest.distinctColors>=8`；不再要求 `latest.colorful===true` 或 `colorful>=N`。
* 新增 `--video-size WxH`（默认 `640x360`）：把原先硬编码的 640×360 期望（面板 SPS 尺寸文本 `W×H`、canvas 宽高、探针 `dims`/`latest` 尺寸）改为变量；传 `640x480` 适配摄像头。H.264 彩条素材的生成参数仍是 640×360（那是默认样本本身）。
* 暗光分支仅用于：等首帧（有效解码内容，超时 15 s；彩色模式仍为 12 s）、像素有效上屏断言、重连重绘等待（`readErrors===0` 且 `sampled` 相对断开后基线增量 ≥10 且 `latest` 满足暗光有效内容判定，不要求 `deltaColorful`；超时 20 s）以及重连断言。其余断言（token 鉴权、`/video/ws?token=`、无凭据泄漏/错误横幅、状态转换、断开清空且 1.3 s 内 `sampled` 不增长、按钮状态、video 相关异常为 0 等）保持严格且未放宽。
* 报告/日志新增 `mode: dark|colorful`、期望尺寸与所用像素规则；像素探针日志增加 `nonBlackRatio`/`nonWhiteRatio`/`satRatio`/`readErrors`/`latestSize`，原始统计照常打印。

**暗光说明**：镜头当前画面几乎全黑，仅中央一小块暗灰；GStreamer 直接解码的帧同样如此。因此彩条判据（`colorful` 帧数、非黑/非白/饱和比例）不适用：本次 `colorful=0`、`black=468`（`nonBlackRatio=0.006` 低于探针的 `black` 阈值 0.02，故全部计入 `black`）、`satRatio=0`，但 `distinctColors=10–12`、`meanRGB≈[1,1,1]`、`nonBlackRatio=0.006`，说明 Canvas 确实在接收并绘制非均匀的低光解码内容。脚本没有修改探针阈值去“制造” colorful，而是由 `--allow-dark` 显式选择暗光判据。

**命令**：

```powershell
node --check scripts/video-browser-e2e.mjs   # exit 0
node scripts/video-browser-e2e.mjs --rtsp-url rtsp://127.0.0.1:8578/live --allow-dark --video-size 640x480 --keep   # exit 0
node scripts/video-browser-e2e.mjs --keep    # 默认彩条样本回归，不带 --rtsp-url/--allow-dark，exit 0
```

**暗光真实摄像头实测结果（退出码 0，`28 passed, 0 failed, fatal=no` → `RESULT: PASS`）**

证据目录：`G:/RGCS/.tmp/video-e2e/run-2026-12-14T15-19-15-425Z-32468/`（`report.json` 17718 bytes、`streaming.png` 42893 bytes、`gcsd.log`、`edge.log`、`edge-version.txt`、`data/`、`edge-profile/`）。

| 项 | 实测值 |
|---|---|
| 环境 | Windows，Node v26.13.1；Microsoft Edge `C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe`，`/json/version` 报 `Edg/159.0.4402.55`，文件版本 `159.0.4402.55`；`--headless=new`，`disable-gpu=false`；gcsd 随机回环端口（本次 34136）+ 随机 token + 独立 data-dir；外部 RTSP 源 `rtsp://127.0.0.1:8578/live`（不启动内置发布器） |
| 判定模式/期望尺寸 | `mode=dark`（`--allow-dark`），期望 `640×480` |
| 面板状态 / codec / 尺寸 | `state=streaming`（「播放中」），`codec=avc1.42C016`，面板 `size=640×480`，canvas `640×480`，overlay `""`，`warns=[]`，`detail=""` |
| 面板解码 fps（2.8 s 内 14 次读数，每 200 ms） | `[4,4,14,14,16,16,16,12,12,16,16,16,16,16]`，14/14 非零，峰值 16，末次 `fpsText=解码 16 fps`（源 15 fps，符合） |
| 首帧暗光上屏 | 轮询看到 streaming 后 2 ms 已就绪（此前采样已上屏）：`sampled=42`、`colorful=0`、`distinctColors=12`、`nonBlackRatio=0.006`、`meanRGB=[1,1,1]`；`colorful=0` 下按暗光规则通过 |
| Canvas 像素探针（安装至断开前累计，原始统计） | `sampled=468`（有效读取 640×480 帧；dims 含初始默认 300×150 与 640×480）、`colorful=0`、`black=468`、`white=0`、`satRatio=0`、`nonWhiteRatio=1`、`readErrors=0`；`latest`：`640×480`、`meanRGB=[1,1,1]`、`distinctColors=10`、`nonBlackRatio=0.006`，`distinctSignatures=7` |
| 按钮 | streaming 时「截图」`disabled=false`、「全屏」存在且 `disabled=false` |
| 数据面 / 鉴权 | `/video/ws?token=***` 由面板建立并带 query token；CDP 记录该 socket 二进制帧 49（文本 0），config 帧 1、关键帧 4 |
| 浏览器错误 | video 相关未捕获异常/error/日志错误为 0；Log 仅 2 条 warning（既有 apple-mobile-web-app-capable 弃用提示 + 测试探针 getImageData 的 willReadFrequently 性能提示） |
| 断开 | 真实点击「断开」→ `idle`/「空闲」；canvas `1×1`；`解码 0 fps`；overlay「未连接：输入 RTSP 地址后点「连接」」；按钮：截图 disabled、全屏 enabled、连接 enabled、断开 disabled；输入框保留原 URL；画布清空后 1.3 s 内探针 `sampled` 增量 0（483→483）；该次 `/video/ws` 由面板关闭（created=1/closed=1） |
| 重连（同页面不刷新） | 再次真实点击「连接」→ `streaming`/「播放中」、`avc1.42C016`、`640×480`、canvas `640×480`、fps 16、overlay `""`；相对断开后基线 `deltaSampled=141`、`deltaColorful=0`（如实为 0，不要求增量）、`readErrors=0`、`latest.distinctColors=12`、`nonBlackRatio=0.006`、`darkFrameValid=true`；`/video/ws` 累计创建 2 个；再次真实点击「断开」→ `idle`、canvas `1×1`、`解码 0 fps` |

**默认彩色彩条样本回归（未传 `--rtsp-url` / `--allow-dark`，`mode=colorful`，退出码 0，`28 passed, 0 failed, fatal=no` → `RESULT: PASS`）**

证据目录：`G:/RGCS/.tmp/video-e2e/run-2026-12-14T15-19-29-423Z-3524/`（`report.json`、`streaming.png` 122490 bytes、`gcsd.log`、`rtsp.log`、`edge.log`、`edge-version.txt` 等）。

* 环境同上：内部 `scripts/video-test-rtsp.mjs`（Basic 认证）+ `gcsd.exe` + Edge `Edg/159.0.4402.55`，期望尺寸默认 `640×360`。
* 首帧彩色画面在 streaming 后 3318 ms 上屏（样本 45 帧/循环的 IDR 等待，非 bug）；面板 `streaming`、`avc1.42C016`、`640×360`、canvas `640×360`；fps 序列 `[0,0,14,14,14,12,12,14,14,12,12,12,14,14]`（12/14 非零，峰值 14）。
* 探针原始统计：`sampled=433`、`colorful=427`、`black=6`、`white=0`、`readErrors=0`、`distinctColors=105`、`meanRGB=[127,124,144]`、`nonBlackRatio=0.9`、`nonWhiteRatio=0.852`、`satRatio=0.695`、`distinctSignatures=42`；断言仍要求 `latest.colorful===true && colorful>=10 && sampled>=10`，PASS。
* 断开回 idle、canvas `1×1`、`sampled` 增量 0、`/video/ws` 关闭；重连恢复 `streaming`、`640×360`、fps 12、`deltaSampled=135`、`deltaColorful=135`；再次断开回 idle `1×1`。video 相关错误 0。

结论：新增 `--allow-dark` 与 `--video-size` 后，真实笔记本摄像头低光实时流（640×480@15fps，GOP 15）端到端 28/28 PASS，默认彩条样本回归同样 28/28 PASS；本次仅改动测试脚本与本记录，产品代码/Rust/前端未改。


