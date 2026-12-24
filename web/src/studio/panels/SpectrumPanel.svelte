<script lang="ts">
  /**
   * 振动频谱（Vibration Spectrum）—— 对应 Mission Planner 的 FFT / Spectrogram。
   *
   * ## 为什么要有它
   *
   * 调 PID 时最难的判断是「这个振荡是 P 太高，还是机架共振」：
   *   P 太高    -> 振荡频率通常在 5–15 Hz，且随 P 变化
   *   机架共振  -> 频率固定在某个值（常见 80–150 Hz），降 P 无效
   * **只有看频谱才能区分**。时域波形里两者长得一样。
   *
   * ## 数据从哪来
   *
   * `RAW_IMU`（msgid 27），由我们通过 `SET_MESSAGE_INTERVAL` 主动拉高频。
   * 默认 1 Hz 根本不够做 FFT——所以面板打开时才请求 200 Hz，关掉立刻恢复。
   *
   * ## 为什么在前端做 FFT 而不是后端
   *
   * 200 Hz × 3 轴 × int16 = 1.2 KB/s，一条 WS 完全吃得下；
   * 而前端做的好处是**窗长/窗函数可以随时改**，不用重新请求数据。
   * 1024 点 FFT 实测 0.056 ms，比一帧的渲染开销还小。
   */
  import { onMount } from 'svelte';
  import { dropWant, rawAt, rawStats, setWant } from '../rawFeed';
  import { sendCommand } from '../commandFeed';
  import { hann, magnitudeSpectrum } from '../../render/fft';
  import { t, type MessageKey } from '../../lib/i18n/lang.svelte';

  /** 提示：存 key（或后端原始错误），切换语言时重新渲染 */
  type Note = { key: MessageKey; params?: Record<string, string | number> } | { raw: string };

  /** FFT 长度。1024 @ 200 Hz -> 频率分辨率 0.195 Hz，够分辨共振峰 */
  const N = 1024;
  /** 请求的采样率 */
  const FS = 200;
  /** 内联 strong 里的长 key：用常量避免美化工具在标签内换行插入空白 */
  const TIPS_ONLY_KEY: MessageKey = 'full.full-rest-b.spectrum.tipsOnlySpectrum';

  type Axis = 'xacc' | 'yacc' | 'zacc';
  const AXES: { key: Axis; label: string }[] = [
    { key: 'xacc', label: 'X' },
    { key: 'yacc', label: 'Y' },
    { key: 'zacc', label: 'Z' }
  ];

  let axis = $state<Axis>('zacc');
  /** 是否正在采样 */
  let running = $state(false);
  /** 已缓冲的样本数 */
  let filled = $state(0);
  /** 实测采样率（由样本时间戳算，可能低于请求值） */
  let actualFs = $state(0);
  /** 峰值（频率 Hz / 幅度） */
  let peakHz = $state(0);
  let peakAmp = $state(0);
  /** 当前谱（供画图；普通数组，不进响应式，靠 rAF 画） */
  let spectrum: Float64Array = new Float64Array(N / 2);
  let note = $state<Note | null>(null);
  function noteText(n: Note | null): string {
    if (n === null) return '';
    return 'key' in n ? t(n.key) : n.raw;
  }

  /** 采样缓冲（按轴各一份，切换轴不用重新采） */
  const buffers: Record<Axis, Float64Array> = {
    xacc: new Float64Array(N),
    yacc: new Float64Array(N),
    zacc: new Float64Array(N)
  };
  /** 每轴当前写指针 */
  const head: Record<Axis, number> = { xacc: 0, yacc: 0, zacc: 0 };
  /** 每轴样本时间戳（算实测采样率） */
  const times: Record<Axis, Float64Array> = {
    xacc: new Float64Array(N),
    yacc: new Float64Array(N),
    zacc: new Float64Array(N)
  };
  const win = hann(N);

  let canvas: HTMLCanvasElement | undefined = $state();
  let raf = 0;
  let lastId = 0;

  /** 从 rawFeed 里取新样本，填进环形缓冲 */
  function pump(): void {
    //
    // **`rawStats.received` 是累计收到数，不能当 `rawAt` 的索引上界**：
    // `rawAt(i)` 的取值范围是缓冲内条数（`rawStats.buffered`，上限 20000），
    // 而累计数会一直涨。第一版拿累计数当上界，遍历了大量空索引，
    // 结果一个新样本都没填进去（面板一直显示 0/1024）。
    const cap = rawStats.buffered;
    if (cap === 0) return;
    let added = 0;
    for (let i = 0; i < cap; i++) {
      const e = rawAt(i);
      if (e === null || e.msg !== 'RAW_IMU') continue;
      if (e.id <= lastId) continue;
      const f = e.fields;
      const t = e.t;
      for (const a of ['xacc', 'yacc', 'zacc'] as Axis[]) {
        const v = f[a];
        if (typeof v !== 'number') continue;
        const h = head[a];
        buffers[a][h] = v;
        times[a][h] = t;
        head[a] = (h + 1) % N;
      }
      lastId = e.id;
      added++;
    }
    if (added > 0) {
      const h = head[axis];
      filled = head[axis] === 0 && buffers[axis][0] !== 0 ? N : h;
      // 实测采样率：用最后两个样本的时间差
      const last = (h - 1 + N) % N;
      const prev = (h - 2 + N) % N;
      const dt = times[axis][last]! - times[axis][prev]!;
      if (dt > 0) actualFs = Math.round(1 / dt);
    }
  }

  /** 重算谱 */
  function recompute(): void {
    const b = buffers[axis];
    // 按时间顺序展开（环形 -> 线性）
    const h = head[axis];
    const lin = new Float64Array(N);
    for (let i = 0; i < N; i++) lin[i] = b[(h + i) % N]!;
    // 去均值：直流分量会把谱图压扁，而振动分析不关心直流
    let mean = 0;
    for (let i = 0; i < N; i++) mean += lin[i]!;
    mean /= N;
    for (let i = 0; i < N; i++) lin[i]! -= mean;
    spectrum = magnitudeSpectrum(lin, win);
    let idx = 1;
    for (let k = 1; k < spectrum.length; k++) if (spectrum[k]! > spectrum[idx]!) idx = k;
    peakHz = (idx * FS) / N;
    peakAmp = spectrum[idx]!;
  }

  /** 发 511 设置 RAW_IMU 频率 */
  function setImuRate(hz: number): void {
    const interval = hz <= 0 ? 1_000_000 : Math.round(1_000_000 / hz);
    const ok = sendCommand(511, { param1: 27, param2: interval }, t('full.full-rest-b.spectrum.rawImuAt', { hz }));
    if (!ok) note = { key: 'full.full-rest-b.spectrum.cmdFailed' };
    else if (hz > 0) note = { key: 'full.full-rest-b.spectrum.requested', params: { hz } };
    else note = { key: 'full.full-rest-b.spectrum.restored' };
  }

  const WANT_ID = 'spectrum';

  function start(): void {
    // -1 = 不限流。**这里以前写的是 0，而 0 在订阅层的含义是「退订」**——
    // 表现是频谱面板一条数据都收不到（面板上只有空坐标轴），
    // 因为 acquireRaw 建立的那次订阅紧接着就被这次调用关掉了。
    setWant(WANT_ID, ['RAW_IMU'], -1);
    setImuRate(FS);
    running = true;
    note = null;
  }

  function stop(): void {
    setImuRate(1); // 恢复，别让高频流一直占带宽
    dropWant(WANT_ID);
    running = false;
  }

  onMount(() => {
    const timer = window.setInterval(() => {
      if (!running) return;
      pump();
      if (head[axis] > 0) recompute();
    }, 500);

    const draw = (): void => {
      raf = requestAnimationFrame(draw);
      const c = canvas;
      if (c === undefined) return;
      const ctx = c.getContext('2d');
      if (ctx === null) return;
      const dpr = Math.min(2, window.devicePixelRatio || 1);
      const rect = c.getBoundingClientRect();
      const w = Math.max(1, Math.round(rect.width));
      const h = Math.max(1, Math.round(rect.height));
      if (c.width !== Math.round(w * dpr) || c.height !== Math.round(h * dpr)) {
        c.width = Math.round(w * dpr);
        c.height = Math.round(h * dpr);
      }
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      drawSpectrum(ctx, w, h);
    };
    raf = requestAnimationFrame(draw);

    return () => {
      window.clearInterval(timer);
      cancelAnimationFrame(raf);
      stop();
    };
  });

  /** 只画到 100 Hz：机架共振几乎都在这以下，画到 100 Hz 以上会把有用的部分压扁 */
  const MAX_HZ = 100;

  function drawSpectrum(ctx: CanvasRenderingContext2D, w: number, h: number): void {
    ctx.clearRect(0, 0, w, h);
    ctx.fillStyle = '#070c11';
    ctx.fillRect(0, 0, w, h);

    const padL = 34,
      padB = 16,
      padT = 8,
      padR = 8;
    const plotW = Math.max(1, w - padL - padR);
    const plotH = Math.max(1, h - padT - padB);

    // 找谱图最大值做纵轴。**不固定量程**：不同机型的振动量级差很多倍
    let maxAmp = 0.001;
    const maxBin = Math.min(spectrum.length, Math.ceil((MAX_HZ * N) / FS));
    for (let k = 1; k < maxBin; k++) if (spectrum[k]! > maxAmp) maxAmp = spectrum[k]!;
    maxAmp *= 1.15;

    // 网格
    ctx.strokeStyle = '#12202c';
    ctx.lineWidth = 1;
    ctx.font = '9px ui-monospace, monospace';
    ctx.fillStyle = '#4d6373';
    ctx.textAlign = 'center';
    ctx.textBaseline = 'top';
    for (let hz = 0; hz <= MAX_HZ; hz += 20) {
      const x = padL + (hz / MAX_HZ) * plotW;
      ctx.beginPath();
      ctx.moveTo(x, padT);
      ctx.lineTo(x, padT + plotH);
      ctx.stroke();
      ctx.fillText(String(hz), x, padT + plotH + 3);
    }
    ctx.textAlign = 'right';
    ctx.textBaseline = 'middle';
    for (let i = 0; i <= 4; i++) {
      const y = padT + plotH - (i / 4) * plotH;
      ctx.beginPath();
      ctx.moveTo(padL, y);
      ctx.lineTo(padL + plotW, y);
      ctx.stroke();
      ctx.fillText((maxAmp * (i / 4)).toFixed(2), padL - 3, y);
    }

    if (filled === 0) {
      ctx.fillStyle = '#5d7486';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(t('full.full-rest-b.spectrum.clickStart'), padL + plotW / 2, padT + plotH / 2);
      return;
    }

    // 谱线
    ctx.strokeStyle = '#35d07f';
    ctx.lineWidth = 1.5;
    ctx.beginPath();
    for (let k = 1; k < maxBin; k++) {
      const hz = (k * FS) / N;
      const x = padL + (hz / MAX_HZ) * plotW;
      const y = padT + plotH - (spectrum[k]! / maxAmp) * plotH;
      if (k === 1) ctx.moveTo(x, y);
      else ctx.lineTo(x, y);
    }
    ctx.stroke();

    // 峰值标注
    if (peakHz > 0 && peakHz <= MAX_HZ) {
      const px = padL + (peakHz / MAX_HZ) * plotW;
      ctx.strokeStyle = '#ffb020';
      ctx.setLineDash([3, 3]);
      ctx.beginPath();
      ctx.moveTo(px, padT);
      ctx.lineTo(px, padT + plotH);
      ctx.stroke();
      ctx.setLineDash([]);
      ctx.fillStyle = '#ffb020';
      ctx.textAlign = px > padL + plotW * 0.7 ? 'right' : 'left';
      ctx.textBaseline = 'top';
      ctx.fillText(peakHz.toFixed(1) + ' Hz', px + (px > padL + plotW * 0.7 ? -4 : 4), padT + 2);
    }
  }
