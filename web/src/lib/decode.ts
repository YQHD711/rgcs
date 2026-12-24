/**
 * 帧协议 v1 —— 数据帧（二进制）编解码 + 控制帧（JSON）解析
 *
 * 契约来源：proto/frames.md（只有 Lead 能改）。布局任何改动必须同步
 * crates/server/src/protocol.rs 与 docs/DECISIONS.md D-002。
 *
 * 为什么这样写：
 * 1) 热路径零分配。遥测 30–50 Hz（PITFALLS F2），字段最多 60 个，
 *    每帧都 new DataView / new Uint8Array 会产生持续垃圾。所以：
 *    - 模块级 scratch 缓冲 + 复用的 DataView，只有缓冲区变大时才重建；
 *    - 返回的 header 是**模块级单例**，每帧被覆写，调用方必须当场消费，
 *      绝不能把这个对象存起来或跨帧比较（那样会读到别的帧的数）。
 * 2) 契约里的 decodeTelemetry(buf, out, dirty) 原签名保留，给 smoke 测试和
 *    外部复用；它多一次 new Uint8Array 包装（一次性，不是每帧循环内），
 *    线上路径走 decodeTelemetryInto()。
 * 3) 坏帧一律返回 null，绝不抛异常——一帧脏数据不能把页面打挂。
 */

/** 帧头魔数 'N' */
export const MAGIC = 0x4e;
/** 帧种类：1 = TELEMETRY（proto v1 目前只有这一种数据帧） */
export const KIND_TELEMETRY = 0x01;
/** 帧头长度：magic(1) + kind(1) + count(2) + seq(4) + t(4) */
export const HEADER_LEN = 12;
/** 每个 entry：field_id(2) + value(4) */
export const ENTRY_LEN = 6;
/** 客户端字段槽位数。§3 只定义了 1..60，留到 256 是为了向前兼容（新字段不换代码） */
export const FIELD_SLOTS = 256;

export interface TelemetryHeader {
  /** 服务器递增帧序号（u32） */
  seq: number;
  /** 服务器单调时钟秒（f32） */
  t: number;
  /** 本帧 entry 个数（脏字段数，首帧/快照帧为 N） */
  count: number;
}

/** 单例：每帧被就地覆写，见文件头注释 1) */
const header: TelemetryHeader = { seq: 0, t: 0, count: 0 };

let scratch = new Uint8Array(1024);
let scratchView = new DataView(scratch.buffer);

function ensureScratch(n: number): void {
  if (n <= scratch.length) return;
  let cap = scratch.length;
  while (cap < n) cap *= 2;
  scratch = new Uint8Array(cap);
  scratchView = new DataView(scratch.buffer);
}

/**
 * 线上路径：从 Uint8Array 解一帧到 out。零分配（scratch 之外不 new）。
 *
 * @param src   WebSocket 收到的字节
 * @param out   写入目标（Float32Array，长度 FIELD_SLOTS）
 * @param dirty 脏标记，长度同 out；被本帧改动过的 id 置 1（可为 null）
 * @param seen  可选：被本帧**出现过**的 id 置 1，用于 UI 区分「值为 0」和「没收到过」；
 *              与 dirty 不同，值没变也会标（可为 null）
 * @returns 帧头单例，坏帧返回 null
 */
export function decodeTelemetryInto(
  src: Uint8Array,
  out: Float32Array,
  dirty: Uint8Array | null,
  seen: Uint8Array | null = null
): TelemetryHeader | null {
  const len = src.length;
  if (len < HEADER_LEN) return null;

  // 拷进 scratch 再解：这样 DataView 永远是「整块 buffer、偏移 0」，
  // 不必为每个进来的 ArrayBuffer 新建 DataView（那才是每帧一次的分配）。
  ensureScratch(len);
  scratch.set(src.subarray(0, len));
  const v = scratchView;

  if (v.getUint8(0) !== MAGIC || v.getUint8(1) !== KIND_TELEMETRY) return null;

  const count = v.getUint16(2, true);
  // 长度自洽性校验：宁可丢这一帧，也不能读越界（协议 §1 帧总长 = 12 + 6*count）
  if (HEADER_LEN + ENTRY_LEN * count > len) return null;

  const seq = v.getUint32(4, true);
  const t = v.getFloat32(8, true);

  const n = out.length;
  let o = HEADER_LEN;
  for (let i = 0; i < count; i++, o += ENTRY_LEN) {
    const id = v.getUint16(o, true);
    const val = v.getFloat32(o + 2, true);
    // §1 规则 4：未知 field_id 直接忽略（向前兼容）
    if (id >= n) continue;
    if (seen !== null) seen[id] = 1;
    // 只有值真的变了才置脏：渲染器据此决定要不要重画某一段，
    // 不比较的话 50 Hz 全是脏标记，脏标记就失去意义了。
    if (out[id] !== val) {
      out[id] = val;
      if (dirty !== null) dirty[id] = 1;
    }
  }

  header.seq = seq;
  header.t = t;
  header.count = count;
  return header;
}

/**
 * 契约签名（frames.md §1 示例代码的等价扩展）。
 * 注意返回值是单例，别跨帧持有。
 */
export function decodeTelemetry(
  buf: ArrayBuffer,
  out: Float32Array,
  dirty: Uint8Array | null,
  seen: Uint8Array | null = null
): TelemetryHeader | null {
  return decodeTelemetryInto(new Uint8Array(buf), out, dirty, seen);
}

/** 一条待编码字段。 */
export interface FieldEntry {
  id: number;
  value: number;
}

/**
 * 反向编码：造一帧数据帧。主要给 smoke 测试用，
 * 30 Hz 下每帧一个 ArrayBuffer，这点分配无所谓（离线路径）。
 * 合成数据必须走和真实帧**完全一样**的解码路径，否则离线验收没有意义。
 */
export function encodeTelemetryFrame(seq: number, t: number, entries: readonly FieldEntry[]): ArrayBuffer {
  const count = entries.length;
  const buf = new ArrayBuffer(HEADER_LEN + ENTRY_LEN * count);
  const v = new DataView(buf);
  v.setUint8(0, MAGIC);
  v.setUint8(1, KIND_TELEMETRY);
  v.setUint16(2, count, true);
  v.setUint32(4, seq >>> 0, true);
  v.setFloat32(8, t, true);
  let o = HEADER_LEN;
  for (let i = 0; i < count; i++) {
    const e = entries[i]!;
    v.setUint16(o, e.id & 0xffff, true);
    v.setFloat32(o + 2, e.value, true);
    o += ENTRY_LEN;
  }
  return buf;
}

// ---------------------------------------------------------------------------
// 控制帧（JSON 文本，proto/frames.md §2）
// ---------------------------------------------------------------------------

/** 字段字典条目，来自 hello.fields（§2.1 / §3） */
export interface FieldDef {
  id: number;
  name: string;
  unit: string;
}

export type LinkState = 'connected' | 'disconnected' | 'reconnecting';

/** §2.1 hello：连接后立即发一次 */
export interface HelloFrame {
  type: 'hello';
  proto: number;
  server: string;
  fields: FieldDef[];
  /**
   * 飞控身份（如果已经收到过 AUTOPILOT_VERSION）。
   *
   * 为什么放在 hello 里：那条消息**每条链路只请求一次**，
   * 只广播不存的话，用户刷新页面就永远看不到自己连的是什么飞控。
   */
  vehicle?: VehicleInfoFrame;
  /**
   * 我们**请求**的数据流（msgid / 名字 / 期望 Hz）。
   *
   * 不用 `SRn_*` 参数：ArduCopter 4.6+ 已移除那些参数，
   * 后端本来就用 `MAV_CMD_SET_MESSAGE_INTERVAL` 逐条请求，这张表才是真值。
   */
  streams?: { id: number; name: string; hz: number }[];
  /** 当前链路状态快照（与 link.status 同构；旧后端可能不带） */
  link?: LinkStatusFrame;
}

/** §2.1 status：链路状态变化时。mode 见 §3 字段 43 的说明（字符串走控制帧） */
export interface StatusFrame {
  type: 'status';
  link: LinkState;
  endpoint: string;
  mavlink_version: number;
  sysid: number;
  compid: number;
  /** §3 field 43 mode_name 的字符串落点；契约里是可选，缺失就不显示 */
  mode?: string;
}

/** §2.1 stats：1 Hz */
export interface StatsFrame {
  type: 'stats';
  rx_msgs: number;
  rx_bytes: number;
  drop_frames: number;
  clients: number;
  uptime_s: number;
  /** 最近 1 秒 MAVLink 线缆字节：rx=飞控→地面（下行），tx=地面→飞控（上行）。旧服务端可缺。 */
  rx_bytes_per_s?: number;
  rx_frames_per_s?: number;
  tx_bytes_per_s?: number;
  tx_frames_per_s?: number;
  /**
   * 高精度位置（度，f64），服务端从 `GLOBAL_POSITION_INT` 的 int32 原值算出来。
   *
   * 为什么不直接用遥测字段 7/8：那是 f32，表示经度时的分辨率约 7.6e-6 度 ≈ 0.85 m，
   * 画成轨迹是一格一格的锯齿（Mission Planner 是平滑的，它用 f64）。
   * 没收到过位置时这两个字段缺失。
   */
  lat?: number;
  lon?: number;
}

/**
 * 飞控的 STATUSTEXT。
 *
 * **不需要订阅 raw 就能收到** —— 它是飞控对用户的回话，
 * 要求先订阅原始消息才能看见是没道理的（服务端在 publish_raw 里单独转发）。
 */
export interface StatustextFrame {
  type: 'statustext';
  /** MAV_SEVERITY：0 EMERGENCY / 1 ALERT / 2 CRITICAL / 3 ERROR / 4 WARNING / 5 NOTICE / 6 INFO / 7 DEBUG */
  severity: number;
  text: string;
  sysid: number;
  compid: number;
  /** 服务器收到该帧的 Unix 秒 */
  t: number;
}

/** §2.1 error */
/** 连接刚打开、还没鉴权时服务端先发这一条。 */
export interface AuthRequiredFrame {
  type: 'auth_required';
  proto: number;
}

export interface ErrorFrame {
  type: 'error';
  code: string;
  message: string;
}

/**
 * 飞控身份：固件类型/版本/硬件。
 *
 * `hello` 里也会带一份（挂在 `vehicle` 键下）——
 * AUTOPILOT_VERSION 每条链路只请求一次，只广播不存的话刷新页面就看不到。
 */
export interface VehicleInfoFrame {
  type: 'vehicle.info';
  /** 3 = ArduPilot, 12 = PX4 */
  autopilot: number;
  autopilot_name: string;
  vehicle_type: number;
  vehicle_type_name: string;
  /** ArduCopter / ArduPlane / PX4 */
  fw_name: string;
  fw_version: string;
  fw_version_raw: number;
  middleware_version: string;
  os_version: string;
  board_version: number;
  vendor_id: number;
  product_id: number;
  /** 0x + 16 位大写十六进制 */
  uid: string;
  /** 状态栏一行：`ArduCopter 4.5.7 · uid 0x…` */
  label: string;
}

/**
 * GUIDED 位置目标的回执。
 *
 * **`ack` 只代表帧已投递到出站队列**，不代表飞控接受——
 * 飞控对 SET_POSITION_TARGET_GLOBAL_INT 不回 ACK。
 * EKF 未就绪 / GPS fix 差时飞控照样会忽略。
 */
export interface GuidedAckFrame {
  type: 'guided.ack';
  lat: number;
  lon: number;
  alt: number;
}

export interface GuidedErrorFrame {
  type: 'guided.error';
  /** no_telemetry / not_guided / bad_request / busy / not_supported */
  code: string;
  message: string;
}

/** 位置目标被中止（离开 GUIDED 或 60 s 超时） */
export interface GuidedCancelledFrame {
  type: 'guided.cancelled';
  /** not_guided / timeout */
  reason: string;
}

/**
 * 手动控制被拒（未解锁 / 超范围 / 数据源不支持）。
 *
 * 与 `command.error` 分开：手动控制是 20 Hz 的流，错误也按流处理——
 * 插进命令通道会让"命令在途"的判定被杆量帧污染。
 */
export interface ManualErrorFrame {
  type: 'manual.error';
  code: string;
  message: string;
}

/** §2.2 pong */
export interface PongFrame {
  type: 'pong';
  t: number;
  server_t: number;
}

/**
 * proto/raw.md §3：一条原始 MAVLink 消息。
 *
 * fields 保持**方言原名 + 原始单位**（GLOBAL_POSITION_INT.alt 是毫米），
 * 前端一个字都不许改 —— 这正是 raw 面板相对遥测通道的价值。
 * 所以这里刻意用 unknown 存值：它可能是 number / string / 嵌套对象 / 数组。
 */
export interface RawFrame {
  type: 'raw';
  msg: string;
  sysid: number;
  compid: number;
  seq: number;
  /** 服务器收到该帧的 Unix 秒（f64），不是 time_boot_ms */
  t: number;
  fields: Record<string, unknown>;
}

