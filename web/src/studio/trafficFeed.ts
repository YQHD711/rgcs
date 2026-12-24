/**
 * ADS-B / Remote ID 交通态势通道。
 *
 * 数据源是 raw 通道的 MAVLink 消息（不需要服务端新增解析）：
 *   - ADSB_VEHICLE(246)：ADS-B / FLARM 接收机转发的空中交通，经飞控 MAVLink 透传；
 *   - OPEN_DRONE_ID_LOCATION(12901) + BASIC_ID(12900)：Remote ID 上报的其它无人机。
 *
 * 为什么放在前端消费：raw 通道已经用 `setWant` 做多面板订阅并集、`addRawObserver`
 * 逐帧回调（见 rawFeed.ts）。交通目标只是"把两类消息折成一张带 TTL 的表"，
 * 没有跨会话持久化的价值，放前端能让服务端保持与消息种类无关。
 *
 * 纪律：
 *   1. **坐标单位**：degE7 → deg；altitude 是 mm（ASL）；heading 是 cdeg；速度 cm/s。
 *      单位换算只在这里做一次（对照 telemetry/fields.rs 的 SI 铁律）。
 *   2. **TTL 剔除**：交通目标会消失（飞出接收范围/停止广播）。超过 TRAFFIC_TTL_MS
 *      没再收到就视为丢失，不能让幽灵目标一直挂在地图上。
 *   3. **invalid 哨兵**：mavlink 用 INT32_MAX/UINT16_MAX 等表示"未知"，必须当成缺值，
 *      否则会在地图上画出 (0,0) 或 655.35 m/s 的荒唐目标。
 *   4. **只做展示**：这里没有任何"避让/告警解除"的判断，和 gnssFeed 一样不下结论。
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
import { addRawObserver, setWant, dropWant } from './rawFeed.ts';
import type { RawFrame } from '../lib/decode.ts';

/** 超过这个时间没有新帧就剔除（ADSB 通常 1 Hz，Remote ID 1–5 Hz；允许丢几帧）。 */
export const TRAFFIC_TTL_MS = 12000;
/** 面板可见时最多保留的目标数（防止长时运行把表撑爆）。 */
export const TRAFFIC_MAX = 64;

export type TrafficSource = 'adsb' | 'remoteid';

export interface TrafficTarget {
  /** 稳定唯一键：ADS-B 用 ICAO 地址，Remote ID 用 uas_id。 */
  id: string;
  source: TrafficSource;
  /** WGS-84 度 */
  lat: number;
  lon: number;
  /** 海拔 m（ASL）；缺值为 null */
  altMsl: number | null;
  /** 相对高度 m（Remote ID 的 height）；缺值为 null，adsb 没有此字段 */
  height: number | null;
  /** 对地航向 deg（0=北，顺时针）；缺值为 null */
  heading: number | null;
  /** 对地速度 m/s；缺值为 null */
  speed: number | null;
  /** 垂直速度 m/s（正=上升）；缺值为 null */
  vertSpeed: number | null;
  /** 呼号 / UAS ID；空串表示没上报 */
  label: string;
  /** 发射机/机型描述（adsb emitter_type 或 odid ua_type 的数值，未映射时保留数字串） */
  kind: string;
  /** 最近一帧的本地接收时刻（performance.now() 近似 epoch 无关，用 Date.now()） */
  lastSeen: number;
}

/** 本机位置（来自遥测字段 7/8，deg）。没有位置时相对量为 null。 */
export interface OwnPosition {
  lat: number;
  lon: number;
}

/** 相对方位与距离（大圆近似，仅用于显示，不做导航）。 */
export interface TrafficRelative {
  /** 水平距离 m */
  distanceM: number;
  /** 相对本机航向的方位 deg（0=正前，顺时针）；本机航向未知时为对地真方位 */
  bearingDeg: number | null;
}

