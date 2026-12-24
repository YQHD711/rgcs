/**
 * GPS 干扰/欺骗指示通道（proto/gnss.md，GAP 5.9，严格 A 方案）。
 *
 * 数据源只有一个：飞控/接收机发出的 MAVLink 441 GNSS_INTEGRITY（development.xml）。
 * gcsd 收到后广播 `gnss.integrity`（原始数值），Hub 缓存最新快照；`gnss.get` 由 server
 * 回给请求者（附 age_ms，或 available:false 表示尚无快照）。本模块是普通对象单例：
 * App.svelte 的 onControl 把控制帧喂给 ingestGnssFrame，面板定时镜像成响应式快照。
 *
 * **只做展示，不下结论**：这里没有任何“可以安全执行任务”的判断；接收机未上报或状态
 * UNKNOWN 时绝不当作“未检测到干扰”。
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
import { isGnssIntegrityFrame } from '../lib/decode.ts';

/** 超过这个时间没有新帧就视为过期（接收机通常 1 Hz，允许丢 4 帧）。 */
export const GNSS_STALE_MS = 5000;
/** 超过这个时间仍没有帧，界面提示固件/接收机可能不支持或未启用。 */
export const GNSS_NO_REPORT_MS = 10000;

export interface GnssState {
  /** 页面 ↔ gcsd 控制通道是否可用 */
  available: boolean;
  /** 是否收到过至少一条真实上报（available:false 的占位应答不算） */
  hasData: boolean;
  /** 该状态对应接收机上报的本地接收时刻（ms epoch；gnss.get 快照会减去 age_ms） */
  lastAt: number;
  /** GNSS 接收机实例 id */
  id: number;
  jamming_state: number;
  spoofing_state: number;
  authentication_state: number;
  raim_state: number;
  system_errors: number;
  raim_hfom: number;
  raim_vfom: number;
  corrections_quality: number;
  system_status_summary: number;
  gnss_signal_quality: number;
  post_processing_quality: number;
}