</script>

<div class="spec">
  <div class="hdr">
    <b>{t('full.full-rest-b.spectrum.title')}</b>
    <span class="dim">{t('full.full-rest-b.spectrum.subtitle', { n: N, res: (FS / N).toFixed(2) })}</span>
    <span class="grow"></span>
    {#each AXES as a (a.key)}
      <button class="ax" class:on={axis === a.key} onclick={() => (axis = a.key)}>{a.label}</button>
    {/each}
  </div>

  <!-- prettier-ignore -->
  <div class="tips">{t('full.full-rest-b.spectrum.tipsA')}<strong>{t('full.full-rest-b.spectrum.tipsPTooHigh')}</strong>{t('full.full-rest-b.spectrum.tipsAnd')}<strong>{t('full.full-rest-b.spectrum.tipsResonance')}</strong>{t('full.full-rest-b.spectrum.tipsB')}<strong>{t(TIPS_ONLY_KEY)}</strong>{t('full.full-rest-b.spectrum.tipsC')}</div>

  <canvas bind:this={canvas} class="plot"></canvas>

  <div class="ctl">
    {#if !running}
      <button class="go" onclick={start}>{t('full.full-rest-b.spectrum.start')}</button>
    {:else}
      <button class="stop" onclick={stop}>{t('full.full-rest-b.spectrum.stop')}</button>
    {/if}
    <span class="kv">{t('full.full-rest-b.spectrum.samples')} <b>{filled > 0 ? N : 0}/{N}</b></span>
    <span class="kv">
      {t('full.full-rest-b.spectrum.measured')}
      <b class:warn={actualFs > 0 && Math.abs(actualFs - FS) > FS * 0.3}>{actualFs} Hz</b>
    </span>
    {#if peakHz > 0}
      <span class="kv">{t('full.full-rest-b.spectrum.peak')} <b>{peakHz.toFixed(1)} Hz</b> @ {peakAmp.toFixed(3)}</span>
    {/if}
    {#if note !== null}<span class="note">{noteText(note)}</span>{/if}
  </div>

  <div class="hint">
    {t('full.full-rest-b.spectrum.hintA')}<code>RAW_IMU</code>{t('full.full-rest-b.spectrum.hintB', { fs: FS })}
  </div>
</div>

<style>
  .spec {
    height: 100%;
    overflow: auto;
    padding: 8px;
    font-size: 12px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .hdr {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .dim {
    color: #5d7486;
    font-size: 11px;
  }
  .grow {
    flex: 1;
  }
  .ax {
    background: #12202c;
    color: #8aa4bb;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
    padding: 2px 10px;
    cursor: pointer;
  }
  .ax.on {
    background: #1b3550;
    color: #cfe3f5;
    border-color: #2f557f;
  }
  .tips {
    font-size: 11px;
    color: #9fb4c7;
    background: #0d1a22;
    border-left: 3px solid #4aa3ff;
    border-radius: 3px;
    padding: 6px 9px;
    line-height: 1.7;
    font-family: ui-sans-serif, system-ui, 'PingFang SC', 'Microsoft YaHei', sans-serif;
  }
  .tips strong {
    color: #cfe3f5;
  }
  .plot {
    display: block;
    width: 100%;
    height: 260px;
    background: #070c11;
    border: 1px solid #16222d;
    border-radius: 4px;
  }
  .ctl {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }
  .go,
  .stop {
    padding: 4px 14px;
    border-radius: 4px;
    font-size: 12px;
    cursor: pointer;
  }
  .go {
    background: #12202c;
    color: #cfe3f5;
    border: 1px solid #24303d;
  }
  .go:hover {
    background: #182838;
  }
  .stop {
    background: #3a1515;
    color: #ff8c8c;
    border: 1px solid #5a2020;
  }
  .kv {
    font-size: 11px;
    color: #5d7486;
  }
  .kv b {
    color: #c9d7e2;
    font-family: ui-monospace, monospace;
  }
  .kv b.warn {
    color: #ffb020;
  }
  .note {
    font-size: 11px;
    color: #8aa4bb;
  }
  .hint {
    font-size: 11px;
    color: #5d7486;
    line-height: 1.6;
  }
  .hint code {
    color: #9ab8d4;
    font-family: ui-monospace, monospace;
  }
</style>
