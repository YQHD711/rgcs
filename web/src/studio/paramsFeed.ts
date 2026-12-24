/**
 * 参数通道的客户端状态（proto/params.md）。
 *
 * 三条硬约束：
 *   1. **搜索在服务端做**（§3 规则 5）：5855 条元数据 2.42 MB，下载全量再本地过滤在 iPad 上是明显负担。
 *      所以本地只保留"服务端已经给过的那部分"，搜索时替换列表。
 *   2. **total 未知时是 0**（§2 的 total 语义）：不要把 pdef 的 5855 当成总数，
 *      否则会先显示 0/5855 再跳成 0/1370。
 *   3. **值边收边更新**（7 帧）：不要等 7 帧齐了再刷，每帧到了就更新对应行。
 *
 * 这个模块同样是"普通对象 + 面板自己轮询"，不走 Svelte 响应式 —— 5855 条灌进来时
 * 逐个字段触发响应式更新是没必要的开销。
 */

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
const tr = (key: MessageKey, params?: Record<string, string | number>): string =>
  translate(runtimeLocale(), key, params);
import {
  type ControlFrame,
  type ParamsAckFrame,
  type ParamMetaItem,
  type ParamsCoverageFrame,
  type ParamsMetaFrame,
  type ParamsProgressFrame,
  type ParamsValuesFrame
} from '../lib/decode.ts';
// 参数元数据的中文化（术语表 + 枚举词典）。在入口做一次，面板里拿到的就是中文。
import { localizeMeta } from '../lib/i18n/localize.ts';

export interface ParamEntry {
  mavType?: number;
  name: string;
  /** 元数据可能为空（§3 规则 1：没有元数据的参数也必须列出） */
  meta: ParamMetaItem | null;
  /** 当前值；没收到就是 null */
  value: number | null;
  /** 一级分组（参数名第一段，去掉实例号） */
  group: string;
  /** 二级分组（前两段，如 ATC_RAT）；只有一段时与 group 相同 */
  sub: string;
}

export const paramsState = {
  stage: 'idle' as 'idle' | 'fetching' | 'retrying' | 'done',
  /** 已拉到的参数值条数 */
  received: 0,
  /** 飞控报告的参数总数；**未知时 0** */
  total: 0,
  /** 元数据分页进度 */
  metaPages: 0,
  metaPageCount: 0,
  /** 值分帧进度 */
  valuesChunks: 0,
  valuesChunkCount: 0,
  /** 时间戳（performance.now），用于算"首屏可交互""搜索耗时" */
  requestAt: 0,
  firstMetaAt: 0,
  lastMetaAt: 0,
  firstValuesAt: 0,
  searchStartedAt: 0,
  searchDoneAt: 0,
  /** 最近一次服务端搜索返回的总页数（每页 ≤ limit） */
  searchPages: 0,
  searchQuery: '',
  lastError: '',
  /**
   * 服务端算的 pdef 匹配度（`params.coverage`）；`null` = 还没收到过。
   *
   * 为什么不在这里自己算：覆盖率要两个分母（飞控实际参数条数、pdef 条数），
   * 而客户端只有服务端**给过的那部分**元数据（`params.list` 分页）与值。
   * 服务端手上同时有完整索引和值快照，由它算才是权威口径。
   * 参数还没拉到时服务端会发 0/0，那时面板回落到本地统计（见 ParamsPanel 的 coverageOf）。
   */
  coverage: null as ParamsCoverageFrame | null,
  /**
   * 当前在用的参数元数据来源（`params.meta-source`）。`null` = 还没收到。
   *
   * 界面用它显示「这份元数据是哪来的、哪个版本、多少条」——
   * 用户看到参数没有人类名时，第一反应是「功能坏了」，
   * 有这个才知道其实是「我该更新哪份文件」。
   */
  metaSource: null as { label: string; version: string; count: number; path: string } | null
};

const byName = new Map<string, ParamEntry>();
/** 全量列表（params.list 累积 30 页） */
let allRows: ParamEntry[] = [];