/** proto/raw.md §3：限流统计（1 Hz，仅在有丢弃时发） */
export interface RawDroppedFrame {
  type: 'raw.dropped';
  dropped: number;
  window_s: number;
}

/** proto/raw.md §3：raw 通道错误 */
export interface RawErrorFrame {
  type: 'raw.error';
  code: string;
  message: string;
}

/** proto/replay.md §2：查询/连接后的完整状态 */
export interface ReplayInfoFrame {
  type: 'replay.info';
  duration_s: number;
  position_s: number;
  playing: boolean;
  rate: number;
  frames: number;
}

/** proto/replay.md §2：控制操作的即时回执 */
export interface ReplayStateFrame {
  type: 'replay.state';
  playing: boolean;
  position_s: number;
  rate: number;
}

// ---------------------------------------------------------------------------
// proto/params.md：参数通道（控制面，JSON）
// ---------------------------------------------------------------------------

/** 元数据条目。除 name 外全部可选：没有元数据的参数也必须能列出来（§3 规则 1） */
export interface ParamMetaItem {
  name: string;
  vehicle?: string;
  human_name?: string;
  /** 英文原名（本地化前）。只在 human_name 被译过时存在，供对照/回退 */
  human_name_en?: string;
  /** 最长的字段，2.42 MB 里大头是它 —— 只在行展开时渲染 */
  documentation?: string;
  /** 说明的英文原文（本地化前）。只在 documentation 被译过时存在 */
  documentation_en?: string;
  user?: string;
  units?: string;
  range?: [number, number];
  increment?: number;
  /** proto/params.md §2：元素是 {bit, text}。text 已本地化，text_en 是原文 */
  bitmask?: { bit: number; text: string; text_en?: string }[];
  /** proto/params.md §2：元素是 {value, text}。同上 */
  values?: { value: number; text: string; text_en?: string }[];
}

export type ParamsStage = 'idle' | 'fetching' | 'retrying' | 'done';

export interface ParamsProgressFrame {
  type: 'params.progress';
  received: number;
  /** **未知时是 0**，不要拿 pdef 的 5855 冒充（§2 的 total 语义） */
  total: number;
  stage: ParamsStage;
}

export interface ParamsMetaFrame {
  type: 'params.meta';
  page: number;
  pages: number;
  items: ParamMetaItem[];
}

export interface ParamsValuesFrame {
  type: 'params.values';
  chunk: number;
  chunks: number;
  items: { name: string; value: number; type: number; index: number; count: number }[];
}

/**
 * pdef 元数据与飞控实际参数表的匹配度（服务端 `crates/server/src/params_ws.rs` 的 `coverage_frame`）。
 *
 * 为什么需要它：仓库里的 `data/apm.pdef.xml` 与飞控固件**不是同一版**。
 * 实测那份 pdef 是一份跨版本合并的文档（4691 条，同时含 `PSC_POSXY_P` 与 `PSC_NE_POS_P`、
 * `WPNAV_*` 与 `LOIT_*`），而 SITL ArduCopter 4.7.2 只有 1351 条参数、`WPNAV_*` 一条都没有。
 * 于是参数面板上会出现两种「没有元数据」的参数：
 *
 *   * `missing_*`：飞控有、pdef 没有 -> 只有裸名字（没有人类名/单位/范围/枚举）；
 *   * `pdef_stale`：pdef 有、飞控没有 -> 列得出来但写不进去（飞控不认这个名字）。
 *
 * **这不是靠猜能补上的东西**（要重新生成官方 pdef），所以后端只报观测值，
 * 前端据此如实提示覆盖率，绝不把「缺元数据」说成「参数无效」。
 */
export interface ParamsCoverageFrame {
  type: 'params.coverage';
  /** 飞控实际参数条数；0 表示还没拉到任何参数（此时 `ratio` 无意义） */
  fw_count: number;
  /** 其中在 pdef 里查得到元数据的条数 */
  matched: number;
  /** 飞控有、pdef 没有的条数 */
  missing_meta: number;
  /** pdef 元数据总条数 */
  pdef_total: number;
  /** pdef 有、飞控没有的条数（旧版残留） */
  pdef_stale: number;
  /** `matched / fw_count`，0..1 */
  ratio: number;
  /** 缺元数据的参数名样例（≤5 个） */
  missing_samples: string[];
  /** 旧版残留的参数名样例（≤5 个） */
  stale_samples: string[];
}

export interface ParamsErrorFrame {
  type: 'params.error';
  code: string;
  message: string;
}

/**
 * 写入回执（阶段 2）。
 * 实测形状（crates/gcsd/src/param_write.rs）：{type,id,status,name,value,error?}
 * status: queued → pending → done / failed。done 时的 value 是**飞控回的值**，
 * 不一定等于你写进去的那个（飞控会按 Range/Increment 取整）。
 */
export type ParamAckStatus = 'queued' | 'pending' | 'done' | 'read' | 'mismatch' | 'timeout' | 'failed';

export interface ParamsAckFrame {
  type: 'params.ack';
  /** 服务端分配的写入 id；queued 帧带回来，后续 pending/done 按它匹配 */
  id: number;
  status: ParamAckStatus;
  name: string;
  value: number;
  error?: string;
}

// ---------------------------------------------------------------------------
// proto/mission.md §6：任务通道
// ---------------------------------------------------------------------------

export interface MissionProgressFrame {
  type: 'mission.progress';
  dir: 'download' | 'upload';
  received: number;
  total: number;
  stage: 'idle' | 'running' | 'done' | 'failed';
  error?: string;
}

export interface MissionItemRaw {
  seq: number;
  command: number;
  frame: number;
  lat: number;
  lon: number;
  alt: number;
  param1: number;
  param2: number;
  param3: number;
  param4: number;
  current: boolean;
  autocontinue: boolean;
}

export interface MissionItemsFrame {
  type: 'mission.items';
  items: MissionItemRaw[];
  home?: { lat: number; lon: number; alt: number };
}

export interface MissionErrorFrame {
  type: 'mission.error';
  code: string;
  message: string;
  /** 由某个一次性 mission.* 请求引起的错误会原样回显 req_id；上传/下载等通道错误通常没有 */
  req_id?: number | string;
}

/**
 * 任务统计/变换/导入导出/模板答复帧（由 studio/missionFeed.ts 消费）。
 *
 * 它们的字段形状随请求变化（stats / transform / export / import / template 各自不同），
 * 这里不做字段裁剪：**必须原样透传**，否则会被 default 分支降级成 unknown，
 * missionFeed 永远收不到（stats 永远不显示、变换/模板点了没反应）。
 */
export interface MissionPassthroughFrame {
  type:
    | 'mission.stats.result'
    | 'mission.transform.result'
    | 'mission.follow_terrain.result'
    | 'mission.export.result'
    | 'mission.import.result'
    | 'mission.template.result';
  /** 请求关联号：原样透传，missionFeed 靠它丢弃过期/无关答复 */
  req_id?: number | string;
  [k: string]: unknown;
}

export interface MissionTemplateParamInfo {
  key: string;
  label: string;
  unit: string;
  default: number;
  min: number;
  max: number;
  integer: boolean;
}

export interface MissionTemplateInfo {
  id: string;
  name: string;
  summary: string;
  vehicles: string[];
  params: MissionTemplateParamInfo[];
}

export interface MissionTemplatesFrame {
  type: 'mission.templates.result';
  /** 请求里筛选的机型；空串 = 全部 */
  vehicle: string;
  templates: MissionTemplateInfo[];
  req_id?: number | string;
}

// ---------------------------------------------------------------------------
// proto/rally.md / proto/fence.md：集结点与多边形围栏
// ---------------------------------------------------------------------------

export interface RallyPointRaw {
  lat: number;
  lng: number;
  alt: number;
  break_alt: number;
  land_dir: number;
  flags: number;
}

export interface RallyPointsFrame {
  type: 'rally.points';
  points: RallyPointRaw[];
}

export interface RallyProgressFrame {
  type: 'rally.progress';
  dir: 'download' | 'upload';
  stage: 'running' | 'done' | 'failed';
  received: number;
  total: number;
}

export interface RallyErrorFrame {
  type: 'rally.error';
  code: string;
  message: string;
}

export interface FencePointRaw {
  lat: number;
  lon: number;
}

export interface FencePolygonFrame {
  type: 'fence.polygon';
  return_point: FencePointRaw | null;
  vertices: FencePointRaw[];
}

export interface FenceProgressFrame {
  type: 'fence.progress';
  dir: 'download' | 'upload';
  stage: 'running' | 'done' | 'failed';
  received: number;
  total: number;
}

export interface FenceErrorFrame {
  type: 'fence.error';
  code: string;
  message: string;
}

// ---------------------------------------------------------------------------
// proto/console.md：MAVLink Console
// ---------------------------------------------------------------------------

export interface ConsoleOutputFrame {
  type: 'console.output';
  text: string;
}

export interface ConsoleDeniedFrame {
  type: 'console.denied';
  cmd: string;
  reason: string;
}

export interface ConsoleSentFrame {
  type: 'console.sent';
  cmd: string;
}

export interface ConsoleClearedFrame {
  type: 'console.cleared';
}

export interface ConsoleErrorFrame {
  type: 'console.error';
  code: string;
  message: string;
}

// ---------------------------------------------------------------------------
// 视频控制面状态（proto/video.md）：服务端广播的 video.state
// ---------------------------------------------------------------------------

/** 视频链路状态；未知值降级为 idle（与服务端枚举保持同一组字面量） */
export type VideoLinkStateValue = 'idle' | 'connecting' | 'streaming' | 'error' | 'unsupported';

export interface VideoStateFrame {
  type: 'video.state';
  state: VideoLinkStateValue;
  /** 状态说明/错误 detail（后端已对 URL 凭据脱敏） */
  detail: string;
  /** avc1.xxxxxx；未知为空串 */
  codec: string;
  width: number;
  height: number;
}

// ---------------------------------------------------------------------------
// NMEA 0183 UDP 输出状态（proto/nmea.md）：nmea.state 是 configure/get 的应答
// ---------------------------------------------------------------------------

export interface NmeaStateFrame {
  type: 'nmea.state';
  enabled: boolean;
  /** UDP 目标 host:port；未配置时为 null */
  target: string | null;
  rateHz: number;
  sentFrames: number;
  /** 最近一次成功发送的距今毫秒；从未发送为 null */
  lastSentAgeMs: number | null;
  /** 最近一次错误（UDP 绑定/发送失败）；正常为 null */
  lastError: string | null;
}

export interface NmeaErrorFrame {
  type: 'nmea.error';
  code: string;
  message: string;
}

// ---------------------------------------------------------------------------
// MAVLink v2 消息签名状态（proto/signing.md）：服务端广播 / 应答的 signing.status
// ---------------------------------------------------------------------------

/** 签名状态摘要；未知值降级为 disabled */
export type SigningLinkStateValue = 'disabled' | 'signed' | 'unsigned' | 'rejected' | 'waiting';

export interface SigningStatusFrame {
  type: 'signing.status';
  /** 当前链路的签名会话是否启用 */
  enabled: boolean;
  /** 出站帧 link id（0..255） */
  link_id: number;
  /** 是否放行未签名帧（含 MAVLink v1） */
  allow_unsigned: boolean;
  /** 密钥是否已配置（**永远不含密钥本身**） */
  key_set: boolean;
  rx_signed: number;
  rx_unsigned: number;
  rx_bad: number;
  rx_rejected: number;
  tx_signed: number;
  state: SigningLinkStateValue;
  /** 仅配置无效等异常时出现（已脱敏） */
  error: string;
}

// ---------------------------------------------------------------------------
// GPS 干扰/欺骗指示（proto/gnss.md，GAP 5.9）：MAVLink 441 GNSS_INTEGRITY
// 后端在收到该消息时广播 gnss.integrity；gnss.get 的应答也是同一形状（附 age_ms）。
// 枚举数值按 MAVLink 定义原样保留，由 studio/gnssFeed.ts 负责分类与中文标签。
// ---------------------------------------------------------------------------

export interface GnssIntegrityFrame {
  type: 'gnss.integrity';
  /** false = 服务端尚无快照（gnss.get 无数据应答）；此时数值字段均为 0 占位，不是接收机上报 */
  available: boolean;
  /** GNSS 接收机实例 id（u8） */
  id: number;
  /** 0 UNKNOWN / 1 NOT_JAMMED / 2 MITIGATED / 3 DETECTED */
  jamming_state: number;
  /** 0 UNKNOWN / 1 NOT_SPOOFED / 2 MITIGATED / 3 DETECTED */
  spoofing_state: number;
  /** 0 UNKNOWN / 1 INITIALIZING / 2 ERROR / 3 OK / 4 DISABLED */
  authentication_state: number;
  /** 0 UNKNOWN / 1 DISABLED / 2 OK / 3 FAILED */
  raim_state: number;
  /** GPS_SYSTEM_ERROR_FLAGS 32 位 bitmask（u32） */
  system_errors: number;
  /** RAIM 水平期望精度（cm，u16）；65535 = 不可用 */
  raim_hfom: number;
  /** RAIM 垂直期望精度（cm，u16）；65535 = 不可用 */
  raim_vfom: number;
  /** 改正数质量 0..10；255 = 不可用 */
  corrections_quality: number;
  /** 接收机总体状态 0..10；255 = 不可用 */
  system_status_summary: number;
  /** GNSS 信号质量 0..10；255 = 不可用 */
  gnss_signal_quality: number;
  /** PPK 后处理质量 0..10；255 = 不可用 */
  post_processing_quality: number;
  /** 快照年龄（ms）：仅 gnss.get 应答附带的 age_ms；实时广播帧没有此字段（视为 0） */
  age_ms?: number;
}

