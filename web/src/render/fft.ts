/**
 * FFT（radix-2 Cooley-Tukey）+ 窗函数。用于振动频谱分析。
 *
 * ## 为什么自己做而不是引库
 *
 * 需要的是**定长、实输入、单次前向**的 FFT，大约 60 行。
 * 引一个通用 FFT 库（fft.js / fft-js）会带进复数类、任意长度支持、
 * 多种变换——我们一样都用不上，还要跟着它的 API 走。
 * 而 1024 点的 radix-2 在浏览器里是微秒级，性能不成问题。
 *
 * ## 单位与量纲
 * 输出是**幅度谱**（`|X[k]|`），按窗函数增益归一化过，所以峰值可以直接读成
 * 「该频率分量的加速度幅度（m/s² 或 mg，取决于输入单位）」。
 *
 * **不做 dB 转换**：振动分析里看的是绝对幅度与相对峰高，
 * dB 会让「多少算大」这个问题变成「相对什么」，反而更难判断。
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
/** 原地 fft 的位反转重排 */
function bitReverse(a: Float64Array, n: number): void {
  for (let i = 1, j = 0; i < n; i++) {
    let bit = n >> 1;
    for (; j & bit; bit >>= 1) j ^= bit;
    j ^= bit;
    if (i < j) {
      const t = a[i]!;
      a[i] = a[j]!;
      a[j] = t;
    }
  }
}

/**
 * 原地复数 FFT（radix-2）。
 *
 * `re`/`im` 长度必须相等且是 2 的幂。
 * **正变换**（不做 1/n 归一化）——归一化留给调用方按用途决定。
 */
export function fftInPlace(re: Float64Array, im: Float64Array): void {
  const n = re.length;
  if (n <= 1) return;
  if ((n & (n - 1)) !== 0) throw new Error(tr('full.full-studio.fft.fftLengthMustBeA') + n);
  if (im.length !== n) throw new Error(tr('full.full-studio.fft.reImLengthsMustBe'));

  bitReverse(re, n);
  bitReverse(im, n);

  for (let len = 2; len <= n; len <<= 1) {
    const ang = (-2 * Math.PI) / len;
    const wRe = Math.cos(ang);
    const wIm = Math.sin(ang);
    for (let i = 0; i < n; i += len) {
      let curRe = 1;
      let curIm = 0;
      for (let k = 0; k < len / 2; k++) {
        const uRe = re[i + k]!;
        const uIm = im[i + k]!;
        const vRe = re[i + k + len / 2]! * curRe - im[i + k + len / 2]! * curIm;
        const vIm = re[i + k + len / 2]! * curIm + im[i + k + len / 2]! * curRe;
        re[i + k] = uRe + vRe;
        im[i + k] = uIm + vIm;
        re[i + k + len / 2] = uRe - vRe;
        im[i + k + len / 2] = uIm - vIm;
        const nextRe = curRe * wRe - curIm * wIm;
        curIm = curRe * wIm + curIm * wRe;
        curRe = nextRe;
      }
    }
  }
}

/** Hann 窗。**默认用它**：矩形窗的旁瓣很高，一个强峰会淹没邻近的弱峰。 */
export function hann(n: number): Float64Array {
  const w = new Float64Array(n);
  for (let i = 0; i < n; i++) w[i] = 0.5 * (1 - Math.cos((2 * Math.PI * i) / (n - 1)));
  return w;
}

/**
 * 实输入幅度谱。
 *
 * 返回长度为 `n/2` 的数组（0 .. n/2-1 对应 0 .. fs/2），
 * 已按「窗函数增益」与「单边谱」归一化：
 *   幅度 = 2 * |X[k]| / sum(window)
 * 这样正弦输入的峰值幅度能直接读出来（不必再乘 2/n 之类）。
 *
 * 第 0 个点（直流）不乘 2——它没有共轭对称的那一半。
 */
export function magnitudeSpectrum(samples: Float64Array, window: Float64Array): Float64Array {
  const n = samples.length;
  if (window.length !== n) throw new Error(tr('full.full-studio.fft.windowLengthMustMatchThe'));
  const re = new Float64Array(n);
  const im = new Float64Array(n);
  let wSum = 0;
  for (let i = 0; i < n; i++) {
    re[i] = samples[i]! * window[i]!;
    wSum += window[i]!;
  }
  fftInPlace(re, im);
  const half = n >> 1;
  const mag = new Float64Array(half);
  for (let k = 0; k < half; k++) {
    const m = Math.hypot(re[k]!, im[k]!) / wSum;
    // k=0 是直流，没有对称分量；其余是单边谱，幅度要乘 2
    mag[k] = k === 0 ? m : 2 * m;
  }
  return mag;
}