/**
 * **按飞控实际参数**建的行（顺序来自 `params.values` 的到达顺序）。
 *
 * ## 为什么需要第二份
 *
 * `allRows` 是由 `params.meta`（pdef 元数据分页）填的。
 * 而 `data/apm.pdef.xml` 是 **ArduPilot 的参数定义**——接 PX4 时，
 * `allRows` 里是 4691 条 ArduPilot 参数名，PX4 一条都不认识，
 * 面板上就是**一屏「—」和一堆根本不存在的参数**（实测覆盖率 4%）。
 *
 * PX4 没有 pdef，所以它的行只能来自 `params.values`。
 * 两个固件用不同的行集：ArduPilot 用 pdef（更全，含默认值/范围/枚举），
 * PX4 用飞控实际报上来的。
 */
let valueRows: ParamEntry[] = [];
export function reportedParameterNames(): string[] {
  return valueRows.filter((row) => row.value !== null).map((row) => row.name);
}
/** 搜索结果（替换式） */
let searchRows: ParamEntry[] = [];
let mode: 'all' | 'search' = 'all';
let searchActive = false;
/**
 * 全量参数表（params.list）的接收状态，供「收藏视图」判断能否安全地按完整表过滤。
 *
 * 为什么需要：默认的 currentRows() 在搜索激活时只给 searchRows，分页接收中也可能
 * 只有前几页；收藏要显示**所有**收藏参数，不能拿这些半成品当全集。
 * listFacetSeen 表示本次 list 流已经收到过实质帧（meta/values/coverage），
 * 避免把请求前残留的 progress 帧误判为「已结束」。
 */
let listSyncing = false;
let listReady = false;
let listFacetSeen = false;

function stripIndex(s: string): string {
  // 去掉尾部实例号（RC1→RC、BATT2→BATT、INS3→INS，PITFALLS D3）
  const t = s.replace(/\d+$/, '');
  return t === '' ? s : t;
}

/** 一级分组：第一段（ATC / MOT / PILOT ...） */
export function groupOf(name: string): string {
  const i = name.indexOf('_');
  const g = stripIndex(i > 0 ? name.slice(0, i) : name.slice(0, 3));
  return g === '' ? 'OTHER' : g;
}

/**
 * 二级分组：前两段（ATC_RAT / ATC_ANG / BATT_ARM ...）。
 * 只有一段时退回一级分组名，这样树里不会出现"父节点是它自己"。
 *
 * 为什么按第二段而不是别的规则：参数名的命名约定是
 * `<子系统>_<子模块>_<量>`，第三段起才是具体量的名字，再细分会切得太碎。
 */
export function subGroupOf(name: string): string {
  const parts = name.split('_');
  if (parts.length < 2) return groupOf(name);
  const a = stripIndex(parts[0]!);
  const b = stripIndex(parts[1]!);
  return a + '_' + b;
}

function upsert(name: string, meta?: ParamMetaItem): ParamEntry {
  let e = byName.get(name);
  if (e === undefined) {
    e = { name, meta: null, value: null, group: groupOf(name), sub: subGroupOf(name) };
    byName.set(name, e);
  }
  // 本地化在**入口**做一次（39 个面板都从这里取元数据）：
  // 漏在渲染处做，就一定会漏掉某一个面板，那一处就还是英文。
  if (meta !== undefined && e.meta === null) e.meta = localizeMeta(meta);
  return e;
}

/** 某个参数当前的值（没收到返回 null） */
export function getParamValue(name: string): number | null {
  return byName.get(name)?.value ?? null;
}

/** 某个参数的元数据（pdef 来的范围/步进/枚举/位掩码） */
export function getParamMeta(name: string): ParamMetaItem | null {
  return byName.get(name)?.meta ?? null;
}

/**
 * 当前生效的元数据是不是 PX4 那份。
 *
 * 不用 `isPx4Now()`：参数通道自己就知道（`params.meta-source` 帧是服务端按固件选的），
 * 而那个帧比 `vehicle.info` 更可靠——它就是由固件决定的。
 */
function metaSourceIsPx4(): boolean {
  const s = paramsState.metaSource;
  return s !== null && s.label.includes('PX4');
}

