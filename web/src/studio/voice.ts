/**
 * 语音播报（对标 Mission Planner 的 Speech）：事件播报 + 低电量告警。
 *
 * 分两层：
 *   1. 纯逻辑 `createVoiceLogic` —— 只吃「状态快照 + 当前时间」，吐「本轮要播报的文本」。
 *      没有浏览器依赖、没有定时器、不读 Date：Node 里可以直接单测（scripts/test-voice.mjs）。
 *   2. 薄封装 `createVoiceEngine` —— 把 App 的 onLink / onArmed / onBatteryPct / onMode /
 *      onStatustext 调用转成快照喂给状态机，再用浏览器 Web Speech API 朗读返回的文本。
 *
 * 设计约束：
 *   * 默认关闭（opt-in），开关与低电量阈值只存本机 localStorage（rgcs. 前缀），
 *     不进后端 settings——它跟飞控、跟 data/ 目录被同步到别的设备没有关系。
 *   * 只在事件发生/状态变化时播报。第一次拿到的状态（链路在线、armed、模式、第一份
 *     有效电量）只建立基线，不播报——页面刷新不该把当前状态再念一遍。
 *   * 关闭时仍然跟踪状态基线（只是不播、不排队），重新打开后不会补报旧事件。
 *   * 同一事件文本在 repeatWindowMs 内只播一次：链路抖动、模式来回切、飞控重复
 *     STATUSTEXT 都不会刷屏。低电量另有 latch + 滞回，不依赖这个窗口。
 *   * 没有 window / speechSynthesis / SpeechSynthesisUtterance 时安全降级为 no-op。
 *
 * 遥测字段来源（不要凭名字猜，id 与 lib/fields.ts / proto/frames.md §3 一致）：
 *   * 解锁：field 36 armed（HEARTBEAT.base_mode & 0x80），> 0.5 视为已解锁。
 *   * 低电：field 23 battery_remaining（SYS_STATUS.battery_remaining，%，-1 = 未知）。
 *     只在 (0, 100] 内视为有效；0 与负数/越界是飞控「未配置电池监测」的哨兵
 *     （StatusPanel 同样把 0 当缺失），不据此报警。不使用电压：电芯数不定，单节
 *     电压必须靠猜测，误报代价大。
 *   * 模式：field 37 custom_mode + field 39 autopilot，由 App 调 lib/vehicleMode.ts 的
 *     modeName() 翻成模式名后传入（status.mode 字段后端当前恒为 None，不可用）。
 *   * 链路：控制帧 link.status 的 phase / vehicle / hb_age_s。vehicle = 3 秒内有心跳
 *     （后端派生量），phase = gcsd ↔ 飞控链路阶段。页面 ↔ gcsd 的 WebSocket 状态
 *     不参与——它重连抖动更频繁，语义也不同。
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
/* ==========================================================================
 * 偏好存储
 * ========================================================================== */

/** 语音总开关（'1' 开 / '0' 关）。默认关。 */
export const VOICE_ALERTS_KEY = 'rgcs.voiceAlerts';
/** 低电量告警阈值（剩余电量百分比，整数）。默认 20。 */
export const VOICE_LOW_BATTERY_KEY = 'rgcs.voiceLowBatteryPct';

export const DEFAULT_LOW_BATTERY_PCT = 20;
export const MIN_LOW_BATTERY_PCT = 5;
export const MAX_LOW_BATTERY_PCT = 90;
/** 低电已报后，电量回升到「阈值 + 余量」才重新布防，防止在阈值线附近抖动时反复播报。 */
export const DEFAULT_LOW_BATTERY_RESET_MARGIN = 3;
/** 同一事件文本在这个窗口内只播一次（ms）。 */
export const DEFAULT_REPEAT_WINDOW_MS = 8000;
/** STATUSTEXT 只念 ERROR(3) 及更严重的（0 EMERGENCY / 1 ALERT / 2 CRITICAL / 3 ERROR）。 */
export const DEFAULT_STATUSTEXT_MAX_SEVERITY = 3;
/** 单条 STATUSTEXT 最多念多少个字符，避免飞控灌一条超长文本把语音队列堵死。 */
export const DEFAULT_STATUSTEXT_MAX_CHARS = 200;
export const DEFAULT_VOICE_LANG = 'zh-CN';
export const DEFAULT_VOICE_RATE = 1.0;
export const MIN_VOICE_RATE = 0.5;
export const MAX_VOICE_RATE = 2.0;