function isUintField(o: Record<string, unknown>, k: string, max: number): boolean {
  const n = o[k];
  return typeof n === 'number' && Number.isInteger(n) && n >= 0 && n <= max;
}

/**
 * 运行时守卫：是否为合法 gnss.integrity 帧。
 * - available:false 的无数据占位帧合法（数值字段可缺省）；
 * - 实时帧要求十二个数值字段全部存在、为范围内整数（枚举保留原始数值，未知/越界值不通过守卫）。
 */
export function isGnssIntegrityFrame(v: unknown): v is GnssIntegrityFrame {
  if (v === null || typeof v !== 'object' || Array.isArray(v)) return false;
  const o = v as Record<string, unknown>;
  if (o.type !== 'gnss.integrity') return false;
  if (o.available === false) return true;
  if (o.available !== undefined && typeof o.available !== 'boolean') return false;
  if (!isUintField(o, 'id', 255)) return false;
  for (const k of ['jamming_state', 'spoofing_state', 'authentication_state', 'raim_state']) {
    if (!isUintField(o, k, 255)) return false;
  }
  if (!isUintField(o, 'system_errors', 0xffffffff)) return false;
  if (!isUintField(o, 'raim_hfom', 65535) || !isUintField(o, 'raim_vfom', 65535)) return false;
  for (const k of ['corrections_quality', 'system_status_summary', 'gnss_signal_quality', 'post_processing_quality']) {
    if (!isUintField(o, k, 255)) return false;
  }
  if (o.age_ms !== undefined && (typeof o.age_ms !== 'number' || !Number.isFinite(o.age_ms) || o.age_ms < 0)) {
    return false;
  }
  return true;
}

// ---------------------------------------------------------------------------
// proto/log.md：日志分析通道
// ---------------------------------------------------------------------------

export interface LogFileInfo {
  name: string;
  size: number;
  mtime: number;
  /** 服务端按文件头魔数嗅探的类型：dataflash / ulog / tlog / mcap / unknown（旧的 app 帧无此字段时为空串）。 */
  kind?: string;
}

export interface LogMessageInfo {
  name: string;
  count: number;
  fields: string[];
}

/**
 * 当前在用的参数元数据来源（`params.meta-source`）。
 *
 * 两个固件用两套完全不同的文件：
 *   ArduPilot  `data/apm.pdef.xml`
 *   PX4        `data/px4-parameters.xml`（v3 格式，与 QGC 用的是同一份）
 *
 * 把它摆在界面上，用户看到「参数没有人类名」时才不会以为是功能坏了，
 * 而是知道「我该更新哪份文件」。
 */
export interface ParamsMetaSourceFrame {
  type: 'params.meta-source';
  label: string;
  version: string;
  count: number;
  path: string;
}

/** 元数据更新的结果（`params.meta-updated`）。 */
export interface ParamsMetaUpdatedFrame {
  type: 'params.meta-updated';
  ok: boolean;
  label: string;
  bytes?: number;
  count?: number;
  version?: string;
  backup?: string | null;
  restart_required?: boolean;
  error?: string;
}

/**
 * 链路阶段（`link.status` 帧）。
 *
 * 与 `LinkState` 的区别：那个是**浏览器到 gcsd** 的 WS 状态，
 * 这个是 **gcsd 到飞控** 的链路状态。两个都叫 connected 是最容易误导人的地方，
 * 界面上必须分开显示（WS 通了不等于飞控在说话）。
 */
export type LinkPhase = 'idle' | 'connecting' | 'connected' | 'disconnected';

/** 链路状态（1 Hz 广播 + 阶段变化时立即广播 + hello 里带一份）。 */
export interface LinkStatusFrame {
  type: 'link.status';
  phase: LinkPhase;
  /** 当前端点；idle 时为空 */
  endpoint: string;
  /** 进入当前阶段多久了（秒） */
  since_s: number;
  /** 距上一条 HEARTBEAT 的秒数；null = 这条链路一条心跳都没收到 */
  hb_age_s: number | null;
  /** 3 秒内有心跳（后端算好的派生量，前端不再自己算） */
  vehicle: boolean;
  /** 英文回退文案（兼容旧后端/旧前端；新 UI 用 error_code + error_params 查词典） */
  error: string;
  /** 稳定错误码（`link.*` / `bt.*`；空串 = 无错误；D-029）。旧后端缺省 ''。 */
  error_code: string;
  /** 错误码参数（旧后端缺省 {}） */
  error_params: Record<string, string | number>;
  /** 当前目标怎么来的：auto（自动探测）/ manual（手动指定）/ ''（无） */
  source: '' | 'auto' | 'manual';
  /** 掉线重连序列：0 = 不在重连；1 = 第 1 次重试（等待中或进行中），再失败递增 */
  retry_attempt: number;
  /** 距下一次重试的秒数；仅 phase=disconnected 且正在等待时非 null */
  retry_in_s: number | null;
  /** 当前生效的重试间隔（秒）；0 = 只试一轮、不自动重试 */
  retry_interval_s: number;
  /** auto 探测进度：已完成的候选组数；非探测时 null */
  probe_done: number | null;
  /** auto 探测本轮候选组总数；非探测时 null */
  probe_total: number | null;
  /** 上次成功建链的端点（空 = 无） */
  last_ok: string;
  /** 最近使用端点（最多 20，最近在前） */
  recent: string[];
  /** 本轮 auto 目标的实际候选端点（按优先级扁平；非 auto 为空） */
  candidates: string[];
}

/** 用户点了「断开」。 */
export interface LinkDisconnectedFrame {
  type: 'link.disconnected';
}

/** 已接受切换请求，正在切；结果随后体现在 link.status 上。 */
export interface LinkSwitchingFrame {
  type: 'link.switching';
  endpoint: string;
}

/**
 * 链路命令被拒。code 取 bad_request / bad_endpoint / busy / not_switchable。
 *
 * 与 `ErrorFrame` 分开：那个是"连接级"错误（鉴权），这个是"这条链路命令"的错误，
 * 界面上应该显示在连接面板旁边而不是当成全局错误弹窗。
 */
export interface LinkErrorFrame {
  type: 'link.error';
  code: string;
  message: string;
}

/** BLE 扫描结果。 */
export interface BtDevicesFrame {
  type: 'bt.devices';
  devices: { name: string; addr: string; rssi: number }[];
}

export interface BtErrorFrame {
  type: 'bt.error';
  code: string;
  /** 英文回退文案 */
  message: string;
  /** 稳定错误码（如 `bt.scan_failed`；旧后端缺省 ''） */
  error_code: string;
  error_params: Record<string, string | number>;
}

/**
 * RTK / NTRIP 状态（`rtk.status`，1 Hz + 状态变化时）。
 *
 * 与 `link.status` 的区别：那个说的是**链路通不通**，这个说的是
 * **差分数据有没有在流**。连上 caster 但一个 RTCM 帧都没收到时，
 * 前者是 connected，后者应当报错（后端有 40 秒看门狗）。
 */
export interface RtkStatusFrame {
  type: 'rtk.status';
  /** idle / connecting / streaming / error */
  state: string;
  host: string;
  port: number;
  mount: string;
  /** 人类可读的数据源（serial:COM14:115200 / ntrip://host:2101/MOUNT） */
  source: string;
  /** 累计收到的原始字节 */
  bytes: number;
  /** 累计解析出的 RTCM 报文条数（比 bytes 更能说明「差分真的在流」） */
  frames: number;
  /** 最近 5 秒平均速率 bps */
  bps: number;
  error: string;
  /** GGA 来源：vehicle（飞控定位）/ manual（手填）/ ip（外网 IP）/ none（没报） */
  gga_source: string;
  /** 实际上报给 caster 的 GGA 位置（地图上要标出来） */
  gga_lat: number | null;
  gga_lon: number | null;
  /** RTCM 明细：消息号、星座时效、基准站坐标、发送量 */
  rtcm: RtkRtcm | null;
  uptime_s: number;
}

/**
 * 差分质量（`rtk.gps`，来自 GPS_RTK + GPS_RAW_INT.fix_type）。
 *
 * `fix` 取自 GPS_RAW_INT（GPS_RTK 里没有这个字段）：
 * 3=3D、4=DGPS、5=RTK 浮点、6=RTK 固定。
 */
export interface RtkGpsFrame {
  type: 'rtk.gps';
  fix: 'none' | '3d' | 'dgps' | 'float' | 'fixed';
  nsats: number;
  baseline_mm: number;
  accuracy_mm: number;
  /** 整周模糊度候选数：固定解后会明显下降 */
  iar: number;
  tow: number;
  health: number;
  /** 因注入通道满而丢掉的字节（链路带宽不够时会涨） */
  dropped_bytes: number;
}

/** RTCM 明细（`rtk.status.rtcm`），对应 MP 页面下半部分。 */
export interface RtkRtcm {
  msg_ids: { id: number; count: number; age_s: number }[];
  constellations: { key: string; count: number; age_s: number | null }[];
  base_lat: number | null;
  base_lon: number | null;
  base_alt: number | null;
  base_age_s: number | null;
  sent_bytes: number;
}

/** 本机串口列表（数据源表单用）。 */
export interface SerialPortsFrame {
  type: 'serial.ports';
  ports: { name: string; desc: string; kind?: string }[];
}

/** 删除结果。**部分失败不整体失败**：删 100 个成功 99 个时要报出那 1 个。 */
export interface LogDeletedFrame {
  type: 'log.deleted';
  removed: string[];
  failed: { name: string; reason: string }[];
  /** 删除目标来源：'qgc' = QGroundControl/Logs 原文件；缺省/'app' = app 日志目录（旧帧无此字段）。 */
  source?: 'qgc' | 'app';
}

/** 按保留天数清理的结果。`dry_run` 时只列候选，不删。 */
export interface LogCleanedFrame {
  type: 'log.cleaned';
  days: number;
  dry_run: boolean;
  candidates: { name: string; size: number; mtime: number; reason?: string }[];
  removed: string[];
  failed: { name: string; reason: string }[];
  freed_bytes: number;
}

/** 日志重命名成功（proto/log.md §3）。扩展名不可改，旧名→新名。 */
export interface LogRenamedFrame {
  type: 'log.renamed';
  from: string;
  to: string;
}

export interface LogFilesFrame {
  type: 'log.files';
  files: LogFileInfo[];
}

export interface LogOpenedFrame {
  type: 'log.opened';
  path: string;
  /**
   * 三种日志格式（proto/log.md §0）。**由魔数识别，不看扩展名**——
   * 用户会改名，下载到一半的文件扩展名也会撒谎，所以解析结果才是真相，
   * 界面只能用这里的值显示"这是哪种日志"，别再去看 path 的后缀。
   */
  kind: 'dataflash' | 'ulog' | 'tlog';
  /** ArduPilot / PX4 / unknown：tlog 里没有"谁写的"信息，服务端不猜 */
  autopilot: string;
  /** 参数条数（DataFlash 的 PARM / ULog 的 parameter 段） */
  params: number;
  /** 时长（秒）。三种格式的绝对零点不同，但时长都准。 */
  duration_s: number;
  records: number;
  formats: number;
  kinds: number;
  parse_ms: number;
  messages: LogMessageInfo[];
  /** 末尾掉电截断是正常现象，不是错误（PITFALLS A8） */
  truncated_tail: boolean;
}

/** 一条曲线：points 是 [time_us, value] 对 */
export interface LogSeriesItem {
  field: string;
  points: [number, number][];
}

export interface LogMeasureFrame {
  type: 'log.measure.data';
  req_id: number;
  error: string;
  rows: {
    msg: string;
    field: string;
    stats: { first: number; last: number; min: number; max: number; mean: number; count: number } | null;
  }[];
}

export interface LogSeriesFrame {
  type: 'log.series.data';
  msg: string;
  series: LogSeriesItem[];
  downsampled: boolean;
  /** 窗口内的**原始**点数（抽稀前）：界面据此判断还能不能再放大 */
  total?: number;
  /** 这次应答对应的视口窗口（绝对微秒）；没给窗口时缺省 */
  t0?: number | null;
  t1?: number | null;
}

