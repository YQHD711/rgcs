/**
 * MAVLink v2 消息签名状态通道（proto/signing.md，GAP 5.10）。
 *
 * 服务端通过主 /ws 的 JSON 控制帧下发 `signing.status`（不含密钥），并在收到 `signing.get`
 * 或 hello 后立即给一份当前快照；计数/状态变化时也会广播。本模块是普通对象单例：
 * App.svelte 的 onControl 把控制帧喂给 ingestSigningFrame，界面自行镜像成响应式快照。
 */

import { translate, type MessageKey, type UiLocale } from '../lib/i18n/translate.ts';

/** 纯模块不在 Svelte 运行时里：读 setLang 写入的 rgcs.lang（Node/测试下回退 zh-CN）。 */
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

export type SigningLinkState = 'disabled' | 'signed' | 'unsigned' | 'rejected' | 'waiting';

export interface SigningState {
  /** 当前链接的签名会话是否启用 */
  enabled: boolean;
  linkId: number;
  allowUnsigned: boolean;
  keySet: boolean;
  rxSigned: number;
  rxUnsigned: number;
  rxBad: number;
  rxRejected: number;
  txSigned: number;
  state: SigningLinkState;
  /** 配置无效等异常说明（已脱敏） */
  error: string;
  /** 是否已收到过服务端状态（区分「未启用」与「还没收到」） */
  received: boolean;
  /** 页面 ↔ gcsd 控制通道是否可用 */
  available: boolean;
}

export const signingState: SigningState = {
  enabled: false,
  linkId: 0,
  allowUnsigned: false,
  keySet: false,
  rxSigned: 0,
  rxUnsigned: 0,
  rxBad: 0,
  rxRejected: 0,
  txSigned: 0,
  state: 'disabled',
  error: '',
  received: false,
  available: false
};

export interface SigningBadge {
  label: string;
  tone: 'ok' | 'warn' | 'bad' | 'muted';
}

const STATES: ReadonlySet<string> = new Set(['disabled', 'signed', 'unsigned', 'rejected', 'waiting']);

let transport: ((text: string) => boolean) | null = null;

export function setSigningTransport(fn: ((text: string) => boolean) | null): void {
  transport = fn;
}

export function setSigningAvailable(v: boolean): void {
  signingState.available = v;
}

function num(o: Record<string, unknown>, k: string, dflt: number): number {
  const v = o[k];
  return typeof v === 'number' && Number.isFinite(v) ? v : dflt;
}

function str(o: Record<string, unknown>, k: string, dflt: string): string {
  const v = o[k];
  return typeof v === 'string' ? v : dflt;
}

/** 计数字段防御式读取：非负整数（截断小数、负数按 0）。 */
function count(o: Record<string, unknown>, k: string): number {
  return Math.max(0, Math.trunc(num(o, k, 0)));
}

/**
 * 吃掉一条签名状态帧；是本模块的帧返回 true，其余返回 false。
 * 只挑已知的数值/布尔字段：即便服务端误带了 key 之类的额外字段，也不会被存进状态。
 */
export function ingestSigningFrame(frame: { type: string } & Record<string, unknown>): boolean {
  if (frame.type === 'signing.verify.result') {
    const reqId = typeof frame.req_id === 'number' ? frame.req_id : -1;
    if (pendingVerify !== null && pendingVerify.reqId === reqId) {
      const p = pendingVerify;
      pendingVerify = null;
      clearTimeout(p.timer);
      p.resolve(normalizeVerifyResult(frame));
    }
    return true;
  }
  if (frame.type === 'signing.error') {
    const reqId = typeof frame.req_id === 'number' ? frame.req_id : -1;
    if (pendingVerify !== null && pendingVerify.reqId === reqId) {
      const p = pendingVerify;
      pendingVerify = null;
      clearTimeout(p.timer);
      p.reject(
        new Error(str(frame, 'message', str(frame, 'code', tr('full.full-studio.signingFeed.verificationFailed'))))
      );
    }
    return true;
  }
  if (frame.type !== 'signing.status') return false;
  const rawState = str(frame, 'state', 'disabled');
  const state: SigningLinkState = STATES.has(rawState) ? (rawState as SigningLinkState) : 'disabled';
  signingState.enabled = frame.enabled === true;
  signingState.linkId = Math.min(255, Math.max(0, Math.trunc(num(frame, 'link_id', 0))));
  signingState.allowUnsigned = frame.allow_unsigned === true;
  signingState.keySet = frame.key_set === true;
  signingState.rxSigned = count(frame, 'rx_signed');
  signingState.rxUnsigned = count(frame, 'rx_unsigned');
  signingState.rxBad = count(frame, 'rx_bad');
  signingState.rxRejected = count(frame, 'rx_rejected');
  signingState.txSigned = count(frame, 'tx_signed');
  signingState.state = state;
  signingState.error = str(frame, 'error', '');
  signingState.received = true;
  return true;
}

