//! 从「设定值 vs 实测值」这一对时间序列估闭环频响，再反推开环裕度。
//!
//! ## 为什么用闭环数据算开环裕度
//!
//! 飞行日志里没有开环数据 —— 飞控一直在闭环控制。但对标准反馈结构
//! T = L/(1+L)，只要估出闭环传递 T，就能反解开环：
//!
//! L(f) = T(f) / (1 - T(f))
//!
//! 于是相位裕度、增益裕度、灵敏度峰值都能从**已有日志**算出来，
//! 不需要专门飞一次扫频。
//!
//! ## 可信度靠相干性
//!
//! H1 估计器假设输入无噪声、输出有噪声。相干性 coh(f) = |Sxy|^2/(Sxx·Syy)
//! 在 1 附近说明该频点可信；在 0.3 以下说明激励不足（设定值没动），
//! 那里的裕度**不该被采信**。这就是建议里 confidence 的来源。

use crate::fft;

/// 一个频点的闭环频响（复数 T）与相干性。
#[derive(Debug, Clone)]
pub struct FreqResp {
    pub fs: f64,
    pub nperseg: usize,
    pub segs: usize,
    pub freqs: Vec<f64>,
    pub t_re: Vec<f64>,
    pub t_im: Vec<f64>,
    pub coh: Vec<f64>,
    pub input_power: Vec<f64>,
}

impl FreqResp {
    pub fn mag(&self, k: usize) -> f64 {
        (self.t_re[k] * self.t_re[k] + self.t_im[k] * self.t_im[k]).sqrt()
    }

    pub fn phase_deg(&self, k: usize) -> f64 {
        self.t_im[k].atan2(self.t_re[k]).to_degrees()
    }

    /// 开环 L = T/(1-T)。
    pub fn open_loop(&self, k: usize) -> Option<(f64, f64)> {
        let (tr, ti) = (self.t_re[k], self.t_im[k]);
        let dr = 1.0 - tr;
        let di = -ti;
        let den = dr * dr + di * di;
        if den < 1e-12 {
            return None; // T 约等于 1，L 趋于无穷（低频跟踪段，无意义）
        }
        Some(((tr * dr + ti * di) / den, (ti * dr - tr * di) / den))
    }
}

/// 裕度汇总。
#[derive(Debug, Clone, Default)]
pub struct Margins {
    /// |L| = 1 的穿越频率（Hz）
    pub cross_hz: Option<f64>,
    /// 相位裕度（度）。负值 = 已经不稳定
    pub phase_margin_deg: Option<f64>,
    /// L 相位穿过 -180 度的频率（Hz）
    pub gain_cross_hz: Option<f64>,
    /// 增益裕度（dB）。负值 = 已经不稳定
    pub gain_margin_db: Option<f64>,
    /// 灵敏度峰值 Ms = max|1/(1+L)|
    pub ms_peak: f64,
    pub ms_hz: f64,
    /// 闭环 -3 dB 带宽（Hz）
    pub bandwidth_hz: Option<f64>,
    /// 穿越点处的相干性（低于 0.6 说明这个裕度不可信）
    pub coh_at_cross: Option<f64>,
    /// 结果是否**物理上说得通**。
    ///
    /// 判据：穿越点处开环相位必须落在 (-180, 0)。一条含积分的环路，
    /// arg(L) 在穿越频率处必然为负；算出正值说明估计被噪声/插值污染了。
    /// 实测两份日志都出现过正的 argL（+87 度、+160 度），
    /// 对应的「相位裕度 267 度」是垃圾值 —— 这条判据就是为了拦它。
    pub plausible: bool,
    /// 穿越点的开环相位（度），便于人工核对
    pub arg_l_deg: Option<f64>,
}

/// 把不等间隔的序列重采样到公共等间隔网格（线性插值）。
///
/// 为什么不用最近邻：ATT 是 50 Hz、GPS 是 5 Hz，最近邻会引入一个
/// 采样保持的相位滞后，而那正是我们要测的东西。
pub fn resample(pts: &[(f64, f64)], grid: &[f64]) -> Vec<f64> {
    let mut out = Vec::with_capacity(grid.len());
    let mut j = 0usize;
    for &t in grid {
        if pts.is_empty() {
            out.push(0.0);
            continue;
        }
        while j + 1 < pts.len() && pts[j + 1].0 < t {
            j += 1;
        }
        if t <= pts[0].0 {
            out.push(pts[0].1);
            continue;
        }
        if t >= pts[pts.len() - 1].0 {
            out.push(pts[pts.len() - 1].1);
            continue;
        }
        let (t0, v0) = pts[j];
        let (t1, v1) = pts[(j + 1).min(pts.len() - 1)];
        if (t1 - t0).abs() < 1e-12 {
            out.push(v0);
        } else {
            out.push(v0 + (v1 - v0) * (t - t0) / (t1 - t0));
        }
    }
    out
}

