/**
 * RGCS 原生「分析工具」目录：17 个 ArduPilot WebTools 对标工具 + 1 个 PX4 ULog 原生的「PX4 飞行回顾」= 18 个。
 *
 * 注意：这些工具全部是 RGCS 自己的 Rust 算法 + Svelte 视图，不内嵌 WebTools / logs.px4.io。
 * 工具 id 与 `crates/logtools` / `proto/analysis.md` 的 `tool` 对齐；分期见 docs/NATIVE-ANALYSIS.md。
 * DFULoader 在固件面板、OSD 在「OSD 屏幕」面板、TelemetryDashboard/SimpleGCS 是独立实时面板，
 * 不在此目录（18 + 3 = 21 个 WebTools 对标项）。
 */

import { translate, type MessageKey, type UiLocale } from '../lib/i18n/translate.ts';

/** 目录里的中文原文按 zh-CN 求值（默认输出不变），英文由 localizeAnalysisTool(locale) 取。 */
const zh = (key: MessageKey): string => translate('zh-CN', key);

export type AnalysisCategory = '日志复盘' | '调校与滤波' | '规划与检查';
export const ANALYSIS_CATEGORIES: readonly AnalysisCategory[] = ['日志复盘', '调校与滤波', '规划与检查'];

export type AnalysisPhase = 1 | 2 | 3;

export interface AnalysisToolDef {
  id: string;
  name: string;
  english: string;
  category: AnalysisCategory;
  summary: string;
  /** 1 = 一期主力；2 = 二期；3 = 三期（规划中，尚未实现） */
  phase: AnalysisPhase;
  /**
   * 每个工具的具体使用提示：先准备什么、看哪些结果、结果不能当什么。
   * 与 summary（一句话能力概述）分开：提示要能指导实际操作。
   */
  hint: string;
  tags?: readonly string[];
  /** 仅三期规划项：计划包含的能力（点击规划项时展示） */
  planned_features?: readonly string[];
  /** 仅三期规划项：额外前提/说明 */
  planned_note?: string;
  /** 仅三期规划项：可先用的已上线工具 id */
  alternatives?: readonly string[];
}

