/**
 * 任务（航点）通道（proto/mission.md §6）。
 *
 * 三条必须记住的事实：
 *   1. **seq=0 是 home**（PITFALLS A7）：飞控会静默丢弃对它的写入但照回 ACCEPTED，
 *      所以后端上传时会自动在 seq=0 插一条 home 占位，真实航点从 seq=1 开始。
 *      下载回来的 items[0] 也是 home —— UI 上要画成 home 图标、**编号从 1 开始**，
 *      否则用户会以为多了一条莫名其妙的航点。
 *   2. **上传前必须先下载**（§7 规则 2）：服务端不强制，但 UI 要挡住，
 *      否则会把别人刚编辑的任务直接覆盖掉。
 *   3. **上传是整体替换**（§7 规则 3），不是增量。
 *
 * 坐标：协议里的 lat/lon 是**浮点度**，int32 换算在服务端做（§6），
 * 前端绝对不能自己 ×1e7——两处换算必然有一处错。
 */

import type { MissionTemplateInfo } from '../lib/decode.ts';
import { ROI_COMMAND, isRoiItem } from './roi.ts';
import { translate, type MessageKey, type UiLocale } from '../lib/i18n/translate.ts';

/** 纯模块不在 Svelte 运行时里：优先显式 locale；省略时读 setLang 写入的 rgcs.lang（Node/测试下回退 zh-CN）。 */
function runtimeLocale(): UiLocale {
  try {
    const ls = (globalThis as { localStorage?: { getItem(k: string): string | null } }).localStorage;
    return ls?.getItem('rgcs.lang') === 'en' ? 'en' : 'zh-CN';
  } catch {
    return 'zh-CN';
  }
}
const zh = (key: MessageKey): string => translate('zh-CN', key);
const tr = (key: MessageKey, params?: Record<string, string | number>): string =>
  translate(runtimeLocale(), key, params);

