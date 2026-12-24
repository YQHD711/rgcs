/**
 * 固件刷写的前端状态（proto/firmware.md）。
 *
 * ## 三条设计约束
 *
 * 1. **进度只有一个来源**：`firmware.progress` 同时覆盖「下载」与「刷写」，
 *    面板只画一个进度条。分成两条会让用户在「下载完到开始写」之间看到进度条倒退。
 * 2. **REST 发起、WS 观察**：所有动作都是 REST（POST），结果全部从 WS 帧回来。
 *    这样一次刷写只有一个真相来源——不会出现「POST 返回 ok 但实际失败」。
 * 3. **不做轮询型进度**：状态用 `refresh()` 拉一次 + 帧驱动更新。
 *    1 Hz 拉 status 会与事件流打架（status 是快照，事件是增量）。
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
import type { ControlFrame } from '../lib/decode.ts';

export interface FirmwarePort {
  name: string;
  desc: string;
  kind: string;
}

export interface FirmwareEntry {
  board_id: number;
  url: string;
  platform: string;
  vehicletype: string;
  version: string;
  latest: boolean;
  brand_name: string;
  label: string;
}

export interface FirmwareUi {
  /** 后端当前阶段（idle / downloading / programming / done / failed …） */
  stage: string;
  /** 最近一次进度事件的阶段（可能比 stage 新；用于「刚刚在做什么」的文案） */
  lastStage: string;
  progress: number;
  detail: string;
  execution: number;
  bytes: number;
  total: number;
  busy: boolean;
  ports: FirmwarePort[];
  linkPhase: string;
  linkEndpoint: string;
  manifestLoaded: boolean;
  manifestEntries: number;
  manifestUrl: string;
  /** 最近一次下载成功的路径（刷写默认用它） */
  filePath: string;
  downloadedBytes: number;
  downloadedFromCache: boolean;
  downloadedSource: string;
  /** 最近一次刷写结果（失败时 message 是给人看的） */
  resultOk: boolean | null;
  resultText: string;
  cancelled: boolean;
  refreshedAt: number;
}

export const fwState: FirmwareUi = {
  stage: 'idle',
  lastStage: '',
  progress: 0,
  detail: '',
  execution: 0,
  bytes: 0,
  total: 0,
  busy: false,
  ports: [],
  linkPhase: '',
  linkEndpoint: '',
  manifestLoaded: false,
  manifestEntries: 0,
  manifestUrl: '',
  filePath: '',
  downloadedBytes: 0,
  downloadedFromCache: false,
  downloadedSource: '',
  resultOk: null,
  resultText: '',
  cancelled: false,
  refreshedAt: 0
};

/** 车型 → 板子 → 条目 的缓存（一次拉，面板内筛选） */
export const manifestCache = {
  vehicles: [] as string[],
  platforms: [] as string[],
  entries: [] as FirmwareEntry[],
  /** 上一次查询的参数，避免重复请求 */
  loadedVehicle: '',
  loadedPlatform: ''
};

function token(): string {
  try {
    return localStorage.getItem('rgcs.token') ?? '';
  } catch {
    return '';
  }
}

function url(path: string, extra?: Record<string, string>): string {
  const p = new URLSearchParams();
  const t = token();
  if (t !== '') p.set('token', t);
  if (extra !== undefined) {
    for (const [k, v] of Object.entries(extra)) p.set(k, v);
  }
  const qs = p.toString();
  return qs === '' ? path : path + '?' + qs;
}

async function postJson(path: string, body: unknown): Promise<Record<string, unknown>> {
  const res = await fetch(url(path), {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body)
  });
  const text = await res.text();
  try {
    const v: unknown = JSON.parse(text);
    return v !== null && typeof v === 'object' ? (v as Record<string, unknown>) : {};
  } catch {
    return { ok: false, error: text.slice(0, 200) };
  }
}

