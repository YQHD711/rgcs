/**
 * RTK 状态（`rtk.status` / `rtk.gps` 帧）+ NTRIP 启停。
 *
 * 为什么状态是普通对象而不是 $state：这两个帧 1 Hz，面板按需读；
 * 放进响应式系统只会让整棵树每秒重建一次，而它展示的是几个数字。
 * 面板用 $state 镜像（见 RtkPanel 的 `rtk` 派生），刷新频率由帧决定。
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
import type { RtkGpsFrame, RtkStatusFrame } from '../lib/decode';

export interface RtkState extends RtkStatusFrame {
  /** 差分质量（`rtk.gps` 帧） */
  gps: RtkGpsFrame | null;
  /** 因注入通道满而丢掉的字节 */
  dropped: number;
  /** 操作反馈，与后端返回的 error 分开 */
  note: string;
}

/**
 * 数据源类型，名字对齐 MP 的串口下拉：NTRIP / COMx / UDP Host / UDP Client / TCP Client。
 *
 * 五种的差别只在「怎么拿到那条字节流」，后面的解析、分片、注入完全一样——
 * 所以后端把它们归成两类（见 crates/server/src/rtk.rs 的 start()）。
 */
export type RtkMode = 'ntrip' | 'serial' | 'udp-host' | 'udp-client' | 'tcp-client';

export interface RtkForm {
  mode: RtkMode;
  host: string;
  port: number;
  mount: string;
  user: string;
  pass: string;
  sendGga: boolean;
  serialPort: string;
  baud: number;
  /** GGA 来源：auto / vehicle / manual / map-center / map-picked / ip */
  ggaMode: string;
  ggaLat: number;
  ggaLon: number;
  ggaAlt: number;
}

export const rtk = $state<RtkState>({
  type: 'rtk.status',
  state: 'idle',
  host: '',
  port: 0,
  mount: '',
  source: '',
  bytes: 0,
  frames: 0,
  bps: 0,
  error: '',
  gga_source: '',
  gga_lat: null,
  gga_lon: null,
  rtcm: null,
  uptime_s: 0,
  gps: null,
  dropped: 0,
  /** 操作反馈（提交成功/失败），与后端返回的 error 分开 */
  note: ''
});

/** 切换 GGA 来源时调用：清掉去重缓存，保证新模式的值一定会推上去 */
export function resetGgaPushCache(): void {
  lastPushed = null;
}

export function setRtkNote(s: string): void {
  rtk.note = s;
}

export function ingestRtkStatus(f: RtkStatusFrame): void {
  const prev = rtk.state;
  rtk.state = f.state;
  rtk.host = f.host;
  rtk.port = f.port;
  rtk.mount = f.mount;
  rtk.bytes = f.bytes;
  rtk.frames = f.frames;
  rtk.gga_source = f.gga_source;
  rtk.gga_lat = f.gga_lat;
  rtk.gga_lon = f.gga_lon;
  rtk.rtcm = f.rtcm;
  rtk.bps = f.bps;
  rtk.error = f.error;
  rtk.uptime_s = f.uptime_s;
  rtk.source = f.source;

  // 提示语的归宿：
  //   connecting → 保留「已提交，等待回应」；
  //   streaming  → 连上了，不需要提示；
  //   error      → 错误已经在 error 字段里显示，提示语清掉；
  //   idle       → 断开后显示 3 秒再清。
  if (f.state === 'streaming') {
    if (prev !== 'streaming' && rtk.note !== '') rtk.note = '';
  } else if (f.state === 'error') {
    rtk.note = '';
  } else if (f.state === 'idle' && prev !== 'idle') {
    window.setTimeout(() => {
      if (rtk.state === 'idle') rtk.note = '';
    }, 3000);
  }
}

export function ingestRtkGps(f: RtkGpsFrame): void {
  rtk.gps = f;
  rtk.dropped = f.dropped_bytes;
}