/** 当前固件对应的全量行集（忽略服务端搜索结果；返回内部数组引用，调用方只读）。 */
function baseRows(): ParamEntry[] {
  //
  // PX4：pdef 是别人的表，只用飞控实际报上来的那批参数。
  // 判据用「pdef 的行里有多少是有值的」——PX4 下这个比例极低（实测 4%），
  // 而 ArduPilot 下大多数参数都有值。不用 `isPx4Now()` 是为了让这一段
  // 不依赖 UI 层的固件探测（参数通道自己就知道这件事）。
  if (valueRows.length > 0) {
    //
    // **PX4：行集永远以飞控实际参数为准。**
    //
    // 元数据文件里有的参数不一定在这台飞控上——`data/px4-parameters.xml` 是**全机型**的
    // （实测 2038 条），而飞控只报 1200 条（ADSB_* 那些机型没装就没有）。
    // 用元数据那份当行集，会得到一屏「值 = —」的参数，用户改了飞控根本不认。
    //
    // ArduPilot 反过来：pdef 的 4691 条里飞控只有一半多，但我们**故意**保留全量，
    // 理由是要让用户看见「pdef 有、飞控没有」的陈旧参数（面板上有单独的覆盖率提示）。
    // 两个固件的取舍不同，所以这里按「当前元数据源是不是 PX4」分叉。
    if (metaSourceIsPx4() && valueRows.length > 0) return valueRows;
    let withVal = 0;
    for (const r of allRows) if (r.value !== null) withVal++;
    // pdef 的行里不到 20% 有值 -> 这份 pdef 与当前固件不是一套，改用飞控行集
    if (allRows.length > 0 && withVal / allRows.length < 0.2) {
      //
      // **顺手清掉这 48 个碰巧重名参数上的 ArduPilot 元数据。**
      //
      // 实测 PX4 的 1200 个参数里有 48 个名字与 ArduPilot 相同（`ARMING_CHECK`、
      // `BAT1_*` 这类）。套上 ArduPilot 的人类名/范围/枚举会给出**语义错误**的提示，
      // 比「没有元数据」更糟——用户会按错的范围去改值。
      for (const r of valueRows) r.meta = null;
      return valueRows;
    }
  }
  if (allRows.length === 0 && valueRows.length > 0) return valueRows;
  return allRows;
}

/**
 * 面板读这个（返回的是内部数组引用，调用方只读）。
 * 普通视图：搜索激活时是搜索结果；否则是当前固件行集。
 */
export function currentRows(): ParamEntry[] {
  if (searchActive) return searchRows;
  return baseRows();
}

/**
 * 忽略搜索替换的当前固件全量行集（收藏视图专用）。
 * 只有 isBaseTableReady() 为 true 时它才是完整快照；加载中调用只会得到已到达的部分。
 */
export function fullTableRows(): ParamEntry[] {
  return baseRows();
}

/** 最近一次 params.list 的全量流是否已经收完（元数据分页与值分块都已到齐）。 */
export function isBaseTableReady(): boolean {
  return listReady;
}

/** 是否正在等待 params.list 的全量流（面板据此避免重复发起拉取）。 */
export function isListSyncing(): boolean {
  return listSyncing;
}

export function isSearchActive(): boolean {
  return searchActive;
}

export function clearSearch(): void {
  searchActive = false;
  searchRows = [];
  paramsState.searchQuery = '';
  // 搜索态清掉后，后续 params.meta 帧应回到全量表的接收分支（否则会被误追加进 searchRows）
  mode = 'all';
}

export function ingestProgress(frame: ParamsProgressFrame): void {
  paramsState.stage = frame.stage;
  paramsState.received = frame.received;
  // total 未知时服务端给 0，这里原样保留（不要用 meta 条数去补）
  paramsState.total = frame.total;
  settleList();
  refreshCompletedValues();
}

let completedRefreshCount = 0;

function refreshCompletedValues(): void {
  const count = paramsState.received;
  if (
    !source ||
    acquireCount === 0 ||
    listSyncing ||
    paramsState.stage !== 'done' ||
    count <= valueRows.length ||
    count === completedRefreshCount
  )
    return;
  completedRefreshCount = count;
  requestList();
}

/**
 * 全量流收尾判定：服务端 stream_list 的顺序是 progress → meta 分页 → values 分块 →
 * coverage → meta-source → 最后一条 progress。看到过实质帧且分页/分块计数到齐，
 * 在收到 progress（最后一帧）时即可确认整份快照已经入账。
 */
function settleList(): void {
  if (!listSyncing || !listFacetSeen) return;
  if (paramsState.metaPages < paramsState.metaPageCount) return;
  if (paramsState.valuesChunks < paramsState.valuesChunkCount) return;
  listSyncing = false;
  listReady = true;
}