/** 日志航迹（`log.track`）：[lat, lon, alt_m, t_s] */
export interface LogTrackFrame {
  type: 'log.track';
  points: [number, number, number, number][];
  /** 抽稀前的有效点数 */
  total: number;
  downsampled: boolean;
  /** 没有定位时的一句中说明 */
  note?: string;
  /** 这份航迹对应的时间窗口（绝对微秒）；缺省 = 整段 */
  t0?: number | null;
  t1?: number | null;
}

export interface LogErrorFrame {
  type: 'log.error';
  code: string;
  message: string;
}

/** 一次模式切换（ArduPilot 按机型、PX4 按 commander_state 查静态表；表里没有就给 "mode 27" 这种） */
export interface LogModeChange {
  time_us?: number;
  /** 相对日志起点（秒） */
  t_s: number;
  name: string;
}

/**
 * 飞行概要。数值取不到时一律是 **0 而不是 null**（proto/log.md §2），
 * 缺什么由 notes 说明——所以数据层不需要 null 判断，界面也不用写 ?? 0。
 */
export interface LogFlightSummary {
  airborne_s: number;
  max_alt_m: number;
  max_speed_ms: number;
  distance_m: number;
  modes: LogModeChange[];
}

/**
 * 一条分析事件。
 *
 * level 保持**普通 string**（info/warn/error），不在数据层翻译成枚举：
 * 后端以后加一档、改一档措辞时，界面不该因为映射表里没这一项就整片不显示。
 * 颜色是界面的决定，数据层只负责把原文搬过来。
 */
export interface LogAnalysisEvent {
  time_us?: number;
  t_s: number;
  level: string;
  text: string;
}

/** 一条健康检查。同样是原始 level，理由见 LogAnalysisEvent。 */
export interface LogAnalysisCheck {
  id?: string;
  time_us?: number;
  level: string;
  name: string;
  detail: string;
}

/**
 * 分析结果（log.analysis.data）。
 *
 * **刻意不在 log.open 里一起发**（proto/log.md §1）：事件可能上千条，
 * 打开一个日志就搬一遍会把「打开很快」这个体验毁掉。界面按需请求。
 */
export interface LogAnalysisFrame {
  type: 'log.analysis.data';
  kind: string;
  autopilot: string;
  firmware: string;
  duration_s: number;
  records: number;
  /** 消息类型条数 */
  messages: number;
  params: number;
  flight: LogFlightSummary;
  events: LogAnalysisEvent[];
  checks: LogAnalysisCheck[];
  /** 「取不到的值为什么是 0」这类说明，界面要原样展示，不能当警告吞掉 */
  notes: string[];
}

/** 机载日志列表里的一项 */
export interface LogRemoteEntry {
  id: number;
  size: number;
  /** 飞控报的 Unix 秒；0 = 飞控没对时（别显示成 1970 年） */
  time_utc: number;
  last: boolean;
}

export interface LogRemoteEntriesFrame {
  type: 'log.remote.entries';
  entries: LogRemoteEntry[];
  /** false = 只收到一部分（超时）。界面要说「列表不完整」，不能假装完整。 */
  complete: boolean;
}

/**
 * 下载进度（log.download.progress）。
 *
 * state：starting / running / done / error / cancelled（proto/log.md §2）。
 * done 时 name 是落盘文件名，error 时 message 说明原因——
 * 所以 message 为空是正常状态，不是缺字段。
 */
export interface LogDownloadProgressFrame {
  type: 'log.download.progress';
  id: number;
  received: number;
  total: number;
  state: string;
  name: string;
  message: string;
}

/**
 * 机载日志删除结果（log.remote.erase 的应答，MAVFTP RemoveFile）。
 *
 * 只有飞控 ACK 才是 ok=true；NAK / 超时都是 ok=false 且在 message 里给原因。
 * 删除不可撤销，界面在拿到这一帧之前不能让用户以为已经删掉了。
 */
/**
 * 一个参数在日志里的取值历史（log.params.data）。
 * points 是 [t_s, value]，t_s 相对日志起点；ULog 只有初始快照时是 [[0, value]]。
 */
export interface LogParamHistory {
  name: string;
  /** 飞行中改过（points 多于一条） */
  changed: boolean;
  points: [number, number][];
}

export interface LogParamsFrame {
  type: 'log.params.data';
  params: LogParamHistory[];
  total: number;
  changed: number;
  /** 为什么没有/只有初始值（例如 ULog 只有 P 记录）；正常为空串 */
  note: string;
}

export interface LogRemoteErasedFrame {
  type: 'log.remote.erased';
  id: number;
  /** 飞控上的路径：/APM/LOGS/00000003.BIN 或 @MAV_LOG/<日期>/<文件> */
  path: string;
  ok: boolean;
  /** 失败原因；成功为空串 */
  message: string;
}

// ---------------------------------------------------------------------------
// proto/analysis.md：原生日志分析作业（log.analyze.*）
// ---------------------------------------------------------------------------

export interface LogAnalyzeProgressFrame {
  type: 'log.analyze.progress';
  req_id: string;
  tool: string;
  stage: string;
  pct: number;
}

export interface LogAnalyzeResultFrame {
  type: 'log.analyze.result';
  req_id: string;
  tool: string;
  /** 工具专属结果；字段由各工具模块/golden 定义（见 docs/NATIVE-ANALYSIS.md） */
  data: Record<string, unknown>;
  elapsed_ms: number;
}

export interface LogAnalyzeErrorFrame {
  type: 'log.analyze.error';
  req_id: string;
  tool: string;
  /** no_log / not_bin / unsupported / bad_params / cancelled / internal */
  code: string;
  message: string;
}

// ---------------------------------------------------------------------------
// proto/command.md：命令通道（控制动作）
// ---------------------------------------------------------------------------

export interface CommandAckFrame {
  type: 'command.ack';
  id: number;
  command: number;
  /** MAV_RESULT：0=ACCEPTED 1=TEMP_REJECTED 2=DENIED 3=UNSUPPORTED 4=FAILED 5=IN_PROGRESS 6=CANCELLED */
  result: number;
}

export interface CommandErrorFrame {
  type: 'command.error';
  code: string;
  message: string;
}

/**
 * 飞控**主动发来**的 `COMMAND_LONG`（方向与 `command.send` 相反）。
 *
 * ArduPilot 的六面加速度计校准就是这条协议：飞控发 42429 告诉我们
 * 「现在要你摆第 N 面」，我们摆好之后再发 42429 回去确认。
 * 没有这条帧，六面引导只能从 STATUSTEXT 猜测——而 ArduPilot 4.x 的
 * 提示文本随版本变，猜错一步整个流程就停住且没有任何报错。
 */
export interface CommandLongFrame {
  type: 'command.long';
  command: number;
  param1: number;
  param2: number;
  param3: number;
  param4: number;
  param5: number;
  param6: number;
  param7: number;
  sysid: number;
  compid: number;
  t: number;
}

/** ArduPilot 罗盘校准进度（`MAG_CAL_PROGRESS`），每个罗盘各一条 */
export interface MagCalProgressFrame {
  type: 'magcal.progress';
  compass_id: number;
  cal_mask: number;
  /** 0..100 */
  completion_pct: number;
  cal_status: number;
  t: number;
}

/** ArduPilot 罗盘校准结果（`MAG_CAL_REPORT`），**每个罗盘一条** */
export interface MagCalReportFrame {
  type: 'magcal.report';
  compass_id: number;
  cal_mask: number;
  /** MAG_CAL_STATUS：0=ACCEPTED 1=REJECTED 2=FAILED 3=BAD_ORIENTATION 4=SUCCESS 5=BAD_RADIUS */
  cal_status: number;
  fitness: number;
  ofs_x: number;
  ofs_y: number;
  ofs_z: number;
  /** 1 = 已自动保存 */
  autosaved: number;
  t: number;
}

/** proto/replay.md §2：1 Hz 心跳。**有最多 1 秒滞后**，UI 要自己外推 */
export interface ReplayProgressFrame {
  type: 'replay.progress';
  position_s: number;
  duration_s: number;
  playing: boolean;
  rate: number;
}

/**
 * 固件刷写的进度帧（`proto/firmware.md` §2）。
 *
 * `data` 是后端 `firmware::StageEvent` 的序列化结果。**进度只有一个来源**：
 * 下载与刷写共用这一帧，靠 `stage` 区分——分成两种帧会让前端要维护两份进度条。
 */
export interface FirmwareProgressFrame {
  type: 'firmware.progress';
  execution: number;
  stage: string;
  progress: number;
  detail: string;
  bytes: number;
  total: number;
}

export interface FirmwareDownloadedFrame {
  type: 'firmware.downloaded';
  ok: boolean;
  path: string;
  bytes: number;
  from_cache: boolean;
  source: string;
  url: string;
  elapsed_ms: number;
}

export interface FirmwareResultFrame {
  type: 'firmware.result';
  ok: boolean;
  report: Record<string, unknown> | null;
  code: string;
  message: string;
}

export interface FirmwareErrorFrame {
  type: 'firmware.error';
  code: string;
  message: string;
}

export interface FirmwareManifestFrame {
  type: 'firmware.manifest';
  state: string;
  entries: number;
  fetched_unix: number;
  message: string;
}

/**
 * 未识别的控制帧。
 *
 * 为什么不复用 type 字段装原始字符串：那样 type 的类型就是 string，
 * 和 hello/status/... 组成的联合类型做 !== 比较时**永远收窄不掉**这一支
 * （TS 认为 string 也可能是 'hello'），调用方写 switch 会报属性不存在。
 * 所以固定 type: 'unknown'，原始字符串另放 unknownType，调试信息不丢。
 */
export interface UnknownFrame {
  type: 'unknown';
  unknownType: string;
}

export type ControlFrame =
  | HelloFrame
  | StatusFrame
  | StatsFrame
  | StatustextFrame
  | VehicleInfoFrame
  | GuidedAckFrame
  | GuidedErrorFrame
  | GuidedCancelledFrame
  | ManualErrorFrame
  | LinkStatusFrame
  | LinkDisconnectedFrame
  | LinkSwitchingFrame
  | LinkErrorFrame
  | AuthRequiredFrame
  | BtDevicesFrame
  | BtErrorFrame
  | RtkStatusFrame
  | RtkGpsFrame
  | ErrorFrame
  | PongFrame
  | RawFrame
  | RawDroppedFrame
  | RawErrorFrame
  | ReplayInfoFrame
  | ReplayStateFrame
  | ReplayProgressFrame
  | ParamsProgressFrame
  | ParamsCoverageFrame
  | ParamsMetaFrame
  | ParamsValuesFrame
  | ParamsErrorFrame
  | ParamsAckFrame
  | MissionProgressFrame
  | MissionItemsFrame
  | MissionErrorFrame
  | MissionPassthroughFrame
  | MissionTemplatesFrame
  | RallyPointsFrame
  | RallyProgressFrame
  | RallyErrorFrame
  | FencePolygonFrame
  | FenceProgressFrame
  | FenceErrorFrame
  | ConsoleOutputFrame
  | ConsoleDeniedFrame
  | ConsoleSentFrame
  | ConsoleClearedFrame
  | ConsoleErrorFrame
  | VideoStateFrame
  | NmeaStateFrame
  | NmeaErrorFrame
  | SigningStatusFrame
  | GnssIntegrityFrame
  | LogFilesFrame
  | SerialPortsFrame
  | ParamsMetaSourceFrame
  | ParamsMetaUpdatedFrame
  | LogDeletedFrame
  | LogCleanedFrame
  | LogRenamedFrame
  | LogOpenedFrame
  | LogMeasureFrame
  | LogSeriesFrame
  | LogAnalysisFrame
  | LogTrackFrame
  | LogParamsFrame
  | LogRemoteEntriesFrame
  | LogDownloadProgressFrame
  | LogRemoteErasedFrame
  | LogAnalyzeProgressFrame
  | LogAnalyzeResultFrame
  | LogAnalyzeErrorFrame
  | LogErrorFrame
  | CommandAckFrame
  | CommandErrorFrame
  | CommandLongFrame
  | MagCalProgressFrame
  | MagCalReportFrame
  | FirmwareProgressFrame
  | FirmwareDownloadedFrame
  | FirmwareResultFrame
  | FirmwareErrorFrame
  | FirmwareManifestFrame
  | UnknownFrame;

function num(o: Record<string, unknown>, k: string, dflt: number): number {
  const v = o[k];
  return typeof v === 'number' && Number.isFinite(v) ? v : dflt;
}

function str(o: Record<string, unknown>, k: string, dflt: string): string {
  const v = o[k];
  return typeof v === 'string' ? v : dflt;
}

/**
 * 取字符串数组：非数组 → []，逐项校验必须是字符串并丢掉空串；cap > 0 时截断（recent 最多 20）。
 * 后端正常会守约，但控制帧来自外部输入，坏数据不能把界面撑爆或渲染非字符串。
 */