/** 拉一次状态（端口、链路、索引、当前任务）。 */
export async function refresh(): Promise<void> {
  try {
    const res = await fetch(url('/firmware/status'));
    if (!res.ok) return;
    const v: unknown = await res.json();
    if (v === null || typeof v !== 'object') return;
    const o = v as Record<string, unknown>;
    fwState.stage = typeof o.stage === 'string' ? o.stage : 'idle';
    fwState.progress = typeof o.progress === 'number' ? o.progress : 0;
    fwState.detail = typeof o.detail === 'string' ? o.detail : '';
    fwState.execution = typeof o.execution === 'number' ? o.execution : 0;
    fwState.busy = o.busy === true;
    const link = o.link;
    if (link !== null && typeof link === 'object') {
      const l = link as Record<string, unknown>;
      fwState.linkPhase = typeof l.phase === 'string' ? l.phase : '';
      fwState.linkEndpoint = typeof l.endpoint === 'string' ? l.endpoint : '';
    }
    const ports = Array.isArray(o.ports) ? o.ports : [];
    const list: FirmwarePort[] = [];
    for (const p of ports) {
      if (p === null || typeof p !== 'object') continue;
      const r = p as Record<string, unknown>;
      list.push({
        name: typeof r.name === 'string' ? r.name : '',
        desc: typeof r.desc === 'string' ? r.desc : '',
        kind: typeof r.kind === 'string' ? r.kind : 'unknown'
      });
    }
    fwState.ports = list;
    const m = o.manifest;
    if (m !== null && typeof m === 'object') {
      const r = m as Record<string, unknown>;
      fwState.manifestLoaded = r.loaded === true;
      fwState.manifestEntries = typeof r.entries === 'number' ? r.entries : 0;
      fwState.manifestUrl = typeof r.url === 'string' ? r.url : '';
    }
    fwState.refreshedAt = Date.now();
  } catch {
    /* 后端没起 / 网络抖动：保持上一次状态，不要把界面清空 */
  }
}

/** 拉机型 / 板子 / 条目。`q` 给定时跨机型模糊搜索。 */
export async function loadManifest(vehicle = '', platform = '', q = ''): Promise<void> {
  const extra: Record<string, string> = {};
  if (vehicle !== '') extra.vehicle = vehicle;
  if (platform !== '') extra.platform = platform;
  if (q !== '') extra.q = q;
  try {
    const res = await fetch(url('/firmware/manifest', extra));
    if (!res.ok) return;
    const v: unknown = await res.json();
    if (v === null || typeof v !== 'object') return;
    const o = v as Record<string, unknown>;
    if (Array.isArray(o.vehicles)) {
      manifestCache.vehicles = o.vehicles.filter((x): x is string => typeof x === 'string');
    }
    if (Array.isArray(o.platforms)) {
      manifestCache.platforms = o.platforms.filter((x): x is string => typeof x === 'string');
    }
    if (Array.isArray(o.entries)) {
      const list: FirmwareEntry[] = [];
      for (const e of o.entries) {
        if (e === null || typeof e !== 'object') continue;
        const r = e as Record<string, unknown>;
        list.push({
          board_id: typeof r.board_id === 'number' ? r.board_id : 0,
          url: typeof r.url === 'string' ? r.url : '',
          platform: typeof r.platform === 'string' ? r.platform : '',
          vehicletype: typeof r.vehicletype === 'string' ? r.vehicletype : '',
          version: typeof r.version === 'string' ? r.version : '',
          latest: r.latest === true,
          brand_name: typeof r.brand_name === 'string' ? r.brand_name : '',
          label: typeof r.label === 'string' ? r.label : ''
        });
      }
      manifestCache.entries = list;
    }
    manifestCache.loadedVehicle = vehicle;
    manifestCache.loadedPlatform = platform;
    const m = o.loaded === true;
    fwState.manifestLoaded = m;
    fwState.manifestEntries = typeof o.entries_total === 'number' ? o.entries_total : fwState.manifestEntries;
  } catch {
    /* 同上 */
  }
}