export interface VoicePrefs {
  enabled: boolean;
  lowBatteryPct: number;
}

/** 只依赖 getItem/setItem，便于测试注入假存储。 */
export interface VoiceStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

/**
 * 无可用存储时的本次会话降级值。
 * 只在 getItem/setItem 抛异常（隐私模式、配额满、被禁用）时使用；存储健康时每次以存储为准。
 */
let memoryPrefs: VoicePrefs = { enabled: false, lowBatteryPct: DEFAULT_LOW_BATTERY_PCT };

/** 开关原始值 → boolean。只认 '1' / 'true'，其余（含损坏值、空串、null）一律关。 */
export function parseVoiceEnabled(raw: string | null | undefined): boolean {
  if (typeof raw !== 'string') return false;
  const s = raw.trim().toLowerCase();
  return s === '1' || s === 'true';
}

/** 阈值容错：只接受能收敛到 [5, 90] 的整数；其余一律回默认 20。 */
export function normalizeLowBatteryPct(value: unknown): number {
  const n = typeof value === 'number' ? value : typeof value === 'string' && value.trim() !== '' ? Number(value) : NaN;
  if (!Number.isFinite(n)) return DEFAULT_LOW_BATTERY_PCT;
  const v = Math.round(n);
  if (v < MIN_LOW_BATTERY_PCT || v > MAX_LOW_BATTERY_PCT) return DEFAULT_LOW_BATTERY_PCT;
  return v;
}

/** 把任意来源（localStorage、UI patch、旧版本数据）规整成合法偏好。 */
export function normalizeVoicePrefs(input: unknown): VoicePrefs {
  const o = input !== null && typeof input === 'object' ? (input as Record<string, unknown>) : {};
  return {
    enabled: o.enabled === true,
    lowBatteryPct: normalizeLowBatteryPct(o.lowBatteryPct)
  };
}

function defaultStorage(): VoiceStorage | null {
  // Node（测试/SSR）里 globalThis.localStorage 是存在但不可用的实验性 getter，碰它会打警告；直接判无 window。
  if (typeof window === 'undefined') return null;
  try {
    const g = globalThis as { localStorage?: VoiceStorage };
    const s = g.localStorage;
    if (s !== undefined && s !== null && typeof s.getItem === 'function' && typeof s.setItem === 'function') return s;
  } catch {
    /* 某些嵌入式浏览器访问 localStorage 本身就会抛 SecurityError */
  }
  return null;
}

/**
 * 读偏好。storage 省略 = 浏览器 localStorage；显式传 null / 抛异常 / 不存在 → 会话内存值。
 * 损坏的原始值逐键容错：开关回「关」，阈值回默认 20，不抛错。
 */
export function loadVoicePrefs(storage?: VoiceStorage | null): VoicePrefs {
  const s = storage === undefined ? defaultStorage() : storage;
  if (s === null) return { ...memoryPrefs };
  try {
    return {
      enabled: parseVoiceEnabled(s.getItem(VOICE_ALERTS_KEY)),
      lowBatteryPct: normalizeLowBatteryPct(s.getItem(VOICE_LOW_BATTERY_KEY))
    };
  } catch {
    return { ...memoryPrefs };
  }
}

/** 写偏好并返回规整后的值。存储写失败不抛：本次会话仍记住（memoryPrefs），只是刷新后丢。 */
export function saveVoicePrefs(prefs: VoicePrefs, storage?: VoiceStorage | null): VoicePrefs {
  const normalized = normalizeVoicePrefs(prefs);
  memoryPrefs = normalized;
  const s = storage === undefined ? defaultStorage() : storage;
  if (s !== null) {
    try {
      s.setItem(VOICE_ALERTS_KEY, normalized.enabled ? '1' : '0');
    } catch {
      /* 忽略：已写入 memoryPrefs */
    }
    try {
      s.setItem(VOICE_LOW_BATTERY_KEY, String(normalized.lowBatteryPct));
    } catch {
      /* 忽略：已写入 memoryPrefs */
    }
  }
  return normalized;
}