function strList(o: Record<string, unknown>, k: string, cap = 0): string[] {
  const raw = o[k];
  if (!Array.isArray(raw)) return [];
  const out: string[] = [];
  for (const it of raw) {
    if (typeof it !== 'string' || it === '') continue;
    out.push(it);
    if (cap > 0 && out.length >= cap) break;
  }
  return out;
}

/** 取请求关联号：只接受有限数字或字符串，其余（缺失/null/对象）视为没有 */
function reqIdOf(o: Record<string, unknown>): number | string | undefined {
  const v = o.req_id;
  if (typeof v === 'string') return v;
  if (typeof v === 'number' && Number.isFinite(v)) return v;
  return undefined;
}

/**
 * 取一个字段当对象用；不是对象就给空对象。
 *
 * 嵌套对象（log.analysis.data 的 flight）在坏数据里可能是 null / 字符串 / 数组，
 * 直接 as 断言会让 pick 到一个没有属性的对象，下一行就 undefined 崩掉——
 * 这里统一降级成空对象，后面的 num()/str() 自然给默认值。
 */
function objOf(o: Record<string, unknown>, k: string): Record<string, unknown> {
  const v = o[k];
  return v !== null && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : {};
}

const LINK_STATES = new Set<string>(['connected', 'disconnected', 'reconnecting']);
const PHASES = new Set<string>(['idle', 'connecting', 'connected', 'disconnected']);

/**
 * 解析一条控制帧。
 * 防御式：JSON 坏、type 缺失、字段类型不对都不抛，降级成 UnknownFrame 或 null。
 * （PITFALLS D1 的精神：用户可见/外部来源的字符串一律校验后再用。）
 */
/**
 * 解析飞控身份帧。**`vehicle.info` 与 `hello.vehicle` 共用这一段**——
 * 两处各写一遍的话，字段名改一处就会漏一处（这种 bug 特别难发现，
 * 因为表现为「状态栏有的时候空有的时候不空」）。
 */
function parseVehicleInfo(o: Record<string, unknown>): VehicleInfoFrame {
  return {
    type: 'vehicle.info',
    autopilot: num(o, 'autopilot', 0),
    autopilot_name: str(o, 'autopilot_name', ''),
    vehicle_type: num(o, 'vehicle_type', 0),
    vehicle_type_name: str(o, 'vehicle_type_name', ''),
    fw_name: str(o, 'fw_name', ''),
    fw_version: str(o, 'fw_version', ''),
    fw_version_raw: num(o, 'fw_version_raw', 0),
    middleware_version: str(o, 'middleware_version', ''),
    os_version: str(o, 'os_version', ''),
    board_version: num(o, 'board_version', 0),
    vendor_id: num(o, 'vendor_id', 0),
    product_id: num(o, 'product_id', 0),
    uid: str(o, 'uid', ''),
    label: str(o, 'label', '')
  };
}

/**
 * 解析链路状态。`link.status` 帧与 `hello.link` 共用这一段——
 * 两处各写一遍的话，字段改一处就会漏一处。
 *
 * 统一连接管理新增的字段在旧后端里没有：一律给安全默认（'' / 0 / null / []），
 * 这样刷新页面遇到老服务端也不会读到 undefined。
 */
function errorParamsOf(raw: unknown): Record<string, string | number> {
  const out: Record<string, string | number> = {};
  if (raw !== null && typeof raw === 'object' && !Array.isArray(raw)) {
    for (const [k, v] of Object.entries(raw as Record<string, unknown>)) {
      if (typeof v === 'string' || typeof v === 'number') out[k] = v;
    }
  }
  return out;
}

function parseLinkStatus(o: Record<string, unknown>): LinkStatusFrame {
  const phase = str(o, 'phase', 'idle');
  const source = str(o, 'source', '');
  const retryAttempt = num(o, 'retry_attempt', 0);
  const retryInterval = num(o, 'retry_interval_s', 0);
  const retryIn = o.retry_in_s;
  const probeDone = o.probe_done;
  const probeTotal = o.probe_total;
  const optCount = (v: unknown): number | null =>
    typeof v === 'number' && Number.isFinite(v) && v >= 0 ? Math.floor(v) : null;
  return {
    type: 'link.status',
    phase: (PHASES.has(phase) ? phase : 'idle') as LinkPhase,
    endpoint: str(o, 'endpoint', ''),
    since_s: num(o, 'since_s', 0),
    hb_age_s: typeof o.hb_age_s === 'number' ? o.hb_age_s : null,
    vehicle: o.vehicle === true,
    error: str(o, 'error', ''),
    error_code: str(o, 'error_code', ''),
    error_params: errorParamsOf(o.error_params),
    source: source === 'auto' || source === 'manual' ? source : '',
    retry_attempt: Number.isFinite(retryAttempt) && retryAttempt > 0 ? Math.floor(retryAttempt) : 0,
    retry_in_s: typeof retryIn === 'number' && Number.isFinite(retryIn) && retryIn >= 0 ? retryIn : null,
    retry_interval_s: Number.isFinite(retryInterval) && retryInterval > 0 ? retryInterval : 0,
    probe_done: optCount(probeDone),
    probe_total: optCount(probeTotal),
    last_ok: str(o, 'last_ok', ''),
    recent: strList(o, 'recent', 20),
    candidates: strList(o, 'candidates')
  };
}