/** 让后端刷新官方索引（几 MB，首次会有等待）。 */
export async function refreshManifest(): Promise<void> {
  await postJson('/firmware/manifest/refresh', {});
}

/** 下载一个固件 URL（进度走 WS）。 */
export async function startDownload(u: string): Promise<string> {
  const r = await postJson('/firmware/download', { url: u });
  if (r.ok !== true)
    return typeof r.error === 'string' ? r.error : tr('full.full-studio.firmwareFeed.downloadCouldNotStart');
  return '';
}

export interface IdentifyInfo {
  board_id: number;
  board_rev: number;
  bl_rev: number;
  flash_size: number;
}

export interface IdentifyResult {
  ok: boolean;
  port: string;
  info: IdentifyInfo | null;
  error: string;
}

/**
 * **只读**识别 bootloader：问它是谁，不写 flash。
 *
 * 存在的意义：Android 上没有 /dev/tty 可试，刷写通道（USB → 127.0.0.1:14551）
 * 到底通不通，只能靠这条"只读握手"来判定。通了再谈写。
 */
export async function identifyBoard(port: string, baud = 115200, enterBootloader = true): Promise<IdentifyResult> {
  const r = await postJson('/firmware/identify', { port, baud, enter_bootloader: enterBootloader });
  const info = r.info;
  const parsed =
    info !== null && typeof info === 'object'
      ? ({
          board_id: Number((info as Record<string, unknown>).board_id ?? 0),
          board_rev: Number((info as Record<string, unknown>).board_rev ?? 0),
          bl_rev: Number((info as Record<string, unknown>).bl_rev ?? 0),
          flash_size: Number((info as Record<string, unknown>).flash_size ?? 0)
        } as IdentifyInfo)
      : null;
  return {
    ok: r.ok === true,
    port: typeof r.port === 'string' ? r.port : port,
    info: parsed,
    error: typeof r.error === 'string' ? r.error : ''
  };
}

export interface FlashOptions {
  port: string;
  baud: number;
  file: string;
  boardId: number | null;
  force: boolean;
  fullErase: boolean;
  restoreLink: boolean;
  /** 断开链路前先发 MAV_CMD 246 param1=3，让飞控自己进 bootloader */
  rebootToBootloader: boolean;
}

/** 开始刷写。**会先断开当前链路**（服务端做），进度走 WS。 */
export async function startFlash(o: FlashOptions): Promise<string> {
  const body: Record<string, unknown> = {
    file: o.file,
    force: o.force,
    full_erase: o.fullErase,
    restore_link: o.restoreLink,
    reboot_to_bootloader: o.rebootToBootloader,
    baud: o.baud
  };
  if (o.port !== '') body.port = o.port;
  if (o.boardId !== null) body.board_id = o.boardId;
  const r = await postJson('/firmware/flash', body);
  if (r.ok !== true)
    return typeof r.error === 'string' ? r.error : tr('full.full-studio.firmwareFeed.flashingCouldNotStart');
  fwState.resultOk = null;
  fwState.resultText = '';
  return '';
}

export async function cancel(): Promise<void> {
  await postJson('/firmware/cancel', {});
  // 顶部「取消」按钮在 DFU 任务期间也要能取消 DFU（DFU 的 busy 与串口独立）
  if (dfuState.busy) await cancelDfu();
}

/** 上传本机选的固件文件，返回后端路径。 */
export async function upload(file: File): Promise<{ path: string; error: string }> {
  try {
    const res = await fetch(url('/firmware/upload', { name: file.name }), {
      method: 'POST',
      headers: { 'Content-Type': 'application/octet-stream' },
      body: file
    });
    const v: unknown = await res.json();
    if (v !== null && typeof v === 'object') {
      const o = v as Record<string, unknown>;
      if (o.ok === true && typeof o.path === 'string') return { path: o.path, error: '' };
      return {
        path: '',
        error: typeof o.error === 'string' ? o.error : tr('full.full-studio.firmwareFeed.uploadFailed')
      };
    }
    return { path: '', error: tr('full.full-studio.firmwareFeed.uploadResponseCouldNotBe') };
  } catch (e) {
    return { path: '', error: String(e) };
  }
}

