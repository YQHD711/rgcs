//! radix-2 复数 FFT。
//!
//! 为什么自己写而不是引库：这个 crate 只需要 1024 点的定长变换，
//! 而 ndarray/rustfft 会带进一整套依赖图。**实现必须可验证** ——
//! 下面两个测试就是对拍：单频峰值位置、Parseval 能量守恒。

/// 原地 radix-2 FFT。长度必须是 2 的幂。
pub fn fft_in_place(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    assert_eq!(
        n,
        im.len(),
        "real and imaginary parts must have the same length"
    );
    assert!(n.is_power_of_two(), "length must be a power of two: {n}");
    if n == 1 {
        return;
    }

    // 位反转置换
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    let mut len = 2usize;
    while len <= n {
        let ang = -2.0 * std::f64::consts::PI / len as f64;
        let (wr, wi) = (ang.cos(), ang.sin());
        let half = len / 2;
        let mut i = 0usize;
        while i < n {
            let mut cur_r = 1.0f64;
            let mut cur_i = 0.0f64;
            for k in 0..half {
                let (ur, ui) = (re[i + k], im[i + k]);
                let (xr, xi) = (re[i + k + half], im[i + k + half]);
                let vr = xr * cur_r - xi * cur_i;
                let vi = xr * cur_i + xi * cur_r;
                re[i + k] = ur + vr;
                im[i + k] = ui + vi;
                re[i + k + half] = ur - vr;
                im[i + k + half] = ui - vi;
                let nr = cur_r * wr - cur_i * wi;
                cur_i = cur_r * wi + cur_i * wr;
                cur_r = nr;
            }
            i += len;
        }
        len <<= 1;
    }
}

/// 汉宁窗（周期性，避免分窗后信噪比被端点拖低）。
pub fn hann(n: usize) -> Vec<f64> {
    (0..n)
        .map(|i| 0.5 * (1.0 - (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_tone_lands_in_the_right_bin() {
        let n = 1024;
        let fs = 1024.0;
        let f0 = 32.0; // 正好落 bin 32
        let mut re: Vec<f64> = (0..n)
            .map(|i| (2.0 * std::f64::consts::PI * f0 * i as f64 / fs).cos())
            .collect();
        let mut im = vec![0.0; n];
        fft_in_place(&mut re, &mut im);

        let mag: Vec<f64> = (0..n / 2)
            .map(|k| (re[k] * re[k] + im[k] * im[k]).sqrt())
            .collect();
        let (peak_bin, peak_val) = mag
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .map(|(k, v)| (k, *v))
            .unwrap();
        assert_eq!(peak_bin, 32, "the peak should land in bin 32");
        // 单频余弦在 N 点 FFT 下峰值幅度 = N/2
        assert!(
            (peak_val - n as f64 / 2.0).abs() < 1.0,
            "peak magnitude {peak_val}"
        );
    }

    #[test]
    fn parseval_energy_is_conserved() {
        let n = 256;
        let x: Vec<f64> = (0..n).map(|i| ((i * 37 % 101) as f64) - 50.0).collect();
        let time_energy: f64 = x.iter().map(|v| v * v).sum();
        let mut re = x.clone();
        let mut im = vec![0.0; n];
        fft_in_place(&mut re, &mut im);
        let freq_energy: f64 =
            (0..n).map(|k| re[k] * re[k] + im[k] * im[k]).sum::<f64>() / n as f64;
        assert!(
            (time_energy - freq_energy).abs() / time_energy < 1e-9,
            "Parseval does not hold: {time_energy} vs {freq_energy}"
        );
    }
}