export async function startRtk(input: RtkForm): Promise<void> {
  rtk.note = '';
  const cfg = { ...input };

  // ---- 提交前自检 ----
  //
  // 「端口填成 8002、挂载点留空或填成 2101」是现场最容易犯的错，而且症状是
  // 「caster 连上就断」，完全看不出是参数填反了。这里直接拦住并说清楚。
  const portOk = Number.isInteger(cfg.port) && cfg.port > 0 && cfg.port < 65536;
  if (!portOk) {
    rtk.note = tr('full.full-studio.rtkFeed.portMustBeAnInteger') + cfg.port + tr('full.full-studio.rtkFeed.msg');
    return;
  }
  if (cfg.mode === 'ntrip') {
    const mountLooksLikePort = /^\d{2,5}$/.test(cfg.mount.trim());
    if (mountLooksLikePort) {
      rtk.note =
        tr('full.full-studio.rtkFeed.theMountPointIsNumeric') +
        cfg.mount +
        tr('full.full-studio.rtkFeed.thePortAndMountPoint');
      return;
    }
    if (cfg.mount.trim() === '') {
      rtk.note = tr('full.full-studio.rtkFeed.ntripRequiresAMountPoint');
      return;
    }
  }
  try {
    const r = await fetch('/rtk/start', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        mode: cfg.mode,
        host: cfg.host.trim(),
        port: cfg.port,
        mount: cfg.mount.trim(),
        user: cfg.user,
        pass: cfg.pass,
        send_gga: cfg.sendGga,
        serial_port: cfg.serialPort,
        baud: cfg.baud,
        gga_mode: cfg.ggaMode,
        gga_lat: cfg.ggaMode === 'manual' ? cfg.ggaLat : null,
        gga_lon: cfg.ggaMode === 'manual' ? cfg.ggaLon : null,
        gga_alt: cfg.ggaMode === 'manual' ? cfg.ggaAlt : null
      })
    });
    if (!r.ok) {
      rtk.note = tr('full.full-studio.rtkFeed.submitFailed') + r.status + ' ' + (await r.text());
      return;
    }
    rtk.note = tr('full.full-studio.rtkFeed.connectionSubmittedWaitingForThe');
  } catch {
    rtk.note = tr('full.full-studio.rtkFeed.theBackendDidNotRespond');
  }
}

/**
 * 把当前地图坐标推给后端（用于 gga_mode = map-center / map-picked）。
 *
 * 节流由调用方做：地图中心每次拖动都变，1 秒一次足够——GGA 本来就是 5 秒一报。
 */
let lastGgaPush = 0;
let lastPushed: { lat: number; lon: number } | null = null;

export async function pushMapGga(lat: number, lon: number, immediate = false): Promise<void> {
  const now = performance.now();
  // 坐标没变就不重复发（effects 在多个面板里都可能触发）
  if (lastPushed !== null && lastPushed.lat === lat && lastPushed.lon === lon) return;
  if (!immediate && now - lastGgaPush < 1000) return;
  lastGgaPush = now;
  lastPushed = { lat, lon };
  try {
    await fetch('/rtk/gga', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ lat, lon })
    });
  } catch {
    /* 离线：下次再推 */
  }
}

export async function stopRtk(): Promise<void> {
  try {
    await fetch('/rtk/stop', { method: 'POST' });
    rtk.note = tr('full.full-studio.rtkFeed.disconnected');
    window.setTimeout(() => {
      if (rtk.note === tr('full.full-studio.rtkFeed.disconnected')) rtk.note = '';
    }, 3000);
  } catch {
    rtk.note = tr('full.full-studio.rtkFeed.theBackendDidNotRespond2');
  }
}

export async function refreshRtkStatus(): Promise<void> {
  try {
    const r = await fetch('/rtk/status', { cache: 'no-store' });
    if (!r.ok) return;
    const j = (await r.json()) as RtkStatusFrame;
    ingestRtkStatus({ ...j, type: 'rtk.status' });
  } catch {
    /* 离线：保持现状 */
  }
}