export function ingestMeta(frame: ParamsMetaFrame): void {
  //
  // **PX4 时整帧丢弃**：`params.meta` 来自 `data/apm.pdef.xml`（ArduPilot 的定义）。
  // 实测 PX4 的 1200 个参数里有 48 个**名字碰巧与 ArduPilot 相同**
  // （`ARMING_CHECK`、`BAT1_*` 这类），套上 ArduPilot 的人类名/范围/枚举
  // 会给出**语义错误**的提示——比「没有元数据」更糟。
  //
  // 丢弃后行集完全来自 `params.values`（见 `currentRows`），
  // 说明列显示「（无 PX4 元数据）」——这是实话。
  //
  // 注意：这里**没有**用 `isPx4Now()` 提前丢弃。
  // 时序不可靠——`params.meta` 往往比 `vehicle.info` 先到，那时固件号还是 0，
  // 判不出来。真正的过滤放在 `currentRows()` 里（它每次都知道该用哪份行集）。
  const t = performance.now();
  if (mode === 'search') {
    if (frame.page === 0) {
      searchRows = [];
      paramsState.searchDoneAt = t;
    }
    for (const item of frame.items) searchRows.push(upsert(item.name, item));
    paramsState.searchPages = frame.pages;
    return;
  }

  if (paramsState.firstMetaAt === 0) paramsState.firstMetaAt = t;
  listFacetSeen = true;
  paramsState.lastMetaAt = t;
  paramsState.metaPages = Math.max(paramsState.metaPages, frame.page + 1);
  paramsState.metaPageCount = frame.pages;
  const start = frame.page * 200;
  for (let i = 0; i < frame.items.length; i++) {
    const item = frame.items[i]!;
    const entry = upsert(item.name, item);
    // 按页内位置放，页可能乱序到达但 page 是权威
    allRows[start + i] = entry;
  }
  // 去掉空洞（页乱序时可能出现）
  if (allRows.length > 0 && allRows.some((x) => x === undefined)) {
    allRows = allRows.filter((x) => x !== undefined);
  }
}

export function ingestValues(frame: ParamsValuesFrame): void {
  const t = performance.now();
  listFacetSeen = true;
  if (paramsState.firstValuesAt === 0) paramsState.firstValuesAt = t;
  paramsState.valuesChunks = Math.max(paramsState.valuesChunks, frame.chunk + 1);
  paramsState.valuesChunkCount = frame.chunks;
  for (const item of frame.items) {
    const entry = upsert(item.name);
    entry.value = item.value;
    entry.mavType = item.type;
    // 按飞控顺序记一份（用于 PX4 的行集；ArduPilot 仍走 pdef 那份）
    if (!valueRows.includes(entry)) valueRows.push(entry);
  }
}

export function ingestCoverage(frame: ParamsCoverageFrame): void {
  listFacetSeen = true;
  paramsState.coverage = frame;
}

/**
 * 元数据更新的状态。
 *
 * `phase`:
 *   idle     没在下
 *   running  下载中（服务端在跑 ureq，几 MB 可能要十几秒）
 *   done     成功（**要重启 gcsd 才生效**——元数据启动时加载一次）
 *   failed   失败（错误原文照搬给用户）
 */
export const metaUpdateState = {
  phase: 'idle' as 'idle' | 'running' | 'done' | 'failed',
  label: '',
  /** 成功时的字节日志与参数条数 */
  bytes: 0,
  count: 0,
  version: '',
  backup: null as string | null,
  error: ''
};

function ingestMetaUpdated(frame: {
  ok: boolean;
  label: string;
  bytes?: number;
  count?: number;
  version?: string;
  backup?: string | null;
  error?: string;
}): void {
  metaUpdateState.label = frame.label;
  if (frame.ok) {
    metaUpdateState.phase = 'done';
    metaUpdateState.bytes = frame.bytes ?? 0;
    metaUpdateState.count = frame.count ?? 0;
    metaUpdateState.version = frame.version ?? '';
    metaUpdateState.backup = frame.backup ?? null;
  } else {
    metaUpdateState.phase = 'failed';
    metaUpdateState.error = frame.error ?? tr('full.full-studio.paramsFeed.unknownError');
  }
}