type VoicePrefsListener = (prefs: VoicePrefs) => void;
const prefsListeners = new Set<VoicePrefsListener>();

/** 订阅偏好变化（设置抽屉保存即生效：引擎据此更新缓存并取消已关闭的朗读）。 */
export function onVoicePrefsChange(fn: VoicePrefsListener): () => void {
  prefsListeners.add(fn);
  return () => {
    prefsListeners.delete(fn);
  };
}

/** 合并 patch → 持久化 → 通知订阅者。返回实际生效的完整偏好。 */
export function setVoicePrefs(patch: Partial<VoicePrefs>, storage?: VoiceStorage | null): VoicePrefs {
  const current = loadVoicePrefs(storage);
  const saved = saveVoicePrefs({ ...current, ...patch }, storage);
  for (const fn of Array.from(prefsListeners)) {
    try {
      fn(saved);
    } catch {
      /* 一个订阅者出错不该影响设置保存和其它订阅者 */
    }
  }
  return saved;
}

/* ==========================================================================
 * 飞行模式中文名
 * ========================================================================== */

/**
 * 模式名 → 中文显示名。键是 lib/vehicleMode.ts 的 modeName() 输出（全大写英文），
 * 表本身按 ArduCopter 4.x（COPTER_MODES）与 PX4（PX4_MAIN / AUTO / POSCTL 子模式）整理。
 * 认不出的模式保留原文（例如 'mode 27' → '模式 27'），不猜语义。
 */
const MODE_ZH: Record<string, string> = {
  // ArduCopter
  get STABILIZE() {
    return tr('full.full-studio.voice.stabilize');
  },
  get ACRO() {
    return tr('full.full-studio.voice.acro');
  },
  get ALT_HOLD() {
    return tr('full.full-studio.voice.althold');
  },
  get AUTO() {
    return tr('full.full-studio.voice.auto');
  },
  get GUIDED() {
    return tr('full.full-studio.voice.guided');
  },
  get LOITER() {
    return tr('full.full-studio.voice.loiter');
  },
  get RTL() {
    return tr('full.full-studio.voice.rtl');
  },
  get CIRCLE() {
    return tr('full.full-studio.voice.circle');
  },
  get LAND() {
    return tr('full.full-studio.voice.land');
  },
  get DRIFT() {
    return tr('full.full-studio.voice.drift');
  },
  get SPORT() {
    return tr('full.full-studio.voice.sport');
  },
  get FLIP() {
    return tr('full.full-studio.voice.flip');
  },
  get AUTOTUNE() {
    return tr('full.full-studio.voice.autotune');
  },
  get POSHOLD() {
    return tr('full.full-studio.voice.poshold');
  },
  get BRAKE() {
    return tr('full.full-studio.voice.brake');
  },
  get THROW() {
    return tr('full.full-studio.voice.throw');
  },
  get AVOID_ADSB() {
    return tr('full.full-studio.voice.avoidAdsB');
  },
  get GUIDED_NOGPS() {
    return tr('full.full-studio.voice.guidedNogps');
  },
  get SMART_RTL() {
    return tr('full.full-studio.voice.smartRtl');
  },
  get FLOWHOLD() {
    return tr('full.full-studio.voice.flowhold');
  },
  get FOLLOW() {
    return tr('full.full-studio.voice.follow');
  },
  get ZIGZAG() {
    return tr('full.full-studio.voice.zigzag');
  },
  get SYSTEMID() {
    return tr('full.full-studio.voice.systemId');
  },
  get AUTOROTATE() {
    return tr('full.full-studio.voice.autorotate');
  },
  get AUTO_RTL() {
    return tr('full.full-studio.voice.autoRtl');
  },
  // PX4 主模式
  get MANUAL() {
    return tr('full.full-studio.voice.manual');
  },
  get ALTCTL() {
    return tr('full.full-studio.voice.althold');
  },
  get POSCTL() {
    return tr('full.full-studio.voice.position');
  },
  get OFFBOARD() {
    return tr('full.full-studio.voice.offboard');
  },
  get STABILIZED() {
    return tr('full.full-studio.voice.stabilized');
  },
  get RATTITUDE() {
    return tr('full.full-studio.voice.stabilized');
  },
  get SIMPLE() {
    return tr('full.full-studio.voice.simple');
  },
  get TERMINATION() {
    return tr('full.full-studio.voice.termination');
  },
  get ALTITUDE_CRUISE() {
    return tr('full.full-studio.voice.altitudeCruise');
  },
  // PX4 AUTO 子模式
  'AUTO.READY': tr('full.full-studio.voice.autoReady'),
  'AUTO.TAKEOFF': tr('full.full-studio.voice.autoTakeoff'),
  'AUTO.LOITER': tr('full.full-studio.voice.autoLoiter'),
  'AUTO.MISSION': tr('full.full-studio.voice.autoMission'),
  'AUTO.RTL': tr('full.full-studio.voice.autoRtl'),
  'AUTO.LAND': tr('full.full-studio.voice.autoLand'),
  'AUTO.FOLLOW_TARGET': tr('full.full-studio.voice.autoFollow'),
  'AUTO.PRECLAND': tr('full.full-studio.voice.precisionLanding'),
  'AUTO.VTOL_TAKEOFF': tr('full.full-studio.voice.autoVtolTakeoff'),
  'AUTO.GUIDED_COURSE': tr('full.full-studio.voice.guidedCourse'),
  // PX4 POSCTL 子模式
  'POSCTL.ORBIT': tr('full.full-studio.voice.orbit'),
  'POSCTL.SLOW': tr('full.full-studio.voice.positionSlow')
};

