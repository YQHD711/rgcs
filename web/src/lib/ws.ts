/**
 * WebSocket 客户端。
 *
 * 必须扛住的现实（PITFALLS F1）：
 *   iOS Safari 切后台会挂起 WebSocket。更坏的是它经常处于「readyState === OPEN
 *   但一个字节都收不到」的半死状态——只看 readyState 会以为连接健康。
 *   所以这里有三个独立的恢复手段：
 *     1) visibilitychange：回到前台先看「多久没收到东西」，超过阈值就强制重连；
 *     2) online/offline：网络切换（Wi-Fi ↔ 4G）立即重建连接；
 *     3) 收帧看门狗：2 s 巡检一次，超过 6 s 没有任何入站消息就主动断开重连。
 *        判据用「任何入站消息」而不是「数据帧」：后端到飞控断线时数据帧会停，
 *        但 status/stats（1 Hz）还在发，那种情况不该被当成链路死了。
 *
 * 重连策略：指数退避 200 ms → 5 s，带 50%–100% 的抖动。
 *   抖动是为了避免多台设备（多台 iPad）同时掉线后在同一毫秒一起涌上来。
 *   成功连上后 attempt 归零，不要让它累积成 5 s 的固定等待。
 *
 * 每帧一次的对象分配只有 ws 事件里那个 Uint8Array 视图（浏览器 API 决定，躲不掉）；
 * 解码本身走 decode.ts 的 scratch，零分配。
 */

import {
  parseControlFrame,
  encodePing,
  encodeSnapshotRequest,
  encodeRawSubscribe,
  encodeRawUnsubscribe,
  type ControlFrame
} from './decode';
import { ingestBinary } from '../state/telemetry';

/** UI 侧展示用的链路状态 */
export type LinkUiState = 'connecting' | 'connected' | 'reconnecting' | 'disconnected' | 'offline';

/** 当前界面语言标签（写进 WS 的 `lang.set` 帧；后端按它渲染文案，D-032）。 */
function uiLocaleTag(): 'en' | 'zh-CN' {
  try {
    return typeof localStorage !== 'undefined' && localStorage.getItem('rgcs.lang') === 'en' ? 'en' : 'zh-CN';
  } catch {
    return 'zh-CN';
  }
}

export interface LinkOptions {
  /** 完整 ws url；缺省用同源 /ws（走 Vite 代理或反向代理） */
  url?: string;
  /** 控制帧回调（< 1 Hz，可以直接喂给 UI） */
  onControl?: (frame: ControlFrame) => void;
  /** 状态变化回调（只在真正变化时触发） */
  onState?: (state: LinkUiState, detail: string) => void;
}

export interface LinkHandle {
  /** 主动发起连接（幂等） */
  start(): void;
  /** 停止并释放所有监听器/定时器（页面卸载时调用） */
  stop(): void;
  /** 主动要一次完整快照（§2.2） */
  requestSnapshot(): void;
  /** 订阅原始消息（proto/raw.md §2）。names 为空 = 全部消息 */
  rawSubscribe(names: string[], maxHz: number): void;
  /** 关闭 raw 推送（proto/raw.md §2） */
  rawUnsubscribe(): void;
  /** 发一条控制帧（文本）。返回 false 表示当前没有可用的连接 */
  sendControl(text: string): boolean;
  /** 当前状态 */
  readonly state: LinkUiState;
}

const BACKOFF_MIN_MS = 200;
const BACKOFF_MAX_MS = 5000;
/** 多久没有任何入站消息算「半死连接」 */
const SILENCE_TIMEOUT_MS = 6000;
/** 看门狗巡检周期 */
const WATCHDOG_MS = 2000;
/** 主动 ping 周期（§2.2 ping/pong 保活） */
const PING_MS = 5000;

function defaultUrl(): string {
  const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  return `${proto}//${location.host}/ws`;
}