/** 请求更新某一份元数据（`which` = px4 / ardupilot） */
export function requestMetaUpdate(which: 'px4' | 'ardupilot'): void {
  if (metaUpdateState.phase === 'running') return;
  metaUpdateState.phase = 'running';
  metaUpdateState.label = which === 'px4' ? 'PX4 parameters.xml' : 'ArduPilot pdef';
  metaUpdateState.error = '';
  //
  // 与 `requestList` 一样走 `source`：参数通道的发送端由 App 在 `setSource` 里注入，
  // 面板自己拿不到 WebSocket。
  source?.sendRaw(JSON.stringify({ type: 'params.meta-update', which }));
}

/// 当前在用的参数元数据来源（`params.meta-source` 帧）
export function ingestMetaSource(frame: { label: string; version: string; count: number; path: string }): void {
  paramsState.metaSource = frame;
}

export function noteParamsError(code: string, message: string): void {
  if (awaiting && (code === 'busy' || code === 'not_writable')) cancelParameterWrites(message || code);
  paramsState.lastError = code + (message ? ': ' + message : '');
}

// ---------------------------------------------------------------------------
// 写入（阶段 2）
// ---------------------------------------------------------------------------

export type WritePhase = 'idle' | 'sending' | 'done' | 'failed';

export interface WriteState {
  phase: WritePhase;
  /** 服务端回的值（done 时是**飞控回的值**，可能与写入值不同：飞控会按 Range/Increment 取整） */
  value: number | null;
  error: string;
  /** 往返耗时（ms） */
  elapsedMs: number;
  status?: ParamsAckFrame['status'];
}

/** 每个参数的最近一次写入状态（key = 参数名） */
const writes = new Map<string, WriteState>();
const requestedValues = new Map<string, number>();
export const writeHistory: { time: string; name: string; before: number | null; after: number | null; ok: boolean }[] =
  [];
let awaiting: string | null = null;
let writeTimer: ReturnType<typeof setTimeout> | undefined;
export let parameterSession = 0;

export function endParameterSession(): void {
  parameterSession++;
  completedRefreshCount = 0;
  listSyncing = false;
  writeHistory.length = 0;
  cancelParameterWrites();
  requestedValues.clear();
  paramsState.stage = 'idle';
  paramsState.received = 0;
  paramsState.total = 0;
  valueRows = [];
  for (const entry of byName.values()) entry.value = null;
  listReady = false;
}

export function cancelParameterWrites(error = tr('full.full-studio.paramsFeed.linkDisconnectedResultUnknown')): void {
  clearTimeout(writeTimer);
  const name = awaiting;
  awaiting = null;
  inFlightById.clear();
  if (name) {
    writes.set(name, { phase: 'failed', value: null, error, elapsedMs: 0 });
    notifyWrite(name, false, error);
  }
}
/** id → { name, sentAt }：queued 帧带回服务端分配的 id，后续按 id 匹配 */
const inFlightById = new Map<number, { name: string; sentAt: number }>();

export function writeStateOf(name: string): WriteState | undefined {
  return writes.get(name);
}

export function pendingParamValue(name: string): number | undefined {
  return requestedValues.get(name);
}

export function isWriteBusy(): boolean {
  return awaiting !== null || inFlightById.size > 0;
}

let paramsTransport: ((text: string) => boolean) | null = null;

export function setParamsTransport(fn: ((text: string) => boolean) | null): void {
  paramsTransport = fn;
}

/**
 * 提交一次写入。**串行**：服务端一次只处理一条（proto/params.md §6 / PITFALLS A3），
 * 上一条没回执时新请求会被服务端直接 failed，所以前端先挡一道并给一句人话。
 */
export function submitWrite(name: string, value: number): boolean {
  if (!isWriteBusy()) requestedValues.set(name, value);
  return submitParamRequest(name, value);
}

export function rereadParam(name: string): boolean {
  return submitParamRequest(name);
}

function submitParamRequest(name: string, value?: number): boolean {
  if (paramsTransport === null) {
    writes.set(name, {
      phase: 'failed',
      value: null,
      get error() {
        return tr('full.full-studio.paramsFeed.noConnectionAvailable');
      },
      elapsedMs: 0
    });
    return false;
  }
  if (isWriteBusy()) {
    writes.set(name, {
      phase: 'failed',
      value: null,
      get error() {
        return tr('full.full-studio.paramsFeed.thePreviousWriteHasNot');
      },
      elapsedMs: 0
    });
    return false;
  }
  writes.set(name, { phase: 'sending', value: null, error: '', elapsedMs: 0 });
  awaiting = name;
  const ok = paramsTransport(JSON.stringify({ type: value === undefined ? 'params.read' : 'params.set', name, value }));
  if (ok) {
    writeTimer = setTimeout(
      () => cancelParameterWrites(tr('full.full-studio.paramsFeed.writeAcknowledgementTimedOutResult')),
      15000
    );
  } else {
    awaiting = null;
    writes.set(name, {
      phase: 'failed',
      value: null,
      get error() {
        return tr('full.full-studio.paramsFeed.failedToSendControlFrame');
      },
      elapsedMs: 0
    });
  }
  return ok;
}