export interface MissionItem {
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

export interface MissionHome {
  lat: number;
  lon: number;
  alt: number;
}

interface QgcAttachments {
  plannedHomePosition?: readonly [number, number, number] | null;
  geoFence?: unknown;
  rallyPoints?: unknown;
}

export const missionState = {
  /** 飞控上的真实航点（已剔除 home，seq 从 1 开始） */
  remote: [] as MissionItem[],
  /** 飞控上的 home（items[0]，可能为空） */
  remoteHome: null as MissionHome | null,
  /** 本地编辑中的航点（seq 从 1 开始，**不含 home**——后端上传时自己插） */
  local: [] as MissionItem[],
  qgc: null as QgcAttachments | null,
  /** 传输状态 */
  dir: '' as '' | 'download' | 'upload',
  stage: 'idle' as 'idle' | 'running' | 'done' | 'failed',
  received: 0,
  total: 0,
  error: '',
  /** 是否已经成功下载过一次（上传的前置条件） */
  downloadedOnce: false,
  lastDownloadAt: 0,
  lastUploadAt: 0,
  /** 已经有本地编辑（用于"未上传改动"判断） */
  touched: false,
  /** 任务通道是否可用（回放/离线时为 false：没有飞控可写） */
  available: false,
  /** 当前选中的航点 seq（0 = 未选中） */
  selected: 0,
  /** 任务统计（由 Rust mission::stats 计算，null = 还没算/没有航点） */
  stats: null as MissionStatsResult | null,
  /** 任务模板目录（mission.templates.result）与筛选状态 */
  templates: {
    list: [] as MissionTemplateInfo[],
    /** 上次筛选的机型；空串 = 全部 */
    vehicle: '',
    loading: false,
    error: ''
  }
};

/** 任务文件格式（proto/mission.md）：原生 JSON / KML 几何 / QGC .plan / Mission Planner .waypoints。 */
export type MissionIoFormat = 'kml' | 'json' | 'qgc_plan' | 'mp_waypoints';

/** 线格式解析：只认契约里的四种格式，避免把未知格式误当 json 处理。 */
function parseIoFormat(v: unknown): MissionIoFormat | null {
  return v === 'json' || v === 'kml' || v === 'qgc_plan' || v === 'mp_waypoints' ? v : null;
}

/** 与服务端 mission.stats.result 一一对应（proto/mission.md） */
export interface MissionStatsResult {
  waypoints: number;
  distance_m: number;
  max_home_m: number | null;
  climb_m: number;
  descend_m: number;
  time_s: number | null;
  energy_mah: number | null;
  batteries: number | null;
  note: string;
}

type RouteSnapshot = { items: MissionItem[]; qgc: QgcAttachments | null };
const past: RouteSnapshot[] = [];
const future: RouteSnapshot[] = [];
export const routeHistory = { past, future, revision: 0 };

function resetRouteHistory(): void {
  past.length = future.length = 0;
  routeHistory.revision++;
}

export function rememberRoute(): void {
  past.push(routeSnapshot());
  if (past.length > 50) past.shift();
  future.length = 0;
  routeHistory.revision++;
}

function routeSnapshot(): RouteSnapshot {
  return { items: missionState.local.map((row) => ({ ...row })), qgc: missionState.qgc };
}

export function stepRoute(redo: boolean): void {
  if (missionState.stage === 'running') return;
  const snapshot = (redo ? future : past).pop();
  if (!snapshot) return;
  (redo ? past : future).push(routeSnapshot());
  missionState.local = snapshot.items;
  missionState.qgc = snapshot.qgc;
  missionState.selected = 0;
  missionState.touched = true;
  routeHistory.revision++;
}

type GeoPoint = { lat: number; lon: number };
export function fenceCrossings(route: (GeoPoint & { seq: number })[], polygon: GeoPoint[]): number[] {
  if (polygon.length < 3) return [];
  const side = (a: GeoPoint, b: GeoPoint, c: GeoPoint) =>
    (b.lon - a.lon) * (c.lat - a.lat) - (b.lat - a.lat) * (c.lon - a.lon);
  const hits: number[] = [];
  for (let i = 1; i < route.length; i++) {
    const a = route[i - 1]!,
      b = route[i]!;
    for (let j = 0; j < polygon.length; j++) {
      const c = polygon[j]!,
        d = polygon[(j + 1) % polygon.length]!;
      if (
        Math.max(a.lon, b.lon) < Math.min(c.lon, d.lon) ||
        Math.min(a.lon, b.lon) > Math.max(c.lon, d.lon) ||
        Math.max(a.lat, b.lat) < Math.min(c.lat, d.lat) ||
        Math.min(a.lat, b.lat) > Math.max(c.lat, d.lat)
      )
        continue;
      if (side(a, b, c) * side(a, b, d) <= 0 && side(c, d, a) * side(c, d, b) <= 0) {
        hits.push(b.seq);
        break;
      }
    }
  }
  return hits;
}

// 传输结果是广播，只有发起方才能决定是否用回读结果替换自己的草稿。
let uploadItems: MissionItem[] | null = null;
let downloadBase: string | null = null;
let verifyTimer: ReturnType<typeof setTimeout> | null = null;

function clearTransfer(): void {
  if (verifyTimer !== null) clearTimeout(verifyTimer);
  verifyTimer = null;
  uploadItems = null;
  downloadBase = null;
}

export function setMissionAvailable(v: boolean): void {
  missionState.available = v;
  if (!v) {
    clearTransfer();
    missionState.stage = 'idle';
    resetRouteHistory();
    missionState.downloadedOnce = false;
  }
}

export const CMD_NAMES: Record<number, string> = {
  16: zh('full.full-studio.mission.cmd.16'),
  17: zh('full.full-studio.mission.cmd.17'),
  18: zh('full.full-studio.mission.cmd.18'),
  19: zh('full.full-studio.mission.cmd.19'),
  20: zh('full.full-studio.mission.cmd.20'),
  21: zh('full.full-studio.mission.cmd.21'),
  22: zh('full.full-studio.mission.cmd.22'),
  82: zh('full.full-studio.mission.cmd.82'),
  177: zh('full.full-studio.mission.cmd.177'),
  // ROI（兴趣点）：任务执行到这里时把相机/机头指向给定坐标。命令号是 201，
  // 不是 205（205 是 DO_MOUNT_CONTROL 云台控制）。
  [ROI_COMMAND]: zh('full.full-studio.mission.cmd.roi'),
  // ---- 以下是不带坐标的动作（DO_ 系）----
  // 它们与航点共用同一份 mission item 列表，飞控按顺序执行。
  93: zh('full.full-studio.mission.cmd.93'),
  112: zh('full.full-studio.mission.cmd.112'),
  178: zh('full.full-studio.mission.cmd.178'),
  181: zh('full.full-studio.mission.cmd.181'),
  183: zh('full.full-studio.mission.cmd.183'),
  200: zh('full.full-studio.mission.cmd.200'),
  206: zh('full.full-studio.mission.cmd.206')
};

/**
 * MAV_FRAME。只列我们真的会写入的几个 —— 其它值飞控行为各不相同，
 * 列出来反而容易选错。
 *
 * **默认 6（GLOBAL_RELATIVE_ALT_INT）**：我们发的是 MISSION_ITEM_INT，
 * 经纬度是 deg×1e7 整数，配 int 系 frame 才对得上；
 * 选 3（非 int 系）时飞控会按 float 系解释，高度基准虽然同样相对 home，
 * 但混用 int/float frame 在部分固件版本上会出告警。
 */
export const FRAME_NAMES: Record<number, string> = {
  6: zh('full.full-studio.mission.frame.6'),
  5: zh('full.full-studio.mission.frame.5'),
  3: zh('full.full-studio.mission.frame.3'),
  0: zh('full.full-studio.mission.frame.0'),
  2: zh('full.full-studio.mission.frame.2'),
  10: zh('full.full-studio.mission.frame.10'),
  11: zh('full.full-studio.mission.frame.11')
};

/**
 * 每个动作的 param1..param4 含义。**不同 command 完全不同**——
 * 16 的 param1 是停留秒数，19 的 param1 是盘旋秒数，写错了飞控照收不误。
 * 空字符串表示该位不适用（灰掉）。
 */
export const PARAM_LABELS: Record<number, [string, string, string, string]> = {
  16: [
    zh('full.full-studio.mission.param.16.0'),
    zh('full.full-studio.mission.param.16.1'),
    zh('full.full-studio.mission.param.16.2'),
    zh('full.full-studio.mission.param.16.3')
  ],
  17: ['', '', zh('full.full-studio.mission.param.17.2'), zh('full.full-studio.mission.param.17.3')],
  18: [
    zh('full.full-studio.mission.param.18.0'),
    zh('full.full-studio.mission.param.18.1'),
    zh('full.full-studio.mission.param.18.2'),
    zh('full.full-studio.mission.param.18.3')
  ],
  19: [
    zh('full.full-studio.mission.param.19.0'),
    zh('full.full-studio.mission.param.19.1'),
    zh('full.full-studio.mission.param.19.2'),
    zh('full.full-studio.mission.param.19.3')
  ],
  20: ['', '', '', ''],
  21: [
    zh('full.full-studio.mission.param.21.0'),
    zh('full.full-studio.mission.param.21.1'),
    '',
    zh('full.full-studio.mission.param.21.3')
  ],
  22: [
    zh('full.full-studio.mission.param.22.0'),
    '',
    zh('full.full-studio.mission.param.22.2'),
    zh('full.full-studio.mission.param.22.3')
  ],
  82: [zh('full.full-studio.mission.param.82.0'), '', '', ''],
  177: [zh('full.full-studio.mission.param.177.0'), zh('full.full-studio.mission.param.177.1'), '', ''],
  93: [
    zh('full.full-studio.mission.param.93.0'),
    zh('full.full-studio.mission.param.93.1'),
    zh('full.full-studio.mission.param.93.2'),
    zh('full.full-studio.mission.param.93.3')
  ],
  112: [zh('full.full-studio.mission.param.112.0'), '', '', ''],
  178: [
    zh('full.full-studio.mission.param.178.0'),
    zh('full.full-studio.mission.param.178.1'),
    zh('full.full-studio.mission.param.178.2'),
    ''
  ],
  181: [zh('full.full-studio.mission.param.181.0'), zh('full.full-studio.mission.param.181.1'), '', ''],
  183: [zh('full.full-studio.mission.param.183.0'), zh('full.full-studio.mission.param.183.1'), '', ''],
  200: [
    zh('full.full-studio.mission.param.200.0'),
    zh('full.full-studio.mission.param.200.1'),
    zh('full.full-studio.mission.param.200.2'),
    zh('full.full-studio.mission.param.200.3')
  ],
  206: [
    zh('full.full-studio.mission.param.206.0'),
    zh('full.full-studio.mission.param.206.1'),
    zh('full.full-studio.mission.param.206.2'),
    zh('full.full-studio.mission.param.206.3')
  ],
  [ROI_COMMAND]: [
    zh('full.full-studio.mission.param.roi.0'),
    zh('full.full-studio.mission.param.roi.1'),
    zh('full.full-studio.mission.param.roi.2'),
    ''
  ]
};

export function paramLabels(command: number, locale: UiLocale = runtimeLocale()): [string, string, string, string] {
  const zhLabels = PARAM_LABELS[command] ?? ['', '', '', ''];
  if (locale === 'zh-CN') return zhLabels;
  const id = command === ROI_COMMAND ? 'roi' : String(command);
  return zhLabels.map((label, i) =>
    label === '' ? '' : translate(locale, ('full.full-studio.mission.param.' + id + '.' + i) as MessageKey)
  ) as [string, string, string, string];
}

/**
 * 这个动作到底读不读经纬度 / 高度。
 *
 * 依据 ArduPilot 的 mission 处理逻辑：
 *   20 RTL        用 home，不读本条坐标
 *   21 LAND       在原地降落，不读坐标也不读高度
 *   177 JUMP      只是跳转，不读坐标
 *   22 TAKEOFF    原地起飞：经纬度不读（用当前位置），但**高度要读**
 *   其余（16/17/18/19/82）都读坐标
 *
 * 为什么要在 UI 上禁掉：不禁的话用户会改经纬度、发现飞机没去，
 * 然后怀疑是地面站没写进去 —— 实际是飞控根本不看这两个字段。
 */
/**
 * 动作分组。UI 用两级下拉：先选类别再选具体动作，
 * 一次列出十几种命令用户会挑花眼。
 */
export const ACTION_GROUPS: { label: string; commands: number[] }[] = [
  { label: zh('full.full-studio.mission.actionGroup.flight'), commands: [16, 82, 22, 17, 18, 19, 20, 21] },
  { label: zh('full.full-studio.mission.actionGroup.flow'), commands: [93, 112, 177] },
  { label: zh('full.full-studio.mission.actionGroup.payload'), commands: [183, 181, 200, 206] },
  { label: zh('full.full-studio.mission.actionGroup.speed'), commands: [178] }
];

const ACTION_GROUP_KEYS = ['flight', 'flow', 'payload', 'speed'] as const;

/** 按 locale 取动作分组（旧 ACTION_GROUPS 保持 zh-CN 兼容）。 */
export function actionGroups(locale: UiLocale = runtimeLocale()): { label: string; commands: number[] }[] {
  return ACTION_GROUPS.map((g, i) => ({
    label: translate(locale, ('full.full-studio.mission.actionGroup.' + ACTION_GROUP_KEYS[i]) as MessageKey),
    commands: g.commands
  }));
}

/** 命令显示名（未知命令回退为命令号）。 */
export function cmdName(command: number, locale: UiLocale = runtimeLocale()): string {
  if (locale === 'zh-CN') return CMD_NAMES[command] ?? String(command);
  if (command !== ROI_COMMAND && !Object.prototype.hasOwnProperty.call(CMD_NAMES, command)) return String(command);
  const id = command === ROI_COMMAND ? 'roi' : String(command);
  return translate(locale, ('full.full-studio.mission.cmd.' + id) as MessageKey);
}

/** 坐标系显示名（未知 frame 回退为数值）。 */
export function frameName(frame: number, locale: UiLocale = runtimeLocale()): string {
  if (locale === 'zh-CN') return FRAME_NAMES[frame] ?? String(frame);
  if (!Object.prototype.hasOwnProperty.call(FRAME_NAMES, frame)) return String(frame);
  return translate(locale, ('full.full-studio.mission.frame.' + frame) as MessageKey);
}

/**
 * 动作与「位置」的关系。UI 靠它决定说什么话。
 *
 * 原来只有 `coordsUsed` 一个布尔三件套，把 RTL / LAND / JUMP / 一票 DO_ 命令
 * 统统写成「不参与导航」，太笼统 —— 用户的原话是「有些命令是要到坐标才触发的」。
 * 实际上它们各不相同：
 *
 *   nav      NAV_WAYPOINT / LOITER_* / SPLINE：飞到这条的坐标
 *   after    DO_ 系（延时/设舵机/设 Relay/改变速…）：**到达上一个航点后执行**
 *            （ArduPilot 执行到这一条时，飞机就在上一航点；本条的 lat/lon 它不读）
 *   flow     JUMP：纯流程，不涉及位置
 *   home     RTL：用 home 点
 *   here     LAND：在当前位置降落
 *   takeoff  TAKEOFF：用当前位置起飞，只读高度
 *   roi      DO_SET_ROI：兴趣点目标，读取 x/y/z，但不是要飞过去的航点
 */
export type CoordRole = 'nav' | 'after' | 'flow' | 'home' | 'here' | 'takeoff' | 'roi';

export function coordRole(command: number): CoordRole {
  switch (command) {
    // ROI 读取 x/y/z，但它是兴趣点目标，不是要飞过去的航点，不能参与航线连线。
    case ROI_COMMAND:
      return 'roi';
    case 20:
      return 'home';
    case 21:
      return 'here';
    case 177:
      return 'flow';
    case 22:
      return 'takeoff';
    // DO_ 系：93 延时 / 112 延时(直到) / 178 改变速 / 181 设 Relay / 183 设舵机 /
    // 200 视频控制 / 206 按距离触发
    case 93:
    case 112:
    case 178:
    case 181:
    case 183:
    case 200:
    case 206:
      return 'after';
    default:
      return 'nav';
  }
}

export function coordsUsed(command: number): { lat: boolean; lon: boolean; alt: boolean } {
  switch (command) {
    // 这一组都不带坐标。DO_ 系动作（93/112/178/181/183/200/206）
    // **飞控仍会读 item 里的 lat/lon**，所以上传时要填 0，
    // 但界面上不该让用户以为要填坐标。
    case 20:
    case 21:
    case 177:
    case 93:
    case 112:
    case 178:
    case 181:
    case 183:
    case 200:
    case 206: {
      return { lat: false, lon: false, alt: false };
    }
    case 22:
      return { lat: false, lon: false, alt: true };
    // ROI 的坐标同样有效（x/y/z），只是它表示兴趣点而非导航航点；
    // 地图绘制由 coordRole='roi' 单独区分。
    case ROI_COMMAND:
      return { lat: true, lon: true, alt: true };
    default:
      return { lat: true, lon: true, alt: true };
  }
}

let transport: ((text: string) => boolean) | null = null;

export function setMissionTransport(fn: ((text: string) => boolean) | null): void {
  transport = fn;
}

/**
 * 异步计算结果的订阅者。
 *
 * missionState 是普通对象（不是 $state），面板靠 refresh() 把它的快照搬进响应式变量。
 * stats / transform 的答复帧走 App.svelte 的 onControl 进来，不会自动触发面板重渲染，
 * 所以要给面板一个"结果到了，重新取快照"的钩子 —— 纯轮询会让它慢 1.5 秒才更新。
 */
const resultListeners = new Set<() => void>();
export function onMissionResult(fn: () => void): () => void {
  resultListeners.add(fn);
  return () => {
    resultListeners.delete(fn);
  };
}
function notifyResult(): void {
  for (const fn of resultListeners) fn();
}

// ---------------------------------------------------------------------------
// 导出 / 导入：一次只允许一个请求
// ---------------------------------------------------------------------------
//
// 用 Promise 而不是把结果塞进 missionState：文件选择/下载是**一次性动作**，
// 调用方需要拿到文本后立刻落盘。放进全局状态反而要额外处理「上一次的旧结果」。
const IO_TIMEOUT_MS = 8000;

/** 一次性请求的关联号：每次请求自增，服务端在对应 result / mission.error 顶层原样回显 */
let reqSeq = 0;
const nextReqId = (): number => ++reqSeq;

interface PendingIo<T> {
  reqId: number;
  format: MissionIoFormat;
  resolve: (v: T) => void;
  reject: (e: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

interface PendingImport extends PendingIo<{ items: MissionItem[]; note: string }> {
  /** 发送时的草稿指纹：等待期间用户改了草稿就丢弃结果，避免覆盖新编辑 */
  base: string;
}

interface PendingApply {
  reqId: number;
  id: string;
  base: string;
  resolve: (v: { items: MissionItem[] }) => void;
  reject: (e: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

interface PendingTransform {
  reqId: number;
  base: string;
  /** 目前变换走 fire-and-forget（返回 boolean）；保留可选的 reject 以统一旧请求失效口径 */
  reject?: (e: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

/** 地形跟随重算的一次性等待：与模板生成同型，把 changed/missing/note 交给调用方。 */
interface PendingFollowTerrain {
  reqId: number;
  base: string;
  resolve: (v: { items: MissionItem[]; changed: number; missing: number; note: string }) => void;
  reject: (e: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

let pendingStatsId: number | null = null;
let pendingStatsTimer: ReturnType<typeof setTimeout> | null = null;
let pendingTransform: PendingTransform | null = null;
let pendingFollowTerrain: PendingFollowTerrain | null = null;
let pendingExport: PendingIo<string> | null = null;
let pendingImport: PendingImport | null = null;
/** 模板生成（mission.template.apply）的一次性等待，与导出/导入同一套超时与拒绝口径 */
let pendingApply: PendingApply | null = null;
/** 模板目录请求：只认最新一次请求的 req_id（兼容旧服务端：无 req_id 时按 vehicle 核对） */
let pendingTemplatesId: number | null = null;
let pendingTemplatesVehicle: string | null = null;

/** 草稿指纹：包含会影响服务端计算/生成结果的全部航点字段 */
function draftFingerprint(): string {
  return JSON.stringify(
    missionState.local.map((it) => [
      it.seq,
      it.command,
      it.frame,
      it.lat,
      it.lon,
      it.alt,
      it.param1,
      it.param2,
      it.param3,
      it.param4,
      it.current,
      it.autocontinue
    ])
  );
}

function frameReqId(frame: Record<string, unknown>): number | string | undefined {
  const v = frame.req_id;
  if (typeof v === 'string') return v;
  if (typeof v === 'number' && Number.isFinite(v)) return v;
  return undefined;
}

function clearPendingStats(): void {
  if (pendingStatsTimer !== null) {
    clearTimeout(pendingStatsTimer);
    pendingStatsTimer = null;
  }
  pendingStatsId = null;
}

function clearPendingTransform(): void {
  if (pendingTransform !== null) {
    clearTimeout(pendingTransform.timer);
    pendingTransform = null;
  }
}

function clearPendingFollowTerrain(): void {
  if (pendingFollowTerrain !== null) {
    clearTimeout(pendingFollowTerrain.timer);
    pendingFollowTerrain = null;
  }
}

function clearPendingExport(): void {
  if (pendingExport !== null) {
    clearTimeout(pendingExport.timer);
    pendingExport = null;
  }
}

function clearPendingImport(): void {
  if (pendingImport !== null) {
    clearTimeout(pendingImport.timer);
    pendingImport = null;
  }
}

function clearPendingApply(): void {
  if (pendingApply !== null) {
    clearTimeout(pendingApply.timer);
    pendingApply = null;
  }
}

function clearPendingTemplates(): void {
  pendingTemplatesId = null;
  pendingTemplatesVehicle = null;
}

function send(obj: unknown): boolean {
  if (transport === null) return false;
  return transport(JSON.stringify(obj));
}

/**
 * 测试专用：清空模块内所有 pending 与定时器，并把 missionState 恢复到初始状态。
 * 避免上一个用例遗留的 touched/local/transport 或尚未收尾的请求污染下一个用例。
 */
export function resetMissionFeedForTest(): void {
  clearTransfer();
  resetRouteHistory();
  clearPendingStats();
  clearPendingTransform();
  clearPendingFollowTerrain();
  clearPendingExport();
  clearPendingImport();
  clearPendingApply();
  clearPendingTemplates();
  transport = null;
  resultListeners.clear();
  missionState.remote = [];
  missionState.remoteHome = null;
  missionState.local = [];
  missionState.qgc = null;
  missionState.dir = '';
  missionState.stage = 'idle';
  missionState.received = 0;
  missionState.total = 0;
  missionState.error = '';
  missionState.downloadedOnce = false;
  missionState.lastDownloadAt = 0;
  missionState.lastUploadAt = 0;
  missionState.touched = false;
  missionState.available = false;
  missionState.selected = 0;
  missionState.stats = null;
  missionState.templates = { list: [], vehicle: '', loading: false, error: '' };
}

export function requestDownload(): boolean {
  if (missionState.stage === 'running' || verifyTimer !== null) return false;
  downloadBase = draftFingerprint();
  missionState.dir = 'download';
  missionState.stage = 'running';
  missionState.received = 0;
  missionState.total = 0;
  missionState.error = '';
  const ok = send({ type: 'mission.download' });
  if (!ok) {
    missionState.stage = 'failed';
    clearTransfer();
    missionState.error = tr('full.full-studio.mission.err.noMissionChannel');
  }
  return ok;
}

export function requestCurrent(): void {
  send({ type: 'mission.current' });
}

/**
 * 任务统计：把本地草稿发给 Rust 算（纯计算，不碰飞控）。
 *
 *速度和电量由调用方从飞控参数读出来传进来 —— mission crate 不知道参数系统，
 *这样保持它零依赖。0 = 未知，服务端会用默认值并在 note 里说清楚。
 */
export function requestMissionStats(opts: {
  cruise_mps: number;
  climb_mps: number;
  descend_mps: number;
  capacity_mah: number;
  cruise_a: number;
}): boolean {
  // ROI 是兴趣点目标，不是要飞的航点。服务端 mission::stats 目前按 has_position(command)
  // 判断，还不认识 201；在请求前剔掉 ROI，避免把它算进航点数/距离/爬升。
  const items = missionState.local.filter((it) => !isRoiItem(it)).map((it) => ({ ...it, seq: it.seq - 1 }));
  const home = missionState.remoteHome === null ? null : { ...missionState.remoteHome };
  clearPendingStats();
  const reqId = nextReqId();
  pendingStatsId = reqId;
  pendingStatsTimer = setTimeout(() => {
    if (pendingStatsId === reqId) {
      pendingStatsId = null;
      pendingStatsTimer = null;
    }
  }, IO_TIMEOUT_MS);
  const ok = send({ type: 'mission.stats', items, home, ...opts, req_id: reqId });
  if (!ok) {
    clearPendingStats();
    return false;
  }
  return true;
}

/**
 * 几何变换：把本地草稿交给 Rust 算，结果由 ingestMissionFrame 的
 * mission.transform.result 分支写回 missionState.local。
 */
export function requestMissionTransform(op: {
  kind: 'translate' | 'rotate' | 'scale' | 'altitude';
  north_m?: number;
  east_m?: number;
  deg?: number;
  factor?: number;
  mode?: 'set' | 'offset';
  value?: number;
}): boolean {
  if (missionState.local.length === 0) return false;
  // 再次变换：旧请求立即失效（若旧请求带 Promise 则一并拒绝）
  if (pendingTransform !== null) {
    const old = pendingTransform;
    pendingTransform = null;
    clearTimeout(old.timer);
    old.reject?.(new Error(tr('full.full-studio.mission.err.superseded')));
  }
  const items = missionState.local.map((it) => ({ ...it, seq: it.seq - 1 }));
  const home = missionState.remoteHome === null ? null : { ...missionState.remoteHome };
  const reqId = nextReqId();
  const base = draftFingerprint();
  const timer = setTimeout(() => {
    if (pendingTransform !== null && pendingTransform.reqId === reqId) pendingTransform = null;
  }, IO_TIMEOUT_MS);
  pendingTransform = { reqId, base, timer };
  if (!send({ type: 'mission.transform', items, op, home, req_id: reqId })) {
    if (pendingTransform !== null && pendingTransform.reqId === reqId) {
      clearTimeout(timer);
      pendingTransform = null;
    }
    return false;
  }
  return true;
}

/** 地形剖面采样点（与 /tiles/profile 的 Profile.samples 一一对应，原样回传服务端）。 */
export interface TerrainSample {
  lat: number;
  lon: number;
  distance: number;
  altitude: number | null;
  waypoint: number | null;
}

/** 地形跟随模式：baked = 抬高海拔；terrain_frame = 改成地形高度基准让飞控跟随。 */
export type FollowTerrainMode = 'baked' | 'terrain_frame';

/**
 * 按地形剖面高程重算航点高度（纯计算，结果写回本地草稿）。
 *
 * `samples` / `ground` 来自地形剖面答复，原样回传——服务端不重查地形，
 * 保证「看到的剖面」与「重算用的高程」是同一份数据。
 */
export function requestMissionFollowTerrain(opts: {
  samples: TerrainSample[];
  ground: (number | null)[];
  homeAlt: number | null;
  agl: number;
  margin: number;
  mode: FollowTerrainMode;
}): Promise<{ items: MissionItem[]; changed: number; missing: number; note: string }> {
  return new Promise((resolve, reject) => {
    if (missionState.local.length === 0) {
      reject(new Error(tr('full.full-studio.mission.err.noWaypointsRecompute')));
      return;
    }
    if (pendingFollowTerrain !== null) {
      reject(new Error(tr('full.full-studio.mission.err.terrainBusy')));
      return;
    }
    const items = missionState.local.map((it) => ({ ...it, seq: it.seq - 1 }));
    const reqId = nextReqId();
    const base = draftFingerprint();
    const timer = setTimeout(() => {
      if (pendingFollowTerrain !== null && pendingFollowTerrain.reqId === reqId) {
        pendingFollowTerrain = null;
        reject(new Error(tr('full.full-studio.mission.err.terrainTimeout')));
      }
    }, IO_TIMEOUT_MS);
    pendingFollowTerrain = { reqId, base, resolve, reject, timer };
    const ok = send({
      type: 'mission.follow_terrain',
      items,
      samples: opts.samples,
      ground: opts.ground,
      home_alt: opts.homeAlt,
      agl: opts.agl,
      margin: opts.margin,
      mode: opts.mode,
      req_id: reqId
    });
    if (!ok) {
      if (pendingFollowTerrain !== null && pendingFollowTerrain.reqId === reqId) {
        clearTimeout(timer);
        pendingFollowTerrain = null;
      }
      reject(new Error(tr('full.full-studio.mission.err.noConnection')));
    }
  });
}

/** 请求某个机型可用的任务模板目录（vehicle 为空串 = 全部） */
export function requestMissionTemplates(vehicle: string): boolean {
  const reqId = nextReqId();
  pendingTemplatesId = reqId;
  pendingTemplatesVehicle = vehicle;
  missionState.templates.loading = true;
  missionState.templates.error = '';
  const ok = send({ type: 'mission.templates', vehicle, req_id: reqId });
  if (!ok) {
    if (pendingTemplatesId === reqId) {
      clearPendingTemplates();
      missionState.templates.loading = false;
      missionState.templates.error = tr('full.full-studio.mission.err.noConnection');
    }
  }
  return ok;
}

/**
 * 按模板生成一条航线（Rust 算几何；结果由 mission.template.result 写回本地草稿）。
 *
 * 与导出/导入同型：一次性动作，用 Promise 把结果交给调用方；超时 8 s。
 */
export function requestMissionTemplateApply(
  id: string,
  vehicle: string,
  center: { lat: number; lon: number },
  values: Record<string, number>
): Promise<{ items: MissionItem[] }> {
  return new Promise((resolve, reject) => {
    if (pendingApply !== null) {
      reject(new Error(tr('full.full-studio.mission.err.generateBusy')));
      return;
    }
    const reqId = nextReqId();
    const base = draftFingerprint();
    const timer = setTimeout(() => {
      if (pendingApply !== null && pendingApply.reqId === reqId) {
        pendingApply = null;
        reject(new Error(tr('full.full-studio.mission.err.generateTimeout')));
      }
    }, IO_TIMEOUT_MS);
    pendingApply = { reqId, id, base, resolve, reject, timer };
    if (!send({ type: 'mission.template.apply', id, vehicle, center, values, req_id: reqId })) {
      if (pendingApply !== null && pendingApply.reqId === reqId) {
        clearTimeout(timer);
        pendingApply = null;
      }
      reject(new Error(tr('full.full-studio.mission.err.noConnection')));
    }
  });
}

/**
 * 导出本地草稿。
 * - `json` 是 RGCS 原生任务文件（完整字段）；`kml` 只含几何。
 * - `qgc_plan` / `mp_waypoints` 额外把已知 home 交给服务端写入
 *   plannedHomePosition / WPL 第 0 行；home 未知时不传，由服务端用首个带坐标项占位。
 */
export function requestMissionExport(format: MissionIoFormat, home: MissionHome | null = null): Promise<string> {
  return new Promise((resolve, reject) => {
    if (missionState.local.length === 0) {
      reject(new Error(tr('full.full-studio.mission.err.noWaypointsLocal')));
      return;
    }
    if (pendingExport !== null) {
      const old = pendingExport;
      pendingExport = null;
      clearTimeout(old.timer);
      old.reject(new Error(tr('full.full-studio.mission.err.exportBusy')));
    }
    const reqId = nextReqId();
    const timer = setTimeout(() => {
      if (pendingExport !== null && pendingExport.reqId === reqId) {
        pendingExport = null;
        reject(new Error(tr('full.full-studio.mission.err.exportTimeout')));
      }
    }, IO_TIMEOUT_MS);
    pendingExport = { reqId, format, resolve, reject, timer };
    const items = missionState.local.map((it) => ({ ...it, seq: it.seq - 1 }));
    const request: Record<string, unknown> = { type: 'mission.export', format, items, req_id: reqId };
    if (format === 'qgc_plan' && missionState.qgc !== null) request.qgc = missionState.qgc;
    if (home !== null) request.home = { lat: home.lat, lon: home.lon, alt: home.alt };
    if (!send(request)) {
      if (pendingExport !== null && pendingExport.reqId === reqId) {
        clearTimeout(timer);
        pendingExport = null;
      }
      reject(new Error(tr('full.full-studio.mission.err.noConnection')));
    }
  });
}

/** 导入任务文件 / KML。成功后直接替换本地草稿（不碰飞控）。 */
export function requestMissionImport(
  format: MissionIoFormat,
  text: string
): Promise<{ items: MissionItem[]; note: string }> {
  return new Promise((resolve, reject) => {
    if (text.trim() === '') {
      reject(new Error(tr('full.full-studio.mission.err.fileEmpty')));
      return;
    }
    if (pendingImport !== null) {
      const old = pendingImport;
      pendingImport = null;
      clearTimeout(old.timer);
      old.reject(new Error(tr('full.full-studio.mission.err.importBusy')));
    }
    const reqId = nextReqId();
    const base = draftFingerprint();
    const timer = setTimeout(() => {
      if (pendingImport !== null && pendingImport.reqId === reqId) {
        pendingImport = null;
        reject(new Error(tr('full.full-studio.mission.err.importTimeout')));
      }
    }, IO_TIMEOUT_MS);
    pendingImport = { reqId, format, base, resolve, reject, timer };
    if (!send({ type: 'mission.import', format, text, req_id: reqId })) {
      if (pendingImport !== null && pendingImport.reqId === reqId) {
        clearTimeout(timer);
        pendingImport = null;
      }
      reject(new Error(tr('full.full-studio.mission.err.noConnection')));
    }
  });
}

export function canUpload(): { ok: boolean; reason: string } {
  if (missionState.local.length === 0)
    return { ok: false, reason: tr('full.full-studio.mission.err.noWaypointsLocal') };
  if (!missionState.downloadedOnce) {
    return { ok: false, reason: tr('full.full-studio.mission.err.uploadNeedDownload') };
  }
  if (verifyTimer !== null || missionState.stage === 'running') {
    return { ok: false, reason: tr('full.full-studio.mission.err.transferBusy') };
  }
  return { ok: true, reason: '' };
}

export function submitUpload(): boolean {
  const gate = canUpload();
  if (!gate.ok) {
    missionState.error = gate.reason;
    return false;
  }
  missionState.dir = 'upload';
  missionState.stage = 'running';
  missionState.received = 0;
  missionState.total = missionState.local.length;
  missionState.error = '';
  // 上传**不带 home**：后端会在 seq=0 插占位（PITFALLS A7）
  const items = missionState.local.map((it, i) => ({ ...it, seq: i + 1 }));
  uploadItems = items;
  const ok = send({ type: 'mission.upload', items });
  if (!ok) {
    clearTransfer();
    missionState.stage = 'failed';
    missionState.error = tr('full.full-studio.mission.err.controlSendFailed');
  }
  return ok;
}

// ---------------------------------------------------------------------------
// 服务端帧
// ---------------------------------------------------------------------------

function num(o: Record<string, unknown>, k: string, d = 0): number {
  const v = o[k];
  return typeof v === 'number' && Number.isFinite(v) ? v : d;
}

function parseItem(o: Record<string, unknown>): MissionItem | null {
  const lat = num(o, 'lat', Number.NaN);
  const lon = num(o, 'lon', Number.NaN);
  if (!Number.isFinite(lat) || !Number.isFinite(lon)) return null;
  return {
    seq: num(o, 'seq', 0),
    command: num(o, 'command', 16),
    frame: num(o, 'frame', 6),
    lat,
    lon,
    alt: num(o, 'alt', 0),
    param1: num(o, 'param1', 0),
    param2: num(o, 'param2', 0),
    param3: num(o, 'param3', 0),
    param4: num(o, 'param4', 0),
    current: o.current === true,
    autocontinue: o.autocontinue !== false
  };
}

/** 下载完成：items[0] 若是 home 就单独拿出来，其余重新编号 1..N */
function adoptDownloaded(raw: MissionItem[], home: MissionHome | null): void {
  let items = raw;
  let h = home;
  if (items.length > 0 && items[0]!.seq === 0) {
    const first = items[0]!;
    // items[0] 就是 home（PITFALLS A7）——不能把它当成一条航点画出来
    if (h === null) h = { lat: first.lat, lon: first.lon, alt: first.alt };
    items = items.slice(1);
  }
  missionState.remoteHome = h;
  missionState.remote = items.map((it, i) => ({ ...it, seq: i + 1 }));
  missionState.downloadedOnce = true;
  missionState.lastDownloadAt = performance.now();
  const expected = uploadItems;
  const base = downloadBase;
  clearTransfer();
  if (expected && !diffWithRemote(expected).same) {
    missionState.touched = true;
    missionState.error = tr('full.full-studio.mission.err.readbackMismatch');
    return;
  }
  if (
    expected
      ? !diffWithRemote(expected, missionState.local).same
      : base === null
        ? missionState.touched
        : base !== draftFingerprint()
  ) {
    missionState.touched = true;
    missionState.error = tr('full.full-studio.mission.err.remoteUpdated');
    return;
  }
  resetRouteHistory();
  missionState.local = missionState.remote.map((it) => ({ ...it }));
  if (!expected) missionState.qgc = null;
  missionState.touched = false;
}

/** 解析服务端返回的航点数组（0 基 seq；无效条目跳过） */
function parseItemList(raw: unknown): MissionItem[] {
  const items: MissionItem[] = [];
  if (!Array.isArray(raw)) return items;
  for (const it of raw) {
    if (it === null || typeof it !== 'object') continue;
    const parsed = parseItem(it as Record<string, unknown>);
    if (parsed !== null) items.push(parsed);
  }
  return items;
}

export function ingestMissionFrame(
  frame: { type: string; req_id?: number | string } & Record<string, unknown>
): boolean {
  switch (frame.type) {
    case 'mission.progress': {
      const st = String(frame.stage ?? 'idle');
      missionState.dir = (frame.dir === 'upload' ? 'upload' : 'download') as 'download' | 'upload';
      missionState.stage = (['idle', 'running', 'done', 'failed'].includes(st) ? st : 'idle') as
        'idle' | 'running' | 'done' | 'failed';
      missionState.received = num(frame, 'received', 0);
      missionState.total = num(frame, 'total', 0);
      if (typeof frame.error === 'string') missionState.error = frame.error;
      if (st === 'failed') clearTransfer();
      if (
        missionState.dir === 'upload' &&
        st === 'done' &&
        uploadItems &&
        verifyTimer === null &&
        downloadBase === null
      ) {
        missionState.lastUploadAt = performance.now();
        verifyTimer = setTimeout(() => {
          verifyTimer = null;
          if (!requestDownload()) clearTransfer();
        }, 150);
      }
      return true;
    }
    case 'mission.items': {
      const items = parseItemList(frame.items);
      let home: MissionHome | null = null;
      const h = frame.home;
      if (h !== null && typeof h === 'object') {
        const hr = h as Record<string, unknown>;
        const lat = num(hr, 'lat', Number.NaN);
        const lon = num(hr, 'lon', Number.NaN);
        if (Number.isFinite(lat) && Number.isFinite(lon)) home = { lat, lon, alt: num(hr, 'alt', 0) };
      }
      adoptDownloaded(items, home);
      return true;
    }
    case 'mission.stats.result': {
      // 只认最新一次 stats 请求的答复；不匹配或没有 pending（超时/迟到）直接忽略
      if (pendingStatsId === null || frameReqId(frame) !== pendingStatsId) return true;
      clearPendingStats();
      const r = frame as unknown as MissionStatsResult;
      // 只认数字字段；缺的按"未知"(null)处理，不拿 0 冒充真值
      const f = (k: string): number | null => {
        const v = (r as unknown as Record<string, unknown>)[k];
        return typeof v === 'number' && Number.isFinite(v) ? v : null;
      };
      missionState.stats = {
        waypoints: Math.max(0, Math.round(f('waypoints') ?? 0)),
        distance_m: f('distance_m') ?? 0,
        max_home_m: f('max_home_m'),
        climb_m: f('climb_m') ?? 0,
        descend_m: f('descend_m') ?? 0,
        time_s: f('time_s'),
        energy_mah: f('energy_mah'),
        batteries: f('batteries'),
        note: typeof r.note === 'string' ? r.note : ''
      };
      notifyResult();
      return true;
    }
    case 'mission.transform.result': {
      // 先核对 reqId；迟到/无 pending 的结果绝不写草稿
      if (pendingTransform === null || frameReqId(frame) !== pendingTransform.reqId) return true;
      const p = pendingTransform;
      pendingTransform = null;
      clearTimeout(p.timer);
      if (draftFingerprint() !== p.base) {
        // 等待期间草稿被用户改过：结果已过期，丢弃并通知等待方
        p.reject?.(new Error(tr('full.full-studio.mission.err.draftChanged')));
        return true;
      }
      const items = parseItemList(frame.items);
      // parse_items 把 seq 重编成 0..N-1；本地草稿是 1..N（seq=0 是 home 占位）。
      // 这里 +1 还原，否则选中/编辑会全部错位一格。
      rememberRoute();
      missionState.local = items.map((it, i) => ({ ...it, seq: i + 1 }));
      missionState.touched = true;
      notifyResult();
      return true;
    }
    case 'mission.follow_terrain.result': {
      // 与 transform 同型：核对 reqId + 草稿指纹，迟到/过期结果绝不写草稿
      if (pendingFollowTerrain === null || frameReqId(frame) !== pendingFollowTerrain.reqId) return true;
      const p = pendingFollowTerrain;
      pendingFollowTerrain = null;
      clearTimeout(p.timer);
      if (draftFingerprint() !== p.base) {
        p.reject(new Error(tr('full.full-studio.mission.err.draftChangedTerrain')));
        return true;
      }
      const items = parseItemList(frame.items);
      const changed = typeof frame.changed === 'number' ? frame.changed : 0;
      const missing = typeof frame.missing === 'number' ? frame.missing : 0;
      const note = typeof frame.note === 'string' ? frame.note : '';
      rememberRoute();
      missionState.local = items.map((it, i) => ({ ...it, seq: i + 1 }));
      missionState.touched = true;
      p.resolve({ items: missionState.local.map((it) => ({ ...it })), changed, missing, note });
      notifyResult();
      return true;
    }
    case 'mission.templates.result': {
      if (pendingTemplatesId === null) return true;
      const rid = frameReqId(frame);
      const vehicle = typeof frame.vehicle === 'string' ? frame.vehicle : '';
      // 新服务端按 req_id 关联；旧服务端不带 req_id 时按当前请求的机型核对
      const matched =
        rid !== undefined
          ? rid === pendingTemplatesId
          : pendingTemplatesVehicle !== null && vehicle === pendingTemplatesVehicle;
      if (!matched) return true;
      clearPendingTemplates();
      missionState.templates = {
        list: Array.isArray(frame.templates) ? (frame.templates as MissionTemplateInfo[]) : [],
        vehicle,
        loading: false,
        error: ''
      };
      notifyResult();
      return true;
    }
    case 'mission.template.result': {
      // 没有 pending 或 reqId 不匹配的结果帧绝不写 local
      if (pendingApply === null || frameReqId(frame) !== pendingApply.reqId) return true;
      const p = pendingApply;
      // 模板 id 对不上：不是这次生成的结果，继续等本次请求
      if (typeof frame.id === 'string' && frame.id !== p.id) return true;
      pendingApply = null;
      clearTimeout(p.timer);
      if (draftFingerprint() !== p.base) {
        p.reject(new Error(tr('full.full-studio.mission.err.draftChanged')));
        return true;
      }
      const items = parseItemList(frame.items);
      // 服务端 seq 是 0..N-1；本地草稿是 1..N（与 transform/import 同一条规则）
      rememberRoute();
      missionState.local = items.map((it, i) => ({ ...it, seq: i + 1 }));
      missionState.touched = true;
      p.resolve({ items: missionState.local.map((it) => ({ ...it })) });
      notifyResult();
      return true;
    }
    case 'mission.export.result': {
      const format = parseIoFormat(frame.format);
      const text = typeof frame.text === 'string' ? frame.text : '';
      // 仅当 reqId（与格式）匹配当前 pending 才 resolve；超时后的迟到帧丢弃
      if (
        format !== null &&
        pendingExport !== null &&
        frameReqId(frame) === pendingExport.reqId &&
        pendingExport.format === format
      ) {
        const p = pendingExport;
        pendingExport = null;
        clearTimeout(p.timer);
        p.resolve(text);
      }
      return true;
    }
    case 'mission.import.result': {
      // 没有 pending 或 reqId 不匹配的结果帧绝不写 local
      if (pendingImport === null || frameReqId(frame) !== pendingImport.reqId) return true;
      const format = parseIoFormat(frame.format);
      // 结果格式必须与请求一致；未知格式/串台答复不会覆盖当前草稿
      if (format === null || pendingImport.format !== format) return true;
      const p = pendingImport;
      pendingImport = null;
      clearTimeout(p.timer);
      if (draftFingerprint() !== p.base) {
        p.reject(new Error(tr('full.full-studio.mission.err.draftChanged')));
        return true;
      }
      const items = parseItemList(frame.items);
      // 服务端统一重编成 0..N-1；本地草稿必须 1..N（seq=0 是 home 占位）。
      rememberRoute();
      missionState.local = items.map((it, i) => ({ ...it, seq: i + 1 }));
      missionState.qgc =
        format === 'qgc_plan' && frame.qgc && typeof frame.qgc === 'object' ? (frame.qgc as QgcAttachments) : null;
      missionState.touched = true;
      const note = typeof frame.note === 'string' ? frame.note : '';
      p.resolve({ items: missionState.local.map((it) => ({ ...it })), note });
      notifyResult();
      return true;
    }
    case 'mission.error': {
      const msg = String(frame.message ?? frame.code ?? tr('full.full-studio.mission.err.missionChannelError'));
      const rid = frameReqId(frame);
      if (rid !== undefined) {
        // 带 req_id：只 reject 与之匹配的那一个请求，绝不牵连其它 pending
        if (pendingStatsId !== null && rid === pendingStatsId) {
          clearPendingStats();
        }
        if (pendingTransform !== null && rid === pendingTransform.reqId) {
          const p = pendingTransform;
          pendingTransform = null;
          clearTimeout(p.timer);
          p.reject?.(new Error(msg));
        }
        if (pendingFollowTerrain !== null && rid === pendingFollowTerrain.reqId) {
          const p = pendingFollowTerrain;
          pendingFollowTerrain = null;
          clearTimeout(p.timer);
          p.reject(new Error(msg));
        }
        if (pendingExport !== null && rid === pendingExport.reqId) {
          const p = pendingExport;
          pendingExport = null;
          clearTimeout(p.timer);
          p.reject(new Error(msg));
        }
        if (pendingImport !== null && rid === pendingImport.reqId) {
          const p = pendingImport;
          pendingImport = null;
          clearTimeout(p.timer);
          p.reject(new Error(msg));
        }
        if (pendingApply !== null && rid === pendingApply.reqId) {
          const p = pendingApply;
          pendingApply = null;
          clearTimeout(p.timer);
          p.reject(new Error(msg));
        }
        if (pendingTemplatesId !== null && rid === pendingTemplatesId) {
          clearPendingTemplates();
          missionState.templates.loading = false;
          missionState.templates.error = msg;
          notifyResult();
        }
        // 纯计算/导出/模板请求的错误只记录消息，不把任务传输 stage 置 failed
        missionState.error = msg;
        return true;
      }
      // 旧服务端不带 req_id：reject 仍处于 pending 的那些请求（并收尾模板 loading/error）
      let hadPending = false;
      if (pendingStatsId !== null) {
        clearPendingStats();
        hadPending = true;
      }
      if (pendingTransform !== null) {
        const p = pendingTransform;
        pendingTransform = null;
        clearTimeout(p.timer);
        p.reject?.(new Error(msg));
        hadPending = true;
      }
      if (pendingExport !== null) {
        const p = pendingExport;
        pendingExport = null;
        clearTimeout(p.timer);
        p.reject(new Error(msg));
        hadPending = true;
      }
      if (pendingImport !== null) {
        const p = pendingImport;
        pendingImport = null;
        clearTimeout(p.timer);
        p.reject(new Error(msg));
        hadPending = true;
      }
      if (pendingApply !== null) {
        const p = pendingApply;
        pendingApply = null;
        clearTimeout(p.timer);
        p.reject(new Error(msg));
        hadPending = true;
      }
      if (pendingTemplatesId !== null || missionState.templates.loading) {
        clearPendingTemplates();
        missionState.templates.loading = false;
        missionState.templates.error = msg;
        hadPending = true;
        notifyResult();
      }
      missionState.error = msg;
      // 只有非请求类错误（上传/下载等）才维持旧行为把 stage 置 failed
      if (!hadPending || frame.code === 'busy' || frame.code === 'rejected') {
        clearTransfer();
        missionState.stage = 'failed';
      }
      return true;
    }
    default:
      return false;
  }
}

// ---------------------------------------------------------------------------
// 本地编辑
// ---------------------------------------------------------------------------

export function defaultAlt(): number {
  return 50;
}

export function makeItem(lat: number, lon: number, alt = defaultAlt()): MissionItem {
  return {
    seq: 0,
    command: 16,
    // 相对 home 的高度（MAV_FRAME_GLOBAL_RELATIVE_ALT_INT）：换别的 frame 会让飞控飞错高度
    frame: 6,
    lat,
    lon,
    alt,
    param1: 0,
    param2: 0,
    param3: 0,
    param4: 0,
    current: false,
    autocontinue: true
  };
}

function renumber(old?: MissionItem[]): void {
  for (let i = 0; i < missionState.local.length; i++) missionState.local[i]!.seq = i + 1;
  if (old) {
    for (const row of missionState.local) {
      if (row.command === 177) row.param1 = old[row.param1 - 1]?.seq ?? row.param1;
    }
  }
}

export function reorderWaypoint(from: number, to: number): boolean {
  const rows = missionState.local;
  if (from === to || !Number.isInteger(from) || !Number.isInteger(to) || !rows[from - 1] || !rows[to - 1]) return false;
  const selected = rows[missionState.selected - 1];
  rememberRoute();
  const old = rows.slice();
  const [moved] = rows.splice(from - 1, 1);
  rows.splice(to - 1, 0, moved!);
  renumber(old);
  missionState.selected = selected?.seq ?? 0;
  missionState.touched = true;
  return true;
}

export function isRelativeWaypoint(row: { command: number; frame: number }): boolean {
  return (row.command === 16 || row.command === 82) && (row.frame === 3 || row.frame === 6);
}

export function speedTargets(first: number, last: number, type: number, speed: number): number[] {
  if (
    !Number.isInteger(first) ||
    !Number.isInteger(last) ||
    first < 1 ||
    last > missionState.local.length ||
    first > last ||
    ![0, 1, 2, 3].includes(type) ||
    !Number.isFinite(Math.fround(speed)) ||
    Math.fround(speed) <= 0
  )
    return [];
  return missionState.local
    .filter(
      (row) =>
        row.seq >= first &&
        row.seq <= last &&
        row.command === 178 &&
        row.param1 === type &&
        Math.fround(row.param2) !== Math.fround(speed)
    )
    .map((row) => row.seq);
}

export function setRouteSpeed(first: number, last: number, type: number, speed: number): number {
  const targets = speedTargets(first, last, type, speed);
  if (!targets.length) return 0;
  rememberRoute();
  for (const seq of targets) missionState.local[seq - 1]!.param2 = speed;
  missionState.touched = true;
  return targets.length;
}

export function setRouteAltitude(first: number, last: number, meters: number, selection?: Set<number>): number {
  if (
    !Number.isInteger(first) ||
    !Number.isInteger(last) ||
    first < 1 ||
    last > missionState.local.length ||
    !Number.isFinite(Math.fround(meters))
  )
    return 0;
  let changed = 0;
  for (const row of missionState.local) {
    if (selection && !selection.has(row.seq)) continue;
    if (row.seq < first || row.seq > last || !isRelativeWaypoint(row) || row.alt === meters) continue;
    if (!changed) rememberRoute();
    row.alt = meters;
    changed++;
  }
  if (changed) missionState.touched = true;
  return changed;
}

function insertItem(item: MissionItem, afterSeq: number): void {
  rememberRoute();
  const rows = missionState.local;
  const old = rows.slice();
  const index = afterSeq > 0 && rows[afterSeq - 1] ? afterSeq : rows.length;
  rows.splice(index, 0, item);
  renumber(old);
  missionState.touched = true;
}

export function addWaypoint(lat: number, lon: number, afterSeq = 0): void {
  insertItem(makeItem(lat, lon), afterSeq);
}

export function pasteWaypoint(source: MissionItem, lat: number, lon: number, afterSeq: number): boolean {
  if (
    ![16, 82].includes(source.command) ||
    !(Math.abs(lat) <= 90 && Math.abs(lon) <= 180) ||
    !Number.isInteger(afterSeq) ||
    afterSeq < 0 ||
    afterSeq > missionState.local.length
  )
    return false;
  const item = { ...source, lat, lon, current: false };
  insertItem(item, afterSeq);
  missionState.selected = item.seq;
  return true;
}

export function canSplitLeg(seq: number): boolean {
  const a = missionState.local[seq - 1];
  const b = missionState.local[seq];
  return (
    a?.command === 16 &&
    b?.command === 16 &&
    a.frame === b.frame &&
    [0, 3, 5, 6].includes(a.frame) &&
    Math.abs(a.lon - b.lon) < 180
  );
}

export function insertMidpoint(seq: number, lat: number, lon: number): boolean {
  if (!canSplitLeg(seq) || !(Math.abs(lat) <= 90 && Math.abs(lon) <= 180)) return false;
  const a = missionState.local[seq - 1]!;
  const b = missionState.local[seq]!;
  const item = makeItem(lat, lon, (a.alt + b.alt) / 2);
  item.frame = a.frame;
  insertItem(item, seq);
  missionState.selected = item.seq;
  return true;
}

export function moveWaypoint(seq: number, lat: number, lon: number, start = true): void {
  const it = missionState.local.find((x) => x.seq === seq);
  if (it === undefined) return;
  if (start) rememberRoute();
  it.lat = lat;
  it.lon = lon;
  missionState.touched = true;
}

export function removeWaypoint(seq: number): boolean {
  const rows = missionState.local;
  if (!Number.isInteger(seq) || !rows[seq - 1]) return false;
  const ref = rows.find((row) => row.command === 177 && row.param1 === seq && row.seq !== seq);
  if (ref) {
    missionState.error = tr('full.full-studio.mission.err.jumpTargetMissing', { ref: ref.seq, seq });
    return false;
  }
  rememberRoute();
  const old = rows.slice();
  rows.splice(seq - 1, 1);
  renumber(old);
  missionState.selected = missionState.selected === seq ? 0 : (old[missionState.selected - 1]?.seq ?? 0);
  missionState.touched = true;
  return true;
}

export function patchWaypoint(seq: number, patch: Partial<MissionItem>): void {
  const it = missionState.local.find((x) => x.seq === seq);
  if (it === undefined) return;
  rememberRoute();
  Object.assign(it, patch);
  missionState.touched = true;
}

export function clearLocal(): void {
  if (missionState.local.length) rememberRoute();
  missionState.local = [];
  missionState.qgc = null;
  missionState.touched = true;
}

// ---------------------------------------------------------------------------
// diff（上传前比对）
// ---------------------------------------------------------------------------

const missionFields = [
  'command',
  'frame',
  'lat',
  'lon',
  'alt',
  'param1',
  'param2',
  'param3',
  'param4',
  'current',
  'autocontinue'
] as const;

function wireValue(item: MissionItem, key: (typeof missionFields)[number]): number | boolean {
  if (key === 'lat' || key === 'lon') return Math.round(item[key] * 1e7);
  const value = item[key];
  return typeof value === 'boolean' ? value : Math.fround(value);
}

export function diffWithRemote(local = missionState.local, remote = missionState.remote) {
  const changes = [];
  const n = Math.min(local.length, remote.length);
  for (let i = 0; i < n; i++) {
    const before = remote[i]!,
      after = local[i]!;
    const fields = missionFields.filter((key) => wireValue(before, key) !== wireValue(after, key));
    if (fields.length) changes.push({ seq: i + 1, fields, before, after });
  }
  return {
    added: local.length - n,
    removed: remote.length - n,
    changes,
    total: local.length,
    same: local.length === remote.length && changes.length === 0
  };
}