/**
 * 吃掉一帧。返回 true 表示这帧属于固件子系统。
 *
 * 用 `execution` 过滤迟到帧：一次任务的 done 之后，队列里可能还有几帧旧事件，
 * 不过滤的话进度条会「完成之后又往回跳」。
 */
export function ingestFirmwareFrame(frame: ControlFrame): boolean {
  switch (frame.type) {
    case 'firmware.progress': {
      if (frame.execution !== 0 && fwState.execution !== 0 && frame.execution < fwState.execution) {
        return true;
      }
      fwState.execution = frame.execution;
      fwState.stage = frame.stage;
      fwState.lastStage = frame.stage;
      fwState.progress = frame.progress;
      fwState.detail = frame.detail;
      fwState.bytes = frame.bytes;
      fwState.total = frame.total;
      fwState.busy = !['idle' as string, 'done' as string, 'failed' as string, 'cancelled' as string].includes(
        frame.stage
      );
      if (frame.stage === 'failed' || frame.stage === 'cancelled') {
        fwState.resultOk = false;
        fwState.resultText = frame.detail;
        fwState.cancelled = frame.stage === 'cancelled';
      }
      return true;
    }
    case 'firmware.downloaded': {
      fwState.filePath = frame.path;
      fwState.downloadedBytes = frame.bytes;
      fwState.downloadedFromCache = frame.from_cache;
      fwState.downloadedSource = frame.source;
      return true;
    }
    case 'firmware.result': {
      fwState.resultOk = frame.ok;
      const report = frame.report;
      // DFU 结果复用 firmware.result：成功时 report.transport === 'dfu'，失败 code 以 dfu_ 开头
      const isDfu =
        (frame.ok && report !== null && report.transport === 'dfu') || (!frame.ok && frame.code.startsWith('dfu_'));
      if (frame.ok && report !== null && isDfu) {
        fwState.resultText = dfuResultText(report);
      } else if (frame.ok && report !== null) {
        const r = report;
        const parts: string[] = [];
        if (typeof r.board_id === 'number') parts.push('board_id ' + r.board_id);
        if (typeof r.crc === 'number') parts.push('CRC 0x' + (r.crc >>> 0).toString(16));
        if (typeof r.image_bytes === 'number') parts.push((r.image_bytes / 1024).toFixed(1) + ' KB');
        if (typeof r.elapsed_ms === 'number') parts.push((r.elapsed_ms / 1000).toFixed(1) + ' s');
        fwState.resultText = tr('full.full-studio.firmwareFeed.flashSucceeded') + parts.join(' · ');
      } else {
        fwState.resultText = frame.message !== '' ? frame.message : tr('full.full-studio.firmwareFeed.flashFailed');
      }
      fwState.busy = false;
      if (isDfu) {
        dfuState.busy = false;
        dfuState.resultOk = frame.ok;
        dfuState.lastReport = report;
        dfuState.stage = frame.ok ? 'done' : frame.code === 'dfu_cancelled' ? 'cancelled' : 'failed';
        dfuState.progress = 1;
        if (frame.ok && report !== null) {
          dfuState.resultText = dfuResultText(report);
          dfuState.detail = dfuState.resultText;
          dfuState.execution = fwState.execution;
        } else {
          dfuState.resultText =
            frame.message !== '' ? frame.message : tr('full.full-studio.firmwareFeed.dfuFlashingFailed');
          dfuState.detail = dfuState.resultText;
          dfuState.execution = fwState.execution;
        }
      }
      return true;
    }
    case 'firmware.error': {
      fwState.resultOk = false;
      fwState.resultText =
        frame.code + (frame.message !== '' ? tr('full.full-studio.firmwareFeed.msg') + frame.message : '');
      fwState.busy = false;
      return true;
    }
    case 'firmware.manifest': {
      if (frame.state === 'loading') {
        fwState.detail = tr('full.full-studio.firmwareFeed.downloadingFirmwareIndex');
      } else if (frame.state === 'ready') {
        fwState.manifestLoaded = true;
        fwState.manifestEntries = frame.entries;
        fwState.detail =
          tr('full.full-studio.firmwareFeed.firmwareIndexUpdated') +
          frame.entries +
          tr('full.full-studio.firmwareFeed.entries');
      } else if (frame.state === 'failed') {
        fwState.detail = tr('full.full-studio.firmwareFeed.indexDownloadFailed') + frame.message;
      }
      return true;
    }
    default:
      return false;
  }
}