export function parseControlFrame(text: string): ControlFrame | null {
  let obj: unknown;
  try {
    obj = JSON.parse(text);
  } catch {
    return null;
  }
  if (obj === null || typeof obj !== 'object' || Array.isArray(obj)) return null;
  const o = obj as Record<string, unknown>;
  const type = typeof o.type === 'string' ? o.type : '';
  if (type === '') return null;

  switch (type) {
    case 'hello': {
      const raw = Array.isArray(o.fields) ? o.fields : [];
      const fields: FieldDef[] = [];
      for (const f of raw) {
        if (f === null || typeof f !== 'object') continue;
        const r = f as Record<string, unknown>;
        const id = num(r, 'id', -1);
        if (id < 0) continue;
        fields.push({ id, name: str(r, 'name', ''), unit: str(r, 'unit', '') });
      }
      const frame: HelloFrame = {
        type: 'hello',
        proto: num(o, 'proto', 0),
        server: str(o, 'server', ''),
        fields
      };
      const rawStreams = o.streams;
      if (Array.isArray(rawStreams)) {
        const st: { id: number; name: string; hz: number }[] = [];
        for (const it of rawStreams) {
          if (it === null || typeof it !== 'object') continue;
          const r = it as Record<string, unknown>;
          st.push({ id: num(r, 'id', 0), name: str(r, 'name', ''), hz: num(r, 'hz', 0) });
        }
        frame.streams = st;
      }
      const veh = o.vehicle;
      if (veh !== null && typeof veh === 'object' && !Array.isArray(veh)) {
        frame.vehicle = parseVehicleInfo(veh as Record<string, unknown>);
      }
      const rawLink = o.link;
      if (rawLink !== null && typeof rawLink === 'object' && !Array.isArray(rawLink)) {
        frame.link = parseLinkStatus(rawLink as Record<string, unknown>);
      }
      return frame;
    }
    case 'status': {
      const link = str(o, 'link', 'disconnected');
      const frame: StatusFrame = {
        type: 'status',
        link: LINK_STATES.has(link) ? (link as LinkState) : 'disconnected',
        endpoint: str(o, 'endpoint', ''),
        mavlink_version: num(o, 'mavlink_version', 0),
        sysid: num(o, 'sysid', 0),
        compid: num(o, 'compid', 0)
      };
      if (typeof o.mode === 'string') frame.mode = o.mode;
      return frame;
    }
    case 'stats': {
      const f: StatsFrame = {
        type: 'stats',
        rx_msgs: num(o, 'rx_msgs', 0),
        rx_bytes: num(o, 'rx_bytes', 0),
        drop_frames: num(o, 'drop_frames', 0),
        clients: num(o, 'clients', 0),
        uptime_s: num(o, 'uptime_s', 0)
      };
      // 高精度位置可选：老服务端不发，收到 0/NaN 都当没有（(0,0) 是几内亚湾，不该画）
      const lat = num(o, 'lat', Number.NaN);
      const lon = num(o, 'lon', Number.NaN);
      if (Number.isFinite(lat) && Number.isFinite(lon) && (lat !== 0 || lon !== 0)) {
        f.lat = lat;
        f.lon = lon;
      }
      const rate = (key: 'rx_bytes_per_s' | 'rx_frames_per_s' | 'tx_bytes_per_s' | 'tx_frames_per_s') => {
        const v = num(o, key, Number.NaN);
        if (Number.isFinite(v) && v >= 0) f[key] = v;
      };
      rate('rx_bytes_per_s');
      rate('rx_frames_per_s');
      rate('tx_bytes_per_s');
      rate('tx_frames_per_s');
      return f;
    }
    case 'vehicle.info':
      return parseVehicleInfo(o);
    case 'guided.ack':
      return { type: 'guided.ack', lat: num(o, 'lat', 0), lon: num(o, 'lon', 0), alt: num(o, 'alt', 0) };
    case 'guided.error':
      return {
        type: 'guided.error',
        code: str(o, 'code', 'unknown'),
        message: str(o, 'message', '')
      };
    case 'guided.cancelled':
      return { type: 'guided.cancelled', reason: str(o, 'reason', '') };
    case 'manual.error':
      return {
        type: 'manual.error',
        code: str(o, 'code', 'unknown'),
        message: str(o, 'message', '')
      };
    case 'statustext':
      // 飞控对用户的回话。severity 是 MAV_SEVERITY（0=EMERGENCY … 7=DEBUG）
      return {
        type: 'statustext',
        severity: num(o, 'severity', 6),
        text: str(o, 'text', ''),
        sysid: num(o, 'sysid', 0),
        compid: num(o, 'compid', 0),
        t: num(o, 't', 0)
      };
    case 'error':
      return { type: 'error', code: str(o, 'code', 'unknown'), message: str(o, 'message', '') };
    case 'pong':
      return { type: 'pong', t: num(o, 't', 0), server_t: num(o, 'server_t', 0) };
    case 'raw': {
      const f = o.fields;
      // fields 必须是对象；坏数据降级成空对象，不要让它把整个面板打挂
      const fields = f !== null && typeof f === 'object' && !Array.isArray(f) ? (f as Record<string, unknown>) : {};
      return {
        type: 'raw',
        msg: str(o, 'msg', ''),
        sysid: num(o, 'sysid', 0),
        compid: num(o, 'compid', 0),
        seq: num(o, 'seq', 0),
        t: num(o, 't', 0),
        fields
      };
    }
    case 'raw.dropped':
      return { type: 'raw.dropped', dropped: num(o, 'dropped', 0), window_s: num(o, 'window_s', 1) };
    case 'raw.error':
      return { type: 'raw.error', code: str(o, 'code', 'unknown'), message: str(o, 'message', '') };
    case 'replay.info':
      return {
        type: 'replay.info',
        duration_s: num(o, 'duration_s', 0),
        position_s: num(o, 'position_s', 0),
        playing: o.playing === true,
        rate: num(o, 'rate', 1),
        frames: num(o, 'frames', 0)
      };
    case 'replay.state':
      return {
        type: 'replay.state',
        playing: o.playing === true,
        position_s: num(o, 'position_s', 0),
        rate: num(o, 'rate', 1)
      };
    case 'params.progress': {
      const stage = str(o, 'stage', 'idle');
      const ok: ParamsStage[] = ['idle', 'fetching', 'retrying', 'done'];
      return {
        type: 'params.progress',
        received: num(o, 'received', 0),
        total: num(o, 'total', 0),
        stage: ok.includes(stage as ParamsStage) ? (stage as ParamsStage) : 'idle'
      };
    }
    case 'params.meta': {
      const raw = Array.isArray(o.items) ? o.items : [];
      const items: ParamMetaItem[] = [];
      for (const it of raw) {
        if (it === null || typeof it !== 'object') continue;
        const r = it as Record<string, unknown>;
        const name = str(r, 'name', '');
        if (name === '') continue;
        const item: ParamMetaItem = { name };
        if (typeof r.human_name === 'string') item.human_name = r.human_name;
        if (typeof r.documentation === 'string') item.documentation = r.documentation;
        if (typeof r.documentation_en === 'string') item.documentation_en = r.documentation_en;
        if (typeof r.units === 'string') item.units = r.units;
        if (typeof r.user === 'string') item.user = r.user;
        if (typeof r.vehicle === 'string') item.vehicle = r.vehicle;
        if (typeof r.increment === 'number') item.increment = r.increment;
        if (Array.isArray(r.range) && r.range.length === 2) {
          const a = Number(r.range[0]);
          const b = Number(r.range[1]);
          if (Number.isFinite(a) && Number.isFinite(b)) item.range = [a, b];
        }
        if (Array.isArray(r.bitmask)) {
          item.bitmask = r.bitmask
            .filter((x) => x !== null && typeof x === 'object')
            .map((x) => {
              const e = x as Record<string, unknown>;
              return { bit: num(e, 'bit', 0), text: str(e, 'text', '') };
            });
        }
        if (Array.isArray(r.values)) {
          item.values = r.values
            .filter((x) => x !== null && typeof x === 'object')
            .map((x) => {
              const e = x as Record<string, unknown>;
              return { value: num(e, 'value', 0), text: str(e, 'text', '') };
            });
        }
        items.push(item);
      }
      return { type: 'params.meta', page: num(o, 'page', 0), pages: num(o, 'pages', 1), items };
    }
    case 'params.values': {
      const raw = Array.isArray(o.items) ? o.items : [];
      const items: ParamsValuesFrame['items'] = [];
      for (const it of raw) {
        if (it === null || typeof it !== 'object') continue;
        const r = it as Record<string, unknown>;
        const name = str(r, 'name', '');
        const value = num(r, 'value', Number.NaN);
        if (name === '') continue;
        items.push({
          name,
          value,
          type: num(r, 'type', 0),
          index: num(r, 'index', 0),
          count: num(r, 'count', 0)
        });
      }
      return { type: 'params.values', chunk: num(o, 'chunk', 0), chunks: num(o, 'chunks', 1), items };
    }
    case 'params.coverage': {
      const strs = (v: unknown): string[] =>
        Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : [];
      return {
        type: 'params.coverage',
        fw_count: num(o, 'fw_count', 0),
        matched: num(o, 'matched', 0),
        missing_meta: num(o, 'missing_meta', 0),
        pdef_total: num(o, 'pdef_total', 0),
        pdef_stale: num(o, 'pdef_stale', 0),
        ratio: num(o, 'ratio', 0),
        missing_samples: strs(o.missing_samples),
        stale_samples: strs(o.stale_samples)
      };
    }
    case 'params.error':
      return { type: 'params.error', code: str(o, 'code', 'unknown'), message: str(o, 'message', '') };
    case 'command.ack':
      return { type: 'command.ack', id: num(o, 'id', 0), command: num(o, 'command', 0), result: num(o, 'result', 0) };
    case 'command.error':
      return { type: 'command.error', code: str(o, 'code', 'unknown'), message: str(o, 'message', '') };
    case 'command.long':
      return {
        type: 'command.long',
        command: num(o, 'command', 0),
        param1: num(o, 'param1', 0),
        param2: num(o, 'param2', 0),
        param3: num(o, 'param3', 0),
        param4: num(o, 'param4', 0),
        param5: num(o, 'param5', 0),
        param6: num(o, 'param6', 0),
        param7: num(o, 'param7', 0),
        sysid: num(o, 'sysid', 0),
        compid: num(o, 'compid', 0),
        t: num(o, 't', 0)
      };
    case 'magcal.progress':
      return {
        type: 'magcal.progress',
        compass_id: num(o, 'compass_id', 0),
        cal_mask: num(o, 'cal_mask', 0),
        completion_pct: num(o, 'completion_pct', 0),
        cal_status: num(o, 'cal_status', 0),
        t: num(o, 't', 0)
      };
    case 'magcal.report':
      return {
        type: 'magcal.report',
        compass_id: num(o, 'compass_id', 0),
        cal_mask: num(o, 'cal_mask', 0),
        cal_status: num(o, 'cal_status', 0),
        fitness: num(o, 'fitness', 0),
        ofs_x: num(o, 'ofs_x', 0),
        ofs_y: num(o, 'ofs_y', 0),
        ofs_z: num(o, 'ofs_z', 0),
        autosaved: num(o, 'autosaved', 0),
        t: num(o, 't', 0)
      };
    case 'params.meta-updated': {
      return {
        type: 'params.meta-updated',
        ok: o.ok === true,
        label: str(o, 'label', ''),
        bytes: num(o, 'bytes', 0),
        count: num(o, 'count', 0),
        version: str(o, 'version', ''),
        backup: typeof o.backup === 'string' ? o.backup : null,
        restart_required: o.restart_required === true,
        error: str(o, 'error', '')
      };
    }
    case 'params.meta-source': {
      return {
        type: 'params.meta-source',
        label: str(o, 'label', ''),
        version: str(o, 'version', ''),
        count: num(o, 'count', 0),
        path: str(o, 'path', '')
      };
    }
    case 'link.status': {
      return parseLinkStatus(o);
    }
    case 'link.disconnected':
      return { type: 'link.disconnected' };
    case 'bt.devices': {
      const raw = Array.isArray(o.devices) ? o.devices : [];
      const devices: { name: string; addr: string; rssi: number }[] = [];
      for (const it of raw) {
        if (it === null || typeof it !== 'object') continue;
        const r = it as Record<string, unknown>;
        devices.push({ name: str(r, 'name', ''), addr: str(r, 'addr', ''), rssi: num(r, 'rssi', -127) });
      }
      return { type: 'bt.devices', devices };
    }
    case 'rtk.status':
      return {
        type: 'rtk.status',
        state: str(o, 'state', 'idle'),
        host: str(o, 'host', ''),
        port: num(o, 'port', 0),
        mount: str(o, 'mount', ''),
        source: str(o, 'source', ''),
        bytes: num(o, 'bytes', 0),
        frames: num(o, 'frames', 0),
        bps: num(o, 'bps', 0),
        error: str(o, 'error', ''),
        gga_source: str(o, 'gga_source', ''),
        gga_lat: typeof o.gga_lat === 'number' ? o.gga_lat : null,
        gga_lon: typeof o.gga_lon === 'number' ? o.gga_lon : null,
        rtcm: (o.rtcm as RtkRtcm | null | undefined) ?? null,
        uptime_s: num(o, 'uptime_s', 0)
      };
    case 'rtk.gps': {
      const fix = str(o, 'fix', 'none');
      return {
        type: 'rtk.gps',
        fix: (['none', '3d', 'dgps', 'float', 'fixed'].includes(fix) ? fix : 'none') as RtkGpsFrame['fix'],
        nsats: num(o, 'nsats', 0),
        baseline_mm: num(o, 'baseline_mm', 0),
        accuracy_mm: num(o, 'accuracy_mm', 0),
        iar: num(o, 'iar', 0),
        tow: num(o, 'tow', 0),
        health: num(o, 'health', 0),
        dropped_bytes: num(o, 'dropped_bytes', 0)
      };
    }
    case 'bt.error':
      return {
        type: 'bt.error',
        code: str(o, 'code', ''),
        message: str(o, 'message', ''),
        error_code: str(o, 'error_code', ''),
        error_params: errorParamsOf(o.error_params)
      };
    case 'serial.ports': {
      const raw = Array.isArray(o.ports) ? o.ports : [];
      const ports: { name: string; desc: string; kind?: string }[] = [];
      for (const it of raw) {
        if (it === null || typeof it !== 'object') continue;
        const r = it as Record<string, unknown>;
        const kind = str(r, 'kind', '');
        ports.push({ name: str(r, 'name', ''), desc: str(r, 'desc', ''), kind: kind === '' ? undefined : kind });
      }
      return { type: 'serial.ports', ports };
    }
    case 'log.deleted': {
      const rm = Array.isArray(o.removed) ? o.removed.filter((x): x is string => typeof x === 'string') : [];
      const fl = Array.isArray(o.failed) ? o.failed : [];
      const failed: { name: string; reason: string }[] = [];
      for (const it of fl) {
        if (it === null || typeof it !== 'object') continue;
        const r = it as Record<string, unknown>;
        failed.push({ name: str(r, 'name', ''), reason: str(r, 'reason', '') });
      }
      const sourceRaw = str(o, 'source', '');
      return {
        type: 'log.deleted',
        removed: rm,
        failed,
        ...(sourceRaw === 'qgc' ? { source: 'qgc' as const } : sourceRaw === 'app' ? { source: 'app' as const } : {})
      };
    }
    case 'log.cleaned': {
      const rawC = Array.isArray(o.candidates) ? o.candidates : [];
      const candidates: LogCleanedFrame['candidates'] = [];
      for (const it of rawC) {
        if (it === null || typeof it !== 'object') continue;
        const r = it as Record<string, unknown>;
        const reason = str(r, 'reason', '');
        candidates.push({
          name: str(r, 'name', ''),
          size: num(r, 'size', 0),
          mtime: num(r, 'mtime', 0),
          ...(reason === '' ? {} : { reason })
        });
      }
      const rm = Array.isArray(o.removed) ? o.removed.filter((x): x is string => typeof x === 'string') : [];
      const fl = Array.isArray(o.failed) ? o.failed : [];
      const failed: { name: string; reason: string }[] = [];
      for (const it of fl) {
        if (it === null || typeof it !== 'object') continue;
        const r = it as Record<string, unknown>;
        failed.push({ name: str(r, 'name', ''), reason: str(r, 'reason', '') });
      }
      return {
        type: 'log.cleaned',
        days: num(o, 'days', 0),
        dry_run: o.dry_run === true,
        candidates,
        removed: rm,
        failed,
        freed_bytes: num(o, 'freed_bytes', 0)
      };
    }
    case 'log.files': {
      const raw = Array.isArray(o.files) ? o.files : [];
      const files: LogFileInfo[] = [];
      for (const it of raw) {
        if (it === null || typeof it !== 'object') continue;
        const r = it as Record<string, unknown>;
        const name = str(r, 'name', '');
        if (name === '') continue;
        files.push({ name, size: num(r, 'size', 0), mtime: num(r, 'mtime', 0), kind: str(r, 'kind', '') });
      }
      return { type: 'log.files', files };
    }
    case 'log.opened': {
      const raw = Array.isArray(o.messages) ? o.messages : [];
      const messages: LogMessageInfo[] = [];
      for (const it of raw) {
        if (it === null || typeof it !== 'object') continue;
        const r = it as Record<string, unknown>;
        const name = str(r, 'name', '');
        if (name === '') continue;
        const flds = Array.isArray(r.fields) ? r.fields.filter((x): x is string => typeof x === 'string') : [];
        messages.push({ name, count: num(r, 'count', 0), fields: flds });
      }
      // kind 是字面量联合。后端强类型保证只有三种，坏数据落回 dataflash
      // （最常见的格式）——界面因此永远拿得到一个能查表的值，不用判空。
      const kindRaw = str(o, 'kind', '');
      const kind: LogOpenedFrame['kind'] = kindRaw === 'ulog' || kindRaw === 'tlog' ? kindRaw : 'dataflash';
      return {
        type: 'log.opened',
        path: str(o, 'path', ''),
        kind,
        // tlog 里没有「谁写的」信息，服务端不猜；缺字段同理，宁可 unknown。
        autopilot: str(o, 'autopilot', 'unknown'),
        params: num(o, 'params', 0),
        duration_s: num(o, 'duration_s', 0),
        records: num(o, 'records', 0),
        formats: num(o, 'formats', 0),
        kinds: num(o, 'kinds', 0),
        parse_ms: num(o, 'parse_ms', 0),
        messages,
        truncated_tail: o.truncated_tail === true
      };
    }
    case 'log.measure.data': {
      const rows: LogMeasureFrame['rows'] = [];
      for (const row of Array.isArray(o.rows) ? o.rows : []) {
        if (typeof row?.msg !== 'string' || typeof row.field !== 'string') continue;
        const stats = row.stats;
        const valid =
          stats && [stats.first, stats.last, stats.min, stats.max, stats.mean, stats.count].every(Number.isFinite);
        rows.push({ msg: row.msg, field: row.field, stats: valid ? stats : null });
      }
      return { type: 'log.measure.data', req_id: num(o, 'req_id', -1), rows, error: str(o, 'error', '') };
    }
    case 'log.series.data': {
      const raw = Array.isArray(o.series) ? o.series : [];
      const series: LogSeriesItem[] = [];
      for (const it of raw) {
        if (it === null || typeof it !== 'object') continue;
        const r = it as Record<string, unknown>;
        const field = str(r, 'field', '');
        const pts = Array.isArray(r.points) ? r.points : [];
        const points: [number, number][] = [];
        for (const p of pts) {
          if (!Array.isArray(p) || p.length < 2) continue;
          const t = Number(p[0]);
          const v = Number(p[1]);
          if (Number.isFinite(t) && Number.isFinite(v)) points.push([t, v]);
        }
        if (field !== '') series.push({ field, points });
      }
      return {
        type: 'log.series.data',
        msg: str(o, 'msg', ''),
        series,
        downsampled: o.downsampled === true,
        total: num(o, 'total', 0),
        t0: typeof o.t0 === 'number' ? o.t0 : null,
        t1: typeof o.t1 === 'number' ? o.t1 : null
      };
    }
    case 'log.track': {
      const raw = Array.isArray(o.points) ? o.points : [];
      const points: [number, number, number, number][] = [];
      for (const p of raw) {
        if (!Array.isArray(p) || p.length < 4) continue;
        const lat = Number(p[0]);
        const lon = Number(p[1]);
        const alt = Number(p[2]);
        const t = Number(p[3]);
        if (!Number.isFinite(lat) || !Number.isFinite(lon)) continue;
        points.push([lat, lon, Number.isFinite(alt) ? alt : 0, Number.isFinite(t) ? t : 0]);
      }
      return {
        type: 'log.track',
        points,
        total: num(o, 'total', points.length),
        downsampled: o.downsampled === true,
        note: typeof o.note === 'string' ? o.note : undefined,
        t0: typeof o.t0 === 'number' ? o.t0 : null,
        t1: typeof o.t1 === 'number' ? o.t1 : null
      };
    }
    case 'log.analysis.data': {
      // flight 缺失/类型不对时给一份全 0 的结构（proto/log.md §2：取不到就是 0），
      // 界面因此永远有一份能渲染的对象，不用到处判空。
      const flightRaw = objOf(o, 'flight');
      const modesRaw = Array.isArray(flightRaw.modes) ? flightRaw.modes : [];
      const modes: LogModeChange[] = [];
      for (const it of modesRaw) {
        if (it === null || typeof it !== 'object') continue;
        const r = it as Record<string, unknown>;
        const name = str(r, 'name', '');
        // 名字为空说明后端给的是空串，丢掉比留一条没有名字的模式切换更有用
        if (name === '') continue;
        const time = num(r, 'time_us', 0);
        modes.push({ t_s: num(r, 't_s', 0), name, ...(time > 0 ? { time_us: time } : {}) });
      }
      const eventsRaw = Array.isArray(o.events) ? o.events : [];
      const events: LogAnalysisEvent[] = [];
      for (const it of eventsRaw) {
        if (it === null || typeof it !== 'object') continue;
        const r = it as Record<string, unknown>;
        const time = num(r, 'time_us', 0);
        events.push({
          t_s: num(r, 't_s', 0),
          level: str(r, 'level', ''),
          text: str(r, 'text', ''),
          ...(time > 0 ? { time_us: time } : {})
        });
      }
      const checksRaw = Array.isArray(o.checks) ? o.checks : [];
      const checks: LogAnalysisCheck[] = [];
      for (const it of checksRaw) {
        if (it === null || typeof it !== 'object') continue;
        const r = it as Record<string, unknown>;
        const id = str(r, 'id', '');
        const time = num(r, 'time_us', 0);
        checks.push({
          level: str(r, 'level', ''),
          name: str(r, 'name', ''),
          detail: str(r, 'detail', ''),
          ...(id ? { id } : {}),
          ...(Number.isSafeInteger(time) && time > 0 ? { time_us: time } : {})
        });
      }
      const notes = Array.isArray(o.notes) ? o.notes.filter((x): x is string => typeof x === 'string') : [];
      return {
        type: 'log.analysis.data',
        kind: str(o, 'kind', ''),
        autopilot: str(o, 'autopilot', ''),
        firmware: str(o, 'firmware', ''),
        duration_s: num(o, 'duration_s', 0),
        records: num(o, 'records', 0),
        messages: num(o, 'messages', 0),
        params: num(o, 'params', 0),
        flight: {
          airborne_s: num(flightRaw, 'airborne_s', 0),
          max_alt_m: num(flightRaw, 'max_alt_m', 0),
          max_speed_ms: num(flightRaw, 'max_speed_ms', 0),
          distance_m: num(flightRaw, 'distance_m', 0),
          modes
        },
        events,
        checks,
        notes
      };
    }
    case 'log.analyze.progress': {
      return {
        type: 'log.analyze.progress',
        req_id: str(o, 'req_id', ''),
        tool: str(o, 'tool', ''),
        stage: str(o, 'stage', ''),
        pct: num(o, 'pct', 0)
      };
    }
    case 'log.analyze.result': {
      const data = objOf(o, 'data');
      return {
        type: 'log.analyze.result',
        req_id: str(o, 'req_id', ''),
        tool: str(o, 'tool', ''),
        data,
        elapsed_ms: num(o, 'elapsed_ms', 0)
      };
    }
    case 'log.analyze.error': {
      return {
        type: 'log.analyze.error',
        req_id: str(o, 'req_id', ''),
        tool: str(o, 'tool', ''),
        code: str(o, 'code', 'internal'),
        message: str(o, 'message', '')
      };
    }
    case 'log.remote.entries': {
      const raw = Array.isArray(o.entries) ? o.entries : [];
      const entries: LogRemoteEntry[] = [];
      for (const it of raw) {
        if (it === null || typeof it !== 'object') continue;
        const r = it as Record<string, unknown>;
        entries.push({
          id: num(r, 'id', 0),
          size: num(r, 'size', 0),
          time_utc: num(r, 'time_utc', 0),
          last: r.last === true
        });
      }
      return {
        type: 'log.remote.entries',
        entries,
        // 缺 complete 时按**不完整**处理：宁可让用户以为列表少了几条，
        // 也别把超时截断的列表说成完整（proto/log.md §2 的原话）。
        complete: o.complete === true
      };
    }
    case 'log.download.progress':
      return {
        type: 'log.download.progress',
        id: num(o, 'id', -1),
        received: num(o, 'received', 0),
        total: num(o, 'total', 0),
        state: str(o, 'state', ''),
        name: str(o, 'name', ''),
        message: str(o, 'message', '')
      };
    case 'log.params.data': {
      const raw = Array.isArray(o.params) ? o.params : [];
      const params: LogParamHistory[] = [];
      for (const it of raw) {
        if (it === null || typeof it !== 'object') continue;
        const r = it as Record<string, unknown>;
        const pts: [number, number][] = [];
        if (Array.isArray(r.points)) {
          for (const p of r.points) {
            if (!Array.isArray(p) || p.length < 2) continue;
            // 严格按数字判定：Number(null)/Number('')/Number([])/Number(false) 都是 0，不能把坏点当成真实采样
            const t = p[0];
            const v = p[1];
            if (typeof t === 'number' && Number.isFinite(t) && typeof v === 'number' && Number.isFinite(v)) {
              pts.push([t, v]);
            }
          }
        }
        params.push({ name: str(r, 'name', ''), changed: r.changed === true, points: pts });
      }
      return {
        type: 'log.params.data',
        params,
        total: num(o, 'total', params.length),
        changed: num(o, 'changed', params.filter((p) => p.changed).length),
        note: str(o, 'note', '')
      };
    }
    case 'log.remote.erased':
      return {
        type: 'log.remote.erased',
        id: num(o, 'id', -1),
        path: str(o, 'path', ''),
        ok: o.ok === true,
        message: str(o, 'message', '')
      };
    case 'log.error':
      return { type: 'log.error', code: str(o, 'code', 'unknown'), message: str(o, 'message', '') };
    case 'mission.progress': {
      const st = str(o, 'stage', 'idle');
      const okSt: MissionProgressFrame['stage'][] = ['idle', 'running', 'done', 'failed'];
      const frame: MissionProgressFrame = {
        type: 'mission.progress',
        dir: str(o, 'dir', 'download') === 'upload' ? 'upload' : 'download',
        received: num(o, 'received', 0),
        total: num(o, 'total', 0),
        stage: okSt.includes(st as MissionProgressFrame['stage']) ? (st as MissionProgressFrame['stage']) : 'idle'
      };
      if (typeof o.error === 'string') frame.error = o.error;
      return frame;
    }
    case 'mission.items': {
      const raw = Array.isArray(o.items) ? o.items : [];
      const items: MissionItemRaw[] = [];
      for (const it of raw) {
        if (it === null || typeof it !== 'object') continue;
        const r = it as Record<string, unknown>;
        const lat = num(r, 'lat', Number.NaN);
        const lon = num(r, 'lon', Number.NaN);
        if (!Number.isFinite(lat) || !Number.isFinite(lon)) continue;
        items.push({
          seq: num(r, 'seq', 0),
          command: num(r, 'command', 16),
          frame: num(r, 'frame', 6),
          lat,
          lon,
          alt: num(r, 'alt', 0),
          param1: num(r, 'param1', 0),
          param2: num(r, 'param2', 0),
          param3: num(r, 'param3', 0),
          param4: num(r, 'param4', 0),
          current: r.current === true,
          autocontinue: r.autocontinue !== false
        });
      }
      const frame: MissionItemsFrame = { type: 'mission.items', items };
      const h = o.home;
      if (h !== null && typeof h === 'object') {
        const hr = h as Record<string, unknown>;
        const hlat = num(hr, 'lat', Number.NaN);
        const hlon = num(hr, 'lon', Number.NaN);
        if (Number.isFinite(hlat) && Number.isFinite(hlon)) {
          frame.home = { lat: hlat, lon: hlon, alt: num(hr, 'alt', 0) };
        }
      }
      return frame;
    }
    case 'mission.stats.result':
    case 'mission.transform.result':
    case 'mission.follow_terrain.result':
    case 'mission.export.result':
    case 'mission.import.result':
    case 'mission.template.result':
      return o as unknown as MissionPassthroughFrame;
    case 'mission.templates.result': {
      const def = (x: unknown): MissionTemplateInfo | null => {
        if (x === null || typeof x !== 'object') return null;
        const r = x as Record<string, unknown>;
        const id = str(r, 'id', '');
        if (id === '') return null;
        const params: MissionTemplateParamInfo[] = [];
        for (const p of Array.isArray(r.params) ? r.params : []) {
          if (p === null || typeof p !== 'object') continue;
          const pr = p as Record<string, unknown>;
          const key = str(pr, 'key', '');
          if (key === '') continue;
          params.push({
            key,
            label: str(pr, 'label', key),
            unit: str(pr, 'unit', ''),
            default: num(pr, 'default', 0),
            min: num(pr, 'min', 0),
            max: num(pr, 'max', 0),
            integer: pr.integer === true
          });
        }
        const vehicles: string[] = [];
        for (const v of Array.isArray(r.vehicles) ? r.vehicles : []) {
          if (typeof v === 'string') vehicles.push(v);
        }
        return {
          id,
          name: str(r, 'name', id),
          summary: str(r, 'summary', ''),
          vehicles,
          params
        };
      };
      const templates: MissionTemplateInfo[] = [];
      for (const t of Array.isArray(o.templates) ? o.templates : []) {
        const d = def(t);
        if (d !== null) templates.push(d);
      }
      const frame: MissionTemplatesFrame = {
        type: 'mission.templates.result',
        vehicle: str(o, 'vehicle', ''),
        templates
      };
      const reqId = reqIdOf(o);
      if (reqId !== undefined) frame.req_id = reqId;
      return frame;
    }
    case 'mission.error': {
      const frame: MissionErrorFrame = {
        type: 'mission.error',
        code: str(o, 'code', 'unknown'),
        message: str(o, 'message', '')
      };
      const reqId = reqIdOf(o);
      if (reqId !== undefined) frame.req_id = reqId;
      return frame;
    }
    case 'params.ack': {
      const st = str(o, 'status', 'failed');
      const ok: ParamAckStatus[] = ['queued', 'pending', 'done', 'read', 'mismatch', 'timeout', 'failed'];
      const frame: ParamsAckFrame = {
        type: 'params.ack',
        id: num(o, 'id', 0),
        status: ok.includes(st as ParamAckStatus) ? (st as ParamAckStatus) : 'failed',
        name: str(o, 'name', ''),
        value: num(o, 'value', Number.NaN)
      };
      if (typeof o.error === 'string') frame.error = o.error;
      return frame;
    }
    case 'replay.progress':
      return {
        type: 'replay.progress',
        position_s: num(o, 'position_s', 0),
        duration_s: num(o, 'duration_s', 0),
        playing: o.playing === true,
        rate: num(o, 'rate', 1)
      };
    case 'firmware.progress': {
      // 后端把 StageEvent 放在 data 里（与其它帧「字段平铺」不同）：
      // 因为 StageEvent 会整体序列化，平铺会两侧各写一遍字段名。
      const d = objOf(o, 'data');
      return {
        type: 'firmware.progress',
        execution: num(d, 'execution', 0),
        stage: str(d, 'stage', 'idle'),
        progress: num(d, 'progress', 0),
        detail: str(d, 'detail', ''),
        bytes: num(d, 'bytes', 0),
        total: num(d, 'total', 0)
      };
    }
    case 'firmware.downloaded':
      return {
        type: 'firmware.downloaded',
        ok: o.ok !== false,
        path: str(o, 'path', ''),
        bytes: num(o, 'bytes', 0),
        from_cache: o.from_cache === true,
        source: str(o, 'source', ''),
        url: str(o, 'url', ''),
        elapsed_ms: num(o, 'elapsed_ms', 0)
      };
    case 'firmware.result': {
      const rep = o.report;
      return {
        type: 'firmware.result',
        ok: o.ok === true,
        report:
          rep !== null && typeof rep === 'object' && !Array.isArray(rep) ? (rep as Record<string, unknown>) : null,
        code: str(o, 'code', ''),
        message: str(o, 'message', '')
      };
    }
    case 'firmware.error':
      return {
        type: 'firmware.error',
        code: str(o, 'code', 'unknown'),
        message: str(o, 'message', '')
      };
    case 'firmware.manifest':
      return {
        type: 'firmware.manifest',
        state: str(o, 'state', ''),
        entries: num(o, 'entries', 0),
        fetched_unix: num(o, 'fetched_unix', 0),
        message: str(o, 'message', '')
      };
    case 'rally.points': {
      const raw = Array.isArray(o.points) ? o.points : [];
      const points: RallyPointRaw[] = [];
      for (const it of raw) {
        if (it === null || typeof it !== 'object') continue;
        const r = it as Record<string, unknown>;
        const lat = num(r, 'lat', Number.NaN);
        const lng = num(r, 'lng', Number.NaN);
        if (!Number.isFinite(lat) || !Number.isFinite(lng)) continue;
        points.push({
          lat,
          lng,
          alt: num(r, 'alt', 0),
          break_alt: num(r, 'break_alt', 0),
          land_dir: num(r, 'land_dir', 0),
          flags: num(r, 'flags', 1)
        });
      }
      return { type: 'rally.points', points };
    }
    case 'rally.progress':
      return {
        type: 'rally.progress',
        dir: str(o, 'dir', 'download') === 'upload' ? 'upload' : 'download',
        stage:
          str(o, 'stage', 'running') === 'done'
            ? 'done'
            : str(o, 'stage', 'running') === 'failed'
              ? 'failed'
              : 'running',
        received: num(o, 'received', 0),
        total: num(o, 'total', 0)
      };
    case 'rally.error':
      return { type: 'rally.error', code: str(o, 'code', 'unknown'), message: str(o, 'message', '') };
    case 'fence.polygon': {
      const pt = (x: unknown): FencePointRaw | null => {
        if (x === null || typeof x !== 'object') return null;
        const r = x as Record<string, unknown>;
        const lat = num(r, 'lat', Number.NaN);
        const lon = num(r, 'lon', Number.NaN);
        return Number.isFinite(lat) && Number.isFinite(lon) ? { lat, lon } : null;
      };
      const rp = pt(o.return_point);
      const vertices: FencePointRaw[] = [];
      for (const it of Array.isArray(o.vertices) ? o.vertices : []) {
        const p = pt(it);
        if (p) vertices.push(p);
      }
      return { type: 'fence.polygon', return_point: rp, vertices };
    }
    case 'fence.progress':
      return {
        type: 'fence.progress',
        dir: str(o, 'dir', 'download') === 'upload' ? 'upload' : 'download',
        stage:
          str(o, 'stage', 'running') === 'done'
            ? 'done'
            : str(o, 'stage', 'running') === 'failed'
              ? 'failed'
              : 'running',
        received: num(o, 'received', 0),
        total: num(o, 'total', 0)
      };
    case 'fence.error':
      return { type: 'fence.error', code: str(o, 'code', 'unknown'), message: str(o, 'message', '') };
    case 'console.output':
      return { type: 'console.output', text: str(o, 'text', '') };
    case 'console.denied':
      return { type: 'console.denied', cmd: str(o, 'cmd', ''), reason: str(o, 'reason', '') };
    case 'console.sent':
      return { type: 'console.sent', cmd: str(o, 'cmd', '') };
    case 'console.cleared':
      return { type: 'console.cleared' };
    case 'console.error':
      return { type: 'console.error', code: str(o, 'code', 'unknown'), message: str(o, 'message', '') };
    case 'video.state': {
      const rawState = str(o, 'state', 'idle');
      const state: VideoLinkStateValue =
        rawState === 'connecting' || rawState === 'streaming' || rawState === 'error' || rawState === 'unsupported'
          ? rawState
          : 'idle';
      return {
        type: 'video.state',
        state,
        detail: str(o, 'detail', ''),
        codec: str(o, 'codec', ''),
        width: num(o, 'width', 0),
        height: num(o, 'height', 0)
      };
    }
    case 'nmea.state': {
      const target = o.target;
      const age = o.lastSentAgeMs;
      const err = o.lastError;
      return {
        type: 'nmea.state',
        enabled: o.enabled === true,
        target: typeof target === 'string' ? target : null,
        rateHz: num(o, 'rateHz', 2),
        sentFrames: num(o, 'sentFrames', 0),
        lastSentAgeMs: typeof age === 'number' && Number.isFinite(age) ? age : null,
        lastError: typeof err === 'string' ? err : null
      };
    }
    case 'nmea.error':
      return { type: 'nmea.error', code: str(o, 'code', 'unknown'), message: str(o, 'message', '') };
    case 'signing.status': {
      const rawState = str(o, 'state', 'disabled');
      const state: SigningLinkStateValue =
        rawState === 'signed' || rawState === 'unsigned' || rawState === 'rejected' || rawState === 'waiting'
          ? rawState
          : 'disabled';
      const count = (k: string): number => Math.max(0, Math.trunc(num(o, k, 0)));
      return {
        type: 'signing.status',
        enabled: o.enabled === true,
        link_id: Math.min(255, Math.max(0, Math.trunc(num(o, 'link_id', 0)))),
        allow_unsigned: o.allow_unsigned === true,
        key_set: o.key_set === true,
        rx_signed: count('rx_signed'),
        rx_unsigned: count('rx_unsigned'),
        rx_bad: count('rx_bad'),
        rx_rejected: count('rx_rejected'),
        tx_signed: count('tx_signed'),
        state,
        error: str(o, 'error', '')
      };
    }
    case 'gnss.integrity': {
      // 无数据占位：只表示服务端尚无快照，数值字段一律 0（ingest 侧按 available:false 忽略）
      if (o.available === false) {
        return {
          type: 'gnss.integrity',
          available: false,
          id: 0,
          jamming_state: 0,
          spoofing_state: 0,
          authentication_state: 0,
          raim_state: 0,
          system_errors: 0,
          raim_hfom: 0,
          raim_vfom: 0,
          corrections_quality: 0,
          system_status_summary: 0,
          gnss_signal_quality: 0,
          post_processing_quality: 0
        };
      }
      // 字段类型/范围不对的帧不猜、不降级成“未知状态”：整帧按未知类型处理
      if (!isGnssIntegrityFrame(o)) return { type: 'unknown', unknownType: type };
      const frame: GnssIntegrityFrame = {
        type: 'gnss.integrity',
        available: true,
        id: o.id,
        jamming_state: o.jamming_state,
        spoofing_state: o.spoofing_state,
        authentication_state: o.authentication_state,
        raim_state: o.raim_state,
        system_errors: o.system_errors,
        raim_hfom: o.raim_hfom,
        raim_vfom: o.raim_vfom,
        corrections_quality: o.corrections_quality,
        system_status_summary: o.system_status_summary,
        gnss_signal_quality: o.gnss_signal_quality,
        post_processing_quality: o.post_processing_quality
      };
      if (o.age_ms !== undefined) frame.age_ms = Math.trunc(o.age_ms);
      return frame;
    }
    default:
      // 扩展控制帧（ros.* / passthrough.* / console.* / log.analysis 等）由各自的 feed 按 type
      // 解释；这里必须保留原始 type 与全部字段透传，否则动态 feed 在真实 WS 链路上收不到数据。
      // 仍带 unknownType 便于调试与旧调用方识别“未在核心 switch 中声明的类型”。
      return { ...o, type, unknownType: type } as unknown as ControlFrame;
  }
}

