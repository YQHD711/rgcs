/**
 * 日志分析通道（proto/log.md）。
 *
 * 数据源是**文件**，不是飞控：所以回放模式下同样可用（§3 规则 5）。
 *
 * 三条实现要点：
 *   1. **一次只缓存一个日志**（§3 规则 2）：打开新文件会替换旧的，这是设计不是缺陷。
 *   2. **服务端已按像素列 min/max 抽稀**（§3 规则 4），拿到的就是 downsampled 之后的点；
 *      绘制端不用再抽稀，只需按像素列聚合（否则 2000 点压在 300 px 上会糊成一团）。
 *   3. truncated_tail 是**正常现象**（末尾掉电截断，PITFALLS A8），UI 要明说，不能当错误报警。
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
  encodeLogAnalysis,
  encodeLogClose,
  encodeLogList,
  encodeLogOpen,
  encodeLogParams,
  encodeLogRemoteCancel,
  encodeLogRemoteDownload,
  encodeLogRemoteErase,
  encodeLogRemoteList,
  encodeLogSeries,
  encodeLogTrack,
  parseControlFrame,
  type ControlFrame,
  type LogAnalysisFrame,
  type LogCleanedFrame,
  type LogDeletedFrame,
  type LogFileInfo,
  type LogMessageInfo,
  type LogOpenedFrame,
  type LogParamHistory,
  type LogRemoteEntry,
  type LogMeasureFrame,
  type LogSeriesFrame,
  type LogTrackFrame
  // 显式 .ts 扩展名：这个模块要能被 node 直接 import（验收脚本用 node 驱动它），
  // 而 node 的 ESM 解析不支持省略扩展名。tsconfig 已开 allowImportingTsExtensions。
} from '../lib/decode.ts';

/** 一条已解析的曲线：时间戳（微秒）+ 值 */
export interface LogSeries {
  field: string;
  t: Float64Array;
  v: Float32Array;
  count: number;
  min: number;
  max: number;
}

/**
 * 分析结果。去掉帧上的 `type` 字段：状态里的对象是**数据**不是帧，
 * 留着一个恒等于 log.analysis.data 的字段只会让人以为还能用它做收窄。
 */
export type LogAnalysis = Omit<LogAnalysisFrame, 'type'>;

/**
 * 图上的一组曲线：一个消息 + 它被选中的字段。
 *
 * 为什么要有"组"而不是一个 (msg, fields)：日志排查经常要把**不同消息**放在同一张图里
 * 对齐看（姿态 vs 期望姿态、电流 vs 油门、GPS 高度 vs 气压高度）。只允许一个消息时，
 * 用户只能开两个面板对着看，时间轴还要自己找。
 */
export interface SeriesGroup {
  msg: string;
  fields: string[];
}

/** 组 + 它已经拿到的数据（数据是前端缓存的：删掉别的组不需要重新请求） */
export interface SeriesGroupState extends SeriesGroup {
  series: LogSeries[];
  /** 还在等服务端回数据 */
  loading: boolean;
}

/** 最多几组 / 最多几条曲线。曲线颜色只有 6 个，再多就会重色、分不清谁是谁。 */
const MAX_GROUPS = 3;
const MAX_CURVES = 6;

/** 刷新页面后恢复现场用的键 */
const STORE_KEY = 'rgcs.log.view.v1';

/** 一次机载下载的进度（proto/log.md §2 log.download.progress） */
export interface LogDownloadState {
  /** -1 = 还没下过任何一份 */
  id: number;
  received: number;
  total: number;
  /** starting / running / done / error / cancelled，空串 = 没在下载 */
  state: string;
  /** done 时的落盘文件名 */
  name: string;
  /** error 时的原因；其余状态为空串是正常的，不是缺字段 */
  message: string;
}

/**
 * QGroundControl/Logs 目录里的一条日志（候选扩展名仍为小写 `.ulg` / `.bin`）。
 * mtime 为毫秒时间戳（与 log.files 的秒不同）；`kind` 由服务端按**文件内容魔数**嗅探
 * （`dataflash` / `ulog` / `tlog` / `mcap` / `unknown`；缺省空串），扩展名只作候选、
 * 不决定固件分类/徽标；打开后的 `log.opened.kind`/`autopilot` 同样是魔数解析结果。
 */
export interface QgcLogEntry {
  name: string;
  size: number;
  mtime: number;
  kind: string;
}

/**
 * QGC Logs 只读接入状态（log.qgc.list / log.qgc.open）。
 *
 * - loading：列表请求或只读打开在途；loaded：至少成功收到过一次列表响应；
 * - available：服务端能否读到 QGroundControl/Logs；entries 同时含 `.ulg` 与 `.bin`，
 *   每条带 `kind`（按内容魔数嗅探），按 mtime 降序（服务端排好，上限 500）；
 * - error：QGC 请求失败原因（code：message）或无连接提示；成功列表/打开会清掉。
 */
export interface QgcLogState {
  loading: boolean;
  loaded: boolean;
  available: boolean;
  directory: string;
  entries: QgcLogEntry[];
  error: string;
}