/** 阶段 → 中文（面板与提示共用，避免两处各写一套）。 */
const STAGE_KEYS: Record<string, MessageKey> = {
  idle: 'full.full-studio.firmwareFeed.idle',
  downloading: 'full.full-studio.firmwareFeed.downloadFirmware',
  preparing: 'full.full-studio.firmwareFeed.readFirmware',
  enter_bootloader: 'full.full-studio.firmwareFeed.enterBootloader',
  identifying: 'full.full-studio.firmwareFeed.identifyDevice',
  opening: 'full.full-studio.firmwareFeed.openUsbDfuDevice',
  erasing: 'full.full-studio.firmwareFeed.eraseFlash',
  programming: 'full.full-studio.firmwareFeed.writeFirmware',
  verifying: 'full.full-studio.firmwareFeed.verifyCrc',
  manifesting: 'full.full-studio.firmwareFeed.leaveDfuReset',
  rebooting: 'full.full-studio.firmwareFeed.rebootFlightController',
  done: 'full.full-studio.firmwareFeed.done',
  failed: 'full.full-studio.firmwareFeed.failed',
  cancelled: 'full.full-studio.firmwareFeed.cancelled'
};

/** 阶段 → 中文（旧调用默认 zh-CN；需要英文时传 locale）。 */
export const STAGE_TEXT: Record<string, string> = Object.fromEntries(
  Object.entries(STAGE_KEYS).map(([stage, key]) => [stage, translate('zh-CN', key)])
);

export function stageText(stage: string, locale: UiLocale = 'zh-CN'): string {
  const key = STAGE_KEYS[stage];
  return key === undefined ? stage : translate(locale, key);
}

/** PX4 官方版本（GitHub Releases）：一条 = 一个 tag 下这块板的一个 .px4 资产 */
export interface Px4Version {
  tag: string;
  channel: string;
  asset: string;
  url: string;
  size: number;
  published: string;
}

/** PX4 版本缓存（按 board_id 拉一次） */
export const px4Cache = {
  boardId: 0,
  boardName: '',
  versions: [] as Px4Version[],
  loaded: false,
  /** 非空 = 这次没拉到，界面直接显示原因（不编造列表） */
  error: ''
};

/**
 * 拉 PX4 官方版本列表。
 *
 * 板名映射在后端（board_id → px4_fmu-v6c 这类），前端只负责渲染。
 * 查不到映射时后端返回 ok:false + error，这里原样透出 —— 「这块板没有 PX4 固件」
 * 与「网络失败」必须能分清。
 */
