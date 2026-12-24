/**
 * 连接管理相关的纯展示逻辑。
 *
 * 后端 `link.status` 是链路状态的唯一真值；这里只把字段翻成界面文案，
 * 不改状态、不碰 DOM，因此可以直接用 node:test 单测。
 * App.svelte 的 phaseText / 按钮 / 重试提示都从这里取文案。
 *
 * 文案已接入全局词典（P1）：所有函数带可选 `locale`（默认 zh-CN，保持旧调用/旧测试不变）；
 * 语言是用户设置，不是代码分支 —— 纯函数只按传入 locale 选词典，不读全局状态。
 */
import type { LinkPhase } from './decode';
import { hasMessage, translate, type MessageKey, type UiLocale } from './i18n/translate.ts';

/**
 * linkStatusText 的入参。
 *
 * 既接受 App 里 camelCase 的 ls 快照，也兼容直接传一帧 link.status（snake_case）：
 * 连接管理的字段在两端各有命名习惯，这里统一读取，免得调用方再手工映射一遍。
 */
export interface LinkStatusMeta {
  phase: LinkPhase | string;
  source?: string;
  retryAttempt?: number;
  retryInS?: number | null;
  probeDone?: number | null;
  probeTotal?: number | null;
  vehicle?: boolean;
  hbAgeS?: number | null;
  /** 直接传 link.status 帧时的 snake_case 字段 */
  retry_attempt?: number;
  retry_in_s?: number | null;
  probe_done?: number | null;
  probe_total?: number | null;
  hb_age_s?: number | null;
}

function attemptOf(meta: LinkStatusMeta): number {
  return meta.retryAttempt ?? meta.retry_attempt ?? 0;
}

function retryInOf(meta: LinkStatusMeta): number | null {
  if (meta.retryInS !== undefined) return meta.retryInS;
  return meta.retry_in_s ?? null;
}

function probeDoneOf(meta: LinkStatusMeta): number | null {
  if (meta.probeDone !== undefined) return meta.probeDone;
  return meta.probe_done ?? null;
}

function probeTotalOf(meta: LinkStatusMeta): number | null {
  if (meta.probeTotal !== undefined) return meta.probeTotal;
  return meta.probe_total ?? null;
}

function hbAgeOf(meta: LinkStatusMeta): number | null {
  if (meta.hbAgeS !== undefined) return meta.hbAgeS;
  return meta.hb_age_s ?? null;
}

/** 「断开 / 停止」的语义（与语言无关，供逻辑判断用）：connected → disconnect；connecting/disconnected → stop；idle → null。 */
export type LinkActionKind = 'disconnect' | 'stop';

export function linkActionKind(phase: LinkPhase | string): LinkActionKind | null {
  if (phase === 'connected') return 'disconnect';
  if (phase === 'connecting' || phase === 'disconnected') return 'stop';
  return null;
}

/**
 * 「停止 / 断开」按钮的文案。
 * connected → 断开；connecting / disconnected → 停止（都是发同一条 link.disconnect）；
 * idle → 没有可点的动作（null，调用方不渲染按钮）。
 */
export function linkActionLabel(phase: LinkPhase | string, locale: UiLocale = 'zh-CN'): string | null {
  const kind = linkActionKind(phase);
  if (kind === 'disconnect') return translate(locale, 'connection.action.disconnect');
  if (kind === 'stop') return translate(locale, 'connection.action.stop');
  return null;
}

/** 小数字：整数不带 .0，小数最多两位（0.5 / 2.5 / 3）。 */
function shortNum(v: number): string {
  if (Number.isInteger(v)) return String(v);
  return String(Math.round(v * 100) / 100);
}

/**
 * retry_interval_s 的人话提示。
 * 0 = 只试一轮（失败后停在 idle，不后台重试）；> 0 = 每 N 秒重试。
 */
export function linkRetryHint(intervalS: number, locale: UiLocale = 'zh-CN'): string {
  if (!Number.isFinite(intervalS) || intervalS <= 0) return translate(locale, 'connection.retryHint.off');
  return translate(locale, 'connection.retryHint.every', { s: shortNum(intervalS) });
}

/**
 * auto 探测进度：`3/9 组` / `3/9 groups`。任一为空 / 非正数 / 非数字时返回空串（调用方决定怎么兜底）。
 * done 超出 total 时按 total 截断（坏数据不显示 12/9）。
 */
export function probeProgressText(
  done: number | null | undefined,
  total: number | null | undefined,
  locale: UiLocale = 'zh-CN'
): string {
  if (typeof done !== 'number' || typeof total !== 'number') return '';
  if (!Number.isFinite(done) || !Number.isFinite(total) || total <= 0) return '';
  const t = Math.floor(total);
  if (t <= 0) return '';
  const d = Math.min(Math.max(0, Math.floor(done)), t);
  return translate(locale, 'connection.probe.progress', { done: d, total: t });
}

/**
 * 掉线重试的倒计时片段：`第 2 次重试 · 4 秒后重连` / `Retry #2 · Reconnect in 4 s`。
 * retry_in_s 为 null（不在等待窗口）时省略倒计时，只留次数；
 * attempt=0 时省略次数；两者都没有时返回空串（linkStatusText 只显示「已断开」）。
 * 秒数向上取整：还有 0.2 秒也算 1 秒，绝不显示 0 秒后重连。
 */