/// 从时间戳估采样率。
///
/// **必须估，不能假设**：ArduPilot 的 ATT/RATE 默认只记 3 Hz，
/// 若按 50 Hz 假设去重采样，等于在上采样插值出的假信号上做 FFT，
/// 15 Hz 处的「共振」全是插值伪影（实测踩过：Ms 算出 89）。
pub fn estimate_fs(pts: &[(f64, f64)]) -> Option<f64> {
    if pts.len() < 8 {
        return None;
    }
    let mut dt: Vec<f64> = pts
        .windows(2)
        .map(|w| w[1].0 - w[0].0)
        .filter(|d| *d > 1e-9)
        .collect();
    if dt.is_empty() {
        return None;
    }
    dt.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let med = dt[dt.len() / 2];
    if med <= 0.0 { None } else { Some(1.0 / med) }
}

/// 自动定采样率和分段长度后估频响。
///
/// 分段长度自适应：至少要有 4 段才能做平均（否则相干性没有统计意义）。
pub fn estimate_auto(
    sp: &[(f64, f64)],
    pv: &[(f64, f64)],
    nperseg_hint: usize,
) -> Option<FreqResp> {
    let fs = estimate_fs(sp)?;
    let t_start = sp[0].0.max(pv[0].0);
    let t_end = sp[sp.len() - 1].0.min(pv[pv.len() - 1].0);
    let n = ((t_end - t_start) * fs) as usize;
    if n < 128 {
        return None;
    }
    let mut per = nperseg_hint.min(n / 4).next_power_of_two();
    while per > 64 && per > n / 4 {
        per >>= 1;
    }
    estimate(sp, pv, fs, per.min(n))
}

/// H1 估计闭环频响。sp / pv 都是 (相对秒, 值)。
pub fn estimate(sp: &[(f64, f64)], pv: &[(f64, f64)], fs: f64, nperseg: usize) -> Option<FreqResp> {
    if sp.len() < 8 || pv.len() < 8 || fs <= 0.0 {
        return None;
    }
    let nperseg = nperseg.next_power_of_two().max(64);
    let t_start = sp[0].0.max(pv[0].0);
    let t_end = sp[sp.len() - 1].0.min(pv[pv.len() - 1].0);
    if t_end - t_start < nperseg as f64 / fs {
        return None;
    }
    let n = ((t_end - t_start) * fs) as usize;
    if n < nperseg {
        return None;
    }
    let grid: Vec<f64> = (0..n).map(|i| t_start + i as f64 / fs).collect();
    let x_raw = resample(sp, &grid);
    let y_raw = resample(pv, &grid);

    let win = fft::hann(nperseg);
    let hop = nperseg / 2;
    let nfreq = nperseg / 2;

    let mut sxx = vec![0.0f64; nfreq];
    let mut syy = vec![0.0f64; nfreq];
    let mut sxy_re = vec![0.0f64; nfreq];
    let mut sxy_im = vec![0.0f64; nfreq];
    let mut segs = 0usize;

    let mut start = 0usize;
    while start + nperseg <= n {
        // 去均值必须**加窗之前**做，否则窗本身的直流会漏进低频
        let mx: f64 = x_raw[start..start + nperseg].iter().sum::<f64>() / nperseg as f64;
        let my: f64 = y_raw[start..start + nperseg].iter().sum::<f64>() / nperseg as f64;
        let mut xr: Vec<f64> = (0..nperseg)
            .map(|i| (x_raw[start + i] - mx) * win[i])
            .collect();
        let mut xi = vec![0.0f64; nperseg];
        let mut yr: Vec<f64> = (0..nperseg)
            .map(|i| (y_raw[start + i] - my) * win[i])
            .collect();
        let mut yi = vec![0.0f64; nperseg];

        fft::fft_in_place(&mut xr, &mut xi);
        fft::fft_in_place(&mut yr, &mut yi);

        for k in 0..nfreq {
            // X 是参考（设定值），Y 是响应（实测值）
            sxx[k] += xr[k] * xr[k] + xi[k] * xi[k];
            syy[k] += yr[k] * yr[k] + yi[k] * yi[k];
            // Sxy = conj(X) * Y
            sxy_re[k] += xr[k] * yr[k] + xi[k] * yi[k];
            sxy_im[k] += xr[k] * yi[k] - xi[k] * yr[k];
        }
        segs += 1;
        start += hop;
    }
    if segs == 0 {
        return None;
    }

    let mut freqs = Vec::with_capacity(nfreq);
    let mut t_re = Vec::with_capacity(nfreq);
    let mut t_im = Vec::with_capacity(nfreq);
    let mut coh = Vec::with_capacity(nfreq);
    for k in 0..nfreq {
        let f = k as f64 * fs / nperseg as f64;
        freqs.push(f);
        let d = sxx[k];
        if d <= 1e-30 {
            t_re.push(0.0);
            t_im.push(0.0);
            coh.push(0.0);
            continue;
        }
        t_re.push(sxy_re[k] / d);
        t_im.push(sxy_im[k] / d);
        let denom = sxx[k] * syy[k];
        coh.push(if denom > 1e-30 {
            (sxy_re[k] * sxy_re[k] + sxy_im[k] * sxy_im[k]) / denom
        } else {
            0.0
        });
    }

    Some(FreqResp {
        fs,
        nperseg,
        segs,
        freqs,
        t_re,
        t_im,
        coh,
        input_power: sxx,
    })
}