export async function loadPx4(boardId?: number): Promise<void> {
  const extra: Record<string, string> = {};
  if (boardId !== undefined && boardId > 0) extra.board_id = String(boardId);
  try {
    const res = await fetch(url('/firmware/px4', extra));
    if (!res.ok) {
      px4Cache.error = 'HTTP ' + res.status;
      return;
    }
    const v: unknown = await res.json();
    const o = (v ?? {}) as Record<string, unknown>;
    if (o.ok !== true) {
      px4Cache.error = typeof o.error === 'string' ? o.error : tr('full.full-studio.firmwareFeed.px4IndexUnavailable');
      px4Cache.versions = [];
      px4Cache.loaded = false;
      return;
    }
    px4Cache.boardId = typeof o.board_id === 'number' ? o.board_id : 0;
    px4Cache.boardName = typeof o.board_name === 'string' ? o.board_name : '';
    const list: Px4Version[] = [];
    if (Array.isArray(o.versions)) {
      for (const e of o.versions) {
        if (e === null || typeof e !== 'object') continue;
        const r = e as Record<string, unknown>;
        list.push({
          tag: typeof r.tag === 'string' ? r.tag : '',
          channel: typeof r.channel === 'string' ? r.channel : '',
          asset: typeof r.asset === 'string' ? r.asset : '',
          url: typeof r.url === 'string' ? r.url : '',
          size: typeof r.size === 'number' ? r.size : 0,
          published: typeof r.published === 'string' ? r.published : ''
        });
      }
    }
    px4Cache.versions = list.filter((x) => x.url !== '');
    px4Cache.loaded = true;
    px4Cache.error = '';
  } catch (e) {
    px4Cache.error = e instanceof Error ? e.message : tr('full.full-studio.firmwareFeed.requestFailed');
  }
}

// ============================================================================
// 原生 USB DFU（proto/firmware.md §8）
// ----------------------------------------------------------------------------
// 独立于串口刷写：自己的设备列表 / busy / 结果；进度帧复用 firmware.progress，
// 结果帧复用 firmware.result（成功 report.transport='dfu'；失败 code='dfu_failed'|'dfu_cancelled'）。
// 这样不用改 decode.ts / App.svelte 的帧路由。
// ============================================================================

/** `GET /firmware/dfu/devices` 的一项（与 firmware::dfu_usb::DfuDeviceInfo 对应）。 */
export interface DfuDevice {
  id: string;
  vendor_id: number;
  product_id: number;
  manufacturer: string;
  product: string;
  serial: string;
  bus_id: string;
  interface_number: number;
  alternate_setting: number;
  /** `dfu` = 可直接刷写；`runtime` = 只能 DETACH，需要重新上电进 DFU */
  mode: string;
  protocol: number;
  interface_name: string;
  dfuse: boolean;
  memory_summary: string;
}

export interface DfuUi {
  devices: DfuDevice[];
  devicesLoading: boolean;
  devicesError: string;
  devicesHint: string;
  usbAvailable: boolean;
  loaded: boolean;
  busy: boolean;
  stage: string;
  progress: number;
  detail: string;
  execution: number;
  /** 选中的 bootloader 文件在后端缓存目录里的路径 */
  filePath: string;
  fileName: string;
  resultOk: boolean | null;
  resultText: string;
  lastReport: Record<string, unknown> | null;
  refreshedAt: number;
}

export const dfuState: DfuUi = {
  devices: [],
  devicesLoading: false,
  devicesError: '',
  devicesHint: '',
  usbAvailable: true,
  loaded: false,
  busy: false,
  stage: 'idle',
  progress: 0,
  detail: '',
  execution: 0,
  filePath: '',
  fileName: '',
  resultOk: null,
  resultText: '',
  lastReport: null,
  refreshedAt: 0
};