export const logState = {
  openedRevision: 0,
  /** 上一次删除成功的条数（给 UI 一句「已删除 N 个」的反馈） */
  lastDeleted: 0,
  /** 最近一次重命名成功结果（`旧名 → 新名`）；空串 = 本次会话还没重命名过 */
  renamed: '',
  /**
   * 按保留天数清理的状态。`dry_run` 用来在确认弹层里先列出候选，
   * 避免「点一下直接删」——删除不可逆，先看清要删什么。
   */
  clean: {
    days: 30,
    dryRun: false,
    /** 已发出、正在等应答的请求上下文；null = 当前没有等待中的清理/预览请求 */
    requestedDays: null as number | null,
    requestedDryRun: false,
    candidates: [] as { name: string; size: number; mtime: number; reason?: string }[],
    removed: 0,
    freed: 0,
    /** 清理/预览回包里的失败明细（部分失败不能报成全部成功） */
    failed: [] as { name: string; reason: string }[],
    loading: false,
    error: ''
  },
  /** 通道是否可用（有连接即可；日志分析不需要飞控） */
  available: false,
  files: [] as LogFileInfo[],
  path: '',
  /** 日志格式（proto/log.md §0），由魔数识别，**不是**扩展名；空串 = 还没打开过 */
  kind: '' as LogOpenedFrame['kind'] | '',
  /** ArduPilot / PX4 / unknown（tlog 没有"谁写的"信息） */
  autopilot: '',
  durationS: 0,
  paramCount: 0,
  /**
   * 分析结果。null = 还没请求。
   * **换日志时必须清掉**：把上一个日志的事件留在新日志界面上，是最容易骗人的 bug。
   */
  analysis: null as LogAnalysis | null,
  /**
   * 日志航迹（给地图用）。Float64 经纬度：47.3977419 用 float32 只剩 7 位有效数字，
   * 放大到街区级会明显偏移。
   */
  track: {
    lat: new Float64Array(0),
    lon: new Float64Array(0),
    alt: new Float32Array(0),
    /** 每个点的绝对微秒（与曲线同一坐标系，时间联动靠它） */
    t: new Float64Array(0),
    count: 0,
    total: 0,
    note: '',
    /** 这份航迹对应的窗口；null = 整段 */
    window: null as { t0: number; t1: number } | null
  },
  /**
   * 地图是否跟着日志的时间窗口走（默认开）。
   *
   * 关掉之后框选只影响曲线，地图保持整段航迹——排查"地图一直在跳"时用。
   */
  mapLinked: true,
  /** 曲线上的时间游标（绝对微秒）；null = 没有 */
  cursorUs: null as number | null,
  eventFocus: null as { timeUs: number; t0: number; t1: number; label: string } | null,
  /**
   * 参数变化历史（log.params.data）。打开日志后自动请求一次。
   * list 按参数名升序；changed 计数用于页签上的「改过 N 个」提示。
   */
  params: {
    list: [] as LogParamHistory[],
    total: 0,
    changed: 0,
    note: '',
    loading: false
  },
  /** 机载日志列表（log.remote.entries） */
  remote: {
    entries: [] as LogRemoteEntry[],
    complete: false,
    loading: false,
    error: '',
    /** 正在等飞控回话的删除编号；-1 = 没有 */
    erasing: -1,
    /** 刚删掉的编号（成功反馈用）；-1 = 没有 */
    erased: -1
  },
  /** 下载进度（log.download.progress） */
  downloadQueue: [] as number[],
  downloadCount: 0,
  download: { id: -1, received: 0, total: 0, state: '', name: '', message: '' } as LogDownloadState,
  /**
   * QGC Logs 只读选择器状态（本机 QGroundControl/Logs；不复制、不修改原文件）。
   * entries 含 `.ulg` 与 `.bin` 候选，每条 `kind` 为服务端按内容魔数嗅探的结果
   * （`dataflash`/`ulog`/`tlog`/`mcap`/`unknown`）；打开后以 `log.opened` 的
   * `kind`/`autopilot` 为准（按魔数，不看扩展名）。显式删除见 requestQgcDelete()。
   * 初始值齐全，视图可直接读取；列表请求见 requestQgcList()。
   */
  qgc: {
    loading: false,
    loaded: false,
    available: false,
    directory: '',
    entries: [] as QgcLogEntry[],
    error: ''
  } as QgcLogState,
  /** 图上所有组（最多 3 组 / 共 6 条曲线） */
  groups: [] as SeriesGroupState[],
  /** 正在编辑字段的那一组（字段 chip 作用在它身上） */
  activeGroup: 0,
  records: 0,
  formats: 0,
  kinds: 0,
  parseMs: 0,
  truncated: false,
  messages: [] as LogMessageInfo[],
  msg: '',
  fields: [] as string[],
  series: [] as LogSeries[],
  downsampled: false,
  loading: false,
  error: '',
  seriesAt: 0,
  seriesMs: 0
};

let transport: ((text: string) => boolean) | null = null;

/**
 * 把状态挂到 window 上：现场排查和探针脚本用。
 *
 * 为什么留一个"生产代码里也有"的调试钩子：日志面板的状态是模块级单例，
 * 出问题时用户只能说"我拖了没反应"，而我们没法从 DOM 反推它的内部状态。
 * 有了这个，一条 Runtime.evaluate 就能看到 path/groups/loading 到底卡在哪。
 * 它只是读取引用，不产生任何副作用。
 */
if (typeof window !== 'undefined') {
  (window as unknown as Record<string, unknown>).__rgcsLog = logState;
}

/** 断线时写进状态的原因：重连后据此清掉过期的断线提示 */
const DISCONNECT_NOTE = tr('full.full-studio.logFeed.connectionLostInProgressLog');

/**
 * 复位被断线/重连打断的一次性请求状态。
 *
 * 只停在 loading / erasing 的界面会永远转圈、按钮永久禁用；已加载的列表保留，
 * 只有确实有请求在途时才写中断说明，不把旧的错误硬塞给正常状态。
 */
function resetInterrupted(reason: string): boolean {
  for (const finish of measurements.values()) finish([], reason);
  if (downloadActive()) logState.download = { ...logState.download, state: 'error', message: reason };
  logState.downloadQueue = [];
  logState.downloadCount = 0;
  let hit = false;
  if (logState.loading) {
    logState.loading = false;
    hit = true;
  }
  if (logState.params.loading) {
    logState.params.loading = false;
    logState.params.note = tr('full.full-studio.logFeed.readingParameterRecordsWasInterrupted') + reason;
    hit = true;
  }
  if (logState.clean.loading) {
    logState.clean = {
      ...logState.clean,
      loading: false,
      requestedDays: null,
      requestedDryRun: false,
      error: reason
    };
    hit = true;
  }
  if (logState.remote.loading) {
    logState.remote.loading = false;
    logState.remote.error = reason;
    hit = true;
  }
  if (logState.remote.erasing !== -1) {
    logState.remote.erasing = -1;
    logState.remote.error = reason;
    hit = true;
  }
  if (logState.qgc.loading) {
    logState.qgc.loading = false;
    logState.qgc.error = reason;
    qgcPending = null;
    hit = true;
  }
  if (hit) logState.error = reason;
  return hit;
}

export function setLogTransport(fn: ((text: string) => boolean) | null): void {
  if (fn === null) {
    transport = null;
    resetInterrupted(DISCONNECT_NOTE);
    return;
  }
  // 新链路建立：旧链路上在途的一次性请求不会再有应答，先复位再补发
  resetInterrupted(tr('full.full-studio.logFeed.connectionReEstablishedPreviouslyIn'));
  transport = fn;
  // 面板的 onMount 比 App 的 onMount 早（Svelte 子先于父），所以首次 requestList()
  // 往往发生在 transport 还没设好之前。这里补发一次，否则界面永远显示"没有可用的连接"。
  // 恢复现场优先：先试着把上次打开的日志打开
  tryRestore();
  if (pendingList) {
    pendingList = false;
    requestList();
  }
  if (pendingQgcList) {
    pendingQgcList = false;
    requestQgcList();
  }
}

let pendingList = false;

/**
 * 在途的 QGC 请求类型。log.error 不带请求类型，靠它判断错误该不该落到 qgc.error；
 * 也用来保证 log.opened 只在 QGC 只读打开之后清 qgc.loading（不动 qgc.entries）。
 */
let qgcPending: 'list' | 'open' | null = null;
/** 链路未就绪时请求过 QGC 列表：连上后补发一次（与 pendingList 同一模式）。 */
let pendingQgcList = false;

export function setLogAvailable(v: boolean): void {
  logState.available = v;
}

function send(text: string): boolean {
  if (transport === null) {
    logState.error = tr('full.full-studio.logFeed.noConnectionAvailable');
    return false;
  }
  const ok = transport(text);
  if (!ok) logState.error = tr('full.full-studio.logFeed.failedToSendControlFrame');
  return ok;
}

type MeasureRows = LogMeasureFrame['rows'];
let measureId = 0;
const measurements = new Map<number, (rows: MeasureRows, error?: string) => void>();

export function measureLog(
  path: string,
  a: number,
  b: number,
  fields: { msg: string; field: string }[]
): Promise<MeasureRows> {
  const id = ++measureId;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => finish([], tr('full.full-studio.logFeed.statsTimedOutMeasureAgain')), 15000);
    function finish(rows: MeasureRows, error?: string) {
      clearTimeout(timer);
      measurements.delete(id);
      if (error) reject(new Error(error));
      else resolve(rows);
    }
    measurements.set(id, finish);
    const request = { type: 'log.measure', req_id: id, path, t0: Math.min(a, b), t1: Math.max(a, b), fields };
    if (!send(JSON.stringify(request))) finish([], logState.error);
  });
}

