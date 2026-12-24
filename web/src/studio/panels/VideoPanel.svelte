<script lang="ts">
  /**
   * 视频面板：RTSP → gcsd(Rust) 拉流/转封装 H.264 → /video/ws 二进制 → WebCodecs → canvas。
   *
   * 控制面走主 /ws（videoFeed.ts）：连接前发 video.configure {url}，断开发空串；
   * 数据面走独立 /video/ws：只收二进制包，连上鉴权后不需要发其它请求（后端从关键帧开始推）。
   * 高频数据（每帧）只在 output 回调里的局部计数/绘制；每 500ms 才把 fps/分辨率镜像进 $state。
   */
  import { onMount } from 'svelte';
  import { downloadBlob } from '../../lib/fileDownload';
  import { registerPanelFps } from '../fpsBus';
  import { parseVideoPacket } from '../../lib/videoProtocol';
  import { requestVideoConfigure, requestVideoGet, videoState } from '../videoFeed';
  import * as telemetry from '../../state/telemetry';
  import { injectGeotag, recordFrom, sidecarJson } from '../geotag';
  import {
    ALL_OVERLAY_FIELDS,
    OVERLAY_FIELD_LABELS,
    buildOverlayLines,
    drawOverlay,
    type OverlayField,
    type OverlayPosition
  } from '../videoOverlay';
  import { G711Sink } from '../audioSink';
  import { modeName, readAutopilot } from '../../lib/vehicleMode';
  import type { PanelProps } from '../registry';
  import { t } from '../../lib/i18n/lang.svelte';
  import type { MessageKey } from '../../lib/i18n/translate';

  /** 本地错误：存 key(+params) 以便切换语言后重新渲染。 */
  type UiText = { key: MessageKey; params?: Record<string, string | number> };
  function uiText(x: UiText | null): string {
    return x === null ? '' : t(x.key, x.params);
  }

  let { panelId }: PanelProps = $props();

  /** 只在具备 WebCodecs 解码能力时启用数据面（不支持的 WebView 仍显示服务端状态） */
  const HAS_WEBCODECS = typeof VideoDecoder !== 'undefined';

  const STATE_LABELS: Record<string, MessageKey> = {
    idle: 'full.full-rest-a.video.state.idle',
    connecting: 'full.full-rest-a.video.state.connecting',
    streaming: 'full.full-rest-a.video.state.streaming',
    error: 'full.full-rest-a.video.state.error',
    unsupported: 'full.full-rest-a.video.state.unsupported'
  };

  const URL_KEY = 'rgcs.videoUrl';
  const TOKEN_KEY = 'rgcs.token';
  const OVERLAY_KEY = 'rgcs.videoOverlay';

  /** 叠加默认字段：最常用的六项 */
  const DEFAULT_OVERLAY_FIELDS: OverlayField[] = ['mode', 'alt', 'speed', 'heading', 'battery', 'gps'];
  /** canvas 位图最大宽度：4K 源降到 1080p 宽，常规分辨率保持原始像素尺寸 */
  const MAX_BITMAP_W = 1920;
  const STATS_MS = 500;

  let snap = $state({
    state: videoState.state,
    detail: videoState.detail,
    codec: videoState.codec,
    width: videoState.width,
    height: videoState.height,
    available: videoState.available,
    error: videoState.error
  });
  let url = $state('');
  /** 本地错误：解码配置/解码/绘制/截图，以及是否支持 WebCodecs（服务端 detail 单独展示） */
  let localError = $state<UiText | null>(null);
  let stats = $state({ width: 0, height: 0, fps: 0 });
  let hasFrame = $state(false);
  let canFullscreen = $state(false);
  let isFullscreen = $state(false);

  // ---- HUD 叠加（纯前端，状态存 localStorage） ----
  let overlayEnabled = $state(false);
  let overlayFields = $state<OverlayField[]>([...DEFAULT_OVERLAY_FIELDS]);
  let overlayPos = $state<OverlayPosition>('top-left');
  let overlayOpacity = $state(0.85);
  let shotWithOverlay = $state(false);
  let showOverlayMenu = $state(false);

  // ---- G.711 音频（Web Audio，默认静音，需用户手势解锁） ----
  const HAS_AUDIO = typeof AudioContext !== 'undefined';
  let audioMuted = $state(true);
  let audioVolume = $state(0.8);
  let audioActive = $state(false);
  let audioSink: G711Sink | null = null;

  let canvasEl: HTMLCanvasElement | undefined = $state();
  let overlayEl: HTMLCanvasElement | undefined = $state();
  let stageEl: HTMLDivElement | undefined = $state();

  // ---- 运行时句柄（不进响应式） ----
  let mounted = false;
  let ws: WebSocket | null = null;
  let decoder: VideoDecoder | null = null;
  let reconnectTimer: number | null = null;
  let reconnectAttempt = 0;
  /** 当前统计窗口内 output 回调画出的帧数 */
  let decodedFrames = 0;
  let fpsValue = 0;
  let latestW = 0;
  let latestH = 0;
  let lastState: string = videoState.state;

  function stateLabel(s: string): string {
    const k = STATE_LABELS[s];
    return k === undefined ? s : t(k);
  }

  function errorText(err: unknown): string {
    return err instanceof Error ? err.message : String(err);
  }

  /** 读取持久化的叠加设置（容错：坏数据一律回退默认值）。 */
  function loadOverlay(): void {
    try {
      const raw = localStorage.getItem(OVERLAY_KEY);
      if (raw === null) return;
      const o = JSON.parse(raw) as Record<string, unknown>;
      if (typeof o.enabled === 'boolean') overlayEnabled = o.enabled;
      if (typeof o.opacity === 'number' && Number.isFinite(o.opacity)) {
        overlayOpacity = Math.max(0, Math.min(1, o.opacity));
      }
      if (
        o.position === 'top-left' ||
        o.position === 'top-right' ||
        o.position === 'bottom-left' ||
        o.position === 'bottom-right'
      ) {
        overlayPos = o.position;
      }
      if (Array.isArray(o.fields)) {
        const valid = o.fields.filter((f): f is OverlayField => ALL_OVERLAY_FIELDS.includes(f as OverlayField));
        overlayFields = valid.length > 0 ? valid : [...DEFAULT_OVERLAY_FIELDS];
      }
      if (typeof o.withShot === 'boolean') shotWithOverlay = o.withShot;
    } catch {
      /* 坏数据：保持默认 */
    }
  }

  function saveOverlay(): void {
    try {
      localStorage.setItem(
        OVERLAY_KEY,
        JSON.stringify({
          enabled: overlayEnabled,
          fields: overlayFields,
          position: overlayPos,
          opacity: overlayOpacity,
          withShot: shotWithOverlay
        })
      );
    } catch {
      /* 隐私模式：只影响下次回填 */
    }
  }

  function toggleField(f: OverlayField): void {
    overlayFields = overlayFields.includes(f)
      ? overlayFields.filter((x) => x !== f)
      : ALL_OVERLAY_FIELDS.filter((x) => x === f || overlayFields.includes(x));
    saveOverlay();
  }

  /**
   * 在视频帧绘制后更新叠加画布：画布尺寸与视频画布一致，读取实时遥测快照。
   * 在 output 回调（最高 60 Hz）里调用，但只在叠加开启且有帧时画。
   */
  function paintOverlay(): void {
    const ov = overlayEl;
    const cv = canvasEl;
    if (ov === undefined || cv === undefined) return;
    if (!overlayEnabled || overlayFields.length === 0) {
      if (ov.width !== 1 || ov.height !== 1) {
        ov.width = 1;
        ov.height = 1;
      }
      return;
    }
    if (ov.width !== cv.width || ov.height !== cv.height) {
      ov.width = cv.width;
      ov.height = cv.height;
    }
    const ctx = ov.getContext('2d');
    if (ctx === null) return;
    ctx.clearRect(0, 0, ov.width, ov.height);
    const lines = buildOverlayLines(
      {
        value: (id: number) => telemetry.get()[id] ?? NaN,
        hasSeen: (id: number) => telemetry.hasSeen(id),
        modeText: () => modeName(readAutopilot(), telemetry.get()[37] ?? 0)
      },
      overlayFields
    );
    // 叠加画布与视频画布同尺寸：字体按画布宽度缩放，1080p 约 18px。
    const fontPx = Math.max(11, Math.round(ov.width / 68));
    drawOverlay(ctx, lines, ov.width, ov.height, overlayPos, overlayOpacity, fontPx);
  }

  function saveUrl(): void {
    try {
      localStorage.setItem(URL_KEY, url);
    } catch {
      /* 隐私模式/存储被禁用：只影响下次回填 */
    }
  }

  /** 取访问 token：URL ?token= 优先，其次 localStorage（与 lib/ws.ts 同一顺序，只读不写） */
  function readToken(): string {
    let token = '';
    try {
      token = new URLSearchParams(location.search).get('token') ?? '';
    } catch {
      token = '';
    }
    if (token === '') {
      try {
        token = localStorage.getItem(TOKEN_KEY) ?? '';
      } catch {
        token = '';
      }
    }
    return token;
  }

  function clearReconnect(): void {
    if (reconnectTimer !== null) {
      window.clearTimeout(reconnectTimer);
      reconnectTimer = null;
    }
  }

  /** 幂等关闭任意 decoder 实例（已 closed 的不再 close，避免 InvalidStateError） */
  function closeCodec(dec: VideoDecoder | null): void {
    if (dec === null) return;
    try {
      if (dec.state !== 'closed') dec.close();
    } catch {
      /* 已关闭 */
    }
  }

  function closeDecoder(): void {
    const dec = decoder;
    decoder = null;
    closeCodec(dec);
  }

  /** 丢弃当前画面与帧率统计（不动 WS） */
  function clearCanvas(): void {
    latestW = 0;
    latestH = 0;
    decodedFrames = 0;
    fpsValue = 0;
    if (stats.width !== 0 || stats.height !== 0 || stats.fps !== 0) stats = { width: 0, height: 0, fps: 0 };
    if (hasFrame) hasFrame = false;
    const cv = canvasEl;
    if (cv === undefined) return;
    try {
      // 缩到 1×1 释放大位图；CSS 仍把 canvas 撑满黑色舞台
      cv.width = 1;
      cv.height = 1;
      const ctx = cv.getContext('2d');
      if (ctx !== null) {
        ctx.fillStyle = '#000';
        ctx.fillRect(0, 0, 1, 1);
      }
      const ov = overlayEl;
      if (ov !== undefined && (ov.width !== 1 || ov.height !== 1)) {
        ov.width = 1;
        ov.height = 1;
      }
    } catch {
      /* 离屏/上下文丢失：清空失败不影响后续重配 */
    }
  }

  /** 释放当前解码会话并丢弃旧画面；不动 WS（意外断线的重连由 onclose 负责） */
  function resetVideo(): void {
    closeDecoder();
    clearCanvas();
  }

  /**
   * 收到 config：关掉旧 decoder，新建并 configure。
   * 任何 configure 异常（codec 不支持/description 非法）都在本地显示，不向外抛。
   */
  function configureDecoder(packet: { codec: string; description: Uint8Array }): void {
    resetVideo(); // 切换流/重置：旧画面作废
    localError = null;
    let dec: VideoDecoder | null = null;
    try {
      // description 必须是独立的 ArrayBuffer：收到的视图可能来自更大/共享的 buffer，不能把整个底层 buffer 交给解码器
      const descCopy = new Uint8Array(packet.description.byteLength);
      descCopy.set(packet.description);
      dec = new VideoDecoder({
        output: (frame) => {
          try {
            if (decoder !== dec || !mounted) return;
            const w = frame.displayWidth || frame.codedWidth;
            const h = frame.displayHeight || frame.codedHeight;
            if (w <= 0 || h <= 0) return;
            const cv = canvasEl;
            if (cv === undefined) return;
            const k = w > MAX_BITMAP_W ? MAX_BITMAP_W / w : 1;
            const cw = Math.max(1, Math.round(w * k));
            const ch = Math.max(1, Math.round(h * k));
            if (cv.width !== cw || cv.height !== ch) {
              cv.width = cw;
              cv.height = ch;
            }
            const ctx = cv.getContext('2d');
            if (ctx === null) return;
            ctx.drawImage(frame, 0, 0, cw, ch);
            paintOverlay();
            latestW = cw;
            latestH = ch;
            decodedFrames++;
            if (!hasFrame) hasFrame = true;
          } catch {
            /* 画布异常不把错误抛回 WebCodecs 管线 */
          } finally {
            // 无论画没画、是否过期，VideoFrame 都必须关闭，否则解码器很快耗尽缓冲
            frame.close();
          }
        },
        error: (e) => {
          if (decoder !== dec) return; // 旧实例/已主动关闭：每次失败只报一次，不刷屏
          decoder = null;
          closeCodec(dec);
          clearCanvas();
          localError = e.message
            ? { key: 'full.full-rest-a.video.err.decode', params: { message: e.message } }
            : { key: 'full.full-rest-a.video.err.decodeGeneric' };
        }
      });
      decoder = dec;
      dec.configure({ codec: packet.codec, description: descCopy.buffer, optimizeForLatency: true });
    } catch (err) {
      if (decoder === dec) decoder = null;
      closeCodec(dec);
      clearCanvas();
      localError = {
        key: 'full.full-rest-a.video.err.config',
        params: { message: errorText(err) }
      };
    }
  }

  function handlePacket(bytes: Uint8Array): void {
    const packet = parseVideoPacket(bytes);
    if (packet === null) {
      if (localError === null) localError = { key: 'full.full-rest-a.video.err.badPacket' };
      return;
    }
    if (packet.kind === 'config') {
      configureDecoder(packet);
      return;
    }
    if (packet.kind === 'audio') {
      if (audioSink !== null && !audioMuted && audioSink.push(packet.data, packet.pcma)) {
        if (!audioActive) audioActive = true;
      }
      return;
    }
    const dec = decoder;
    if (dec === null || dec.state !== 'configured') return; // 还没 config：忽略，等下一个 config
    try {
      // type 只由包的 keyframe 标志决定；时间戳是服务端 u64 微秒，WebCodecs 也用微秒
      const chunk = new EncodedVideoChunk({
        type: packet.keyframe ? 'key' : 'delta',
        timestamp: packet.timestampUs,
        data: packet.data
      });
      dec.decode(chunk);
    } catch (err) {
      // decode 抛错后解码器状态不可信：释放并置空，后续帧丢弃；后端会在下一关键帧前重发 config
      if (decoder === dec) decoder = null;
      closeCodec(dec);
      clearCanvas();
      localError = {
        key: 'full.full-rest-a.video.err.decodeFailed',
        params: { message: errorText(err) }
      };
    }
  }

  /** 数据面是否该在线：只看尚未过期的服务端状态 + 当前 WebView 能力 + 面板仍挂载 */
  function shouldStream(): boolean {
    return HAS_WEBCODECS && mounted && (videoState.state === 'connecting' || videoState.state === 'streaming');
  }

  /** 意外断线后重连：1s 起，指数退避，上限 5s；仅当面板挂载且状态仍需要流 */
  function scheduleReconnect(): void {
    if (!mounted || reconnectTimer !== null || !shouldStream()) return;
    const delay = Math.min(5000, 1000 * 2 ** reconnectAttempt);
    reconnectAttempt++;
    reconnectTimer = window.setTimeout(() => {
      reconnectTimer = null;
      if (shouldStream()) openSocket();
    }, delay);
  }

  function openSocket(): void {
    if (!mounted || ws !== null || !shouldStream()) return;
    clearReconnect();
    const token = readToken();
    let endpoint = `${location.protocol === 'https:' ? 'wss:' : 'ws:'}//${location.host}/video/ws`;
    if (token !== '') endpoint += '?token=' + encodeURIComponent(token);
    let sock: WebSocket;
    try {
      sock = new WebSocket(endpoint);
    } catch {
      scheduleReconnect();
      return;
    }
    sock.binaryType = 'arraybuffer';
    ws = sock;
    sock.onopen = () => {
      if (ws !== sock) return;
      reconnectAttempt = 0;
      // 连上后唯一允许发送的内容：鉴权文本帧（本地无 token 的 localhost 场景什么都不发）
      if (token !== '') {
        try {
          sock.send(JSON.stringify({ type: 'auth', token }));
        } catch {
          /* 发送失败由随后 onclose 重连兜底 */
        }
      }
    };
    sock.onmessage = (ev: MessageEvent) => {
      if (ws !== sock) return;
      const data: unknown = ev.data;
      if (data instanceof ArrayBuffer) {
        handlePacket(new Uint8Array(data));
        return;
      }
      // binaryType 已是 arraybuffer，Blob 仅兜底；文本消息不承载数据，忽略（状态以主 /ws 的 video.state 为准）
      if (typeof Blob !== 'undefined' && data instanceof Blob) {
        void data
          .arrayBuffer()
          .then((buf) => {
            if (ws === sock) handlePacket(new Uint8Array(buf));
          })
          .catch(() => {
            /* 坏 Blob 丢弃 */
          });
      }
    };
    sock.onerror = () => {
      /* onerror 之后必有 onclose，统一在 onclose 里重连 */
    };
    sock.onclose = () => {
      if (ws !== sock) return;
      ws = null;
      resetVideo(); // 断线后旧 decoder/画面作废，等重连后的 config+keyframe
      scheduleReconnect();
    };
  }

  function closeSocket(): void {
    const sock = ws;
    ws = null;
    if (sock === null) return;
    // 先摘掉回调再 close：主动断开不触发 onclose 的重连
    sock.onopen = null;
    sock.onmessage = null;
    sock.onerror = null;
    sock.onclose = null;
    try {
      sock.close();
    } catch {
      /* 已关闭 */
    }
  }

  function stopSession(clearLocalError: boolean): void {
    closeSocket();
    clearReconnect();
    reconnectAttempt = 0;
    resetVideo();
    closeAudio();
    if (clearLocalError) localError = null;
  }

  /** 用户点「取消静音」：手势上下文内 resume AudioContext 并设置音量。 */
  async function toggleAudio(): Promise<void> {
    if (!HAS_AUDIO) return;
    if (audioMuted) {
      if (audioSink === null) audioSink = new G711Sink();
      audioSink.setVolume(audioVolume);
      await audioSink.resume();
      audioSink.setMuted(false);
      audioMuted = false;
    } else {
      audioSink?.setMuted(true);
      audioMuted = true;
      audioActive = false;
    }
  }

  function changeVolume(v: number): void {
    audioVolume = Math.max(0, Math.min(1, v));
    audioSink?.setVolume(audioVolume);
  }

  function closeAudio(): void {
    audioSink?.close();
    audioSink = null;
    audioActive = false;
  }

  /** 把 videoFeed 的普通对象镜像进响应式快照，并按服务端状态驱动数据面连接/断开 */
  function refresh(): void {
    snap = {
      state: videoState.state,
      detail: videoState.detail,
      codec: videoState.codec,
      width: videoState.width,
      height: videoState.height,
      available: videoState.available,
      error: videoState.error
    };
    if (!mounted) return;
    const st = videoState.state;
    if (st !== lastState) {
      if (st === 'connecting') {
        // 新流开始：丢掉上一路残留的 decoder/画面；已开着的 WS 继续复用，等新 config
        resetVideo();
        localError = null;
      } else if (st === 'idle' || st === 'error' || st === 'unsupported') {
        stopSession(true);
      }
      lastState = st;
    }
    const need = HAS_WEBCODECS && (st === 'connecting' || st === 'streaming');
    if (need) {
      // 已有连接或已排了重连定时器就不重复开；意外断线由定时器/退避负责
      if (ws === null && reconnectTimer === null) openSocket();
    } else if (ws !== null) {
      closeSocket();
    }
  }

  function updateStats(): void {
    const fps = Math.round((decodedFrames * 1000) / STATS_MS);
    decodedFrames = 0;
    fpsValue = fps;
    if (stats.fps !== fps || stats.width !== latestW || stats.height !== latestH) {
      stats = { width: latestW, height: latestH, fps };
    }
  }

  function connect(): void {
    const target = url.trim();
    if (target === '' || !HAS_WEBCODECS) return;
    saveUrl();
    requestVideoConfigure(target);
    refresh();
  }

  function disconnect(): void {
    if (!snap.available) return;
    requestVideoConfigure('');
    refresh();
  }

  function toggleFullscreen(): void {
    const el = stageEl;
    if (el === undefined || typeof el.requestFullscreen !== 'function') return;
    if (document.fullscreenElement === el) {
      try {
        void document.exitFullscreen().catch(() => {});
      } catch {
        /* 退出失败保持现状 */
      }
      return;
    }
    try {
      void el.requestFullscreen().catch(() => {});
    } catch {
      /* 被浏览器拒绝时保持窗口内显示 */
    }
  }

  function onFullscreenChange(): void {
    isFullscreen = stageEl !== undefined && document.fullscreenElement === stageEl;
  }

  /**
   * 导出当前画面：默认只导出视频帧；开启「截图含 HUD」时把叠加画布合成进去。
   * 合成用离屏 canvas，不改动屏幕显示。
   */
  function composeFrame(): HTMLCanvasElement | null {
    const cv = canvasEl;
    if (cv === undefined || !hasFrame) return null;
    const ov = overlayEl;
    if (!shotWithOverlay || !overlayEnabled || ov === undefined || ov.width <= 1) return cv;
    const off = document.createElement('canvas');
    off.width = cv.width;
    off.height = cv.height;
    const ctx = off.getContext('2d');
    if (ctx === null) return cv;
    ctx.drawImage(cv, 0, 0);
    ctx.drawImage(ov, 0, 0, cv.width, cv.height);
    return off;
  }

  function screenshot(): void {
    const src = composeFrame();
    if (src === null) return;
    try {
      src.toBlob((blob) => {
        if (blob === null) {
          localError = { key: 'full.full-rest-a.video.err.screenshot' };
          return;
        }
        downloadBlob('rgcs-video-' + Date.now() + '.png', blob);
      }, 'image/png');
    } catch (err) {
      localError = { key: 'full.full-rest-a.video.err.screenshotDetail', params: { message: errorText(err) } };
    }
  }

  /**
   * GeoTAG 截图（对标 MP / QGC）：截取当前画面，把拍摄瞬间的本机 GPS 坐标写进
   * PNG 的 tEXt 块，并另存一份 JSON sidecar。无有效定位时**仍出图但不打点**，
   * 并用 localError 明确提示，避免产出一张"看起来有坐标其实是假 (0,0)"的照片。
   */
  function geotagScreenshot(): void {
    const src = composeFrame();
    if (src === null) return;
    const record = recordFrom(telemetry);
    try {
      src.toBlob(async (blob) => {
        if (blob === null) {
          localError = { key: 'full.full-rest-a.video.err.geotag' };
          return;
        }
        const stamp = Date.now();
        const base = 'rgcs-geotag-' + stamp;
        if (record === null) {
          downloadBlob(base + '.png', blob);
          localError = { key: 'full.full-rest-a.video.err.geotagFix' };
          return;
        }
        try {
          const png = new Uint8Array(await blob.arrayBuffer());
          const tagged = injectGeotag(png, record);
          downloadBlob(base + '.png', new Blob([tagged.buffer as ArrayBuffer], { type: 'image/png' }));
          downloadBlob(base + '.json', new Blob([sidecarJson(record)], { type: 'application/json' }));
          localError = null;
        } catch (err) {
          // 注入失败时至少保住原始截图，不丢画面
          downloadBlob(base + '.png', blob);
          localError = {
            key: 'full.full-rest-a.video.err.geotagWrite',
            params: { message: errorText(err) }
          };
        }
      }, 'image/png');
    } catch (err) {
      localError = { key: 'full.full-rest-a.video.err.geotagDetail', params: { message: errorText(err) } };
    }
  }

  const canConnect = $derived(
    HAS_WEBCODECS && snap.available && snap.state !== 'connecting' && snap.state !== 'streaming' && url.trim() !== ''
  );
  const canDisconnect = $derived(snap.available && (snap.state === 'connecting' || snap.state === 'streaming'));
  const canShot = $derived(HAS_WEBCODECS && hasFrame);
  const shownCodec = $derived(snap.codec !== '' ? snap.codec : '—');
  const shownDims = $derived(
    snap.width > 0 && snap.height > 0
      ? snap.width + '×' + snap.height
      : stats.width > 0
        ? stats.width + '×' + stats.height
        : '—'
  );

  function overlayText(): string {
    if (!HAS_WEBCODECS) return t('full.full-rest-a.video.overlay.noWebCodecs');
    switch (snap.state) {
      case 'connecting':
        return t('full.full-rest-a.video.overlay.connecting');
      case 'streaming':
        return hasFrame ? '' : t('full.full-rest-a.video.overlay.waitingKeyframe');
      case 'error':
        return t('full.full-rest-a.video.overlay.streamError');
      case 'unsupported':
        return t('full.full-rest-a.video.overlay.unsupported');
      default:
        return t('full.full-rest-a.video.overlay.disconnected');
    }
  }

  onMount(() => {
    mounted = true;
    try {
      url = localStorage.getItem(URL_KEY) ?? '';
    } catch {
      url = '';
    }
    loadOverlay();
    canFullscreen = stageEl !== undefined && typeof stageEl.requestFullscreen === 'function';
    document.addEventListener('fullscreenchange', onFullscreenChange);
    const unregister = registerPanelFps(panelId, () => fpsValue);
    const refreshTimer = window.setInterval(refresh, 250);
    const statsTimer = window.setInterval(updateStats, STATS_MS);
    lastState = videoState.state;
    // 服务端可能不主动推状态：挂载时主动要一次（主 WS 尚未就绪时失败原因在本地显示）
    requestVideoGet();
    refresh();
    return () => {
      mounted = false;
      window.clearInterval(refreshTimer);
      window.clearInterval(statsTimer);
      unregister();
      document.removeEventListener('fullscreenchange', onFullscreenChange);
      stopSession(false);
    };
  });