/** 把 DFU 成功报告变成一句人话（面板与共享结果区共用）。 */
export function dfuResultText(report: Record<string, unknown>): string {
  const parts: string[] = [];
  if (typeof report.mode === 'string')
    parts.push(report.mode === 'dfuse' ? 'DfuSe' : tr('full.full-studio.firmwareFeed.standardDfu'));
  if (report.verified === true) parts.push(tr('full.full-studio.firmwareFeed.verifiedByReadBack'));
  else if (typeof report.verify_skipped === 'string' && report.verify_skipped !== '')
    parts.push(tr('full.full-studio.firmwareFeed.notVerified') + report.verify_skipped);
  else parts.push(tr('full.full-studio.firmwareFeed.noReadBackVerification'));
  if (typeof report.image_bytes === 'number') parts.push((report.image_bytes / 1024).toFixed(1) + ' KB');
  if (typeof report.start_address === 'number' && report.start_source !== 'standard') {
    parts.push('@0x' + (report.start_address >>> 0).toString(16).padStart(8, '0'));
  }
  if (report.manifest === true) {
    const m = typeof report.manifest_outcome === 'string' ? report.manifest_outcome : '';
    parts.push(
      m === 'timed_out'
        ? tr('full.full-studio.firmwareFeed.manifestSentResetNotConfirmed')
        : tr('full.full-studio.firmwareFeed.leftDfu')
    );
  }
  if (typeof report.elapsed_ms === 'number') parts.push((report.elapsed_ms / 1000).toFixed(1) + ' s');
  return tr('full.full-studio.firmwareFeed.dfuFlashingSucceeded') + parts.join(' · ');
}

/** 拉一次 DFU 设备列表（枚举 USB；无设备是成功 + 提示，不是错误）。 */
export async function loadDfuDevices(): Promise<void> {
  dfuState.devicesLoading = true;
  try {
    const res = await fetch(url('/firmware/dfu/devices'));
    const text = await res.text();
    let v: Record<string, unknown> = {};
    try {
      const parsed: unknown = JSON.parse(text);
      if (parsed !== null && typeof parsed === 'object') v = parsed as Record<string, unknown>;
    } catch {
      v = { ok: false, error: 'HTTP ' + res.status + tr('full.full-studio.firmwareFeed.msg') + text.slice(0, 160) };
    }
    dfuState.usbAvailable = v.usb_available !== false;
    if (v.ok !== true) {
      dfuState.devices = [];
      dfuState.devicesHint = '';
      dfuState.devicesError =
        typeof v.error === 'string' ? v.error : tr('full.full-studio.firmwareFeed.failedToEnumerateUsbDfu');
    } else {
      const raw = Array.isArray(v.devices) ? v.devices : [];
      const list: DfuDevice[] = [];
      for (const item of raw) {
        if (item === null || typeof item !== 'object') continue;
        const r = item as Record<string, unknown>;
        list.push({
          id: typeof r.id === 'string' ? r.id : '',
          vendor_id: typeof r.vendor_id === 'number' ? r.vendor_id : 0,
          product_id: typeof r.product_id === 'number' ? r.product_id : 0,
          manufacturer: typeof r.manufacturer === 'string' ? r.manufacturer : '',
          product: typeof r.product === 'string' ? r.product : '',
          serial: typeof r.serial === 'string' ? r.serial : '',
          bus_id: typeof r.bus_id === 'string' ? r.bus_id : '',
          interface_number: typeof r.interface_number === 'number' ? r.interface_number : 0,
          alternate_setting: typeof r.alternate_setting === 'number' ? r.alternate_setting : 0,
          mode: typeof r.mode === 'string' ? r.mode : 'unknown',
          protocol: typeof r.protocol === 'number' ? r.protocol : 0,
          interface_name: typeof r.interface_name === 'string' ? r.interface_name : '',
          dfuse: r.dfuse === true,
          memory_summary: typeof r.memory_summary === 'string' ? r.memory_summary : ''
        });
      }
      dfuState.devices = list.filter((d) => d.id !== '');
      dfuState.devicesError = '';
      dfuState.devicesHint = typeof v.hint === 'string' ? v.hint : '';
    }
    dfuState.loaded = true;
  } catch (e) {
    dfuState.devicesError =
      tr('full.full-studio.firmwareFeed.cannotConnectToBackend') + (e instanceof Error ? e.message : String(e));
  } finally {
    dfuState.devicesLoading = false;
    dfuState.refreshedAt = Date.now();
  }
}