export function requestList(): void {
  if (transport === null) {
    pendingList = true;
    return;
  }
  logState.error = '';
  if (!send(encodeLogList())) pendingList = true;
}

/** 连接建立后补一次 list：面板首次请求时链路还没 connected，sendControl 会返回 false */
export function onLogLinkReady(): void {
  if (transport === null) return;
  // 重连时同样复位旧链路上被中断的一次性状态，否则 loading/erasing 会永久卡住
  resetInterrupted(tr('full.full-studio.logFeed.connectionReEstablishedPreviouslyIn'));
  if (logState.error === DISCONNECT_NOTE) logState.error = '';
  // 刷新页面后第一件事是恢复上次的日志与字段，而不是只补一次文件列表
  if (pendingRestore !== null) {
    tryRestore();
    if (pendingRestore !== null) {
      // 还发不出去：等下一次 setLogTransport / onLogLinkReady
      return;
    }
  }
  if (pendingList || logState.files.length === 0) {
    pendingList = false;
    logState.error = '';
    send(encodeLogList());
  }
  if (pendingQgcList) {
    pendingQgcList = false;
    requestQgcList();
  }
}

/**
 * 刷新 QGC Logs 只读列表（log.qgc.list）。
 *
 * 目录由服务端自动识别（RGCS_QGC_LOG_DIR 优先，否则用户 Documents 下的
 * QGroundControl/Logs），这里不传任何路径；服务端同时列出 `.ulg` 与 `.bin`
 * 普通文件（`.px4` 固件、`.tlog` 等不列），每条 entry 带按内容魔数嗅探的 `kind`。
 * 返回是否已发出；无 transport / 发送失败时写 qgc.error 并返回 false，不抛异常。
 * 链路尚未就绪时与 requestList 同模式：记下待发，连上后补一次。
 */
export function requestQgcList(): boolean {
  if (transport === null) {
    pendingQgcList = true;
    logState.qgc.loading = false;
    logState.qgc.error = tr('full.full-studio.logFeed.noConnectionAvailable');
    logState.error = tr('full.full-studio.logFeed.noConnectionAvailable');
    return false;
  }
  qgcPending = 'list';
  pendingQgcList = false;
  logState.qgc.loading = true;
  logState.qgc.error = '';
  logState.error = '';
  if (!send(JSON.stringify({ type: 'log.qgc.list' }))) {
    qgcPending = null;
    pendingQgcList = true;
    logState.qgc.loading = false;
    logState.qgc.error = logState.error || tr('full.full-studio.logFeed.failedToSendControlFrame');
    return false;
  }
  return true;
}

/**
 * 只读打开一份 QGC 日志（log.qgc.open）。name 必须是 log.qgc.list 返回的纯文件名。
 * 接受 `.ulg`（PX4 ULog）与 `.bin`（ArduPilot DataFlash）；其它扩展名/路径由服务端拒绝。
 * 真实格式以服务端按魔数解析出的 `log.opened.kind` 为准（`ulog`/`dataflash`），
 * `autopilot` 随之是 `PX4`/`ArduPilot`（扩展名只用于列表徽标，不参与判定）。
 *
 * 同步发帧并返回是否已发出（不是 Promise）：结果由后续 log.opened / log.error
 * 帧落地。无 transport / 发送失败时写 qgc.error 并返回 false，不抛异常。
 * 与 openFile 一样，立刻清掉上一份日志的分析结果/曲线/参数，避免旧数据挂在新日志上；
 * 打开的 QGC 日志与 log.open 共用服务端 current，所以成功后 log.opened 照常填充
 * path/kind/messages，并且**保留 qgc.entries**。
 */
export function openQgcLog(name: string): boolean {
  if (typeof name !== 'string' || name === '') {
    logState.qgc.error = tr('full.full-studio.logFeed.missingLogFileName');
    logState.error = tr('full.full-studio.logFeed.missingLogFileName');
    return false;
  }
  if (transport === null) {
    logState.qgc.error = tr('full.full-studio.logFeed.noConnectionAvailable');
    logState.error = tr('full.full-studio.logFeed.noConnectionAvailable');
    return false;
  }
  qgcPending = 'open';
  logState.qgc.loading = true;
  logState.qgc.error = '';
  logState.error = '';
  logState.loading = true;
  logState.analysis = null;
  logState.groups = [];
  logState.series = [];
  logState.msg = '';
  logState.fields = [];
  logState.params = { list: [], total: 0, changed: 0, note: '', loading: false };
  inflight = null;
  queue = [];
  seriesWindow = null;
  seriesKeepView = false;
  if (!send(JSON.stringify({ type: 'log.qgc.open', name }))) {
    qgcPending = null;
    logState.qgc.loading = false;
    logState.qgc.error = logState.error || tr('full.full-studio.logFeed.failedToSendControlFrame');
    logState.loading = false;
    return false;
  }
  return true;
}

/**
 * 打开一份日志。返回 false 表示控制帧没发出去（链路还没就绪）——
 * 刷新恢复靠这个返回值判断"要不要留着重试"，不然会把 log.open 丢进虚空。
 */
export function openFile(path: string): boolean {
  if (!send(encodeLogOpen(path))) return false;
  logState.error = '';
  logState.loading = true;
  // 立刻丢掉上一个日志的分析结果：这里不发请求，但要马上让界面上的
  // 事件/检查/概要变空。等 log.opened 回来再清就晚了——那几百毫秒里
  // 用户看到的是上一条飞行的事件列表，而这正是最容易被截图当证据的坑。
  logState.analysis = null;
  // 曲线也立刻清空：旧文件的曲线挂在界面上，会让人以为新文件已经有数据了。
  // （恢复现场时这些组会在 log.opened 里按存档重建。）
  logState.groups = [];
  logState.series = [];
  logState.msg = '';
  logState.fields = [];
  logState.params = { list: [], total: 0, changed: 0, note: '', loading: false };
  inflight = null;
  queue = [];
  seriesWindow = null;
  seriesKeepView = false;
  return true;
}

/**
 * 请求飞行分析（proto/log.md §1）。
 *
 * 事件可能上千条，所以不在 log.open 里一起发——由界面按需触发。
 * 没打开日志时后端回 log.error / not_found，这里不用先判 logState.path：
 * 判了反而会和服务端的「一次只缓存一个日志」状态不一致。
 */
export function requestAnalysis(): void {
  logState.error = '';
  send(encodeLogAnalysis());
}

/**
 * 请求日志航迹（给地图画）。
 *
 * 由面板在 `log.opened` 之后自动发一次：2000 个点约 100 KB，一次够用；
 * 不做视口取数（地图缩放到街区级时航迹点密度已经远超屏幕像素）。
 */
export function requestTrack(): void {
  send(encodeLogTrack(2000));
}

/** 请求已打开日志的参数变化历史（log.params.data） */
export function requestParams(): void {
  logState.params.loading = true;
  logState.params.note = '';
  if (!send(encodeLogParams())) {
    logState.params.loading = false;
    logState.params.note =
      tr('full.full-studio.logFeed.failedToReadParameterRecords') +
      (logState.error || tr('full.full-studio.logFeed.noConnectionAvailable'));
  }
}

/** 请求机载日志列表（走 LOG_REQUEST_LIST，必须有链路） */
export function requestRemoteList(): void {
  logState.remote.loading = true;
  logState.remote.error = '';
  logState.remote.erased = -1;
  // 发不出去就别让界面一直转圈：send() 已经把原因写进 logState.error 了。
  if (!send(encodeLogRemoteList())) logState.remote.loading = false;
}