/** params.ack 的入口 */
export function ingestAck(frame: ParamsAckFrame): void {
  const now = performance.now();
  if (frame.status === 'queued') {
    if (frame.name !== awaiting || inFlightById.size) return;
    inFlightById.set(frame.id, { name: frame.name, sentAt: now });
    writes.set(frame.name, { phase: 'sending', status: 'queued', value: null, error: '', elapsedMs: 0 });
    return;
  }

  const info = inFlightById.get(frame.id);
  // queued 只发给请求者，后续广播还会包含其他客户端的写入。
  if (!info || info.name !== frame.name) {
    if (!awaiting && frame.status === 'done' && Number.isFinite(frame.value)) {
      const other = byName.get(frame.name);
      if (other) other.value = frame.value;
    }
    return;
  }
  const name = info.name;
  if (frame.status === 'pending') {
    writes.set(name, { phase: 'sending', status: 'pending', value: null, error: '', elapsedMs: 0 });
    return;
  }

  if (awaiting === name) {
    clearTimeout(writeTimer);
    awaiting = null;
    if (frame.status !== 'read')
      writeHistory.unshift({
        time: new Date().toLocaleTimeString(),
        name,
        before: getParamValue(name),
        after: Number.isFinite(frame.value) ? frame.value : null,
        ok: frame.status === 'done'
      });
    if (writeHistory.length > 100) writeHistory.pop();
  }
  const elapsed = Math.round(now - info.sentAt);
  if (frame.status === 'done' || frame.status === 'read') {
    writes.set(name, {
      phase: 'done',
      status: frame.status,
      value: Number.isFinite(frame.value) ? frame.value : null,
      error: '',
      elapsedMs: elapsed
    });
    // 写成功后把本地视图同步成飞控回的值（那才是真相）
    if (Number.isFinite(frame.value)) {
      const entry = byName.get(name);
      if (entry !== undefined) entry.value = frame.value;
    }
    // **先清在途表再通知**：串行队列是靠 onWriteSettled 推下一条的，
    // 如果先通知，订阅者里立刻 submitWrite 会看到 inFlightById 还有这一条，
    // 被自己的串行检查挡掉（实测 10 条里 4 条"提交失败"）。
    inFlightById.delete(frame.id);
    if (frame.status === 'done') {
      requestedValues.delete(name);
      notifyWrite(name, true, '');
    }
  } else {
    if (frame.status === 'mismatch' && Number.isFinite(frame.value)) {
      const entry = byName.get(name);
      if (entry) entry.value = frame.value;
    }
    writes.set(name, {
      phase: 'failed',
      status: frame.status,
      value: frame.status === 'mismatch' ? frame.value : null,
      error: frame.error ?? tr('full.full-studio.paramsFeed.writeFailedTheServerGave'),
      elapsedMs: elapsed
    });
  }
  if (frame.status === 'failed' || frame.status === 'mismatch' || frame.status === 'timeout') {
    inFlightById.delete(frame.id);
    notifyWrite(name, false, frame.error ?? tr('full.full-studio.paramsFeed.writeFailed'));
  }
}

/** 每条写入落定（done/failed）时通知订阅者——批量导入要用它做串行排队 */
type WriteListener = (name: string, ok: boolean, error: string) => void;
const writeListeners: WriteListener[] = [];

export function onWriteSettled(fn: WriteListener): () => void {
  writeListeners.push(fn);
  return () => {
    const i = writeListeners.indexOf(fn);
    if (i >= 0) writeListeners.splice(i, 1);
  };
}

function notifyWrite(name: string, ok: boolean, error: string): void {
  for (const fn of writeListeners) fn(name, ok, error);
}

export function clearWriteState(name: string): void {
  writes.delete(name);
}