/** 主动要一次当前签名状态（服务端只回给请求者一条 signing.status）。 */
export function requestSigningGet(): boolean {
  if (transport === null || !signingState.available) return false;
  try {
    return transport(JSON.stringify({ type: 'signing.get' }));
  } catch {
    return false;
  }
}

/** 纯逻辑：校验 64 位十六进制密钥（容忍首尾空白与大小写；全 0 占位密钥拒绝，与后端一致）。 */
export function isValidSigningKeyHex(raw: string): boolean {
  const s = raw.trim();
  if (!/^[0-9a-fA-F]{64}$/.test(s)) return false;
  return !/^0+$/.test(s);
}

/** 纯逻辑：把输入密钥规范化为后端存储形式（trim + 小写）。 */
export function normalizeSigningKeyInput(raw: string): string {
  return raw.trim().toLowerCase();
}

/** 纯逻辑：由签名状态生成界面徽标（按 locale 的词典标签 + 色调；默认 zh-CN 保持旧输出）。 */
export function signingBadge(s: SigningState, locale: UiLocale = 'zh-CN'): SigningBadge {
  const tr = (key: MessageKey, params?: Record<string, string | number>): string => translate(locale, key, params);
  if (!s.received) return { label: tr('settings.signing.badgeUnknown'), tone: 'muted' };
  if (!s.enabled) {
    return {
      label: s.keySet ? tr('settings.signing.badgeDisabledKey') : tr('settings.signing.badgeDisabled'),
      tone: 'muted'
    };
  }
  if (s.error !== '') return { label: tr('settings.signing.badgeInvalid', { error: s.error }), tone: 'bad' };
  switch (s.state) {
    case 'signed':
      return {
        label:
          tr('settings.signing.badgeSigned', { rx: s.rxSigned }) +
          (s.rxBad > 0 ? tr('settings.signing.badgeSignedBad', { bad: s.rxBad }) : ''),
        tone: s.rxBad > 0 ? 'warn' : 'ok'
      };
    case 'rejected':
      return {
        label: tr('settings.signing.badgeRejected', {
          rejected: s.rxRejected,
          bad: s.rxBad,
          unsigned: s.rxRejected - s.rxBad
        }),
        tone: 'bad'
      };
    case 'unsigned':
      return { label: tr('settings.signing.badgeUnsigned', { n: s.rxUnsigned }), tone: 'warn' };
    default:
      return { label: tr('settings.signing.badgeWaiting'), tone: 'muted' };
  }
}

/** 离线验签结果（signing.verify.result；字段由后端 normalize，绝不含密钥）。 */
export interface SigningVerifyResult {
  signed: boolean;
  valid: boolean;
  sysid: number;
  compid: number;
  msgid: number;
  sequence: number;
  payloadLen: number;
  incompatFlags: number;
  compatFlags: number;
  linkId: number;
  /** 48-bit 原始时间戳（2015-01-01 起的 10µs 计数）；未签名帧为 0。 */
  timestamp: number;
  /** 帧里携带的 6 字节签名（12 位小写 hex）。 */
  signature: string;
  /** 用请求里的密钥重算出的 6 字节签名；未签名帧为 12 个 0。 */
  computedSignature: string;
}