/** 供播报使用的完整模式名（中文名 + 「模式」，未知模式保留原文）。空串返回空串。 */
export function modeDisplayName(raw: string): string {
  if (typeof raw !== 'string') return '';
  const name = raw.trim();
  if (name === '') return '';
  const key = name.toUpperCase();
  const zh = MODE_ZH[key];
  if (zh !== undefined) return zh + tr('full.full-studio.voice.mode');
  const external = /^(?:AUTO\.)?EXTERNAL([1-8])$/.exec(key);
  if (external !== null) return tr('full.full-studio.voice.externalMode') + external[1];
  const sub = /^(AUTO|POSCTL)\.SUB(\d+)$/.exec(key);
  if (sub !== null)
    return (
      (sub[1] === 'AUTO' ? tr('full.full-studio.voice.auto') : tr('full.full-studio.voice.position')) +
      tr('full.full-studio.voice.submode') +
      sub[2]
    );
  const numeric = /^MODE\s+(\d+)$/.exec(key);
  if (numeric !== null) return tr('full.full-studio.voice.mode2') + numeric[1];
  return name;
}

/* ==========================================================================
 * 纯逻辑状态机
 * ========================================================================== */

export interface VoiceLogicOptions {
  /** 低电量阈值（剩余百分比），默认 20。 */
  lowBatteryPct?: number;
  /** 恢复布防所需的余量（百分点），默认 3：阈值 20 时要回到 >= 23 才允许下一次报警。 */
  lowBatteryResetMargin?: number;
  /** 同一事件文本的重复抑制窗口（ms），默认 8000；0 = 不抑制。 */
  repeatWindowMs?: number;
  /** STATUSTEXT 播报的最大严重级别（0–7，越小越严重），默认 3（ERROR）；<0 关闭。 */
  statustextMaxSeverity?: number;
  /** STATUSTEXT 文本最大播报字符数，默认 200。 */
  statustextMaxChars?: number;
}

export interface VoiceLinkSnapshot {
  /** link.status.phase：'idle' | 'connecting' | 'connected' | 'disconnected' */
  phase: string;
  /** link.status.vehicle：3 秒内有心跳（后端派生量） */
  vehicle: boolean;
  /** link.status.hb_age_s：距上一条 HEARTBEAT 的秒数；null = 该链路一条心跳都没收到过 */
  hbAgeS: number | null;
}

export interface VoiceStatustextSnapshot {
  severity: number;
  text: string;
}

/**
 * 一次状态更新。每个字段都可省略：只有出现/变化的字段才驱动判定。
 * enabled 必须严格为 true 才输出播报文本（其余只更新基线）。
 */
export interface VoiceSnapshot {
  enabled?: boolean;
  link?: VoiceLinkSnapshot | null;
  armed?: boolean;
  /** 遥测 battery_remaining 的原始值（%）。null / NaN / <=0 / >100 视为无效，不参与判定也不重置。 */
  batteryPct?: number | null;
  /** 模式名（vehicleMode.ts 的 modeName 输出，或任意大写模式串）。 */
  mode?: string;
  statustext?: VoiceStatustextSnapshot | null;
}