export function formatRetryCountdown(
  retryInS: number | null | undefined,
  attempt: number | null | undefined,
  locale: UiLocale = 'zh-CN'
): string {
  const parts: string[] = [];
  if (typeof attempt === 'number' && Number.isFinite(attempt) && attempt > 0) {
    parts.push(translate(locale, 'connection.retry.attempt', { n: Math.floor(attempt) }));
  }
  if (typeof retryInS === 'number' && Number.isFinite(retryInS)) {
    parts.push(translate(locale, 'connection.retry.in', { s: Math.max(0, Math.ceil(retryInS)) }));
  }
  return parts.join(' · ');
}

/**
 * 链路状态主文案（顶部胶囊与连接面板标题共用）。
 *
 * - connecting + source=auto：自动探测中（有进度时带 `3/9 组` / `3/9 groups`）
 * - connecting 其它：连接中
 * - disconnected：已断开 · 第 N 次重试 · X 秒后重连（null 时省略对应片段）
 * - connected：飞控在线 / 已连接 · 等待心跳 / 已连接 · 失联 Ns
 * - idle：未连接（错误原因由 App 的 .lerr 与 linkTip 另行展示）
 */
export function linkStatusText(meta: LinkStatusMeta, locale: UiLocale = 'zh-CN'): string {
  switch (meta.phase) {
    case 'connected': {
      if (meta.vehicle === true) return translate(locale, 'connection.status.online');
      const hb = hbAgeOf(meta);
      if (hb === null) return translate(locale, 'connection.status.connectedWait');
      return translate(locale, 'connection.status.connectedLost', { s: Math.round(Math.max(0, hb)) });
    }
    case 'connecting': {
      if (meta.source === 'auto') {
        const progress = probeProgressText(probeDoneOf(meta), probeTotalOf(meta), locale);
        return progress === ''
          ? translate(locale, 'connection.status.autoProbing')
          : translate(locale, 'connection.status.autoProbingWith', { progress });
      }
      return translate(locale, 'connection.status.connecting');
    }
    case 'disconnected': {
      const tail = formatRetryCountdown(retryInOf(meta), attemptOf(meta), locale);
      return tail === ''
        ? translate(locale, 'connection.status.disconnected')
        : translate(locale, 'connection.status.disconnectedWith', { tail });
    }
    default:
      return translate(locale, 'connection.status.idle');
  }
}

/** parseRetryInput 的返回值：null = 跟随启动参数；number = 显式间隔；{error} = 就地报错。 */
export type RetryInputResult = null | number | { error: string; errorKey: MessageKey };

/** 失败重试间隔的校验文案（旧调用/单测沿用 zh-CN 常量；别的 locale 用 parseRetryInput(text, locale)）。 */
export const RETRY_INTERVAL_ERROR = translate('zh-CN', 'connection.retry.invalid');

/**
 * 解析设置面板里的「失败重试间隔（秒）」输入。
 * - 空（含纯空白）→ null：跟随启动参数（默认 3 秒）
 * - '0' → 0：只试一轮
 * - 0.5–120 → 对应数字
 * - 其它（负数、0.25、超 120、非数字）→ { error }，调用方就地显示、不提交
 */
export function parseRetryInput(text: string, locale: UiLocale = 'zh-CN'): RetryInputResult {
  const raw = String(text ?? '').trim();
  if (raw === '') return null;
  const n = Number(raw);
  const invalid = {
    error: translate(locale, 'connection.retry.invalid'),
    errorKey: 'connection.retry.invalid' as const
  };
  if (!Number.isFinite(n)) return invalid;
  if (n === 0) return 0;
  if (n >= 0.5 && n <= 120) return n;
  return invalid;
}

/** 连接族错误的三种字段（link.status / bt.error）：英文回退 + 可选稳定错误码与参数（D-029）。 */
export interface LinkErrorLike {
  error?: string;
  error_code?: string;
  error_params?: Record<string, string | number>;
}

/**
 * 把后端错误渲染成当前 locale 的文案（纯函数，App 的 .lerr / tooltip / linkNote 共用）：
 *   1. 有 error_code 且词典有 `errors.<code>` → translate(locale, key, error_params)；
 *   2. 否则回退 error 英文/旧中文原句（旧后端缺 error_code、或未来新增而词典还没收录）；
 *   3. 都空 → 空串。绝不显示 `errors.link.xxx` 这种裸 key。
 */
export function linkErrorText(meta: LinkErrorLike, locale: UiLocale = 'zh-CN'): string {
  const code = meta.error_code ?? '';
  if (code !== '') {
    const key = `errors.${code}`;
    if (hasMessage(key)) return translate(locale, key as MessageKey, meta.error_params);
  }
  return meta.error ?? '';
}

/** `link.error` 命令级错误（code 为既有协议值 bad_request / busy / not_switchable）→ 词典文案；未知 code 返回 ''。 */
export function linkCommandErrorText(code: string, locale: UiLocale = 'zh-CN'): string {
  const map: Record<string, MessageKey> = {
    bad_request: 'errors.link.command_bad_request',
    busy: 'errors.link.command_busy',
    not_switchable: 'errors.link.command_not_switchable'
  };
  const key = map[code];
  return key === undefined ? '' : translate(locale, key);
}