export const ANALYSIS_TOOLS: readonly AnalysisToolDef[] = [
  // ------------------------------------------------------------ 日志复盘
  {
    id: 'log_finder',
    name: zh('full.full-studio.analysis.log_finder.name'),
    english: 'Log Finder',
    category: '日志复盘',
    phase: 1,
    summary: zh('full.full-studio.analysis.log_finder.summary'),
    hint: zh('full.full-studio.analysis.log_finder.hint')
  },
  {
    id: 'hardware_report',
    name: zh('full.full-studio.analysis.hardware_report.name'),
    english: 'Hardware Report',
    category: '日志复盘',
    phase: 1,
    summary: zh('full.full-studio.analysis.hardware_report.summary'),
    hint: zh('full.full-studio.analysis.hardware_report.hint')
  },
  {
    id: 'px4_review',
    name: zh('full.full-studio.analysis.px4_review.name'),
    english: 'PX4 Flight Review',
    category: '日志复盘',
    phase: 2,
    summary: zh('full.full-studio.analysis.px4_review.summary'),
    hint: zh('full.full-studio.analysis.px4_review.hint')
  },
  {
    id: 'stream_stats',
    name: zh('full.full-studio.analysis.stream_stats.name'),
    english: 'Stream Stats',
    category: '日志复盘',
    phase: 2,
    summary: zh('full.full-studio.analysis.stream_stats.summary'),
    hint: zh('full.full-studio.analysis.stream_stats.hint')
  },
  {
    id: 'ai_log_analyzer',
    name: zh('full.full-studio.analysis.ai_log_analyzer.name'),
    english: 'AI Log Analyzer',
    category: '日志复盘',
    phase: 3,
    summary: zh('full.full-studio.analysis.ai_log_analyzer.summary'),
    hint: zh('full.full-studio.analysis.ai_log_analyzer.hint'),
    tags: [zh('full.full-studio.analysis.ai_log_analyzer.tag0')],
    planned_features: [
      zh('full.full-studio.analysis.ai_log_analyzer.feature0'),
      zh('full.full-studio.analysis.ai_log_analyzer.feature1'),
      zh('full.full-studio.analysis.ai_log_analyzer.feature2')
    ],
    planned_note: zh('full.full-studio.analysis.ai_log_analyzer.note'),
    alternatives: ['hardware_report', 'log_finder', 'pid_review']
  },
  {
    id: 'video_overlay',
    name: zh('full.full-studio.analysis.video_overlay.name'),
    english: 'Video Overlay',
    category: '日志复盘',
    phase: 3,
    summary: zh('full.full-studio.analysis.video_overlay.summary'),
    hint: zh('full.full-studio.analysis.video_overlay.hint'),
    tags: [zh('full.full-studio.analysis.video_overlay.tag0')],
    planned_features: [
      zh('full.full-studio.analysis.video_overlay.feature0'),
      zh('full.full-studio.analysis.video_overlay.feature1'),
      zh('full.full-studio.analysis.video_overlay.feature2')
    ],
    planned_note: zh('full.full-studio.analysis.video_overlay.note'),
    alternatives: ['log_finder', 'pid_review']
  },

  // ------------------------------------------------------------ 调校与滤波
  {
    id: 'magfit',
    name: zh('full.full-studio.analysis.magfit.name'),
    english: 'MAGFit',
    category: '调校与滤波',
    phase: 1,
    summary: zh('full.full-studio.analysis.magfit.summary'),
    hint: zh('full.full-studio.analysis.magfit.hint')
  },
  {
    id: 'filter_review',
    name: zh('full.full-studio.analysis.filter_review.name'),
    english: 'Filter Review',
    category: '调校与滤波',
    phase: 1,
    summary: zh('full.full-studio.analysis.filter_review.summary'),
    hint: zh('full.full-studio.analysis.filter_review.hint')
  },
  {
    id: 'pid_review',
    name: zh('full.full-studio.analysis.pid_review.name'),
    english: 'PID Review',
    category: '调校与滤波',
    phase: 1,
    summary: zh('full.full-studio.analysis.pid_review.summary'),
    hint: zh('full.full-studio.analysis.pid_review.hint')
  },
  {
    id: 'filter_tool',
    name: zh('full.full-studio.analysis.filter_tool.name'),
    english: 'Filter Tool',
    category: '调校与滤波',
    phase: 1,
    summary: zh('full.full-studio.analysis.filter_tool.summary'),
    hint: zh('full.full-studio.analysis.filter_tool.hint')
  },
  {
    id: 'analytic_tune',
    name: zh('full.full-studio.analysis.analytic_tune.name'),
    english: 'Analytic Tune',
    category: '调校与滤波',
    phase: 2,
    summary: zh('full.full-studio.analysis.analytic_tune.summary'),
    hint: zh('full.full-studio.analysis.analytic_tune.hint')
  },
  {
    id: 'sys_id',
    name: zh('full.full-studio.analysis.sys_id.name'),
    english: 'SysID',
    category: '调校与滤波',
    phase: 3,
    summary: zh('full.full-studio.analysis.sys_id.summary'),
    hint: zh('full.full-studio.analysis.sys_id.hint'),
    planned_features: [
      zh('full.full-studio.analysis.sys_id.feature0'),
      zh('full.full-studio.analysis.sys_id.feature1'),
      zh('full.full-studio.analysis.sys_id.feature2')
    ],
    planned_note: zh('full.full-studio.analysis.sys_id.note'),
    alternatives: ['analytic_tune', 'pid_review', 'filter_review']
  },
  {
    id: 'thrust_expo',
    name: zh('full.full-studio.analysis.thrust_expo.name'),
    english: 'Thrust Expo',
    category: '调校与滤波',
    phase: 2,
    summary: zh('full.full-studio.analysis.thrust_expo.summary'),
    hint: zh('full.full-studio.analysis.thrust_expo.hint')
  },
  {
    id: 'airspeed_fit',
    name: zh('full.full-studio.analysis.airspeed_fit.name'),
    english: 'AirspeedFit',
    category: '调校与滤波',
    phase: 2,
    summary: zh('full.full-studio.analysis.airspeed_fit.summary'),
    hint: zh('full.full-studio.analysis.airspeed_fit.hint')
  },

  // ------------------------------------------------------------ 规划与检查
  {
    id: 'geofence_generator',
    name: zh('full.full-studio.analysis.geofence_generator.name'),
    english: 'Geofence Generator',
    category: '规划与检查',
    phase: 2,
    summary: zh('full.full-studio.analysis.geofence_generator.summary'),
    hint: zh('full.full-studio.analysis.geofence_generator.hint')
  },
  {
    id: 'kinematic_tool',
    name: zh('full.full-studio.analysis.kinematic_tool.name'),
    english: 'Kinematic Tool',
    category: '规划与检查',
    phase: 2,
    summary: zh('full.full-studio.analysis.kinematic_tool.summary'),
    hint: zh('full.full-studio.analysis.kinematic_tool.hint')
  },
  {
    id: 'scurve_tool',
    name: zh('full.full-studio.analysis.scurve_tool.name'),
    english: 'SCurve Tool',
    category: '规划与检查',
    phase: 2,
    summary: zh('full.full-studio.analysis.scurve_tool.summary'),
    hint: zh('full.full-studio.analysis.scurve_tool.hint')
  },
  {
    id: 'rotation_check',
    name: zh('full.full-studio.analysis.rotation_check.name'),
    english: 'Rotation Check',
    category: '规划与检查',
    phase: 2,
    summary: zh('full.full-studio.analysis.rotation_check.summary'),
    hint: zh('full.full-studio.analysis.rotation_check.hint')
  }
];