export interface VoiceLogic {
  update(nowMs: number, snap: VoiceSnapshot): string[];
  configure(opts: VoiceLogicOptions): void;
  reset(): void;
}

function finiteOr(value: unknown, fallback: number): number {
  return typeof value === 'number' && Number.isFinite(value) ? value : fallback;
}

function normalizeLogicOptions(opts: VoiceLogicOptions): Required<VoiceLogicOptions> {
  return {
    lowBatteryPct: normalizeLowBatteryPct(opts.lowBatteryPct),
    lowBatteryResetMargin: Math.max(0, finiteOr(opts.lowBatteryResetMargin, DEFAULT_LOW_BATTERY_RESET_MARGIN)),
    repeatWindowMs: Math.max(0, finiteOr(opts.repeatWindowMs, DEFAULT_REPEAT_WINDOW_MS)),
    statustextMaxSeverity: finiteOr(opts.statustextMaxSeverity, DEFAULT_STATUSTEXT_MAX_SEVERITY),
    statustextMaxChars: Math.max(16, Math.round(finiteOr(opts.statustextMaxChars, DEFAULT_STATUSTEXT_MAX_CHARS)))
  };
}

/**
 * 链路归类（只看飞控链路 link.status）：
 *   online —— phase=connected 且 vehicle=true（3 秒内有心跳）。
 *   lost   —— phase=disconnected；或 phase=connected 但后端已标 vehicle=false 且收到过心跳
 *             （hb_age_s 是数字）——即心跳超时 / 失联。
 *   null   —— 中间态：idle（没连）、connecting（切换中）、connected 但 hb_age_s=null
 *             （刚建链还没等到第一帧心跳）。中间态不改变已知状态，也不播报。
 */
function classifyLink(link: VoiceLinkSnapshot): 'online' | 'lost' | null {
  if (link.phase === 'connected') {
    if (link.vehicle === true) return 'online';
    if (typeof link.hbAgeS === 'number' && Number.isFinite(link.hbAgeS)) return 'lost';
    return null;
  }
  if (link.phase === 'disconnected') return 'lost';
  return null;
}

interface PendingEvent {
  /** 去重键（kind + 具体文本）；同一键在窗口内只播一次。 */
  key: string;
  text: string;
  /** false = 不参与 repeatWindowMs（低电量由 latch 自己保证不重复）。 */
  throttled?: boolean;
}

/**
 * 创建纯逻辑状态机。所有时间由调用方传入 nowMs（毫秒，单调递增的理想时钟；测试用假时钟）。
 */