/**
 * 按顺序下载机载日志，队首是当前项。
 *
 * 先把进度状态清成 starting：否则上一份下载的「done + 文件名」会挂着，
 * 界面看起来像这份已经下完了。真实进度由 log.download.progress 覆盖。
 */
export function requestRemoteDownload(ids: number | readonly number[]): void {
  if (downloadActive()) return;
  const queue = [...new Set(typeof ids === 'number' ? [ids] : ids)];
  if (!queue.length) return;
  logState.downloadQueue = queue;
  logState.downloadCount = queue.length;
  startDownload(queue[0]);
}

function downloadActive(): boolean {
  return logState.download.state === 'starting' || logState.download.state === 'running';
}

function startDownload(id: number): void {
  logState.download = { id, received: 0, total: 0, state: 'starting', name: '', message: '' };
  if (!send(encodeLogRemoteDownload(id))) {
    logState.download = { ...logState.download, state: 'error', message: logState.error };
  }
}

/** 取消进行中的下载（没有下载时服务端忽略，不是错误） */
export function cancelRemoteDownload(): void {
  logState.downloadQueue = [];
  logState.downloadCount = 0;
  if (!send(encodeLogRemoteCancel())) {
    logState.download = { ...logState.download, state: 'error', message: logState.error };
  }
}

/**
 * 删除飞控上的一条机载日志（不可撤销，调用前界面必须二次确认）。
 * 结果由 log.remote.erased 回来：只有 ok=true 才把那一行从列表里去掉。
 */
export function requestRemoteErase(id: number): void {
  logState.remote.erasing = id;
  logState.remote.error = '';
  logState.remote.erased = -1;
  if (!send(encodeLogRemoteErase(id))) logState.remote.erasing = -1;
}

/**
 * 把用户本地的一个日志文件导入日志目录（proto/log.md §3）。
 *
 * 为什么需要这个端点：桌面壳/浏览器拿到的文件在用户随便哪个目录里，
 * 没有它就得先手动拷进 data/logs —— 而这恰恰是最容易忘、然后以为
 * 「日志功能坏了」的一步。
 *
 * 三个实现要点：
 *   1. 请求体是**原始字节**，不是 multipart；文件名只走 query。
 *   2. 文件名必须 encodeURIComponent —— 「2026-01-02 flight.ulg」这种
 *      带空格/中文的名字原样拼进 URL 会 400，而且报错文本和文件名无关，
 *      极难查。
 *   3. 失败原因要带 **HTTP 状态 + 响应文本**：只说「导入失败」等于没说，
 *      413（超过 512 MB）和 400（扩展名不在白名单）是完全不同的两件事。
 *
 * @returns 是否导入成功（调用方据此决定要不要提示用户）
 */
export async function importFile(file: File): Promise<boolean> {
  logState.error = '';
  let res: Response;
  try {
    res = await fetch('/logs/import?name=' + encodeURIComponent(file.name), {
      method: 'POST',
      body: file
    });
  } catch (e) {
    // fetch 只在网络层失败时 reject（服务没起、CORS、连接断开），没有状态码
    logState.error = tr('full.full-studio.logFeed.importFailed') + (e instanceof Error ? e.message : String(e));
    return false;
  }
  if (!res.ok) {
    // 读不到响应体不影响结论：状态码本身就是最有用的信息
    let detail = '';
    try {
      detail = (await res.text()).trim();
    } catch {
      detail = '';
    }
    logState.error =
      tr('full.full-studio.logFeed.importFailedHttp') +
      res.status +
      (detail === '' ? '' : tr('full.full-studio.logFeed.msg') + detail.slice(0, 300));
    return false;
  }
  // 成功响应是 {ok, name, size, kind}（kind 按写后内容魔数嗅探），前端不需要它——文件名由服务端清洗过，
  // 以 log.list 回来的为准（§3 规则 1：name 只取文件名部分）。
  requestList();
  return true;
}

/**
 * 删除 app 日志目录里的一批日志文件（`log.delete` 不带 source）。
 *
 * **多一步确认在调用方做**（这里只管发）。删除是不可逆的，
 * 但也没有垃圾桶——所以 UI 上必须让用户看清要删什么、多大。
 */
export function requestDelete(names: string[]): void {
  if (names.length === 0) return;
  logState.error = '';
  send(JSON.stringify({ type: 'log.delete', names }));
}

/** 重命名本机日志目录里的一个日志（扩展名不可改；正在解析的日志服务端会拒绝）。 */
export function renameLog(from: string, to: string): boolean {
  if (from === '' || to === '' || from === to) return false;
  logState.error = '';
  logState.renamed = '';
  return send(JSON.stringify({ type: 'log.rename', from, to }));
}

/**
 * 删除 QGroundControl/Logs 里显式选中的日志原文件（`log.delete` + `source:"qgc"`）。
 *
 * **调用方必须二次确认**：删除不可恢复，QGC 原文件会真的从磁盘消失。
 * 服务端只允许删 QGC 目录内小写 `.ulg`/`.bin` 普通文件（越权/其它扩展名逐条失败），
 * 当前打开的日志会被拒绝（先 closeLog 再删）。应答 `log.deleted` 带 `source:"qgc"`，
 * 随后额外刷新 QGC 列表（`logState.qgc.entries`）；app 目录不受影响。
 */
export function requestQgcDelete(names: string[]): void {
  if (names.length === 0) return;
  logState.error = '';
  send(JSON.stringify({ type: 'log.delete', names, source: 'qgc' }));
}

/**
 * 按保留天数清理旧日志。
 *
 * `dryRun = true` 只列候选（确认弹层用），不会删任何文件。
 * 天数由服务端再校验一次：0 / 超范围直接回 bad_request，不靠前端自觉。
 */
export function requestClean(days: number, dryRun: boolean): void {
  if (!Number.isInteger(days) || days < 1 || days > 3650) {
    logState.clean = {
      days,
      dryRun,
      requestedDays: null,
      requestedDryRun: false,
      candidates: [],
      removed: 0,
      freed: 0,
      failed: [],
      loading: false,
      get error() {
        return tr('full.full-studio.logFeed.retentionDaysMustBeAn');
      }
    };
    return;
  }
  // 记下这次请求的上下文：迟到的旧应答（天数/模式对不上）不能当作本次结果
  logState.clean = {
    days,
    dryRun,
    requestedDays: days,
    requestedDryRun: dryRun,
    candidates: [],
    removed: 0,
    freed: 0,
    failed: [],
    loading: true,
    error: ''
  };
  if (!send(JSON.stringify({ type: 'log.clean', days, dry_run: dryRun }))) {
    logState.clean = {
      ...logState.clean,
      loading: false,
      requestedDays: null,
      requestedDryRun: false,
      error: logState.error || tr('full.full-studio.logFeed.noConnectionAvailable')
    };
  }
}

/**
 * 保留天数输入变化：作废旧预览（含在途的 dry-run 应答），清掉旧候选。
 * 真正的删除在途时不动：那不是预览，结果必须照常落到弹层里。
 */
export function invalidateCleanPreview(): void {
  const c = logState.clean;
  if (!c.dryRun) return;
  logState.clean = {
    ...c,
    days: 0,
    dryRun: true,
    requestedDays: null,
    requestedDryRun: false,
    candidates: [],
    removed: 0,
    freed: 0,
    failed: [],
    loading: false,
    error: ''
  };
}

