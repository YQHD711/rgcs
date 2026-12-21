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
  import type { PanelProps } from '../registry';

  let { panelId }: PanelProps = $props();

  /** 只在具备 WebCodecs 解码能力时启用数据面（不支持的 WebView 仍显示服务端状态） */
  const HAS_WEBCODECS = typeof VideoDecoder !== 'undefined';

  const STATE_LABELS: Record<string, string> = {
    idle: '空闲',
    connecting: '连接中',
    streaming: '播放中',
    error: '错误',
    unsupported: '不支持'
  };

  const URL_KEY = 'rgcs.videoUrl';
  const TOKEN_KEY = 'rgcs.token';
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
  let localError = $state('');
  let stats = $state({ width: 0, height: 0, fps: 0 });
  let hasFrame = $state(false);
  let canFullscreen = $state(false);
  let isFullscreen = $state(false);

  let canvasEl: HTMLCanvasElement | undefined = $state();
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
    return STATE_LABELS[s] ?? s;
  }

  function errorText(err: unknown): string {
    return err instanceof Error ? err.message : String(err);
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
    localError = '';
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
          localError = '视频解码错误：' + (e.message || '解码器异常') + '（等待下一关键帧）';
        }
      });
      decoder = dec;
      dec.configure({ codec: packet.codec, description: descCopy.buffer, optimizeForLatency: true });
    } catch (err) {
      if (decoder === dec) decoder = null;
      closeCodec(dec);
      clearCanvas();
      localError = '视频解码配置失败：' + errorText(err);
    }
  }

  function handlePacket(bytes: Uint8Array): void {
    const packet = parseVideoPacket(bytes);
    if (packet === null) {
      if (localError === '') localError = '收到无法解析的视频数据包（已忽略）';
      return;
    }
    if (packet.kind === 'config') {
      configureDecoder(packet);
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
      localError = '视频解码失败：' + errorText(err) + '（等待下一关键帧）';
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
    if (clearLocalError) localError = '';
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
        localError = '';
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

  function screenshot(): void {
    const cv = canvasEl;
    if (cv === undefined || !hasFrame) return;
    try {
      cv.toBlob((blob) => {
        if (blob === null) {
          localError = '截图失败：无法导出当前画面';
          return;
        }
        downloadBlob('rgcs-video-' + Date.now() + '.png', blob);
      }, 'image/png');
    } catch (err) {
      localError = '截图失败：' + errorText(err);
    }
  }

  /**
   * GeoTAG 截图（对标 MP / QGC）：截取当前画面，把拍摄瞬间的本机 GPS 坐标写进
   * PNG 的 tEXt 块，并另存一份 JSON sidecar。无有效定位时**仍出图但不打点**，
   * 并用 localError 明确提示，避免产出一张"看起来有坐标其实是假 (0,0)"的照片。
   */
  function geotagScreenshot(): void {
    const cv = canvasEl;
    if (cv === undefined || !hasFrame) return;
    const record = recordFrom(telemetry);
    try {
      cv.toBlob(async (blob) => {
        if (blob === null) {
          localError = 'GeoTAG 截图失败：无法导出当前画面';
          return;
        }
        const stamp = Date.now();
        const base = 'rgcs-geotag-' + stamp;
        if (record === null) {
          downloadBlob(base + '.png', blob);
          localError = '无有效 GPS 定位：图片已保存，但未写入坐标（fix<2 或坐标无效）';
          return;
        }
        try {
          const png = new Uint8Array(await blob.arrayBuffer());
          const tagged = injectGeotag(png, record);
          downloadBlob(base + '.png', new Blob([tagged.buffer as ArrayBuffer], { type: 'image/png' }));
          downloadBlob(base + '.json', new Blob([sidecarJson(record)], { type: 'application/json' }));
          localError = '';
        } catch (err) {
          // 注入失败时至少保住原始截图，不丢画面
          downloadBlob(base + '.png', blob);
          localError = '坐标写入失败，已保存原始图片：' + errorText(err);
        }
      }, 'image/png');
    } catch (err) {
      localError = 'GeoTAG 截图失败：' + errorText(err);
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
    if (!HAS_WEBCODECS) return '当前 WebView 不支持 WebCodecs 视频解码（需要 Chromium 内核）';
    switch (snap.state) {
      case 'connecting':
        return '正在连接视频流…';
      case 'streaming':
        return hasFrame ? '' : '已连接，等待关键帧…';
      case 'error':
        return '视频流错误';
      case 'unsupported':
        return '当前环境不支持视频流';
      default:
        return '未连接：输入 RTSP 地址后点「连接」';
    }
  }

  onMount(() => {
    mounted = true;
    try {
      url = localStorage.getItem(URL_KEY) ?? '';
    } catch {
      url = '';
    }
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
    <b>视频</b>
    <span class="st" data-state={snap.state}>{stateLabel(snap.state)}</span>
    <span class="dim" title="视频编码器">codec {shownCodec}</span>
    <span class="dim" title="服务端状态分辨率 / 实际解码尺寸">{shownDims}</span>
    <span class="dim" title="最近 500ms 内绘制到 canvas 的帧数">解码 {stats.fps} fps</span>
    <span class="grow"></span>
    <button class="tb" disabled={!canShot} onclick={screenshot} title="把当前画面保存为 PNG">截图</button>
    {#if canShot}
      <button
        class="tb"
        onclick={geotagScreenshot}
        title="截取当前画面并把本机 GPS 坐标写进 PNG（tEXt 块）+ JSON sidecar；无定位则只出图"
      >
        GeoTAG 截图
      </button>
    {/if}
    {#if canFullscreen}
      <button class="tb" onclick={toggleFullscreen} title="全屏显示视频画面">
        {isFullscreen ? '退出全屏' : '全屏'}
      </button>
    {/if}
  </div>

  {#if !HAS_WEBCODECS}
    <div class="warn">当前 WebView 不支持 WebCodecs 视频解码（需要 Chromium 内核）</div>
  {/if}
  {#if localError !== ''}<div class="warn">{localError}</div>{/if}
  {#if snap.error !== ''}<div class="warn">{snap.error}</div>{/if}
  {#if snap.detail !== ''}<div class="detail">{snap.detail}</div>{/if}

  <div class="stage" bind:this={stageEl}>
    <canvas bind:this={canvasEl} aria-label="视频画面"></canvas>
    {#if overlayText() !== ''}
      <div class="overlay">{overlayText()}</div>
    {/if}
  </div>

  <div class="inrow">
    <input
      bind:value={url}
      placeholder="rtsp://user:pass@192.168.1.10:554/stream1"
      spellcheck="false"
      autocomplete="off"
      aria-label="RTSP 视频地址"
      disabled={!snap.available || !HAS_WEBCODECS}
      onkeydown={(e) => {
        if (e.key === 'Enter') connect();
      }}
    />
    <button class="tb primary" onclick={connect} disabled={!canConnect}>连接</button>
    <button class="tb" onclick={disconnect} disabled={!canDisconnect}>断开</button>
  </div>

  <div class="note">
    RTSP 地址交给 gcsd 拉流并转封装 H.264，经独立 <code>/video/ws</code> 送到 WebCodecs
    解码；状态/错误详情来自服务端（地址凭据已脱敏）。
    {#if !snap.available}<span class="warn-inline">页面与 gcsd 未连接，暂不可配置视频。</span>{/if}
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
  .tb:disabled {
    opacity: 0.45;
    cursor: default;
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