export const gnssState: GnssState = {
  available: false,
  hasData: false,
  lastAt: 0,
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

let transport: ((text: string) => boolean) | null = null;

export function setGnssTransport(fn: ((text: string) => boolean) | null): void {
  transport = fn;
}

export function setGnssAvailable(v: boolean): void {
  gnssState.available = v;
}

/**
 * 吃掉一条 gnss.integrity 帧；是本模块的帧返回 true，其余返回 false。
 * - available:false（服务端尚无快照）：消费掉并清空本地数据（hasData=false / lastAt=0），
 *   避免重连到没有快照的服务端后仍把旧数据当成当前状态；字段非法的帧只消费、不覆盖；
 * - 真实帧：只挑已知数值字段写入，lastAt = 现在 - age_ms（广播帧无 age_ms 时即现在）。
 */
export function ingestGnssFrame(frame: { type: string } & Record<string, unknown>): boolean {
  if (frame.type !== 'gnss.integrity') return false;
  if (!isGnssIntegrityFrame(frame)) return true;
  if (frame.available === false) {
    gnssState.hasData = false;
    gnssState.lastAt = 0;
    return true;
  }
  const age = frame.age_ms === undefined ? 0 : Math.max(0, Math.trunc(frame.age_ms));
  gnssState.hasData = true;
  gnssState.lastAt = Date.now() - age;
  gnssState.id = frame.id;
  gnssState.jamming_state = frame.jamming_state;
  gnssState.spoofing_state = frame.spoofing_state;
  gnssState.authentication_state = frame.authentication_state;
  gnssState.raim_state = frame.raim_state;
  gnssState.system_errors = frame.system_errors;
  gnssState.raim_hfom = frame.raim_hfom;
  gnssState.raim_vfom = frame.raim_vfom;
  gnssState.corrections_quality = frame.corrections_quality;
  gnssState.system_status_summary = frame.system_status_summary;
  gnssState.gnss_signal_quality = frame.gnss_signal_quality;
  gnssState.post_processing_quality = frame.post_processing_quality;
  return true;
}

/** 主动向服务端要一次 GNSS 完整性快照（只回给请求者）。 */
export function requestGnssGet(): boolean {
  if (transport === null || !gnssState.available) return false;
  try {
    return transport(JSON.stringify({ type: 'gnss.get' }));
  } catch {
    return false;
  }
}

/** 是否应提示“未收到 GNSS_INTEGRITY 上报”：无通道、尚无数据、或超过 GNSS_NO_REPORT_MS 未更新。 */
export function isGnssReportOverdue(s: GnssState, now: number = Date.now()): boolean {
  return !s.available || !s.hasData || now - s.lastAt > GNSS_NO_REPORT_MS;
}

export type GnssLevel = 'ok' | 'warn' | 'bad' | 'muted';

export interface GnssAlert {
  level: 'bad' | 'warn' | 'info';
  text: string;
}

export interface GnssClassification {
  /** 总体级别：bad→警告(红)，warn→注意(黄)，ok→正常(绿)，muted→无数据(灰) */
  level: GnssLevel;
  /** 中文徽标：正常 / 注意 / 警告 / 无数据 */
  label: string;
  /** 一句话摘要 */
  summary: string;
  /** 逐项告警与说明（info 为不可用/未提供等中性说明） */
  alerts: GnssAlert[];
  /** 是否过期（超过 GNSS_STALE_MS 无新帧）或尚无数据 */
  stale: boolean;
}

const LABELS: Record<GnssLevel, string> = {
  get ok() {
    return tr('full.full-studio.gnssFeed.ok');
  },
  get warn() {
    return tr('full.full-studio.gnssFeed.caution');
  },
  get bad() {
    return tr('full.full-studio.gnssFeed.warning');
  },
  get muted() {
    return tr('full.full-studio.gnssFeed.noData');
  }
};

/** GPS_SYSTEM_ERROR_FLAGS（MAVLink development.xml）位定义：值 → 中文位名。 */
export const GNSS_ERROR_BITS: ReadonlyArray<{ bit: number; name: string }> = [
  { bit: 1, name: tr('full.full-studio.gnssFeed.correctionInputAnomaly') },
  { bit: 2, name: tr('full.full-studio.gnssFeed.configurationError') },
  { bit: 4, name: tr('full.full-studio.gnssFeed.receiverSoftwareAnomaly') },
  { bit: 8, name: tr('full.full-studio.gnssFeed.antennaAnomaly') },
  { bit: 16, name: tr('full.full-studio.gnssFeed.eventHandlingCongested') },
  { bit: 32, name: tr('full.full-studio.gnssFeed.cpuOverload') },
  { bit: 64, name: tr('full.full-studio.gnssFeed.outputCongested') }
];

/** 纯逻辑：把 system_errors bitmask 拆成位名列表（未定义的位单独标出）。 */
export function gnssErrorNames(mask: number): string[] {
  const v = mask >>> 0;
  const names: string[] = [];
  let known = 0;
  for (const b of GNSS_ERROR_BITS) {
    if ((v & b.bit) !== 0) {
      names.push(b.name);
      known |= b.bit;
    }
  }
  const unknown = (v & ~known) >>> 0;
  if (unknown !== 0)
    names.push(tr('full.full-studio.gnssFeed.undefinedErrorBit0x') + unknown.toString(16).toUpperCase());
  return names;
}

/** 纯逻辑：system_errors → “0x00000008（天线异常）”形式；0 返回空串。 */
export function formatGnssErrors(mask: number): string {
  const v = mask >>> 0;
  if (v === 0) return '';
  const hex = '0x' + v.toString(16).toUpperCase().padStart(8, '0');
  const names = gnssErrorNames(v);
  return names.length > 0
    ? hex +
        tr('full.full-studio.gnssFeed.msg') +
        names.join(tr('full.full-studio.gnssFeed.msg2')) +
        tr('full.full-studio.gnssFeed.msg3')
    : hex;
}

/** 纯逻辑：质量字段文本。255 = 不可用；0..10 保留原值；其它值为超范围原始值。 */
export function qualityText(value: number): string {
  if (value === 255) return tr('full.full-studio.gnssFeed.unavailable');
  if (Number.isInteger(value) && value >= 0 && value <= 10) return String(value) + ' / 10';
  return tr('full.full-studio.gnssFeed.unknownValue') + String(value) + tr('full.full-studio.gnssFeed.msg3');
}

/** 纯逻辑：RAIM 精度字段文本（cm → m，保留两位；65535 = 不可用）。 */
export function fomText(cm: number): string {
  if (cm === 65535) return tr('full.full-studio.gnssFeed.unavailable');
  return (cm / 100).toFixed(2) + ' m';
}

interface QualityField {
  key: 'corrections_quality' | 'system_status_summary' | 'gnss_signal_quality' | 'post_processing_quality';
  name: string;
}

const QUALITY_FIELDS: readonly QualityField[] = [
  { key: 'corrections_quality', name: tr('full.full-studio.gnssFeed.correctionsQuality') },
  { key: 'system_status_summary', name: tr('full.full-studio.gnssFeed.overallReceiverStatus') },
  { key: 'gnss_signal_quality', name: tr('full.full-studio.gnssFeed.gnssSignalQuality') },
  { key: 'post_processing_quality', name: tr('full.full-studio.gnssFeed.postProcessingPpkQuality') }
];

/**
 * 纯逻辑：把接收机上报分类为界面徽标/摘要/告警列表。
 *
 * 规则（原始数值来自 MAVLink GNSS_INTEGRITY 枚举，不臆造中间状态）：
 * - 无控制通道、尚未收到数据、或距 lastAt 超过 GNSS_STALE_MS → muted（无数据）。
 * - 干扰/欺骗：DETECTED(3)=bad；MITIGATED(2)=warn（接收机已缓解，仍提示注意）；
 *   NOT_*(1)=ok；UNKNOWN(0)=info，且若没有其它告警则总体降为 warn（未提供 ≠ 未检测到）。
 * - RAIM：FAILED(3)=bad；DISABLED(1)=warn；OK(2)=ok；UNKNOWN(0)=info 并使总体降为 warn。
 * - 认证：ERROR(2)=bad；INITIALIZING(1)/DISABLED(4)=warn；OK(3)=ok；UNKNOWN(0)=info。
 * - system_errors 非零 = bad，按位展开中文位名（未知位单列）。
 * - 质量字段 255 → info「不可用」；0..10 不设“好/坏”阈值；其它值 warn（超出定义范围）。
 * - HFOM/VFOM：65535 → info「不可用」；其余只展示、不设告警阈值（取决于任务要求）。
 * - 其余枚举未定义值 → warn。
 */
export function classifyGnss(s: GnssState, now: number = Date.now()): GnssClassification {
  if (!s.available) {
    return {
      level: 'muted',
      label: LABELS.muted,
      get summary() {
        return tr('full.full-studio.gnssFeed.controlChannelNotConnectedNo');
      },
      alerts: [],
      stale: true
    };
  }
  if (!s.hasData) {
    return {
      level: 'muted',
      label: LABELS.muted,
      get summary() {
        return tr('full.full-studio.gnssFeed.noGnssIntegrityReportReceived');
      },
      alerts: [],
      stale: true
    };
  }
  const age = Math.max(0, now - s.lastAt);
  if (age > GNSS_STALE_MS) {
    return {
      level: 'muted',
      label: LABELS.muted,
      summary:
        tr('full.full-studio.gnssFeed.gnssIntegrityDataIsStale') +
        Math.floor(age / 1000) +
        tr('full.full-studio.gnssFeed.sWithoutUpdate'),
      alerts: [],
      stale: true
    };
  }

  const alerts: GnssAlert[] = [];
  let worst: 'ok' | 'warn' | 'bad' = 'ok';
  let uncertain = false;
  const add = (level: 'bad' | 'warn' | 'info', text: string): void => {
    alerts.push({ level, text });
    if (level === 'bad') worst = 'bad';
    else if (level === 'warn' && worst === 'ok') worst = 'warn';
  };

  // ---- 干扰 ----
  switch (s.jamming_state) {
    case 0:
      uncertain = true;
      add('info', tr('full.full-studio.gnssFeed.receiverProvidesNoJammingInformation'));
      break;
    case 1:
      break;
    case 2:
      add('warn', tr('full.full-studio.gnssFeed.gnssJammingDetectedReceiverHas'));
      break;
    case 3:
      add('bad', tr('full.full-studio.gnssFeed.gnssJammingDetectedDetected'));
      break;
    default:
      add('warn', tr('full.full-studio.gnssFeed.jammingStateIsAnUndefined') + String(s.jamming_state));
      break;
  }

  // ---- 欺骗 ----
  switch (s.spoofing_state) {
    case 0:
      uncertain = true;
      add('info', tr('full.full-studio.gnssFeed.receiverProvidesNoSpoofingInformation'));
      break;
    case 1:
      break;
    case 2:
      add('warn', tr('full.full-studio.gnssFeed.gnssSpoofingDetectedReceiverHas'));
      break;
    case 3:
      add('bad', tr('full.full-studio.gnssFeed.gnssSpoofingDetectedDetected'));
      break;
    default:
      add('warn', tr('full.full-studio.gnssFeed.spoofingStateIsAnUndefined') + String(s.spoofing_state));
      break;
  }

  // ---- 信号认证 ----
  switch (s.authentication_state) {
    case 0:
      add('info', tr('full.full-studio.gnssFeed.receiverProvidesNoSignalAuthentication'));
      break;
    case 1:
      add('warn', tr('full.full-studio.gnssFeed.signalAuthenticationInitializingInitializing'));
      break;
    case 2:
      add('bad', tr('full.full-studio.gnssFeed.signalAuthenticationErrorError'));
      break;
    case 3:
      break;
    case 4:
      add('warn', tr('full.full-studio.gnssFeed.signalAuthenticationDisabledDisabled'));
      break;
    default:
      add('warn', tr('full.full-studio.gnssFeed.authenticationStateIsAnUndefined') + String(s.authentication_state));
      break;
  }

  // ---- RAIM ----
  switch (s.raim_state) {
    case 0:
      uncertain = true;
      add('info', tr('full.full-studio.gnssFeed.receiverProvidesNoRaimStatus'));
      break;
    case 1:
      add('warn', tr('full.full-studio.gnssFeed.raimIsDisabledDisabledThe'));
      break;
    case 2:
      break;
    case 3:
      add('bad', tr('full.full-studio.gnssFeed.raimIntegrityCheckFailedFailed'));
      break;
    default:
      add('warn', tr('full.full-studio.gnssFeed.raimStateIsAnUndefined') + String(s.raim_state));
      break;
  }
  if (s.raim_hfom === 65535) add('info', tr('full.full-studio.gnssFeed.raimHorizontalAccuracyHfomUnavailable'));
  if (s.raim_vfom === 65535) add('info', tr('full.full-studio.gnssFeed.raimVerticalAccuracyVfomUnavailable'));

  // ---- 接收机系统错误位 ----
  if (s.system_errors >>> 0 !== 0) {
    add('bad', tr('full.full-studio.gnssFeed.receiverReportsSystemError') + formatGnssErrors(s.system_errors));
  }

  // ---- 质量字段：只校验哨兵与定义范围，不臆造“好/坏”阈值 ----
  for (const q of QUALITY_FIELDS) {
    const v = s[q.key];
    if (v === 255) add('info', q.name + tr('full.full-studio.gnssFeed.unavailable2'));
    else if (!Number.isInteger(v) || v < 0 || v > 10) {
      add(
        'warn',
        q.name +
          tr('full.full-studio.gnssFeed.outsideTheDefinedRange0') +
          String(v) +
          tr('full.full-studio.gnssFeed.msg3')
      );
    }
  }

  let level: GnssLevel = worst;
  let summary: string;
  if (worst === 'ok' && uncertain) {
    level = 'warn';
    summary = tr('full.full-studio.gnssFeed.receiverDoesNotProvideComplete');
  } else if (worst === 'ok') {
    summary = tr('full.full-studio.gnssFeed.receiverReportsNoJammingSpoofing');
  } else {
    summary = alerts
      .filter((a) => a.level !== 'info')
      .map((a) => a.text)
      .join(tr('full.full-studio.gnssFeed.msg4'));
  }
  return { level, label: LABELS[level], summary, alerts, stale: false };
}