/** 客户端控制帧：只发这几种（§2.2）。集中在这里，避免各处手拼 JSON。 */
export function encodePing(t: number): string {
  return JSON.stringify({ type: 'ping', t });
}

export function encodeSnapshotRequest(): string {
  return JSON.stringify({ type: 'snapshot' });
}

export function encodeAuth(token: string): string {
  return JSON.stringify({ type: 'auth', token });
}

/**
 * proto/raw.md §2：订阅原始消息。
 * names 为空数组 = 全部消息（调试常用）。
 * max_hz = 0 表示**不限流**（全量推送）；> 0 是每秒条数上限，超出的丢弃并计数。
 */
export function encodeRawSubscribe(names: string[], maxHz: number): string {
  return JSON.stringify({ type: 'raw.subscribe', names, max_hz: maxHz });
}

export function encodeRawUnsubscribe(): string {
  return JSON.stringify({ type: 'raw.unsubscribe' });
}

// ---------------------------------------------------------------------------
// proto/replay.md §1：回放控制
// ---------------------------------------------------------------------------

export function encodeReplayInfo(): string {
  return JSON.stringify({ type: 'replay.info' });
}

export function encodeReplayPlay(): string {
  return JSON.stringify({ type: 'replay.play' });
}

export function encodeReplayPause(): string {
  return JSON.stringify({ type: 'replay.pause' });
}