const targets = new Map<string, TrafficTarget>();
let own: OwnPosition | null = null;
let ownHeading: number | null = null;
let seen = 0;
let lastFrameAt = 0;

const WANT_ID = 'traffic';
const TRAFFIC_MSGS = [
  'ADSB_VEHICLE',
  'OPEN_DRONE_ID_LOCATION',
  'OPEN_DRONE_ID_BASIC_ID',
  // 本机位置：算相对距离/方位用。GLOBAL_POSITION_INT 的 lat/lon 也是 degE7。
  'GLOBAL_POSITION_INT'
];
let observerStop: (() => void) | null = null;
/** 引用计数：地图与交通面板可同时消费，任一卸载不应掐断另一个的数据。 */
let consumers = 0;

/** 从 raw 帧的 fields 里取有限数；非法/哨兵返回 null。 */
function finite(v: unknown): number | null {
  if (typeof v !== 'number') return null;
  return Number.isFinite(v) ? v : null;
}

/** mavlink 数组字段（char[9]/uint8[20]）经 serde 可能是数组，也可能是字符串。 */
function textOf(v: unknown): string {
  if (typeof v === 'string') return v.replace(/\0/g, '').trim();
  if (Array.isArray(v)) {
    const chars = v
      .map((b) => (typeof b === 'number' ? b : 0))
      .filter((b) => b > 0 && b < 127)
      .map((b) => String.fromCharCode(b));
    return chars.join('').trim();
  }
  return '';
}

/** degE7 → deg；INT32_MAX(2147483647) 是 invalid。 */
function degE7(v: unknown): number | null {
  const n = finite(v);
  if (n === null || n === 2147483647 || n === 0) return null;
  return n / 1e7;
}

/** cdeg → deg；UNIT16_MAX(65535) / 36100 是 unknown。 */
function cdeg(v: unknown): number | null {
  const n = finite(v);
  if (n === null || n === 65535 || n === 36100) return null;
  return n / 100;
}

/** cm/s → m/s；UINT16_MAX(65535)/INT16_MAX(32767) 是 unknown。 */
function cmps(v: unknown): number | null {
  const n = finite(v);
  if (n === null || n === 65535 || n === 32767 || n === -32768) return null;
  return n / 100;
}

/** Remote ID 的速度哨兵用原始 cm/s 判断（horizontal 25500 / vertical 6300）。 */
function cmpsOd(v: unknown, sentinel: number): number | null {
  const n = finite(v);
  if (n === null || n === sentinel) return null;
  return n / 100;
}

const ADSB_EMITTER: Record<number, string> = {
  get 0() {
    return tr('full.full-studio.trafficFeed.unknown');
  },
  get 1() {
    return tr('full.full-studio.trafficFeed.light');
  },
  get 2() {
    return tr('full.full-studio.trafficFeed.heavy');
  },
  get 3() {
    return tr('full.full-studio.trafficFeed.rotorcraft');
  },
  get 4() {
    return tr('full.full-studio.trafficFeed.glider');
  },
  get 5() {
    return tr('full.full-studio.trafficFeed.airship');
  },
  get 6() {
    return tr('full.full-studio.trafficFeed.drone');
  },
  get 7() {
    return tr('full.full-studio.trafficFeed.other');
  }
};

const ODID_UA: Record<number, string> = {
  get 0() {
    return tr('full.full-studio.trafficFeed.undeclared');
  },
  get 1() {
    return tr('full.full-studio.trafficFeed.fixedWing');
  },
  get 2() {
    return tr('full.full-studio.trafficFeed.rotorcraft');
  },
  get 3() {
    return tr('full.full-studio.trafficFeed.vtol');
  },
  get 4() {
    return tr('full.full-studio.trafficFeed.handLaunched');
  },
  get 5() {
    return tr('full.full-studio.trafficFeed.other');
  }
};

