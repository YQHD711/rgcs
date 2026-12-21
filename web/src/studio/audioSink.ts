/**
 * 视频音频通道（Web Audio）：把服务端转发的 G.711 字节流解码为 PCM 并播放。
 *
 * 纯解码函数（mulawDecode/alawDecode）与 Rust `media::g711` 一一对应，便于单测；
 * G711Sink 负责 AudioContext 生命周期、播放时钟与静音/音量。浏览器不支持 Web Audio
 * 或用户未交互解锁时，全部操作安全降级（不抛异常）。
 */

/** μ-law 字节 → 线性 PCM 的归一化浮点值 [-1, 1]（与 media::g711::mulaw_decode 等价）。 */
export function mulawDecode(byte: number): number {
  const v = ~byte & 0xff;
  const segment = (v & 0x70) >> 4;
  const t = (((v & 0x0f) << 3) + 0x84) << segment;
  const linear = (v & 0x80) !== 0 ? t - 0x84 : 0x84 - t;
  // 与 Rust media::g711::mulaw_decode 一致：t 已含中点展开，满量程约 ±32124
  return linear / 32768;
}

/** A-law 字节 → 线性 PCM 的归一化浮点值 [-1, 1]（与 media::g711::alaw_decode 等价）。 */
export function alawDecode(byte: number): number {
  const v = byte ^ 0x55;
  const segment = (v & 0x70) >> 4;
  const mantissa = ((v & 0x0f) << 4) | 0x08;
  const t = segment === 0 ? mantissa : (mantissa + 0x100) << (segment - 1);
  const linear = (v & 0x80) !== 0 ? t : -t;
  // 与 Rust media::g711::alaw_decode 一致：t 已是 16 位量级（满量程约 ±32256）
  return linear / 32768;
}

/** 批量解码 G.711 字节为 Float32 PCM。 */
export function decodeG711(data: Uint8Array, pcma: boolean): Float32Array {
  const out = new Float32Array(data.length);
  for (let i = 0; i < data.length; i++) {
    out[i] = pcma ? alawDecode(data[i]!) : mulawDecode(data[i]!);
  }
  return out;
}

/**
 * G.711 播放池。8 kHz 单声道；每次 push 一个 RTP 载荷（通常 160 字节 = 20 ms），
 * 按采样数排入 Web Audio 时钟。缓冲过度积压时丢弃最旧数据，避免延迟无限增长。
 */
export class G711Sink {
  private ctx: AudioContext | null = null;
  private gain: GainNode | null = null;
  /** 下一次播放的 AudioContext 时间（秒）。 */
  private nextTime = 0;
  private muted = false;
  private volume = 1;
  /** 允许的排队上限（秒），超过则丢弃队首以保持低延迟。 */
  private readonly maxQueueSec = 0.4;

  get supported(): boolean {
    return typeof AudioContext !== 'undefined';
  }

  /** 用户手势后调用：创建/恢复 AudioContext。重复调用幂等。 */
  async resume(): Promise<void> {
    if (!this.supported) return;
    try {
      if (this.ctx === null) {
        this.ctx = new AudioContext({ sampleRate: 8000 });
        this.gain = this.ctx.createGain();
        this.gain.gain.value = this.muted ? 0 : this.volume;
        this.gain.connect(this.ctx.destination);
        this.nextTime = this.ctx.currentTime;
      } else if (this.ctx.state === 'suspended') {
        await this.ctx.resume();
        this.nextTime = this.ctx.currentTime;
      }
    } catch {
      /* 创建失败：保持 null，后续 push 静默丢弃 */
    }
  }

  setMuted(m: boolean): void {
    this.muted = m;
    if (this.gain !== null && this.ctx !== null) {
      this.gain.gain.value = m ? 0 : this.volume;
    }
  }

  setVolume(v: number): void {
    this.volume = Math.max(0, Math.min(1, v));
    if (this.gain !== null && !this.muted) {
      this.gain.gain.value = this.volume;
    }
  }

  /** 排入一帧 G.711 数据；返回是否真正安排了播放。 */
  push(data: Uint8Array, pcma: boolean): boolean {
    const ctx = this.ctx;
    const gain = this.gain;
    if (ctx === null || gain === null || ctx.state !== 'running' || data.length === 0) return false;
    try {
      const pcm = decodeG711(data, pcma);
      // 队首丢弃：当前排队时长过长时把 nextTime 拉回到 now，丢弃这段积压。
      const queued = this.nextTime - ctx.currentTime;
      if (queued > this.maxQueueSec) this.nextTime = ctx.currentTime + 0.02;
      const start = Math.max(this.nextTime, ctx.currentTime + 0.02);
      const buf = ctx.createBuffer(1, pcm.length, 8000);
      buf.getChannelData(0).set(pcm);
      const src = ctx.createBufferSource();
      src.buffer = buf;
      src.connect(gain);
      src.start(start);
      this.nextTime = start + pcm.length / 8000;
      return true;
    } catch {
      return false;
    }
  }

  /** 停止并释放 AudioContext（面板卸载/断线时调用）。 */
  close(): void {
    const ctx = this.ctx;
    this.ctx = null;
    this.gain = null;
    this.nextTime = 0;
    if (ctx !== null) {
      try {
        void ctx.close();
      } catch {
        /* 已关闭 */
      }
    }
  }
}