/**
 * 一次要多少点：**跟绘图区像素宽度走**（2 倍是因为一列可能要 min+max 两个点）。
 *
 * 面板 resize 时通过 setPointsBudget(px) 更新。给多了只是白传，给少了曲线会糊。
 */
let pointsBudget = 1800;

export function setPointsBudget(plotWidthPx: number): void {
  const next = Math.round(Math.max(400, Math.min(8000, plotWidthPx * 2)));
  if (next !== pointsBudget) pointsBudget = next;
}

/**
 * 当前请求的视口窗口（绝对微秒）。null = 整段。
 *
 * 放大/平移之后必须带窗口重新请求——否则拿到的还是上一次全览抽稀的结果，
 * 放大只能看到抽稀后的点（"越放越稀、变阶梯"就是这么来的）。
 */
let seriesWindow: { t0: number; t1: number } | null = null;

/** 最近一次数据是不是"同一个日志、只是换了窗口"（面板据此决定要不要保住视图） */
export let seriesKeepView = false;

/** 待请求的组下标（**串行**发：服务端的应答只带 msg，并发就分不清谁是谁） */
let queue: number[] = [];
let inflight: number | null = null;

function curveCount(): number {
  return logState.groups.reduce((n, g) => n + g.fields.length, 0);
}

function rebuildSeries(): void {
  logState.series = logState.groups.flatMap((g) => g.series);
}

/** 把面板的 msg/fields 同步成「当前组」的，字段 chip 靠它高亮 */
function syncActive(): void {
  const g = logState.groups[logState.activeGroup];
  if (g === undefined) {
    logState.msg = '';
    logState.fields = [];
    return;
  }
  logState.msg = g.msg;
  logState.fields = g.fields.slice();
}

function persistView(): void {
  try {
    const groups: SeriesGroup[] = logState.groups.map((g) => ({ msg: g.msg, fields: g.fields }));
    localStorage.setItem(STORE_KEY, JSON.stringify({ path: logState.path, groups }));
  } catch {
    // 隐私模式 / 配额满：记不下来不影响本次使用
  }
}

function pump(): void {
  while (inflight === null && queue.length > 0) {
    const i = queue.shift()!;
    const g = logState.groups[i];
    if (g === undefined) continue;
    inflight = i;
    logState.seriesAt = performance.now();
    const w = seriesWindow;
    if (!send(encodeLogSeries(g.msg, g.fields, pointsBudget, w?.t0, w?.t1))) {
      inflight = null;
      g.loading = false;
    }
  }
}

/**
 * 设置整张图的组（替换语义）。
 *
 * 校验放在这里而不是每个调用点：组数 / 曲线数 / 重复组都要挡，而调用点有三个
 * （点消息、加一组、刷新后恢复）。
 */
export function setGroups(next: SeriesGroup[]): boolean {
  const groups = next.filter((g) => g.msg !== '' && g.fields.length > 0);
  if (groups.length === 0) {
    logState.groups = [];
    logState.series = [];
    syncActive();
    return true;
  }
  if (groups.length > MAX_GROUPS) {
    logState.error =
      tr('full.full-studio.logFeed.atMost') + MAX_GROUPS + tr('full.full-studio.logFeed.fieldGroupsCanBeShown');
    return false;
  }
  const curves = groups.reduce((n, g) => n + g.fields.length, 0);
  if (curves > MAX_CURVES) {
    logState.error =
      tr('full.full-studio.logFeed.atMost') + MAX_CURVES + tr('full.full-studio.logFeed.curvesCanBeShownAt');
    return false;
  }
  logState.error = '';
  // 换一组曲线 = 重新开始：视口回到整段（新数据的一次请求必须拿全览）
  seriesWindow = null;
  seriesKeepView = false;
  logState.groups = groups.map((g) => ({
    msg: g.msg,
    fields: g.fields.slice(),
    series: [],
    loading: true
  }));
  logState.activeGroup = Math.min(logState.activeGroup, logState.groups.length - 1);
  syncActive();
  queue = logState.groups.map((_, i) => i);
  inflight = null;
  pump();
  persistView();
  return true;
}

/**
 * 替换成只有这一组（点消息列表时的默认行为）。
 *
 * 第三个参数是历史签名里的 max_points；抽稀点数现在由 DEFAULT_MAX_POINTS 统一给，
 * 保留形参是为了不改动所有调用点。
 */
export function requestSeries(msg: string, fields: string[]): void {
  if (msg === '' || fields.length === 0) {
    logState.series = [];
    return;
  }
  logState.activeGroup = 0;
  setGroups([{ msg, fields }]);
}

/** 再叠一组（不同消息或不同字段放同一张图里对齐看） */
export function addSeriesGroup(msg: string, fields: string[]): boolean {
  if (msg === '' || fields.length === 0) return false;
  const same = logState.groups.find(
    (g) => g.msg === msg && g.fields.length === fields.length && g.fields.every((f) => fields.includes(f))
  );
  if (same !== undefined) {
    logState.error = tr('full.full-studio.logFeed.theseFieldsAreAlreadyOn');
    return false;
  }
  const next: SeriesGroup[] = logState.groups.map((g) => ({ msg: g.msg, fields: g.fields }));
  next.push({ msg, fields });
  // 新增的这组成为当前组，用户接着调它的字段
  logState.activeGroup = next.length - 1;
  if (!setGroups(next)) {
    logState.activeGroup = Math.max(0, next.length - 2);
    return false;
  }
  return true;
}

/**
 * 视口变化 → 按新窗口重新取数（**这是"放大后能看到原始采样"的关键**）。
 *
 * 同一日志只是换窗口，所以 setSeries 必须保住视图（keepView）：否则每次
 * 重新取数都会把用户的缩放掉回全览，表现就是"一放大就弹回去"。
 */
export function requestViewport(t0: number, t1: number): void {
  if (logState.groups.length === 0) return;
  if (!(t1 > t0)) return;
  const next = { t0: Math.round(t0), t1: Math.round(t1) };
  if (seriesWindow !== null && Math.abs(seriesWindow.t0 - next.t0) < 1 && Math.abs(seriesWindow.t1 - next.t1) < 1) {
    return;
  }
  seriesWindow = next;
  seriesKeepView = true;
  queue = logState.groups.map((_, i) => i);
  pump();
  // 时间联动：地图只显示这一段航迹（关闭联动时不发，地图保持整段）
  if (logState.mapLinked) send(encodeLogTrack(1200, next.t0, next.t1));
}

/** 开关"地图跟着时间窗口走"。重新打开时立刻按当前窗口补一次航迹 */
export function setMapLinked(v: boolean): void {
  logState.mapLinked = v;
  if (v) {
    const w = seriesWindow;
    send(encodeLogTrack(1200, w?.t0, w?.t1));
  } else {
    // 关联动 = 回到整段航迹
    send(encodeLogTrack(2000));
  }
}

/**
 * 曲线上的时间游标：地图据此画"那一刻飞机在哪儿"。
 *
 * 只在值真的变了才写状态，避免 pointermove 每像素都触发 Svelte 更新。
 */
export function setCursor(timeUs: number | null): void {
  const next = timeUs === null ? null : Math.round(timeUs);
  if (next === logState.cursorUs) return;
  logState.cursorUs = next;
}