function put(t: TrafficTarget): void {
  if (targets.size >= TRAFFIC_MAX && !targets.has(t.id)) {
    // 已满时淘汰最旧的一个，保证新目标（更相关）能进来
    let oldest: string | null = null;
    let oldestAt = Infinity;
    for (const [k, v] of targets) {
      if (v.lastSeen < oldestAt) {
        oldestAt = v.lastSeen;
        oldest = k;
      }
    }
    if (oldest !== null) targets.delete(oldest);
  }
  targets.set(t.id, t);
  seen++;
  lastFrameAt = Date.now();
}

function ingestAdsb(v: Record<string, unknown>, now: number): void {
  const lat = degE7(v.lat);
  const lon = degE7(v.lon);
  if (lat === null || lon === null) return; // 没坐标的目标画不出来，直接丢
  const icao = finite(v.ICAO_address);
  const id = 'adsb:' + String(icao ?? (textOf(v.callsign) || 'unknown'));
  const altMm = finite(v.altitude);
  put({
    id,
    source: 'adsb',
    lat,
    lon,
    altMsl: altMm !== null && altMm !== 2147483647 ? altMm / 1000 : null,
    height: null,
    heading: cdeg(v.heading),
    speed: cmps(v.hor_velocity),
    vertSpeed: cmps(v.ver_velocity),
    label: textOf(v.callsign),
    kind: ADSB_EMITTER[finite(v.emitter_type) ?? 0] ?? 'ADS-B',
    lastSeen: now
  });
}

function ingestRemoteId(v: Record<string, unknown>, uasById: Map<string, string>, now: number): void {
  const lat = degE7(v.latitude);
  const lon = degE7(v.longitude);
  if (lat === null || lon === null) return; // lat/lon=0 表示 unknown，不画
  const mac = textOf(v.id_or_mac);
  const uas = uasById.get(mac) ?? mac;
  const id = 'odid:' + (uas || 'unknown');
  const altBaro = finite(v.altitude_barometric);
  const altGeo = finite(v.altitude_geodetic);
  const height = finite(v.height);
  put({
    id,
    source: 'remoteid',
    lat,
    lon,
    altMsl: altGeo !== null && altGeo !== -1000 ? altGeo : altBaro !== null && altBaro !== -1000 ? altBaro : null,
    height: height !== null && height !== -1000 ? height : null,
    heading: cdeg(v.direction),
    speed: cmpsOd(v.speed_horizontal, 25500),
    vertSpeed: cmpsOd(v.speed_vertical, 6300),
    label: uas || 'Remote ID',
    kind: ODID_UA[finite(v.ua_type) ?? 0] ?? 'Remote ID',
    lastSeen: now
  });
}

/** BASIC_ID 的 uas_id 用 id_or_mac 作键，Location 帧按同样的键关联。 */
const uasById = new Map<string, string>();

/** 吃掉一条 raw 帧；返回是否为此模块关心的消息。 */
export function ingestTrafficRaw(frame: RawFrame): boolean {
  const msg = frame.msg;
  if (!TRAFFIC_MSGS.includes(msg)) return false;
  const v = (frame.fields ?? {}) as Record<string, unknown>;
  const now = Date.now();
  if (msg === 'GLOBAL_POSITION_INT') {
    // 本机位置（不是交通目标，不进 targets 表）
    const lat = degE7(v.lat);
    const lon = degE7(v.lon);
    if (lat !== null && lon !== null) {
      own = { lat, lon };
      const hdg = cdeg(v.hdg); // cdeg，0..35999
      if (hdg !== null) ownHeading = hdg;
    }
    return true;
  }
  if (msg === 'ADSB_VEHICLE') {
    ingestAdsb(v, now);
  } else if (msg === 'OPEN_DRONE_ID_BASIC_ID') {
    const mac = textOf(v.id_or_mac);
    if (mac !== '') uasById.set(mac, textOf(v.uas_id));
  } else if (msg === 'OPEN_DRONE_ID_LOCATION') {
    ingestRemoteId(v, uasById, now);
  }
  return true;
}