export function createVoiceLogic(options: VoiceLogicOptions = {}): VoiceLogic {
  let cfg = normalizeLogicOptions(options);

  // 链路：unknown = 还没拿到过有效归类（初始不播报）；中间态保持原值。
  let linkState: 'unknown' | 'online' | 'lost' = 'unknown';
  // 解锁：首值只建立基线，变化才播。
  let armedSeen = false;
  let armedNow = false;
  // 模式：首值只建立基线，变化才播；比较时忽略大小写与首尾空白。
  let modeSeen = false;
  let modeKey = '';
  // 低电：batterySeen = 已拿过有效读数；battLatched = 本轮低电已经告警过（或初值就低，静默锁存）。
  let batterySeen = false;
  let battLatched = false;
  // 各事件键上次真正播报的时间。
  const lastSpokenAt = new Map<string, number>();

  function update(nowMs: number, snap: VoiceSnapshot): string[] {
    const now = Number.isFinite(nowMs) ? nowMs : 0;
    const events: PendingEvent[] = [];

    // ---- 链路丢失 / 恢复 ----
    if (snap.link !== undefined && snap.link !== null) {
      const cls = classifyLink(snap.link);
      if (cls !== null && cls !== linkState) {
        const prev = linkState;
        linkState = cls;
        if (cls === 'lost' && prev === 'online') {
          events.push({ key: 'link:lost', text: tr('full.full-studio.voice.linkLost') });
        } else if (cls === 'online' && prev === 'lost') {
          events.push({ key: 'link:recovered', text: tr('full.full-studio.voice.linkRestored') });
        }
      }
    }

    // ---- 解锁 / 上锁 ----
    if (typeof snap.armed === 'boolean') {
      if (!armedSeen) {
        armedSeen = true;
        armedNow = snap.armed;
      } else if (snap.armed !== armedNow) {
        armedNow = snap.armed;
        events.push({
          key: armedNow ? 'armed:on' : 'armed:off',
          text: armedNow ? tr('full.full-studio.voice.aircraftArmed') : tr('full.full-studio.voice.aircraftDisarmed')
        });
      }
    }

    // ---- 飞行模式切换 ----
    if (typeof snap.mode === 'string') {
      const name = snap.mode.trim();
      if (name !== '') {
        const key = name.toUpperCase();
        if (!modeSeen) {
          modeSeen = true;
          modeKey = key;
        } else if (key !== modeKey) {
          modeKey = key;
          events.push({
            key: 'mode:' + modeDisplayName(name),
            text: tr('full.full-studio.voice.flightModeSwitchedTo') + modeDisplayName(name)
          });
        }
      }
    }

    // ---- 低电量（latch + 滞回）----
    if (snap.batteryPct !== undefined) {
      const p = snap.batteryPct;
      if (typeof p === 'number' && Number.isFinite(p) && p > 0 && p <= 100) {
        if (!batterySeen) {
          // 第一份有效读数只做基线：初值已经偏低时静默锁存（不误报），恢复到安全值以上才重新布防。
          batterySeen = true;
          battLatched = p <= cfg.lowBatteryPct;
        } else if (!battLatched && p <= cfg.lowBatteryPct) {
          battLatched = true;
          events.push({
            key: 'battery:low',
            text: tr('full.full-studio.voice.batteryLowRemaining') + Math.round(p) + '%',
            throttled: false
          });
        } else if (battLatched && p >= cfg.lowBatteryPct + cfg.lowBatteryResetMargin) {
          battLatched = false;
        }
      }
      // 无效读数（-1 未知、0 哨兵、NaN、越界）直接忽略：不触发、不解除锁存。
    }

    // ---- 严重级别 STATUSTEXT（可选）----
    if (snap.statustext !== undefined && snap.statustext !== null) {
      const raw = typeof snap.statustext.text === 'string' ? snap.statustext.text.trim() : '';
      const sevRaw = snap.statustext.severity;
      const sev = typeof sevRaw === 'number' && Number.isFinite(sevRaw) ? Math.round(sevRaw) : NaN;
      if (raw !== '' && Number.isFinite(sev) && sev >= 0 && sev <= cfg.statustextMaxSeverity) {
        const text = raw.length > cfg.statustextMaxChars ? raw.slice(0, cfg.statustextMaxChars) : raw;
        events.push({ key: 'statustext:' + text, text });
      }
    }

    // ---- 输出：关着就只更新基线，不排队、不记录播报时间 ----
    if (snap.enabled !== true) {
      lastSpokenAt.clear();
      return [];
    }
    const out: string[] = [];
    for (const ev of events) {
      if (ev.throttled !== false) {
        const last = lastSpokenAt.get(ev.key);
        if (last !== undefined) {
          const since = now - last;
          // since < 0 说明时钟回拨：当作已过期，允许播报并刷新时间戳。
          if (since >= 0 && since < cfg.repeatWindowMs) continue;
        }
        lastSpokenAt.set(ev.key, now);
      }
      out.push(ev.text);
    }
    return out;
  }

  function configure(next: VoiceLogicOptions): void {
    cfg = normalizeLogicOptions({ ...cfg, ...next });
  }

  function reset(): void {
    linkState = 'unknown';
    armedSeen = false;
    armedNow = false;
    modeSeen = false;
    modeKey = '';
    batterySeen = false;
    battLatched = false;
    lastSpokenAt.clear();
  }

  return { update, configure, reset };
}

/* ==========================================================================
 * Web Speech API 薄封装
 * ========================================================================== */

/** 只依赖 speak/cancel 的合成器接口（浏览器 window.speechSynthesis 天然满足）。 */
export interface SynthLike {
  speak(utterance: unknown): void;
  cancel(): void;
}

/** 朗读内容的最小形状（浏览器 SpeechSynthesisUtterance 天然满足）。 */
export interface UtteranceLike {
  text?: string;
  lang: string;
  rate: number;
  volume?: number;
}