export const ANALYSIS_BY_ID: Readonly<Record<string, AnalysisToolDef>> = Object.fromEntries(
  ANALYSIS_TOOLS.map((t) => [t.id, t])
);

export const PHASE_LABEL: Record<AnalysisPhase, string> = {
  1: zh('full.full-studio.analysis.phase.1'),
  2: zh('full.full-studio.analysis.phase.2'),
  3: zh('full.full-studio.analysis.phase.3')
};

/** 对外展示的状态：一期/二期已上线；三期是规划中（尚未实现）。 */
export type AnalysisStatus = 'ready' | 'planned';
export const STATUS_LABEL: Record<AnalysisStatus, string> = {
  ready: zh('full.full-studio.analysis.status.ready'),
  planned: zh('full.full-studio.analysis.status.planned')
};
export function analysisStatus(phase: AnalysisPhase): AnalysisStatus {
  return phase >= 3 ? 'planned' : 'ready';
}
export const ANALYSIS_READY_COUNT = ANALYSIS_TOOLS.filter((t) => analysisStatus(t.phase) === 'ready').length;
export const ANALYSIS_PLANNED_COUNT = ANALYSIS_TOOLS.filter((t) => analysisStatus(t.phase) === 'planned').length;

/**
 * 后端真正接受 `time_start_s` / `time_end_s` 的工具（crates/logtools 各模块头注释）。
 * 其它工具即使展开时间轴，也不会收到这两个参数，避免 `bad_params` 或假装的"已应用"。
 */
export const TIME_WINDOW_TOOLS: ReadonlySet<string> = new Set([
  'magfit',
  'filter_review',
  'pid_review',
  'stream_stats',
  'airspeed_fit',
  'analytic_tune',
  'px4_review'
]);

/** 这些工具只支持 PX4 ULog (.ulg)；需要 PX4 日志（QGroundControl/Logs）或 .ulg 文件。 */
export const ULOG_REQUIRED: ReadonlySet<string> = new Set(['px4_review']);

/** 这些工具必须先在「文件」页打开一份 ArduPilot DataFlash .bin 日志。 */
export const DATAFLASH_REQUIRED: ReadonlySet<string> = new Set([
  'magfit',
  'filter_review',
  'pid_review',
  'stream_stats',
  'airspeed_fit',
  'analytic_tune'
]);

/** 已上线工具在日志不可用时的统一提示；不需要日志/可选日志的工具返回空串。 */
export function analysisLogHint(tool: string, logPath: string, logKind: string, locale: UiLocale = 'zh-CN'): string {
  if (ULOG_REQUIRED.has(tool)) {
    if (logPath === '') return translate(locale, 'full.full-studio.analysis.hint.needUlogChoice');
    if (logKind !== 'ulog') return translate(locale, 'full.full-studio.analysis.hint.px4Only');
    return '';
  }
  if (!DATAFLASH_REQUIRED.has(tool)) return '';
  if (logPath === '') return translate(locale, 'full.full-studio.analysis.hint.needLog');
  if (logKind !== 'dataflash') {
    if (logKind === 'ulog') return translate(locale, 'full.full-studio.analysis.hint.binOnlyUlog');
    return translate(locale, 'full.full-studio.analysis.hint.binOnly');
  }
  return '';
}