/** 所有已知参数（有值的）——参数备份用 */
export function allKnownValues() {
  const out: { name: string; value: number; type: number }[] = [];
  for (const e of valueRows) {
    if (e.value !== null) out.push({ name: e.name, value: e.value, type: e.mavType ?? 0 });
  }
  out.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  return out;
}

/** 统一的入口：控制帧与参数状态机之间只走这一条解析路径 */
export function ingestParamsFrame(frame: ControlFrame): boolean {
  switch (frame.type) {
    case 'params.progress':
      ingestProgress(frame);
      return true;
    case 'params.meta':
      ingestMeta(frame);
      return true;
    case 'params.values':
      ingestValues(frame);
      return true;
    case 'params.coverage':
      ingestCoverage(frame);
      return true;
    case 'params.meta-source':
      ingestMetaSource(frame);
      return true;
    case 'params.meta-updated':
      ingestMetaUpdated(frame);
      return true;
    case 'params.error':
      noteParamsError(frame.code, frame.message);
      if (awaiting && !inFlightById.size && ['busy', 'not_writable'].includes(frame.code))
        cancelParameterWrites(frame.message);
      return true;
    case 'params.ack':
      ingestAck(frame);
      return true;
    default:
      return false;
  }
}

// ---------------------------------------------------------------------------
// 传输：面板只表达"我要什么"，怎么发出去由 source 决定
// ---------------------------------------------------------------------------

export interface ParamsSource {
  requestList(): void;
  search(q: string, limit: number): void;
  ///
  /// 发一条原始 JSON 帧。
  ///
  /// 给 `params.meta-update` 这类**非查询**指令用——它们不改变面板的数据视图，
  /// 只是请求服务端做一个动作（下载元数据）。为它单开一个方法不值得，
  /// 但也不能让面板自己拿 WebSocket。
  sendRaw(json: string): void;
  stop(): void;
}

let source: ParamsSource | null = null;
let acquireCount = 0;

export function setParamsSource(src: ParamsSource | null): void {
  source = src;
  // 面板的 onMount 比 App 的 onMount 早（Svelte 子先于父），
  // 所以 acquireParams() 里那次 requestList() 往往发生在 source 还没设好之前。
  // 这里补一次：已经有面板在等数据、而且还没拉到任何东西，就立刻发起。
  if (src !== null && acquireCount > 0 && allRows.length === 0) requestList();
}

export function requestList(): void {
  mode = 'all';
  searchActive = false;
  searchRows = [];
  allRows = [];
  valueRows = [];
  // 旧快照立即作废；收藏视图要等这一次全量流真正收完再过滤
  listReady = false;
  listFacetSeen = false;
  listSyncing = true;
  paramsState.requestAt = performance.now();
  paramsState.firstMetaAt = 0;
  paramsState.lastMetaAt = 0;
  paramsState.firstValuesAt = 0;
  paramsState.metaPages = 0;
  paramsState.metaPageCount = 0;
  paramsState.valuesChunks = 0;
  paramsState.valuesChunkCount = 0;
  // 重新拉取时旧覆盖率作废：参数表可能已经换了（换飞控 / 固件升级后的重连）
  paramsState.coverage = null;
  source?.requestList();
}

export function requestSearch(q: string, limit = 200): void {
  const query = q.trim();
  if (query === '') {
    clearSearch();
    return;
  }
  mode = 'search';
  searchActive = true;
  searchRows = [];
  paramsState.searchQuery = query;
  paramsState.searchStartedAt = performance.now();
  paramsState.searchDoneAt = 0;
  source?.search(query, limit);
}

/**
 * 链路刚就绪时补一次拉取。
 *
 * 为什么需要：面板的 onMount 往往早于 WebSocket 变成 OPEN，
 * 那一次 `requestList()` 会被 `sendControl` 静默丢掉（它只在 OPEN 时发），
 * 而引用计数决定了**不会自动重试** —— 结果就是参数面板永远停在 0/0，
 * 且界面上看不出任何错误（实测：面板显示"正在拉取参数…"但一条请求都没发出）。
 */