export function focusLogEvent(timeUs: number, label: string): void {
  if (!Number.isSafeInteger(timeUs) || timeUs <= 0 || !logState.path) return;
  const t0 = Math.max(0, timeUs - 10_000_000);
  const t1 = timeUs + 10_000_000;
  logState.cursorUs = null;
  logState.eventFocus = { timeUs, t0, t1, label };
  if (logState.groups.length > 0) requestViewport(t0, t1);
  if (!logState.mapLinked || logState.groups.length === 0) send(encodeLogTrack(1200, t0, t1));
}

export function clearLogEventFocus(): void {
  logState.eventFocus = null;
  logState.cursorUs = null;
}

export function removeGroup(i: number): void {
  if (i < 0 || i >= logState.groups.length) return;
  logState.groups.splice(i, 1);
  if (logState.groups.length === 0) {
    logState.series = [];
    logState.activeGroup = 0;
    syncActive();
    persistView();
    return;
  }
  logState.activeGroup = Math.min(i, logState.groups.length - 1);
  syncActive();
  rebuildSeries();
  persistView();
}

export function setActiveGroup(i: number): void {
  if (i < 0 || i >= logState.groups.length) return;
  logState.activeGroup = i;
  syncActive();
}

/** 改当前组的字段（chip 点击后调用）：只重发这一组，其它组用缓存 */
export function setActiveFields(fields: string[]): void {
  const g = logState.groups[logState.activeGroup];
  if (g === undefined || fields.length === 0) return;
  if (curveCount() - g.fields.length + fields.length > MAX_CURVES) {
    logState.error =
      tr('full.full-studio.logFeed.atMost') + MAX_CURVES + tr('full.full-studio.logFeed.curvesCanBeShownAt2');
    return;
  }
  g.fields = fields.slice();
  g.loading = true;
  logState.fields = fields.slice();
  logState.error = '';
  queue = [logState.activeGroup];
  pump();
  persistView();
}

/**
 * 从 localStorage 恢复上次打开的日志与字段选择。
 *
 * 为什么必须有：面板状态在刷新后全丢，用户要重新找文件、重新点字段——
 * 而调试时刷新页面是高频动作（改布局、改参数、重连）。
 */
export function restoreView(): void {
  if (typeof localStorage === 'undefined') return;
  let v: { path?: string; groups?: SeriesGroup[] } | null = null;
  try {
    v = JSON.parse(localStorage.getItem(STORE_KEY) ?? 'null');
  } catch {
    v = null;
  }
  if (v === null || typeof v.path !== 'string' || v.path === '') return;
  pendingRestore = {
    path: v.path,
    groups: Array.isArray(v.groups) ? v.groups : []
  };
  // transport 可能已经就绪（刷新时 App 先建连、面板后挂载），两条路径都要能走
  tryRestore();
}

/** 建链之后该恢复什么：待恢复的日志优先于「补一次 list」 */
let pendingRestore: { path: string; groups: SeriesGroup[] } | null = null;

/**
 * 已经发出 log.open、等 log.opened 时用来重建曲线组的存档。
 *
 * **必须与 pendingRestore 分开**：pendingRestore 在"发送成功"那一刻就要清掉
 * （否则会重复发送），但它的 groups 要等到 log.opened 才能用。第一版把两者
 * 合成一个变量，结果是"文件恢复了、字段选择丢了"——只看文件名会以为没问题。
 */
let restorePlan: { path: string; groups: SeriesGroup[] } | null = null;

/**
 * 尝试把存档里的日志打开。
 *
 * **发送成功才清 pendingRestore**：App 里 setLogTransport 与"连上"是两个时刻，
 * 面板 onMount 又可能早于两者。任一处调用它都安全，失败就留着等下一次机会——
 * 这条路径失败过一次（刷新后永远是空白面板），原因正是"清得太早"。
 */
function tryRestore(): void {
  if (pendingRestore === null || transport === null) return;
  const plan = pendingRestore;
  if (openFile(plan.path)) {
    pendingRestore = null;
    restorePlan = plan;
  }
}

export function closeLog(): void {
  send(encodeLogClose());
  logState.path = '';
  clearLogEventFocus();
  logState.messages = [];
  logState.groups = [];
  logState.activeGroup = 0;
  inflight = null;
  queue = [];
  seriesWindow = null;
  seriesKeepView = false;
  logState.series = [];
  logState.msg = '';
  logState.fields = [];
  // 关掉之后没有「当前日志」，分析结果和格式摘要一并清掉，
  // 否则界面还挂着上一个文件的概要，像是还有东西打开着。
  logState.analysis = null;
  logState.kind = '';
  logState.autopilot = '';
  logState.durationS = 0;
  logState.paramCount = 0;
  // 存空 path：下次刷新不该把已经关掉的日志又打开
  persistView();
}

/** 默认选前 3 个数值字段：TimeUS 是 X 轴，不选它 */
export function defaultFields(msg: string): string[] {
  const m = logState.messages.find((x) => x.name === msg);
  if (m === undefined) return [];
  const out: string[] = [];
  for (const f of m.fields) {
    if (f === 'TimeUS' || f === 'TimeMS') continue;
    out.push(f);
    if (out.length >= 3) break;
  }
  return out;
}

function toSeries(item: { field: string; points: [number, number][] }): LogSeries {
  const n = item.points.length;
  // **保底：按时间排序。** 协议上 points 应当升序，但抽稀实现早期版本是把每桶的
  // min/max 按"值的顺序"吐出来的，时间戳局部倒序；前端照单全收会画出折返锯齿，
  // 而二分查找在这种数据上直接失效（框选放大后一个点都不出来）。
  // 代价一次 O(n) 检查，只有真的乱序才排序。
  let ordered = true;
  for (let i = 1; i < n; i++) {
    if (item.points[i]![0] < item.points[i - 1]![0]) {
      ordered = false;
      break;
    }
  }
  const points = ordered ? item.points : item.points.slice().sort((a, b) => a[0] - b[0]);
  const t = new Float64Array(n);
  const v = new Float32Array(n);
  let mn = Number.POSITIVE_INFINITY;
  let mx = Number.NEGATIVE_INFINITY;
  for (let i = 0; i < n; i++) {
    const p = points[i]!;
    t[i] = p[0];
    v[i] = p[1];
    if (p[1] < mn) mn = p[1];
    if (p[1] > mx) mx = p[1];
  }
  return { field: item.field, t, v, count: n, min: n > 0 ? mn : 0, max: n > 0 ? mx : 0 };
}