export type UtteranceFactory = (text: string) => UtteranceLike | null;

export interface SpeakOptions {
  /** 默认 'zh-CN'。 */
  lang?: string;
  /** 默认 1.0，限制在 0.5–2.0。 */
  rate?: number;
  /** 0–1，省略时用浏览器默认（1）。 */
  volume?: number;
  /** true = 先 cancel 掉正在念的，再念这条。 */
  interrupt?: boolean;
}

/** 可注入依赖：不传则探测 globalThis 上的浏览器 API；显式传 null 强制降级为 no-op。 */
export interface SpeechDeps {
  synth?: SynthLike | null;
  createUtterance?: UtteranceFactory | null;
}

function defaultSynth(): SynthLike | null {
  try {
    const s = (globalThis as { speechSynthesis?: SynthLike }).speechSynthesis;
    if (s !== undefined && s !== null && typeof s.speak === 'function' && typeof s.cancel === 'function') return s;
  } catch {
    /* 某些环境访问该属性会抛错，按不支持处理 */
  }
  return null;
}

function defaultCreateUtterance(text: string): UtteranceLike | null {
  try {
    const Ctor = (globalThis as { SpeechSynthesisUtterance?: new (text: string) => UtteranceLike })
      .SpeechSynthesisUtterance;
    if (typeof Ctor !== 'function') return null;
    return new Ctor(text);
  } catch {
    return null;
  }
}

export function normalizeVoiceRate(value: unknown): number {
  const n = typeof value === 'number' && Number.isFinite(value) ? value : DEFAULT_VOICE_RATE;
  return Math.min(MAX_VOICE_RATE, Math.max(MIN_VOICE_RATE, n));
}

/**
 * 念一条文本。返回是否真的交给了合成器（无合成器、空文本、构造失败、合成器抛错都返回 false，绝不抛出）。
 * 不检查语音开关：开关由 VoiceEngine 把关，这里是通用的薄封装。
 */
export function speakText(text: string, opts: SpeakOptions = {}, deps: SpeechDeps = {}): boolean {
  const clean = typeof text === 'string' ? text.trim() : '';
  if (clean === '') return false;
  const synth = deps.synth === undefined ? defaultSynth() : deps.synth;
  if (synth === null) return false;
  const make = deps.createUtterance === undefined ? defaultCreateUtterance : deps.createUtterance;
  if (typeof make !== 'function') return false;
  try {
    if (opts.interrupt === true) synth.cancel();
    const utterance = make(clean);
    if (utterance === null || typeof utterance !== 'object') return false;
    utterance.lang = typeof opts.lang === 'string' && opts.lang.trim() !== '' ? opts.lang : DEFAULT_VOICE_LANG;
    utterance.rate = normalizeVoiceRate(opts.rate);
    if (typeof opts.volume === 'number' && Number.isFinite(opts.volume)) {
      utterance.volume = Math.min(1, Math.max(0, opts.volume));
    }
    synth.speak(utterance);
    return true;
  } catch {
    return false;
  }
}

/** 取消当前朗读（以及浏览器排队中的）。没有合成器或 cancel 抛错都不抛出。 */
export function cancelSpeech(deps: Pick<SpeechDeps, 'synth'> = {}): void {
  const synth = deps.synth === undefined ? defaultSynth() : deps.synth;
  if (synth === null) return;
  try {
    synth.cancel();
  } catch {
    /* 已关闭 / 不可用时忽略 */
  }
}

/* ==========================================================================
 * 引擎：状态机 + 朗读
 * ========================================================================== */

export interface VoiceEngineOptions {
  /** 初始偏好；省略 = loadVoicePrefs()（浏览器 localStorage，默认关）。 */
  prefs?: Partial<VoicePrefs>;
  logic?: VoiceLogicOptions;
  /** 省略 = 探测 globalThis.speechSynthesis；显式 null = 强制 no-op。 */
  synth?: SynthLike | null;
  /** 省略 = 探测 globalThis.SpeechSynthesisUtterance；显式 null = 强制 no-op。 */
  createUtterance?: UtteranceFactory | null;
  /** 时钟（ms），省略 = Date.now。测试注入假时钟。 */
  now?: () => number;
  /** 朗读语言，默认 'zh-CN'。 */
  lang?: string;
  /** 朗读语速，默认 1.0（0.5–2.0）。 */
  rate?: number;
}