</script>

<div class="vp">
  <div class="hdr">
    <b>{t('full.full-rest-a.video.hdr.title')}</b>
    <span class="st" data-state={snap.state}>{stateLabel(snap.state)}</span>
    <span class="dim" title={t('full.full-rest-a.video.hdr.codecTitle')}>codec {shownCodec}</span>
    <span class="dim" title={t('full.full-rest-a.video.hdr.dimsTitle')}>{shownDims}</span>
    <span class="dim" title={t('full.full-rest-a.video.hdr.fpsTitle')}>
      {t('full.full-rest-a.video.hdr.fps', { fps: stats.fps })}
    </span>
    <span class="grow"></span>
    <button
      class="tb"
      class:active={overlayEnabled}
      onclick={() => {
        showOverlayMenu = !showOverlayMenu;
      }}
      title={t('full.full-rest-a.video.hud.title')}
    >
      {overlayEnabled ? t('full.full-rest-a.video.hud.on') : t('full.full-rest-a.video.hud.off')}
    </button>
    {#if HAS_AUDIO}
      <button
        class="tb"
        class:active={!audioMuted}
        onclick={() => {
          void toggleAudio();
        }}
        title={t('full.full-rest-a.video.audio.title')}
      >
        {audioMuted ? t('full.full-rest-a.video.audio.muted') : t('full.full-rest-a.video.audio.on')}
      </button>
      {#if !audioMuted}
        <input
          class="vol"
          type="range"
          min="0"
          max="1"
          step="0.05"
          value={audioVolume}
          oninput={(e) => changeVolume(Number((e.currentTarget as HTMLInputElement).value))}
          title={t('full.full-rest-a.video.audio.volume')}
          aria-label={t('full.full-rest-a.video.audio.volume')}
        />
      {/if}
    {/if}
    <button class="tb" disabled={!canShot} onclick={screenshot} title={t('full.full-rest-a.video.shot.title')}>
      {t('full.full-rest-a.video.shot')}
    </button>
    {#if canShot}
      <button class="tb" onclick={geotagScreenshot} title={t('full.full-rest-a.video.geotag.title')}>
        {t('full.full-rest-a.video.geotag')}
      </button>
    {/if}
    {#if canFullscreen}
      <button class="tb" onclick={toggleFullscreen} title={t('full.full-rest-a.video.fullscreen.title')}>
        {isFullscreen ? t('full.full-rest-a.video.fullscreen.exit') : t('full.full-rest-a.video.fullscreen.enter')}
      </button>
    {/if}
  </div>

  {#if !HAS_WEBCODECS}
    <div class="warn">{t('full.full-rest-a.video.overlay.noWebCodecs')}</div>
  {/if}
  {#if localError !== null}<div class="warn">{uiText(localError)}</div>{/if}
  {#if snap.error !== ''}<div class="warn">{snap.error}</div>{/if}
  {#if snap.detail !== ''}<div class="detail">{snap.detail}</div>{/if}

  <div class="stage" bind:this={stageEl}>
    <canvas bind:this={canvasEl} aria-label={t('full.full-rest-a.video.canvas.label')}></canvas>
    <canvas class="hud-overlay" bind:this={overlayEl} aria-hidden="true"></canvas>
    {#if overlayText() !== ''}
      <div class="overlay">{overlayText()}</div>
    {/if}
  </div>

  {#if showOverlayMenu}
    <div class="hud-menu">
      <div class="hud-row">
        <label>
          <input
            type="checkbox"
            checked={overlayEnabled}
            onchange={() => {
              overlayEnabled = !overlayEnabled;
              saveOverlay();
              paintOverlay();
            }}
          />
          {t('full.full-rest-a.video.hud.show')}
        </label>
        <label>
          <input
            type="checkbox"
            checked={shotWithOverlay}
            onchange={() => {
              shotWithOverlay = !shotWithOverlay;
              saveOverlay();
            }}
          />
          {t('full.full-rest-a.video.hud.withShot')}
        </label>
        <span class="hud-spacer"></span>
        <button
          class="tb"
          onclick={() => {
            showOverlayMenu = false;
          }}
        >
          {t('full.full-rest-a.video.hud.collapse')}
        </button>
      </div>
      <div class="hud-row fields">
        {#each ALL_OVERLAY_FIELDS as f (f)}
          <label class="chip" class:on={overlayFields.includes(f)}>
            <input
              type="checkbox"
              checked={overlayFields.includes(f)}
              onchange={() => {
                toggleField(f);
                paintOverlay();
              }}
            />
            {OVERLAY_FIELD_LABELS[f]}
          </label>
        {/each}
      </div>
      <div class="hud-row">
        <label>
          {t('full.full-rest-a.video.hud.position')}
          <select
            value={overlayPos}
            onchange={(e) => {
              overlayPos = (e.currentTarget as HTMLSelectElement).value as OverlayPosition;
              saveOverlay();
              paintOverlay();
            }}
          >
            <option value="top-left">{t('full.full-rest-a.video.pos.topLeft')}</option>
            <option value="top-right">{t('full.full-rest-a.video.pos.topRight')}</option>
            <option value="bottom-left">{t('full.full-rest-a.video.pos.bottomLeft')}</option>
            <option value="bottom-right">{t('full.full-rest-a.video.pos.bottomRight')}</option>
          </select>
        </label>
        <label>
          {t('full.full-rest-a.video.hud.opacity')}
          <input
            type="range"
            min="0.3"
            max="1"
            step="0.05"
            value={overlayOpacity}
            oninput={(e) => {
              overlayOpacity = Number((e.currentTarget as HTMLInputElement).value);
              saveOverlay();
              paintOverlay();
            }}
          />
        </label>
      </div>
    </div>
  {/if}

  <div class="inrow">
    <input
      bind:value={url}
      placeholder="rtsp://user:pass@192.168.1.10:554/stream1"
      spellcheck="false"
      autocomplete="off"
      aria-label={t('full.full-rest-a.video.input.aria')}
      disabled={!snap.available || !HAS_WEBCODECS}
      onkeydown={(e) => {
        if (e.key === 'Enter') connect();
      }}
    />
    <button class="tb primary" onclick={connect} disabled={!canConnect}>{t('full.full-rest-a.video.connect')}</button>
    <button class="tb" onclick={disconnect} disabled={!canDisconnect}>{t('full.full-rest-a.video.disconnect')}</button>
  </div>

  <div class="note">
    {t('full.full-rest-a.video.note1')}<code>/video/ws</code>{t('full.full-rest-a.video.note2')}
    {#if !snap.available}<span class="warn-inline">{t('full.full-rest-a.video.note.offline')}</span>{/if}
  </div>
</div>

<style>
  .vp {
    height: 100%;
    overflow: hidden;
    padding: 8px;
    font-size: 12px;
    display: flex;
    flex-direction: column;
    gap: 6px;
    box-sizing: border-box;
  }
  .hdr {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
  }
  .grow {
    flex: 1;
  }
  .dim {
    color: #5d7486;
    font-size: 11px;
    white-space: nowrap;
  }
  .st {
    padding: 1px 6px;
    border-radius: 3px;
    font-size: 11px;
    background: #16222e;
    border: 1px solid #24303d;
    color: #9fb6c8;
  }
  .st[data-state='streaming'] {
    background: #173a2a;
    border-color: #24503a;
    color: #b8f0cf;
  }
  .st[data-state='connecting'] {
    background: #2a2412;
    border-color: #4a3d1d;
    color: #f0d58a;
  }
  .st[data-state='error'],
  .st[data-state='unsupported'] {
    background: #2a1414;
    border-color: #4a1d1d;
    color: #ff9b9b;
  }
  .warn {
    font-size: 11px;
    color: #ff8f8f;
    background: #2a1414;
    border: 1px solid #4a1d1d;
    border-radius: 3px;
    padding: 4px 7px;
  }
  .detail {
    font-size: 11px;
    color: #9fb6c8;
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 3px;
    padding: 4px 7px;
    word-break: break-all;
  }
  .stage {
    flex: 1;
    min-height: 3rem;
    position: relative;
    background: #000;
    border: 1px solid #16222d;
    border-radius: 4px;
    overflow: hidden;
  }
  .stage:fullscreen {
    border-radius: 0;
    border-color: #000;
  }
  canvas {
    display: block;
    width: 100%;
    height: 100%;
    object-fit: contain;
    background: #000;
  }
  .overlay {
    position: absolute;
    inset: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    text-align: center;
    padding: 8px;
    color: #5d7486;
    font-size: 11px;
    pointer-events: none;
    box-sizing: border-box;
  }
  .inrow {
    display: flex;
    gap: 4px;
    /* 右下角 SettingsDock(⚙) / AiDock(AI) 是 position:fixed、z-index:60 的全局悬浮钮，
       会压在单格铺满的 VideoPanel 底部输入行上：真实 Edge 点击命中测试显示「连接」按钮中心
       命中的是 .fab。给这两个悬浮钮留出横向安全区（桌面 46px 钮：距右 74..120 / 18..64），
       否则用户点「连接」「断开」实际点到的是悬浮钮。 */
    padding-right: 120px;
  }
  /* 横屏小高度：两个 FAB 缩到 38px 并更贴边（占用窗口右侧约 94px） */
  @media (max-height: 520px) {
    .inrow {
      padding-right: 96px;
    }
  }
  .inrow input {
    flex: 1;
    min-width: 0;
    padding: 3px 6px;
    background: #0a1218;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-family: ui-monospace, monospace;
    font-size: 12px;
  }
  .inrow input:disabled {
    opacity: 0.45;
  }
  .tb {
    padding: 2px 8px;
    background: #16222e;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
    cursor: pointer;
  }
  .tb.primary {
    background: #173a2a;
    border-color: #24503a;
    color: #b8f0cf;
  }
  .tb.active {
    background: #1b3a52;
    border-color: #2b5a7a;
    color: #bfe3ff;
  }
  .tb:disabled {
    opacity: 0.45;
    cursor: default;
  }
  /* HUD 叠加画布：与视频画布同尺寸、绝对覆盖，不吃鼠标事件 */
  canvas.hud-overlay {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    pointer-events: none;
  }
  .hud-menu {
    display: flex;
    flex-direction: column;
    gap: 5px;
    background: #0b131a;
    border: 1px solid #24303d;
    border-radius: 4px;
    padding: 7px;
    font-size: 11px;
    color: #9fb6c8;
  }
  .hud-row {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }
  .hud-row label {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    white-space: nowrap;
  }
  .hud-row.fields {
    gap: 4px;
  }
  .hud-spacer {
    flex: 1;
  }
  .chip {
    padding: 1px 6px;
    border: 1px solid #24303d;
    border-radius: 3px;
    background: #16222e;
    cursor: pointer;
  }
  .chip.on {
    border-color: #2b5a7a;
    background: #1b3a52;
    color: #bfe3ff;
  }
  .hud-menu select {
    background: #0a1218;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
    padding: 1px 4px;
  }
  .hud-menu input[type='range'] {
    width: 90px;
  }
  .vol {
    width: 64px;
    vertical-align: middle;
  }
  .note {
    font-size: 11px;
    color: #5d7486;
    line-height: 1.6;
  }
  .note code {
    color: #9fb6c8;
    font-family: ui-monospace, monospace;
  }
  .warn-inline {
    color: #ff8f8f;
  }
</style>