/** 由遥测快照更新本机位置/航向（字段 7=lat 8=lon，deg）；值为 NaN 表示无数据。 */
export function noteOwnPosition(lat: number, lon: number, headingDeg?: number): void {
  if (Number.isFinite(lat) && Number.isFinite(lon)) own = { lat, lon };
  if (headingDeg !== undefined) {
    ownHeading = Number.isFinite(headingDeg) ? headingDeg : null;
  }
}

/** 当前存活目标（已剔除过期），按最近更新优先。 */
export function trafficTargets(): TrafficTarget[] {
  const now = Date.now();
  const out: TrafficTarget[] = [];
  for (const [k, t] of targets) {
    if (now - t.lastSeen > TRAFFIC_TTL_MS) {
      targets.delete(k);
      continue;
    }
    out.push(t);
  }
  out.sort((a, b) => b.lastSeen - a.lastSeen);
  return out;
}

/** 相对本机的距离(m)与方位(deg,真北)。本机位置未知时返回 null。 */
export function relativeTo(t: TrafficTarget): TrafficRelative | null {
  if (own === null) return null;
  const dLat = ((t.lat - own.lat) * Math.PI) / 180;
  const dLon = ((t.lon - own.lon) * Math.PI) / 180;
  const la1 = (own.lat * Math.PI) / 180;
  const la2 = (t.lat * Math.PI) / 180;
  const a = Math.sin(dLat / 2) ** 2 + Math.cos(la1) * Math.cos(la2) * Math.sin(dLon / 2) ** 2;
  const distanceM = 6371000 * 2 * Math.atan2(Math.sqrt(a), Math.sqrt(1 - a));
  const y = Math.sin(dLon) * Math.cos(la2);
  const x = Math.cos(la1) * Math.sin(la2) - Math.sin(la1) * Math.cos(la2) * Math.cos(dLon);
  const trueBearing = ((Math.atan2(y, x) * 180) / Math.PI + 360) % 360;
  const bearingDeg = ownHeading === null ? trueBearing : (trueBearing - ownHeading + 360) % 360;
  return { distanceM, bearingDeg };
}

export const trafficStats = {
  get seen(): number {
    return seen;
  },
  get lastFrameAt(): number {
    return lastFrameAt;
  },
  get count(): number {
    return targets.size;
  }
};

/** 面板挂载：声明 raw 订阅并挂观察者。引用计数，多个消费者各自挂载/卸载互不干扰。 */
export function startTraffic(): void {
  consumers++;
  if (consumers === 1) {
    setWant(WANT_ID, TRAFFIC_MSGS, 10);
    if (observerStop === null) {
      observerStop = addRawObserver((_entry, frame) => ingestTrafficRaw(frame));
    }
  }
}

/** 面板卸载：最后一个消费者离开时才撤销订阅与观察者。 */
export function stopTraffic(): void {
  if (consumers === 0) return;
  consumers--;
  if (consumers === 0) {
    dropWant(WANT_ID);
    if (observerStop !== null) {
      observerStop();
      observerStop = null;
    }
  }
}

/** 仅供单测重置引用计数。 */
export function __testResetConsumers(): void {
  consumers = 0;
  if (observerStop !== null) {
    observerStop();
    observerStop = null;
  }
  dropWant(WANT_ID);
  resetTraffic();
}

/** 清空全部目标（断线重连时对旧态势不留恋）。 */
export function resetTraffic(): void {
  targets.clear();
  uasById.clear();
  own = null;
  ownHeading = null;
  seen = 0;
  lastFrameAt = 0;
}

/** 仅供单测：直接注入一帧 fields，不依赖 raw 传输。 */
export function __testIngest(msg: string, fields: Record<string, unknown>): boolean {
  return ingestTrafficRaw({ msg, fields } as RawFrame);
}