/** t 是秒，服务端会夹到 [0, duration] */
export function encodeReplaySeek(t: number): string {
  return JSON.stringify({ type: 'replay.seek', t });
}

/** rate 服务端夹到 [0.1, 8.0] */
export function encodeReplayRate(rate: number): string {
  return JSON.stringify({ type: 'replay.rate', rate });
}

// ---------------------------------------------------------------------------
// proto/params.md §1
// ---------------------------------------------------------------------------

export function encodeParamsList(): string {
  return JSON.stringify({ type: 'params.list' });
}

export function encodeParamsSearch(q: string, limit = 200): string {
  return JSON.stringify({ type: 'params.search', q, limit });
}

/**
 * 写参数（阶段 2）。**id 由服务端分配**（见 param_write.rs 的 ack），
 * 所以前端不在请求里塞 id，而是从回来的 queued 帧里取。
 */
export function encodeCommandSend(command: number, params: Record<string, number>): string {
  const body: Record<string, number | string> = { type: 'command.send', command };
  // 缺省的 param 一律按 0（proto/command.md §2）
  for (let i = 1; i <= 7; i++) {
    const k = 'param' + i;
    const v = params[k];
    body[k] = typeof v === 'number' && Number.isFinite(v) ? v : 0;
  }
  return JSON.stringify(body);
}

export function encodeLogList(): string {
  return JSON.stringify({ type: 'log.list' });
}

export function encodeLogOpen(path: string): string {
  return JSON.stringify({ type: 'log.open', path });
}

/**
 * 取曲线（按视口）。
 *
 * `t0`/`t1` 是**绝对微秒**的窗口：给了就只要这一段，窗口内点数不超过
 * maxPoints 时服务端原样返回。放大/平移之后必须带窗口重新请求，否则拿到的
 * 还是上一次全览抽稀的结果（见 proto/log.md 的「为什么必须有时间窗口」）。
 */
export function encodeLogSeries(
  msg: string,
  fields: string[],
  maxPoints = 2000,
  t0?: number | null,
  t1?: number | null
): string {
  const frame: Record<string, unknown> = { type: 'log.series', msg, fields, max_points: maxPoints };
  if (t0 != null && t1 != null && t1 > t0) {
    frame.t0 = t0;
    frame.t1 = t1;
  }
  return JSON.stringify(frame);
}

/** 请求已打开日志的参数变化历史（Log Viewer 的「参数」页签） */
export function encodeLogParams(): string {
  return JSON.stringify({ type: 'log.params' });
}

/**
 * 请求日志航迹。给了 `t0`/`t1` 就只要那一段——
 * 日志面板框选放大后，地图只显示对应的那截航迹（时间联动）。
 */
export function encodeLogTrack(maxPoints = 2000, t0?: number | null, t1?: number | null): string {
  const frame: Record<string, unknown> = { type: 'log.track', max_points: maxPoints };
  if (t0 != null && t1 != null && t1 > t0) {
    frame.t0 = t0;
    frame.t1 = t1;
  }
  return JSON.stringify(frame);
}

export function encodeLogClose(): string {
  return JSON.stringify({ type: 'log.close' });
}

/**
 * 请求飞行分析（proto/log.md §1 log.analysis）。
 *
 * 只对**已经打开**的日志有效：没打开时后端回 log.error / not_found。
 * 之所以做成单独一帧而不是塞进 log.open 的响应，见 LogAnalysisFrame。
 */
export function encodeLogAnalysis(): string {
  return JSON.stringify({ type: 'log.analysis' });
}

/** 请求机载日志列表（走 LOG_REQUEST_LIST，必须有链路） */
export function encodeLogRemoteList(): string {
  return JSON.stringify({ type: 'log.remote.list' });
}

/** 下载一份机载日志到本机日志目录。一次只能下一份，服务端忙时回 busy。 */
export function encodeLogRemoteDownload(id: number): string {
  return JSON.stringify({ type: 'log.remote.download', id });
}

/** 取消正在进行的下载（没有下载时后端忽略，不是错误） */
export function encodeLogRemoteCancel(): string {
  return JSON.stringify({ type: 'log.remote.cancel' });
}

/**
 * 删除飞控上的一条机载日志（MAVFTP RemoveFile，**不可撤销**）。
 * 调用前必须让用户二次确认；结果由 log.remote.erased 回来。
 */
export function encodeLogRemoteErase(id: number): string {
  return JSON.stringify({ type: 'log.remote.erase', id });
}

export function encodeParamsSet(name: string, value: number): string {
  return JSON.stringify({ type: 'params.set', name, value });
}