/// 反推开环裕度。**只看相干性达标的频点**。
pub fn margins(fr: &FreqResp, min_coh: f64) -> Margins {
    let mut m = Margins::default();

    // 闭环 -3 dB 带宽：|T| 首次跌破 0.7079
    for k in 1..fr.freqs.len() {
        if fr.mag(k) < 0.7079 {
            let k0 = k.saturating_sub(1);
            let (m0, m1) = (fr.mag(k0), fr.mag(k));
            let frac = if (m0 - m1).abs() > 1e-12 {
                (m0 - 0.7079) / (m0 - m1)
            } else {
                0.0
            };
            m.bandwidth_hz = Some(fr.freqs[k0] + (fr.freqs[k] - fr.freqs[k0]) * frac);
            break;
        }
    }

    // 灵敏度峰值
    let mut best = 0.0f64;
    let mut best_f = 0.0f64;
    for k in 0..fr.freqs.len() {
        if fr.coh[k] < min_coh {
            continue;
        }
        // |T| 太接近 1 时 L 趋于无穷，反解出的 Ms 是数值噪声，不是物理量
        if fr.mag(k) > 0.995 || fr.mag(k) < 0.005 {
            continue;
        }
        if let Some((lr, li)) = fr.open_loop(k) {
            let dr = 1.0 + lr;
            let di = li;
            let s = 1.0 / (dr * dr + di * di).sqrt();
            if s > best {
                best = s;
                best_f = fr.freqs[k];
            }
        }
    }
    m.ms_peak = best;
    m.ms_hz = best_f;

    // |L| 穿越 1 -> 相位裕度
    let mut prev: Option<(f64, f64)> = None;
    for k in 0..fr.freqs.len() {
        if fr.coh[k] < min_coh {
            prev = None;
            continue;
        }
        let Some((lr, li)) = fr.open_loop(k) else {
            prev = None;
            continue;
        };
        let lm = (lr * lr + li * li).sqrt();
        let ph = li.atan2(lr).to_degrees();
        if let Some((pm0, ph0)) = prev {
            if pm0 > 1.0 && lm <= 1.0 && (pm0 - lm) > 1e-9 {
                let frac = (pm0 - 1.0) / (pm0 - lm);
                let f = fr.freqs[k - 1] + (fr.freqs[k] - fr.freqs[k - 1]) * frac;
                let delta = (ph - ph0 + 180.).rem_euclid(360.) - 180.;
                let ph_c = ph0 + delta * frac;
                m.cross_hz = Some(f);
                m.phase_margin_deg = Some(180.0 + ph_c);
                m.coh_at_cross = Some(fr.coh[k - 1].min(fr.coh[k]));
                m.arg_l_deg = Some(ph_c);
                // 含积分的环路在穿越点相位必为负；正相位是估计被污染的signature
                m.plausible = ph_c < 0.0 && ph_c > -180.0;
                break;
            }
        }
        prev = Some((lm, ph));
    }

    // 相位穿 -180 -> 增益裕度
    let mut prev_ph: Option<(f64, f64)> = None;
    for k in 0..fr.freqs.len() {
        if fr.coh[k] < min_coh {
            prev_ph = None;
            continue;
        }
        let Some((lr, li)) = fr.open_loop(k) else {
            prev_ph = None;
            continue;
        };
        let ph = li.atan2(lr).to_degrees();
        let lm = (lr * lr + li * li).sqrt();
        if let Some((ph0, lm0)) = prev_ph {
            // atan2 将低于 -180° 的相位折回正半轴。
            let ph = if ph - ph0 > 180. { ph - 360. } else { ph };
            if ph0 > -180.0 && ph <= -180.0 {
                let frac = (ph0 + 180.0) / (ph0 - ph);
                let f = fr.freqs[k - 1] + (fr.freqs[k] - fr.freqs[k - 1]) * frac;
                let lmc = lm0 + (lm - lm0) * frac;
                m.gain_cross_hz = Some(f);
                m.gain_margin_db = Some(-20.0 * lmc.max(1e-12).log10());
                break;
            }
        }
        prev_ph = Some((ph, lm));
    }

    m
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 用解析开环 L(s)=K/(s(tau*s+1)) 构造闭环频响，验证反解出的裕度。
    ///
    /// 解析值：|L|=1 在 w 约 1.0 rad/s（0.159 Hz），
    /// 相位 = -90 - atan(0.05) = -92.86 度 -> PM 约 87.1 度。
    /// 这条测试证明「从闭环反推开环」这条链路本身是对的，
    /// 而不是只在真实日志上看起来合理。
    #[test]
    fn gain_margin_handles_wrapped_phase() {
        let mut fr = FreqResp {
            fs: 100.,
            nperseg: 128,
            segs: 10,
            input_power: vec![1.; 2],
            freqs: vec![4., 6.],
            t_re: vec![],
            t_im: vec![],
            coh: vec![1., 1.],
        };
        for phase in [-179_f64, 179.] {
            let (s, c) = phase.to_radians().sin_cos();
            let d = 1.25 + c;
            fr.t_re.push((0.25 + 0.5 * c) / d);
            fr.t_im.push(0.5 * s / d);
        }
        let m = margins(&fr, 0.6);
        assert!((m.gain_cross_hz.unwrap() - 5.).abs() < 1e-6);
        assert!((m.gain_margin_db.unwrap() - 6.0206).abs() < 0.001);
        fr.coh[0] = 0.;
        assert!(margins(&fr, 0.6).gain_margin_db.is_none());
    }

    #[test]
    fn recovers_analytic_phase_margin() {
        let (k_gain, tau) = (1.0f64, 0.05f64);
        let mut freqs = Vec::new();
        let mut t_re = Vec::new();
        let mut t_im = Vec::new();
        let mut coh = Vec::new();
        let n = 512usize;
        for i in 1..=n {
            let f = 0.005 * i as f64; // 0.005 .. 2.56 Hz
            let w = 2.0 * std::f64::consts::PI * f;
            // L = K / (jw * (jw*tau + 1))
            let (lr, li) = {
                let ar = -w * w * tau;
                let ai = w;
                let den = ar * ar + ai * ai;
                (k_gain * ar / den, -k_gain * ai / den)
            };
            // T = L/(1+L)
            let dr = 1.0 + lr;
            let di = li;
            let den = dr * dr + di * di;
            freqs.push(f);
            t_re.push((lr * dr + li * di) / den);
            t_im.push((li * dr - lr * di) / den);
            coh.push(0.99);
        }
        let fr = FreqResp {
            fs: 25.0,
            nperseg: 1024,
            segs: 8,
            freqs,
            t_re,
            t_im,
            input_power: vec![1.; coh.len()],
            coh,
        };
        let m = margins(&fr, 0.3);
        let pm = m.phase_margin_deg.expect("phase margin should be computed");
        assert!(
            (pm - 87.1).abs() < 3.0,
            "phase margin {pm} differs too much from the analytic value 87.1"
        );
        let f = m.cross_hz.expect("crossover frequency should be computed");
        assert!(
            (f - 0.159).abs() < 0.03,
            "crossover frequency {f} Hz differs too much from the analytic value 0.159"
        );
    }

    #[test]
    fn low_coherence_is_not_trusted() {
        let mut fr = FreqResp {
            fs: 25.0,
            nperseg: 1024,
            segs: 1,
            freqs: (1..=64).map(|i| i as f64 * 0.1).collect(),
            t_re: vec![0.0; 64],
            t_im: vec![0.0; 64],
            input_power: vec![1.; 64],
            coh: vec![0.05; 64], // 全部低于门限
        };
        fr.t_re[10] = 0.9;
        let m = margins(&fr, 0.3);
        assert!(
            m.cross_hz.is_none(),
            "no crossover frequency should be reported when coherence is insufficient"
        );
        assert_eq!(
            m.ms_peak, 0.0,
            "no Ms should be reported when coherence is insufficient"
        );
    }
}