export function createLink(options: LinkOptions = {}): LinkHandle {
  // ?ws=ws://192.168.1.20:8080/ws 可以在 iPad 上直接指向真机后端，不用改构建
  const params = new URLSearchParams(location.search);
  const override = params.get('ws');
  const url = options.url ?? override ?? defaultUrl();

  // ---- 访问 token（gcsd --listen 0.0.0.0 --token XXX 时必须）----
  //
  // 后端在非回环监听时强制要求 token。原来前端**完全没有 token 支持**——
  // 也就是说局域网 / iPad 那种场景根本连不上，只会收到 auth_failed。
  // 取值顺序：URL 的 ?token=（一次性、可分享）→ localStorage（记住上一次，省得每次输）。
  const TOKEN_KEY = 'rgcs.token';
  const tokenFromUrl = params.get('token');
  if (tokenFromUrl !== null && tokenFromUrl !== '') {
    try {
      localStorage.setItem(TOKEN_KEY, tokenFromUrl);
    } catch {
      /* 隐私模式下 localStorage 可能不可用，不影响本次连接 */
    }
  }
  let token = tokenFromUrl ?? '';
  if (token === '') {
    try {
      token = localStorage.getItem(TOKEN_KEY) ?? '';
    } catch {
      token = '';
    }
  }

  let ws: WebSocket | null = null;
  let attempt = 0;
  let state: LinkUiState = 'disconnected';
  let detail = '';
  let reconnectTimer: number | null = null;
  let pingTimer: number | null = null;
  let watchdogTimer: number | null = null;
  let lastInboundAt = 0;
  let disposed = false;
  /** 是否曾经真正连上过——决定失败后的状态文案是 reconnecting 还是 disconnected */
  let everConnected = false;
  /** 防重入：一次关闭只允许排一次重连 */
  let reconnectPending = false;

  function setState(next: LinkUiState, why = ''): void {
    if (state === next && detail === why) return;
    state = next;
    detail = why;
    options.onState?.(next, why);
  }

  function clearTimer(id: number | null): void {
    if (id !== null) window.clearTimeout(id);
  }

  function nextDelay(): number {
    const base = Math.min(BACKOFF_MAX_MS, BACKOFF_MIN_MS * 2 ** attempt);
    attempt++;
    // 50%–100% 抖动：下限不为 0，避免「立刻重连」把服务器打出一波尖峰
    return base * (0.5 + Math.random() * 0.5);
  }

  function scheduleReconnect(reason: string): void {
    if (disposed || reconnectPending) return;
    reconnectPending = true;
    const delay = nextDelay();
    // 从没连上过（后端没起 / 端口不对）时对外报 disconnected：
    // 用户看到的是「没有链路」而不是「正在重连一个从没成功的连接」。
    // 重试照旧进行，只是状态文案更诚实。
    const label: LinkUiState =
      navigator.onLine === false ? 'offline' : everConnected || attempt < 2 ? 'reconnecting' : 'disconnected';
    setState(label, reason);
    clearTimer(reconnectTimer);
    reconnectTimer = window.setTimeout(() => {
      reconnectPending = false;
      open();
    }, delay);
  }

  function hardClose(): void {
    const sock = ws;
    ws = null;
    if (sock) {
      // 先摘掉回调再 close：否则 close 事件会再触发一次 scheduleReconnect，
      // 和调用方自己排的那次撞车，退避计数被双倍消耗。
      sock.onopen = null;
      sock.onmessage = null;
      sock.onerror = null;
      sock.onclose = null;
      try {
        sock.close();
      } catch {
        /* 已关闭，忽略 */
      }
    }
  }

  function open(): void {
    if (disposed) return;
    clearTimer(reconnectTimer);
    reconnectTimer = null;
    hardClose();

    setState(attempt === 0 ? 'connecting' : 'reconnecting', 'connecting ' + url);
    let sock: WebSocket;
    try {
      sock = new WebSocket(url);
    } catch (err) {
      scheduleReconnect('ctor: ' + String(err));
      return;
    }
    sock.binaryType = 'arraybuffer';
    ws = sock;

    sock.onopen = () => {
      if (ws !== sock) return;
      attempt = 0;
      everConnected = true;
      lastInboundAt = performance.now();
      setState('connected', url);
      // **先鉴权，再发任何请求**：未鉴权的请求会被后端回 auth_failed 并丢弃。
      // 放下面的 snapshot 之前，顺序不能反。
      if (token !== '') {
        sock.send(JSON.stringify({ type: 'auth', token }));
      }
      // D-032：把界面语言告知后端（后端生成的错误/分析结果按该语言渲染）。
      sock.send(JSON.stringify({ type: 'lang.set', locale: uiLocaleTag() }));
      // §4：客户端连上后 server 会先发 hello 再发快照。这里仍然主动要一次 snapshot，
      // 因为 iOS 后台唤醒时可能错过了那句 hello（F1），不能指望 server 记得我们。
      sock.send(encodeSnapshotRequest());
      startPing(sock);
      startWatchdog();
    };

    sock.onmessage = (ev: MessageEvent) => {
      if (ws !== sock) return;
      lastInboundAt = performance.now();
      const data: unknown = ev.data;
      if (typeof data === 'string') {
        const frame = parseControlFrame(data);
        if (frame !== null) options.onControl?.(frame);
        return;
      }
      if (data instanceof ArrayBuffer) {
        // 唯一允许的每帧分配：视图包装。解码内部零分配。
        ingestBinary(new Uint8Array(data));
        return;
      }
      // binaryType 已设为 arraybuffer，理论上走不到这里；Blob 兜底避免静默丢数据
      if (typeof Blob !== 'undefined' && data instanceof Blob) {
        void data.arrayBuffer().then((buf) => {
          if (ws === sock) ingestBinary(new Uint8Array(buf));
        });
      }
    };

    sock.onerror = () => {
      if (ws !== sock) return;
      // onerror 之后浏览器一定会给 onclose，重连交给 onclose 统一处理
    };

    sock.onclose = (ev: CloseEvent) => {
      if (ws !== sock) return;
      ws = null;
      stopPing();
      stopWatchdog();
      scheduleReconnect('closed code=' + ev.code + (ev.reason ? ' ' + ev.reason : ''));
    };
  }

  function startPing(sock: WebSocket): void {
    stopPing();
    pingTimer = window.setInterval(() => {
      if (sock.readyState === WebSocket.OPEN) {
        try {
          sock.send(encodePing(performance.now() / 1000));
        } catch {
          /* 发送失败由看门狗兜底 */
        }
      }
    }, PING_MS);
  }

  function stopPing(): void {
    if (pingTimer !== null) {
      window.clearInterval(pingTimer);
      pingTimer = null;
    }
  }

  function startWatchdog(): void {
    stopWatchdog();
    watchdogTimer = window.setInterval(() => {
      const sock = ws;
      if (!sock || sock.readyState !== WebSocket.OPEN) return;
      const silent = performance.now() - lastInboundAt;
      if (silent > SILENCE_TIMEOUT_MS) {
        // 半死连接：readyState 说 OPEN，其实什么都没收到（iOS 后台唤醒的典型形态）
        hardClose();
        attempt = 0; // 这是「恢复」不是「重试失败」，不惩罚退避
        scheduleReconnect('silent ' + Math.round(silent) + 'ms');
      }
    }, WATCHDOG_MS);
  }

  function stopWatchdog(): void {
    if (watchdogTimer !== null) {
      window.clearInterval(watchdogTimer);
      watchdogTimer = null;
    }
  }

  function onVisibility(): void {
    if (document.visibilityState !== 'visible') return;
    const sock = ws;
    if (!sock || sock.readyState !== WebSocket.OPEN) {
      attempt = 0; // 回到前台立即重连，不等退避
      scheduleReconnect('visibility');
      return;
    }
    const silent = performance.now() - lastInboundAt;
    if (silent > SILENCE_TIMEOUT_MS) {
      hardClose();
      attempt = 0;
      scheduleReconnect('visibility-silent');
      return;
    }
    // 连接看起来还活着：补一次 ping + snapshot，把后台期间错过的东西补齐（§4）
    try {
      sock.send(encodePing(performance.now() / 1000));
      sock.send(encodeSnapshotRequest());
    } catch {
      /* 下面看门狗会处理 */
    }
  }

  function onOffline(): void {
    setState('offline', 'navigator.offline');
  }

  function onOnline(): void {
    if (disposed) return;
    attempt = 0;
    scheduleReconnect('navigator.online');
  }

  document.addEventListener('visibilitychange', onVisibility);
  window.addEventListener('online', onOnline);
  window.addEventListener('offline', onOffline);
  // pagehide/beforeunload：iOS 上不一定会触发，但桌面浏览器能干净断开
  window.addEventListener('pagehide', () => hardClose());

  return {
    start() {
      if (disposed) return;
      open();
    },
    stop() {
      disposed = true;
      clearTimer(reconnectTimer);
      reconnectTimer = null;
      stopPing();
      stopWatchdog();
      document.removeEventListener('visibilitychange', onVisibility);
      window.removeEventListener('online', onOnline);
      window.removeEventListener('offline', onOffline);
      hardClose();
      setState('disconnected', 'stopped');
    },
    requestSnapshot() {
      const sock = ws;
      if (sock && sock.readyState === WebSocket.OPEN) sock.send(encodeSnapshotRequest());
    },
    rawSubscribe(rawNames: string[], rawMaxHz: number) {
      const sock = ws;
      if (sock && sock.readyState === WebSocket.OPEN) sock.send(encodeRawSubscribe(rawNames, rawMaxHz));
    },
    rawUnsubscribe() {
      const sock = ws;
      if (sock && sock.readyState === WebSocket.OPEN) sock.send(encodeRawUnsubscribe());
    },
    sendControl(text: string) {
      const sock = ws;
      if (sock === null || sock.readyState !== WebSocket.OPEN) return false;
      try {
        sock.send(text);
        return true;
      } catch {
        return false;
      }
    },
    get state() {
      return state;
    }
  };
}