/** 拉一次 DFU 任务状态（页面刷新后恢复进度/结果）。 */
export async function refreshDfu(): Promise<void> {
  try {
    const res = await fetch(url('/firmware/dfu/status'));
    if (!res.ok) return;
    const v: unknown = await res.json();
    if (v === null || typeof v !== 'object') return;
    const o = v as Record<string, unknown>;
    if (o.ok !== true) return;
    dfuState.usbAvailable = o.usb_available !== false;
    dfuState.busy = o.busy === true;
    dfuState.stage = typeof o.stage === 'string' ? o.stage : 'idle';
    dfuState.progress = typeof o.progress === 'number' ? o.progress : 0;
    dfuState.detail = typeof o.detail === 'string' ? o.detail : '';
    dfuState.execution = typeof o.execution === 'number' ? o.execution : 0;
    if (o.last_report !== null && typeof o.last_report === 'object') {
      dfuState.lastReport = o.last_report as Record<string, unknown>;
      // 页面刷新/重新挂载后恢复上一次成功结果（只在还没有新结果时）
      if (!dfuState.busy && dfuState.resultOk === null) {
        dfuState.resultOk = true;
        dfuState.resultText = dfuResultText(dfuState.lastReport);
        dfuState.detail = dfuState.resultText;
        dfuState.stage = 'done';
        dfuState.progress = 1;
      }
    }
    // 后端已有任务在跑（如刷新了页面）：把快照镜像进共享进度，让顶部进度条也显示
    if (dfuState.busy) {
      fwState.busy = true;
      fwState.stage = dfuState.stage;
      fwState.progress = dfuState.progress;
      fwState.detail = dfuState.detail;
      fwState.execution = dfuState.execution;
    }
  } catch {
    /* 后端没起 / 网络抖动：保持上一次状态 */
  }
}

export interface DfuFlashOptions {
  /** 后端能打开的 `.bin` / `.hex` 路径（通常来自 upload() 的返回值） */
  file: string;
  /** `GET /firmware/dfu/devices` 的 id；空串 = 第一个 DFU 模式设备 */
  deviceId: string;
  /** DfuSe 起始地址覆盖；null = 自动（HEX 自带地址 / 第一个可写段） */
  startAddress: number | null;
  verify: boolean;
  leave: boolean;
}

/** 开始 USB DFU 刷写。**不碰串口/MAVLink 链路**；进度走 firmware.progress，结果走 firmware.result。 */
export async function startDfuFlash(o: DfuFlashOptions): Promise<string> {
  const body: Record<string, unknown> = { file: o.file, verify: o.verify, leave: o.leave };
  if (o.deviceId !== '') body.device_id = o.deviceId;
  if (o.startAddress !== null) body.start_address = o.startAddress;
  let r: Record<string, unknown> = {};
  try {
    r = await postJson('/firmware/dfu/flash', body);
  } catch (e) {
    return tr('full.full-studio.firmwareFeed.cannotConnectToBackend') + (e instanceof Error ? e.message : String(e));
  }
  if (r.ok !== true)
    return typeof r.error === 'string' ? r.error : tr('full.full-studio.firmwareFeed.dfuFlashingCouldNotStart');
  dfuState.busy = true;
  dfuState.resultOk = null;
  dfuState.resultText = '';
  dfuState.stage = 'preparing';
  dfuState.progress = 0;
  dfuState.detail = tr('full.full-studio.firmwareFeed.startingDfuFlashing');
  return '';
}

/** 取消 DFU 任务（在下一个扇区/块边界生效；取消后不会 manifest）。 */
export async function cancelDfu(): Promise<void> {
  try {
    await postJson('/firmware/dfu/cancel', {});
    dfuState.detail = tr('full.full-studio.firmwareFeed.dfuCancellationRequestedWaitingFor');
  } catch {
    /* 状态以 result 帧为准 */
  }
}