/**
 * 按当前日志类型自动匹配工具（2026-12-15，用户要求）：
 * - PX4 ULog (`ulog`)：只列「PX4 飞行回顾」（AP WebTools 工具只支持 .bin / 参数，不在此日志类型下干扰）；
 * - ArduPilot DataFlash (`dataflash`)：列 17 个 AP/WebTools 工具（隐藏只支持 .ulg 的 PX4 飞行回顾）；
 * - tlog / 未打开日志 / 其它：返回全部（不按类型裁剪；各工具自己提示需要什么日志）。
 */
export function toolsForLogKind(tools: readonly AnalysisToolDef[], logKind: string): readonly AnalysisToolDef[] {
  if (logKind === 'ulog') return tools.filter((t) => t.id === 'px4_review');
  if (logKind === 'dataflash') return tools.filter((t) => t.id !== 'px4_review');
  return tools;
}

/** 日志类型短标签（工具页自动匹配提示用）。 */
export function logKindLabel(kind: string, locale: UiLocale = 'zh-CN'): string {
  switch (kind) {
    case 'dataflash':
      return 'ArduPilot DataFlash';
    case 'ulog':
      return 'PX4 ULog';
    case 'tlog':
      return 'MAVLink tlog';
    default:
      return kind !== '' ? kind : translate(locale, 'full.full-studio.analysis.logKind.none');
  }
}

export function buildAnalysisGroups(tools: readonly AnalysisToolDef[], query: string, locale: UiLocale = 'zh-CN') {
  const q = query.trim().toLowerCase();
  const matched = q
    ? tools.filter((t) => {
        const lt = localizeAnalysisTool(t, locale);
        return [lt.name, lt.english, lt.id, lt.summary].join(' ').toLowerCase().includes(q);
      })
    : tools;
  return ANALYSIS_CATEGORIES.map((name) => ({ name, tools: matched.filter((t) => t.category === name) })).filter(
    (g) => g.tools.length > 0
  );
}

const ANALYSIS_CATEGORY_KEYS: Record<AnalysisCategory, MessageKey> = {
  日志复盘: 'full.full-studio.analysis.category.logReview',
  调校与滤波: 'full.full-studio.analysis.category.tuning',
  规划与检查: 'full.full-studio.analysis.category.planning'
};

/** 分类值是稳定逻辑值（中文），展示时按 locale 取标签。 */
export function analysisCategoryLabel(category: AnalysisCategory, locale: UiLocale = 'zh-CN'): string {
  return translate(locale, ANALYSIS_CATEGORY_KEYS[category]);
}

export function phaseLabel(phase: AnalysisPhase, locale: UiLocale = 'zh-CN'): string {
  return translate(
    locale,
    phase === 1
      ? 'full.full-studio.analysis.phase.1'
      : phase === 2
        ? 'full.full-studio.analysis.phase.2'
        : 'full.full-studio.analysis.phase.3'
  );
}

export function statusLabel(status: AnalysisStatus, locale: UiLocale = 'zh-CN'): string {
  return translate(
    locale,
    status === 'ready' ? 'full.full-studio.analysis.status.ready' : 'full.full-studio.analysis.status.planned'
  );
}

/** 按 locale 取目录项的显示字段；id/category/phase 等逻辑值保持不变。 */
export function localizeAnalysisTool(tool: AnalysisToolDef, locale: UiLocale = 'zh-CN'): AnalysisToolDef {
  if (locale === 'zh-CN') return tool;
  const k = 'full.full-studio.analysis.' + tool.id;
  return {
    ...tool,
    name: translate(locale, (k + '.name') as MessageKey),
    summary: translate(locale, (k + '.summary') as MessageKey),
    hint: translate(locale, (k + '.hint') as MessageKey),
    ...(tool.tags ? { tags: tool.tags.map((_, i) => translate(locale, (k + '.tag' + i) as MessageKey)) } : {}),
    ...(tool.planned_features
      ? { planned_features: tool.planned_features.map((_, i) => translate(locale, (k + '.feature' + i) as MessageKey)) }
      : {}),
    ...(tool.planned_note ? { planned_note: translate(locale, (k + '.note') as MessageKey) } : {})
  };
}