export function ingestLogFrame(frame: ControlFrame): boolean {
  // log.qgc.* 尚未进入 decode.ts 的 ControlFrame 联合（decode.ts 不在本任务可改范围）：
  // parseControlFrame 的默认分支会原样透传 type 与全部字段，这里按运行时 type 先接住。
  const frameType: string = frame.type;
  if (frameType === 'log.qgc.list') {
    const f = frame as unknown as {
      available?: unknown;
      directory?: unknown;
      entries?: unknown;
    };
    const entries: QgcLogEntry[] = [];
    if (Array.isArray(f.entries)) {
      for (const it of f.entries) {
        if (it === null || typeof it !== 'object') continue;
        const r = it as Record<string, unknown>;
        const name = typeof r.name === 'string' ? r.name : '';
        if (name === '') continue;
        const size = typeof r.size === 'number' && Number.isFinite(r.size) ? r.size : 0;
        const mtime = typeof r.mtime === 'number' && Number.isFinite(r.mtime) ? r.mtime : 0;
        // kind 由服务端按内容魔数嗅探；缺省/非字符串给空串（logCatalog.buildCatalog 会归为 unknown）。
        const kind = typeof r.kind === 'string' ? r.kind : '';
        entries.push({ name, size, mtime, kind });
      }
    }
    logState.qgc = {
      loading: false,
      loaded: true,
      available: f.available === true,
      directory: typeof f.directory === 'string' ? f.directory : '',
      entries,
      error: ''
    };
    qgcPending = null;
    // 注意：这里不清 logState.error。删除失败（log.deleted）会紧接着触发 log.qgc.list 刷新；
    // 若列表回包在此清空，UI 永远看不到「文件正在被解析，先关掉它再删」这类失败摘要。
    // 显式请求（requestQgcList/requestDelete/requestQgcDelete/openFile 等）会在发起时清 error。
    return true;
  }
  switch (frame.type) {
    case 'log.files':
      logState.files = frame.files;
      // 不清 logState.error：log.deleted（失败）与 importFile 失败后都可能紧接着/随后收到
      // log.files（刷新回包），在这里清会把用户唯一要看的失败原因（先关闭再删 / 导入失败：HTTP 400）
      // 立刻抹掉。显式 requestList()/openFile()/requestDelete 等发起时已清旧提示，不会常驻。
      return true;
    case 'log.deleted': {
      const f = frame as LogDeletedFrame;
      // 部分失败要说出来：删 100 个成功 99 个时，那 1 个的原因才是用户要看的
      const failText =
        f.failed.length > 0
          ? tr('full.full-studio.logFeed.thereAre') +
            f.failed.length +
            tr('full.full-studio.logFeed.itemsNotDeleted') +
            f.failed
              .slice(0, 3)
              .map(
                (x: { name: string; reason: string }) =>
                  x.name + tr('full.full-studio.logFeed.msg2') + x.reason + tr('full.full-studio.logFeed.msg3')
              )
              .join(tr('full.full-studio.logFeed.msg4')) +
            (f.failed.length > 3 ? tr('full.full-studio.logFeed.etc') : '')
          : '';
      logState.lastDeleted = f.removed.length;
      // 删完重新列一次，别让界面留着已经不存在的文件
      requestList();
      // QGC 目录的显式删除（source:"qgc"）额外刷新 QGC 列表；app 删除仍只刷 log.list。
      if (f.source === 'qgc') requestQgcList();
      // requestList()/requestQgcList() 开头会清 logState.error；失败摘要必须在发起刷新之后
      // 再写回，否则部分失败原因（用户唯一需要看到的）立刻被刷新请求抹掉。
      logState.error = failText;
      return true;
    }
    case 'log.cleaned': {
      const f = frame as LogCleanedFrame;
      const expectedDays = logState.clean.requestedDays;
      const expectedDry = logState.clean.requestedDryRun;
      // 没有等待中的请求：迟到的重复应答/主动推送不覆盖当前状态
      if (expectedDays === null) return true;
      if (f.days !== expectedDays || f.dry_run !== expectedDry) {
        // 旧请求的应答（例如改了天数才回来）：标错但不消耗当前请求上下文，
        // 继续等匹配的那一条；候选/结果一律不采用。
        logState.clean = {
          ...logState.clean,
          error:
            tr('full.full-studio.logFeed.cleanupReplyDoesNotMatch') +
            expectedDays +
            tr('full.full-studio.logFeed.days') +
            (expectedDry ? tr('full.full-studio.logFeed.preview') : tr('full.full-studio.logFeed.cleanup')) +
            tr('full.full-studio.logFeed.received') +
            f.days +
            tr('full.full-studio.logFeed.days') +
            (f.dry_run ? tr('full.full-studio.logFeed.preview') : tr('full.full-studio.logFeed.cleanup')) +
            tr('full.full-studio.logFeed.ignoredPreviewAgain')
        };
        return true;
      }
      const failed = f.failed.map((x) => ({ ...x }));
      const failedText =
        failed.length === 0
          ? ''
          : tr('full.full-studio.logFeed.deleted') +
            f.removed.length +
            tr('full.full-studio.logFeed.itemsFailed') +
            failed.length +
            tr('full.full-studio.logFeed.msg5') +
            failed
              .slice(0, 3)
              .map((x) => x.name + tr('full.full-studio.logFeed.msg2') + x.reason + tr('full.full-studio.logFeed.msg3'))
              .join(tr('full.full-studio.logFeed.msg4')) +
            (failed.length > 3 ? tr('full.full-studio.logFeed.etc') : '');
      logState.clean = {
        days: f.days,
        dryRun: f.dry_run,
        requestedDays: null,
        requestedDryRun: false,
        candidates: f.candidates,
        removed: f.removed.length,
        freed: f.freed_bytes,
        failed,
        loading: false,
        error: failedText
      };
      // 真删完才刷新列表；dry_run 不改变文件，刷新只会白跑一趟
      if (!f.dry_run) requestList();
      return true;
    }
    case 'log.opened': {
      const f = frame as LogOpenedFrame;
      logState.openedRevision++;
      clearLogEventFocus();
      logState.loading = false;
      // QGC 只读打开成功：停掉 qgc.loading 并清 qgc.error；**保留 qgc.entries**
      // （选择器里的列表不能因为打开成功就消失）。非 QGC 的 log.opened 不动 qgc 状态。
      if (qgcPending === 'open') {
        qgcPending = null;
        logState.qgc.loading = false;
        logState.qgc.error = '';
      }
      logState.path = f.path;
      logState.kind = f.kind;
      logState.autopilot = f.autopilot;
      logState.durationS = f.duration_s;
      logState.paramCount = f.params;
      // openFile() 里已经清过一次；这里再清一次是因为服务端可能自己换掉
      // 当前日志（例如下载完成后自动打开），那条路径不经过 openFile()。
      logState.analysis = null;
      logState.records = f.records;
      logState.formats = f.formats;
      logState.kinds = f.kinds;
      logState.parseMs = f.parse_ms;
      logState.truncated = f.truncated_tail;
      // 按条数降序：用户最想看的通常是量最大的那几类
      logState.messages = f.messages.slice().sort((a, b) => b.count - a.count);
      logState.error = '';
      // ---- 恢复现场：优先用刷新前存档的组 ----
      //
      // 存档里的消息可能已经不在这个文件里（用户换了文件、文件被覆盖），
      // 所以逐组过滤：名字对不上就丢掉，而不是请求一个不存在的消息
      // （那会得到 log.error，把界面弄成红的）。
      const saved = restorePlan;
      restorePlan = null;
      const restored: SeriesGroup[] =
        saved !== null && saved.path === f.path
          ? saved.groups
              .filter(
                (g) =>
                  typeof g.msg === 'string' &&
                  Array.isArray(g.fields) &&
                  g.fields.length > 0 &&
                  logState.messages.some((m) => m.name === g.msg)
              )
              .map((g) => ({
                msg: g.msg,
                fields: g.fields.filter((x) => typeof x === 'string')
              }))
          : [];
      // 航迹随日志一起要：地图画的是这份日志飞过的路
      requestTrack();
      // 参数变化历史也随日志一起要（「参数」页签直接可用）
      requestParams();
      if (restored.length > 0) {
        logState.activeGroup = 0;
        setGroups(restored);
      } else {
        const first = logState.messages[0];
        if (first !== undefined) requestSeries(first.name, defaultFields(first.name));
      }
      return true;
    }
    case 'log.track': {
      const f = frame as LogTrackFrame;
      const n = f.points.length;
      const lat = new Float64Array(n);
      const lon = new Float64Array(n);
      const alt = new Float32Array(n);
      const t = new Float64Array(n);
      for (let i = 0; i < n; i++) {
        const p = f.points[i]!;
        lat[i] = p[0];
        lon[i] = p[1];
        alt[i] = p[2];
        t[i] = p[3] * 1e6; // 秒 → 微秒，与曲线时间同单位
      }
      logState.track = {
        lat,
        lon,
        alt,
        t,
        count: n,
        total: f.total,
        note: f.note ?? '',
        window: f.t0 != null && f.t1 != null ? { t0: f.t0, t1: f.t1 } : null
      };
      return true;
    }
    case 'log.measure.data': {
      const f = frame as LogMeasureFrame;
      measurements.get(f.req_id)?.(f.rows, f.error);
      return true;
    }
    case 'log.series.data': {
      const f = frame as LogSeriesFrame;
      // 串行协议：这条响应属于 inflight 那一组
      const which = inflight;
      inflight = null;
      if (which !== null && logState.groups[which] !== undefined) {
        const g = logState.groups[which]!;
        if (g.msg !== f.msg) {
          // 应答与请求不匹配：宁可空着也不要把 A 的曲线挂到 B 上（颜色会骗人）
          logState.error =
            tr('full.full-studio.logFeed.chartReplyDoesNotMatch') +
            g.msg +
            tr('full.full-studio.logFeed.received') +
            f.msg +
            tr('full.full-studio.logFeed.msg3');
        } else {
          g.series = f.series.map(toSeries);
        }
        g.loading = false;
      }
      logState.downsampled = f.downsampled;
      logState.seriesMs = logState.seriesAt > 0 ? +(performance.now() - logState.seriesAt).toFixed(1) : 0;
      rebuildSeries();
      pump();
      return true;
    }
    case 'log.analysis.data': {
      const f = frame as LogAnalysisFrame;
      // 整块替换（而不是逐字段合并）：分析结果是一个快照，
      // 与上一份混着用会出现「事件是这份的、概要是那份的」。
      logState.analysis = {
        kind: f.kind,
        autopilot: f.autopilot,
        firmware: f.firmware,
        duration_s: f.duration_s,
        records: f.records,
        messages: f.messages,
        params: f.params,
        flight: f.flight,
        events: f.events,
        checks: f.checks,
        notes: f.notes
      };
      logState.error = '';
      return true;
    }
    case 'log.remote.entries':
      if (!downloadActive()) {
        logState.downloadQueue = [];
        logState.downloadCount = 0;
      }
      logState.remote.entries = frame.entries;
      logState.remote.complete = frame.complete;
      logState.remote.loading = false;
      logState.remote.error = '';
      return true;
    case 'log.download.progress': {
      const queue = logState.downloadQueue;
      if (queue.length && frame.id !== queue[0]) return true;
      const wasDone = logState.download.state === 'done';
      logState.download = {
        id: frame.id,
        received: frame.received,
        total: frame.total,
        state: frame.state,
        name: frame.name,
        message: frame.message
      };
      // 下载产物直接落在日志目录里（§4 规则 6），所以 done 之后刷新列表就是
      // 「它到了」。只从非 done 跨进 done 时刷新一次：进度帧可能重复，
      // 每帧都发 log.list 会把 WS 刷成噪音。
      if (frame.state === 'cancelled') {
        logState.downloadQueue = [];
        logState.downloadCount = 0;
      }
      if (frame.state === 'done' && !wasDone) {
        requestList();
        logState.downloadQueue = queue.slice(1);
        if (queue.length > 1) startDownload(queue[1]);
      }
      return true;
    }
    case 'log.params.data':
      logState.params = {
        list: frame.params,
        total: frame.total,
        changed: frame.changed,
        note: frame.note,
        loading: false
      };
      return true;
    case 'log.remote.erased': {
      logState.remote.erasing = -1;
      if (frame.ok) {
        logState.remote.entries = logState.remote.entries.filter((e) => e.id !== frame.id);
        logState.remote.erased = frame.id;
        logState.remote.error = '';
      } else {
        // 失败时**不能**把条目从列表里去掉：飞控没删掉，它还在。
        logState.remote.erased = -1;
        logState.remote.error = frame.message || tr('full.full-studio.logFeed.theFlightControllerDidNot');
      }
      return true;
    }
    case 'log.renamed': {
      const from = typeof frame.from === 'string' ? frame.from : '';
      const to = typeof frame.to === 'string' ? frame.to : '';
      logState.renamed = from + ' → ' + to;
      logState.error = '';
      requestList();
      return true;
    }
    case 'log.error': {
      const reason = frame.code + (frame.message ? tr('full.full-studio.logFeed.msg') + frame.message : '');
      logState.loading = false;
      if (logState.download.state === 'starting' && logState.downloadQueue.length) {
        logState.download = { ...logState.download, state: 'error', message: reason };
      }
      if (frame.code === 'disconnected') {
        logState.downloadQueue = [];
        logState.downloadCount = 0;
      }
      // 机载列表超时/未支持也是走 log.error 回来的，别让界面一直转圈。
      if (logState.remote.loading) logState.remote.error = reason;
      logState.remote.loading = false;
      // 删除被服务端预先拒绝（busy / not_found / denied）也是走 log.error：
      // 不停掉 erasing，确认按钮会一直转圈。
      if (logState.remote.erasing !== -1) {
        logState.remote.erasing = -1;
        logState.remote.error = reason;
      }
      // 参数变化历史读取失败：保留已加载的旧列表（没有就为空），停掉 loading 并说明原因，
      // 否则页签会永久停在「读取参数记录…」。
      if (logState.params.loading) {
        logState.params = {
          ...logState.params,
          loading: false,
          note: tr('full.full-studio.logFeed.failedToReadParameterRecords') + reason
        };
      }
      // 清理请求也可能失败：不停掉 loading，弹层会一直显示「正在检查」。
      if (logState.clean.loading) {
        logState.clean = {
          ...logState.clean,
          loading: false,
          requestedDays: null,
          requestedDryRun: false,
          error: reason
        };
      }
      // QGC 列表或只读打开失败：只有确有 QGC 请求在途时才写 qgc.error，
      // 免得别的 log.error 污染选择器；已加载的 qgc.entries 保留。
      if (qgcPending !== null) {
        qgcPending = null;
        logState.qgc.loading = false;
        logState.qgc.error = reason;
      }
      logState.error = reason;
      return true;
    }
    default:
      return false;
  }
}

/** 离线自检用：直接喂 JSON 文本 */
export function ingestLogJson(text: string): void {
  const f = parseControlFrame(text);
  if (f !== null) ingestLogFrame(f);
}

/** 时间轴单位：开机微秒 → 秒或分钟（自动选） */
export function timeUnit(spanUs: number): { div: number; label: string } {
  if (spanUs / 1e6 >= 120) return { div: 60e6, label: 'min' };
  return { div: 1e6, label: 's' };
}

export function formatBytes(n: number): string {
  if (n >= 1024 * 1024) return (n / 1024 / 1024).toFixed(1) + ' MB';
  if (n >= 1024) return (n / 1024).toFixed(0) + ' KB';
  return n + ' B';
}