export interface VoiceEngine {
  /** 喂入 link.status 快照。返回本轮实际触发的播报文本。 */
  onLink(link: VoiceLinkSnapshot): string[];
  /** 喂入 armed（true = 解锁）。首值只建立基线。 */
  onArmed(armed: boolean): string[];
  /** 喂入 battery_remaining 原始百分比；无变化不必调用，非法值被忽略。 */
  onBatteryPct(pct: number | null | undefined): string[];
  /** 喂入模式名；首值只建立基线。 */
  onMode(mode: string): string[];
  /** 喂入一条 STATUSTEXT；仅 ERROR(3) 及更严重才念。 */
  onStatustext(severity: number, text: string): string[];
  /** 手动念一条（仍受语音开关约束）。 */
  speak(text: string, opts?: SpeakOptions): boolean;
  /** 立即停止朗读（页面隐藏 / 卸载 / 关闭开关时调用）。 */
  cancel(): void;
  /** 设置抽屉保存后调用：更新缓存与阈值；由开变关时停止当前朗读。 */
  setPrefs(prefs: VoicePrefs): void;
  getPrefs(): VoicePrefs;
  /** 卸载：取消朗读，之后的遥测/状态调用一律忽略。 */
  dispose(): void;
}

export function createVoiceEngine(options: VoiceEngineOptions = {}): VoiceEngine {
  let prefs: VoicePrefs = options.prefs !== undefined ? normalizeVoicePrefs(options.prefs) : loadVoicePrefs();
  const logic = createVoiceLogic({ ...(options.logic ?? {}), lowBatteryPct: prefs.lowBatteryPct });
  const synth: SynthLike | null = options.synth === undefined ? defaultSynth() : options.synth;
  const createUtterance: UtteranceFactory | null =
    options.createUtterance === undefined ? defaultCreateUtterance : options.createUtterance;
  const deps: SpeechDeps = { synth, createUtterance };
  const now = options.now ?? (() => Date.now());
  const lang =
    typeof options.lang === 'string' && options.lang.trim() !== '' ? options.lang.trim() : DEFAULT_VOICE_LANG;
  const rate = normalizeVoiceRate(options.rate);
  let disposed = false;

  function say(text: string, opts: SpeakOptions = {}): boolean {
    if (disposed || !prefs.enabled) return false;
    return speakText(text, { lang, rate, ...opts }, deps);
  }

  function emit(texts: string[]): string[] {
    if (!prefs.enabled) return [];
    for (const t of texts) say(t);
    return texts;
  }

  return {
    onLink(link: VoiceLinkSnapshot): string[] {
      if (disposed) return [];
      return emit(logic.update(now(), { enabled: prefs.enabled, link }));
    },
    onArmed(armed: boolean): string[] {
      if (disposed || typeof armed !== 'boolean') return [];
      return emit(logic.update(now(), { enabled: prefs.enabled, armed }));
    },
    onBatteryPct(pct: number | null | undefined): string[] {
      if (disposed) return [];
      return emit(logic.update(now(), { enabled: prefs.enabled, batteryPct: pct }));
    },
    onMode(mode: string): string[] {
      if (disposed || typeof mode !== 'string') return [];
      return emit(logic.update(now(), { enabled: prefs.enabled, mode }));
    },
    onStatustext(severity: number, text: string): string[] {
      if (disposed || typeof text !== 'string') return [];
      return emit(logic.update(now(), { enabled: prefs.enabled, statustext: { severity, text } }));
    },
    speak(text: string, opts: SpeakOptions = {}): boolean {
      return say(text, opts);
    },
    cancel(): void {
      cancelSpeech(deps);
    },
    setPrefs(next: VoicePrefs): void {
      const wasEnabled = prefs.enabled;
      prefs = normalizeVoicePrefs(next);
      logic.configure({ lowBatteryPct: prefs.lowBatteryPct });
      if (wasEnabled && !prefs.enabled) cancelSpeech(deps);
    },
    getPrefs(): VoicePrefs {
      return { ...prefs };
    },
    dispose(): void {
      if (disposed) return;
      disposed = true;
      cancelSpeech(deps);
    }
  };
}