export function onLinkReady(): void {
  if (acquireCount === 0) return;
  // 有元数据、但**一条值都没有** → 也要重拉。
  //
  // 场景：飞控重启（刷固件、进 bootloader 再回来）后元数据列表还在缓存里，
  // 于是 allRows 非空、原条件不成立，PARAM_REQUEST_LIST 一次都没再发出去 ——
  // 表现就是「行 2918（有值 0）」：列表整整齐齐，值全是空的。
  // 值只能靠重新请求才会回来，所以判据要看「有没有值」，不是「有没有行」。
  const hasAnyValue = valueRows.length > 0;
  if (allRows.length === 0 || !hasAnyValue) requestList();
}

let lastAutopilot = -1;

/** 换飞控 / 重连时清掉判定，让下一次 `noteAutopilot` 一定重拉 */
export function resetAutopilot(): void {
  lastAutopilot = -1;
}

/**
 * 固件身份确定/变化时重拉参数列表。
 *
 * 为什么必须重拉：gcsd 的元数据源是**跟着 autopilot 切换**的
 * （`params::ParamsHandle::set_autopilot`：12=PX4 → px4-parameters.xml，
 * 其它 → apm.pdef.xml）。但连接刚建立时心跳还没到，服务端按默认的 ArduPilot 回列表；
 * 心跳到了之后服务端换了源，**前端却不会自己知道** ——
 * 表现就是「明明连的是 PX4，参数面板里全是 ArduPilot 的参数名，值一条都对不上」。
 */
export function noteAutopilot(autopilot: number): void {
  if (autopilot === lastAutopilot) return;
  const first = lastAutopilot === -1;
  lastAutopilot = autopilot;
  // 首次判定也要重拉：第一条列表几乎一定是按默认源拿的
  if (first || acquireCount > 0) requestList();
}

/** 引用计数：第一块参数面板挂载时拉一次全量，最后一块卸载时不管（服务端没有退订语义） */
export function acquireParams(): () => void {
  acquireCount++;
  if (acquireCount === 1) {
    if (!listSyncing && !listReady) requestList();
    else refreshCompletedValues();
  }
  let released = false;
  return () => {
    if (released) return;
    released = true;
    acquireCount--;
  };
}

// ---------------------------------------------------------------------------
// 展示辅助
// ---------------------------------------------------------------------------

/**
 * f32 的**最短往返十进制表示**。
 *
 * 参数值在链路上是 float32：把 0.135 存进飞控，读回来是 0.13500000536441803。
 * 直接 `String(v)` 塞进编辑框，用户看到的就是一串「魔法数字」—— 而 Mission Planner
 * 和 QGC 都显示 0.135。
 *
 * JS 没有内置的 f32 最短表示，这里按「从 1 位到 9 位有效数字，取第一个能往返回
 * 同一个 f32 的」来找。9 位是 f32 十进制往返的理论上限，一定能命中。
 */
export function shortestF32(v: number): string {
  const target = Math.fround(v);
  if (!Number.isFinite(target)) return String(target);
  for (let p = 1; p <= 9; p++) {
    const s = target.toPrecision(p);
    if (Math.fround(Number(s)) === target) {
      // toPrecision 可能给 "1.35e-1"；Number() 认它，再 String 就是最短的普通写法
      return String(Number(s));
    }
  }
  return String(target);
}

/** 值 → 显示文本。枚举类参数优先显示 text（pdef 的 values[]） */
export function formatValue(entry: ParamEntry): string {
  if (entry.value === null) return '—';
  const v = entry.value;
  const meta = entry.meta;
  if (meta !== null && meta.values !== undefined) {
    for (const opt of meta.values) {
      if (Math.abs(opt.value - v) < 1e-9) return opt.text;
    }
  }
  if (entry.mavType != null && entry.mavType >= 1 && entry.mavType <= 8) return String(v);
  // **一律用 f32 的最短往返**，不再按 increment 做 toFixed。
  //
  // 踩过：ATC_RAT_PIT_D 的真实值是 0.0036，increment=0.001 → toFixed(3) 显示 0.004，
  // 而点开编辑框又显示 0.0036 —— 同一行两个数，用户不知道该信哪个。
  // increment 表达的是「这个参数的有效精度」，不是「要四舍五入到几位」：
  // 真实值本来就只有 0.0036 那么多信息，四舍五入反而凭空造了 0.0004 的误差。
  //
  // shortestF32 给的正是「最短且能无损往返」的写法：0.0036 → "0.0036"、
  // 20 → "20"、0.5 → "0.5"、0.100000001490116 → "0.1"。列表与编辑框从此一致。
  return shortestF32(v);
}