const VERIFY_TIMEOUT_MS = 8000;
let verifyReqSeq = 0;
interface PendingVerify {
  reqId: number;
  resolve: (v: SigningVerifyResult) => void;
  reject: (e: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}
let pendingVerify: PendingVerify | null = null;

function normalizeVerifyResult(frame: Record<string, unknown>): SigningVerifyResult {
  const signed = frame.signed === true;
  return {
    signed,
    valid: signed && frame.valid === true,
    sysid: count(frame, 'sysid'),
    compid: count(frame, 'compid'),
    msgid: count(frame, 'msgid'),
    sequence: count(frame, 'sequence'),
    payloadLen: count(frame, 'payload_len'),
    incompatFlags: count(frame, 'incompat_flags'),
    compatFlags: count(frame, 'compat_flags'),
    linkId: count(frame, 'link_id'),
    timestamp: count(frame, 'timestamp'),
    signature: str(frame, 'signature', ''),
    computedSignature: str(frame, 'computed_signature', '')
  };
}

/** 48-bit 签名时间戳 → Unix 毫秒（仅用于界面展示；异常值返回 null）。 */
export function signingTimestampToUnixMs(ts: number): number | null {
  if (!Number.isFinite(ts) || ts <= 0) return null;
  // 2015-01-01T00:00:00Z；1 tick = 10µs = 0.01ms
  const ms = 1420070400000 + ts / 100;
  return Number.isFinite(ms) && ms > 0 ? ms : null;
}

/**
 * 请求后端离线验证一条 MAVLink v2 原始帧的签名。
 * 只发送 frame_hex / key_hex / req_id；密钥不写入任何状态，结果也不含密钥。
 * 同一时刻只允许一个验签请求；超时或通道断开都会 reject。
 */
export function requestSigningVerify(frameHex: string, keyHex: string): Promise<SigningVerifyResult> {
  return new Promise((resolve, reject) => {
    if (transport === null || !signingState.available) {
      reject(new Error(tr('full.full-studio.signingFeed.controlChannelNotConnectedOffline')));
      return;
    }
    if (frameHex.trim() === '') {
      reject(new Error(tr('full.full-studio.signingFeed.pasteAMavlinkV2Frame')));
      return;
    }
    if (!isValidSigningKeyHex(keyHex)) {
      reject(new Error(tr('full.full-studio.signingFeed.theSigningKeyMustBe')));
      return;
    }
    if (pendingVerify !== null) {
      reject(new Error(tr('full.full-studio.signingFeed.thePreviousSignatureVerificationHas')));
      return;
    }
    const reqId = ++verifyReqSeq;
    const timer = setTimeout(() => {
      if (pendingVerify !== null && pendingVerify.reqId === reqId) {
        pendingVerify = null;
        reject(new Error(tr('full.full-studio.signingFeed.signatureVerificationTimedOutNo')));
      }
    }, VERIFY_TIMEOUT_MS);
    pendingVerify = { reqId, resolve, reject, timer };
    let sent = false;
    try {
      sent = transport(
        JSON.stringify({
          type: 'signing.verify',
          frame_hex: frameHex,
          key_hex: normalizeSigningKeyInput(keyHex),
          req_id: reqId
        })
      );
    } catch {
      sent = false;
    }
    if (!sent) {
      clearTimeout(timer);
      pendingVerify = null;
      reject(new Error(tr('full.full-studio.signingFeed.cannotSendTheSignatureVerification')));
    }
  });
}

/** 签名配置表单（对应 /settings 的签名子集；密钥本身永远不回显）。 */
export interface SigningConfigInput {
  enabled: boolean;
  allowUnsigned: boolean;
  linkId: number;
  keySet: boolean;
}

export type SigningConfigPatch = { ok: true; patch: Record<string, unknown> } | { ok: false; error: string };

/**
 * 把签名配置表单转成 POST /settings 的补丁：
 * 总是提交 enabled / allow_unsigned / link_id 三项当前值；密钥输入为空表示保持已保存密钥不变，
 * 勾选清除才发 key_clear；客户端校验口径与 SettingsDock / 后端一致。
 */
export function buildSigningConfigPatch(
  draft: SigningConfigInput,
  keyInput: string,
  clearKey: boolean,
  locale: UiLocale = 'zh-CN'
): SigningConfigPatch {
  const keyRaw = keyInput.trim();
  const linkId = draft.linkId;
  const linkIdValid = typeof linkId === 'number' && Number.isInteger(linkId) && linkId >= 0 && linkId <= 255;
  const willHaveKey = keyRaw !== '' || (draft.keySet && !clearKey);
  let error = '';
  if (clearKey && keyRaw !== '') {
    error = translate(locale, 'full.full-studio.signingFeed.doNotEnterANew');
  } else if (keyRaw !== '' && !isValidSigningKeyHex(keyRaw)) {
    error = translate(locale, 'full.full-studio.signingFeed.theSigningKeyMustBe2');
  } else if (!linkIdValid) {
    error = translate(locale, 'full.full-studio.signingFeed.linkIdMustBeAn');
  } else if (draft.enabled && !willHaveKey) {
    error = translate(locale, 'full.full-studio.signingFeed.setA64CharacterHex');
  }
  if (error !== '') return { ok: false, error };
  const patch: Record<string, unknown> = {
    mavlink_signing_enabled: draft.enabled === true,
    mavlink_signing_allow_unsigned: draft.allowUnsigned === true,
    mavlink_signing_link_id: linkId
  };
  if (clearKey) {
    patch.mavlink_signing_key_clear = true;
  } else if (keyRaw !== '') {
    patch.mavlink_signing_key = normalizeSigningKeyInput(keyRaw);
  }
  return { ok: true, patch };
}

/** 仅供测试：清掉 pending 定时器并恢复初始状态（不改变 available/transport）。 */
export function resetSigningFeedForTest(): void {
  if (pendingVerify !== null) {
    clearTimeout(pendingVerify.timer);
    pendingVerify.reject(new Error(tr('full.full-studio.signingFeed.signatureVerificationCancelledTestReset')));
    pendingVerify = null;
  }
  signingState.enabled = false;
  signingState.linkId = 0;
  signingState.allowUnsigned = false;
  signingState.keySet = false;
  signingState.rxSigned = 0;
  signingState.rxUnsigned = 0;
  signingState.rxBad = 0;
  signingState.rxRejected = 0;
  signingState.txSigned = 0;
  signingState.state = 'disabled';
  signingState.error = '';
  signingState.received = false;
}
