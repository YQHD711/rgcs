//! 三轴角速度离线辨识，内部角速度单位 rad/s。
use logparse::LogFile;
use serde_json::{Value, json};
use std::ops::Range;

struct Gains {
    pid: [f64; 3],
    k: f64,
    ff: f64,
}

fn gains(log: &LogFile, prefix: &str) -> Option<Gains> {
    let read = |suffix: &str| {
        let key = format!("{prefix}_{suffix}");
        let v = log.params.iter().find(|(n, _)| n == &key)?.1;
        if !v.is_finite()
            || v < 0.
            || log
                .param_history
                .iter()
                .any(|r| r.name == key && r.value != v)
            || log.params.iter().any(|(n, x)| n == &key && *x != v)
        {
            return None;
        }
        Some(v)
    };
    let k = if prefix.starts_with("MC_") {
        read("K")?
    } else {
        1.
    };
    let pid = [read("P")?, read("I")?, read("D")?];
    if k <= 0. || pid[0] <= 0. {
        return None;
    }
    Some(Gains {
        pid,
        k,
        ff: read("FF")?,
    })
}

struct Model {
    a: f64,
    b: f64,
    delay: usize,
    r2: f64,
    prediction: Vec<f64>,
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len() as f64
}
fn energy(v: &[f64]) -> f64 {
    let m = mean(v);
    v.iter().map(|x| (x - m).powi(2)).sum()
}

// y[k] = a*y[k-1] + b*u[k-d] + c。各延迟用同一训练区间，留出末 30%。
fn train(u: &[f64], y: &[f64], hz: f64, segments: &[Range<usize>]) -> Option<[f64; 4]> {
    // 短脉冲需要保留起始瞬态，最大延迟不超过最短训练段的四分之一。
    let max_delay = ((hz * 0.1).ceil() as usize).min(segments.iter().map(|r| r.len() / 4).min()?);
    let indices: Vec<_> = segments
        .iter()
        .flat_map(|r| r.start + max_delay..r.end)
        .collect();
    if indices.len() < 32 {
        return None;
    }
    let mut best = None;
    let mut loss = f64::INFINITY;
    let prev = &indices.iter().map(|&i| y[i - 1]).collect::<Vec<_>>();
    let actual = &indices.iter().map(|&i| y[i]).collect::<Vec<_>>();
    let (mx, my) = (mean(prev), mean(actual));
    let xx = energy(prev);
    for delay in 1..=max_delay {
        let input = &indices.iter().map(|&i| u[i - delay]).collect::<Vec<_>>();
        let mu = mean(input);
        let uu = energy(input);
        let (mut xu, mut xy, mut uy) = (0., 0., 0.);
        for ((x, v), z) in prev.iter().zip(input).zip(actual) {
            xu += (x - mx) * (v - mu);
            xy += (x - mx) * (z - my);
            uy += (v - mu) * (z - my);
        }
        let det = xx * uu - xu * xu;
        if det <= xx * uu * 1e-5 {
            continue;
        }
        let a = (xy * uu - uy * xu) / det;
        let b = (uy * xx - xy * xu) / det;
        if !(0.0..1.).contains(&a) || a == 0. || b <= 0. {
            continue;
        }
        let c = my - a * mx - b * mu;
        let err = indices
            .iter()
            .copied()
            .map(|k| (y[k] - a * y[k - 1] - b * u[k - delay] - c).powi(2))
            .sum::<f64>();
        if err < loss {
            loss = err;
            best = Some([a, b, c, delay as f64]);
        }
    }
    if let [segment] = segments {
        best.map(|coeff| refine(&u[segment.clone()], &y[segment.clone()], hz, coeff))
    } else {
        best
    }
}

// Minimize free-running error on training data at the identified delay.
// For a fixed pole the output is linear in gain and offset.
fn refine(u: &[f64], y: &[f64], hz: f64, initial: [f64; 4]) -> [f64; 4] {
    let lag = initial[3] as usize;
    let mut best = initial;
    let mut loss = f64::INFINITY;
    for a in std::iter::once(initial[0])
        .chain((0..30).map(|i| (-1. / (hz * 0.005 * 1.25_f64.powi(i))).exp()))
    {
        let (mut x, mut z, mut seed) = (0., 0., y[lag - 1]);
        let (mut xx, mut zz, mut xz, mut xy, mut zy, mut yy) = (0., 0., 0., 0., 0., 0.);
        for i in lag..y.len() {
            x = a * x + u[i - lag];
            z = a * z + 1.;
            seed *= a;
            let v = y[i] - seed;
            xx += x * x;
            zz += z * z;
            xz += x * z;
            xy += x * v;
            zy += z * v;
            yy += v * v;
        }
        let det = xx * zz - xz * xz;
        if det <= 1e-5 * xx * zz {
            continue;
        }
        let b = (xy * zz - zy * xz) / det;
        let c = (zy * xx - xy * xz) / det;
        let err = yy - b * xy - c * zy;
        if b > 0. && err < loss {
            loss = err;
            best = [a, b, c, lag as f64];
        }
    }
    best
}

// 每个验证脉冲单独初始化，不跨空档延续状态。按段去均值计算总解释方差。
fn validate(u: &[f64], y: &[f64], segments: &[Range<usize>], coeff: [f64; 4]) -> Option<Model> {
    let [a, b, c, d] = coeff;
    let delay = d as usize;
    if !(0. < a && a < 1. && b > 0. && (1. ..=200.).contains(&d) && d.fract() == 0.) {
        return None;
    }
    let mut prediction = Vec::new();
    let (mut var, mut err) = (0., 0.);
    for r in segments {
        if r.start < delay || r.is_empty() {
            return None;
        }
        var += energy(&y[r.clone()]);
        let mut state = y[r.start - 1];
        for i in r.clone() {
            state = a * state + b * u[i - delay] + c;
            err += (state - y[i]).powi(2);
            prediction.push(state);
        }
    }
    if var < 1e-8 || !err.is_finite() {
        return None;
    }
    Some(Model {
        a,
        b,
        delay,
        r2: 1. - err / var,
        prediction,
    })
}

// ---- 多阶 ARX / OE 诊断比较 ----
// 以现有细化一阶模型为基线，只提高阶次、保持已辨识的延迟。
// 参数顺序 theta = [c, a1..a_na, b0..b_{nb-1}]：
//   y[k] = c + sum a_i*y[k-i] + sum b_j*u[k-delay-j]
// 一阶方程误差 OLS 不在这里重选延迟；训练段做自由递推（输出误差）LM 细化，
// 用训练段 BIC 选阶。验证段 R² 只报告，不参与选阶，也不改变一阶 PID 候选。

#[allow(clippy::too_many_arguments)]
fn arx_residuals(
    theta: &[f64],
    na: usize,
    nb: usize,
    delay: usize,
    u: &[f64],
    y: &[f64],
    ranges: &[Range<usize>],
    floor: usize,
) -> Option<(Vec<f64>, f64)> {
    let warm = na.max(delay + nb - 1).max(floor);
    let mut res = Vec::new();
    let mut var = 0.;
    for r in ranges {
        if r.is_empty() {
            continue;
        }
        let s = r.start.max(warm);
        if s >= r.end {
            continue;
        }
        var += energy(&y[s..r.end]);
        let mut hist = y[s - na..s].to_vec();
        for k in s..r.end {
            let mut v = theta[0];
            for i in 1..=na {
                v += theta[i] * hist[hist.len() - i];
            }
            for j in 0..nb {
                v += theta[1 + na + j] * u[k - delay - j];
            }
            if !v.is_finite() {
                return None;
            }
            res.push(v - y[k]);
            hist.remove(0);
            hist.push(v);
        }
    }
    if res.len() < 8 || var < 1e-8 {
        return None;
    }
    Some((res, var))
}

fn arx_validate(
    u: &[f64],
    y: &[f64],
    test: &[Range<usize>],
    na: usize,
    nb: usize,
    delay: usize,
    theta: &[f64],
) -> Option<f64> {
    let (res, var) = arx_residuals(theta, na, nb, delay, u, y, test, 0)?;
    let err = res.iter().map(|v| v * v).sum::<f64>();
    Some(1. - err / var)
}

// Levenberg-Marquardt on the free-run (output-error) residual, training ranges only.
// Starts from the already refined one-order solution with zero-padded higher-order
// terms, so a candidate cannot be worse than that starting point unless the step is
// accepted by a lower training residual.
#[allow(clippy::too_many_arguments)]
fn arx_refine(
    mut theta: Vec<f64>,
    na: usize,
    nb: usize,
    delay: usize,
    u: &[f64],
    y: &[f64],
    training: &[Range<usize>],
    floor: usize,
) -> Option<(Vec<f64>, f64)> {
    let p = theta.len();
    let (mut res, _) = arx_residuals(&theta, na, nb, delay, u, y, training, floor)?;
    let mut rss = res.iter().map(|v| v * v).sum::<f64>();
    let mut lambda = 1e-3_f64;
    for _ in 0..40 {
        let mut cols = Vec::with_capacity(p);
        for j in 0..p {
            let h = 1e-6 * theta[j].abs().max(1.);
            let mut plus = theta.clone();
            plus[j] += h;
            let mut minus = theta.clone();
            minus[j] -= h;
            let (rp, _) = arx_residuals(&plus, na, nb, delay, u, y, training, floor)?;
            let (rm, _) = arx_residuals(&minus, na, nb, delay, u, y, training, floor)?;
            if rp.len() != res.len() || rm.len() != res.len() {
                return None;
            }
            cols.push(
                rp.iter()
                    .zip(&rm)
                    .map(|(a, b)| (a - b) / (2. * h))
                    .collect::<Vec<_>>(),
            );
        }
        let mut jtj = vec![vec![0.; p]; p];
        let mut g = vec![0.; p];
        for i in 0..res.len() {
            for j in 0..p {
                g[j] += cols[j][i] * res[i];
                for k in 0..=j {
                    jtj[j][k] += cols[j][i] * cols[k][i];
                }
            }
        }
        for j in 0..p {
            for k in 0..j {
                jtj[k][j] = jtj[j][k];
            }
        }
        let mut a = jtj.clone();
        for j in 0..p {
            a[j][j] += lambda * jtj[j][j].abs().max(1e-12);
        }
        let rhs = g.iter().map(|v| -v).collect();
        let Some(delta) = solve_linear(a, rhs) else {
            lambda = (lambda * 10.).min(1e12);
            continue;
        };
        let trial: Vec<f64> = theta.iter().zip(&delta).map(|(a, b)| a + b).collect();
        let Some((rt, _)) = arx_residuals(&trial, na, nb, delay, u, y, training, floor) else {
            lambda = (lambda * 10.).min(1e12);
            continue;
        };
        let nrss = rt.iter().map(|v| v * v).sum::<f64>();
        if nrss < rss {
            theta = trial;
            res = rt;
            rss = nrss;
            lambda = (lambda * 0.3).max(1e-10);
            if delta.iter().all(|d| d.abs() < 1e-10) {
                break;
            }
        } else {
            lambda = (lambda * 10.).min(1e12);
            if lambda >= 1e12 {
                break;
            }
        }
    }
    Some((theta, rss))
}

fn solve_linear(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = b.len();
    let scale = (0..n).map(|i| a[i][i].abs()).fold(0., f64::max).max(1e-30);
    for col in 0..n {
        let mut pivot = col;
        for row in col + 1..n {
            if a[row][col].abs() > a[pivot][col].abs() {
                pivot = row;
            }
        }
        if a[pivot][col].abs() <= scale * 1e-12 {
            return None;
        }
        a.swap(col, pivot);
        b.swap(col, pivot);
        for row in col + 1..n {
            let f = a[row][col] / a[col][col];
            if f != 0. {
                for j in col..n {
                    a[row][j] -= f * a[col][j];
                }
                b[row] -= f * b[col];
            }
        }
    }
    let mut x = vec![0.; n];
    for i in (0..n).rev() {
        let mut s = b[i];
        for j in i + 1..n {
            s -= a[i][j] * x[j];
        }
        x[i] = s / a[i][i];
    }
    x.iter().all(|v| v.is_finite()).then_some(x)
}

fn arx_compare(
    u: &[f64],
    y: &[f64],
    hz: f64,
    training: &[Range<usize>],
    test: &[Range<usize>],
    baseline: [f64; 4],
    baseline_r2: f64,
) -> Option<Value> {
    let [a, b, c, df] = baseline;
    let delay = df as usize;
    if delay == 0 || !a.is_finite() || !b.is_finite() {
        return None;
    }
    // 单段连续模型的基线 refine 从 lag 开始；多段短脉冲的 train() 从 max_delay 开始。
    let floor = if training.len() > 1 {
        ((hz * 0.1).ceil() as usize).min(training.iter().map(|r| r.len() / 4).min()?)
    } else {
        0
    };
    let mut models = vec![];
    for na in 1..=3 {
        for nb in 1..=3 {
            let mut theta = vec![0.; 1 + na + nb];
            theta[0] = c;
            theta[1] = a;
            theta[1 + na] = b;
            let (theta, rss) = match arx_refine(theta.clone(), na, nb, delay, u, y, training, floor)
            {
                Some(x) => x,
                None => continue,
            };
            let (res, var) = arx_residuals(&theta, na, nb, delay, u, y, training, floor)?;
            let n = res.len() as f64;
            let bic = n * (rss.max(1e-300) / n).ln() + (1 + na + nb) as f64 * n.ln();
            let r2 = arx_validate(u, y, test, na, nb, delay, &theta);
            models.push(json!({
                "na": na, "nb": nb, "delay": delay,
                "delay_ms": 1000. * delay as f64 / hz,
                "bic": bic, "train_r2": 1. - rss / var, "r2": r2,
                "coeff": theta,
            }));
        }
    }
    if models.is_empty() {
        return None;
    }
    models.sort_by(|x, y| {
        x["bic"]
            .as_f64()
            .unwrap_or(f64::INFINITY)
            .total_cmp(&y["bic"].as_f64().unwrap_or(f64::INFINITY))
    });
    let selected = models[0].clone();
    Some(json!({
        "baseline": {"na": 1, "nb": 1, "delay": delay,
            "delay_ms": 1000. * delay as f64 / hz, "r2": baseline_r2},
        "selected": selected,
        "models": models,
        "note": i18n::tr!("be.lt_filter.rate_model.arx_compare_note"),
    }))
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let mid = v.len() / 2;
    if v.len() % 2 == 0 {
        Some((v[mid - 1] + v[mid]) / 2.)
    } else {
        Some(v[mid])
    }
}

fn fold_pairs(folds: &[Value]) -> Vec<(f64, f64)> {
    folds
        .iter()
        .filter_map(
            |f| match (f["baseline_r2"].as_f64(), f["arx_r2"].as_f64()) {
                (Some(b), Some(a)) => Some((b, a)),
                _ => None,
            },
        )
        .collect()
}

fn fold_gate(valid: usize, bm: Option<f64>, am: Option<f64>, improved: usize) -> bool {
    valid >= 3
        && bm.is_some_and(|v| v >= 0.80)
        && am.is_some_and(|v| v >= 0.80)
        && bm.is_some_and(|b| am.is_some_and(|a| a - b >= 0.05))
        && improved * 4 >= valid * 3
}

/// 用 K=4 个连续块做折叠复验：每次以其余三段训练、留出该块。
/// 折叠内重新辨识一阶基线（并进行与 H1 相同的训练段 OE 细化），
/// 高阶候选沿用 arx_compare 的流程（固定该折叠基线的延迟）。
fn arx_folds(
    samples: &[[f64; 3]],
    hz: f64,
    training: &[Range<usize>],
    test: &[Range<usize>],
) -> Option<Value> {
    if training.len() != 1 || test.len() != 1 {
        return None;
    }
    let n = samples.len();
    if training[0].start != 0 || training[0].end != test[0].start || test[0].end != n {
        return None;
    }
    let k = 4usize;
    let block = n / k;
    if block < 128 {
        return None;
    }
    let u: Vec<_> = samples.iter().map(|z| z[1]).collect();
    let y: Vec<_> = samples.iter().map(|z| z[2]).collect();
    let mut folds = Vec::with_capacity(k);
    for f in 0..k {
        let s = f * block;
        let e = if f == k - 1 { n } else { (f + 1) * block };
        let test_range = s..e;
        let mut train_ranges = Vec::new();
        if s > 0 {
            train_ranges.push(0..s);
        }
        if e < n {
            train_ranges.push(e..n);
        }
        let mut entry = json!({
            "fold": f, "start_s": samples[s][0], "end_s": samples[e - 1][0],
            "baseline_r2": null, "arx_r2": null, "na": null, "nb": null,
        });
        let Some(base) = train(&u, &y, hz, &train_ranges) else {
            entry["error"] = json!(i18n::tr!(
                "be.lt_filter.rate_model.fold_baseline_training_failed"
            ));
            folds.push(entry);
            continue;
        };
        let delay = base[3] as usize;
        let floor =
            ((hz * 0.1).ceil() as usize).min(train_ranges.iter().map(|r| r.len() / 4).min()?);
        let theta = vec![base[2], base[0], base[1]];
        let Some((base_theta, _)) = arx_refine(theta, 1, 1, delay, &u, &y, &train_ranges, floor)
        else {
            entry["error"] = json!(i18n::tr!(
                "be.lt_filter.rate_model.fold_baseline_oe_refinement_failed"
            ));
            folds.push(entry);
            continue;
        };
        let Some(base_r2) = arx_validate(
            &u,
            &y,
            std::slice::from_ref(&test_range),
            1,
            1,
            delay,
            &base_theta,
        ) else {
            entry["error"] = json!(i18n::tr!(
                "be.lt_filter.rate_model.fold_baseline_validation_failed"
            ));
            folds.push(entry);
            continue;
        };
        entry["baseline_r2"] = json!(base_r2);
        let base_coeff = [base_theta[1], base_theta[2], base_theta[0], delay as f64];
        let Some(cmp) = arx_compare(
            &u,
            &y,
            hz,
            &train_ranges,
            std::slice::from_ref(&test_range),
            base_coeff,
            base_r2,
        ) else {
            entry["error"] = json!(i18n::tr!(
                "be.lt_filter.rate_model.fold_arx_comparison_failed"
            ));
            folds.push(entry);
            continue;
        };
        let sel = &cmp["selected"];
        entry["arx_r2"] = sel["r2"].clone();
        entry["na"] = sel["na"].clone();
        entry["nb"] = sel["nb"].clone();
        folds.push(entry);
    }
    // 只有同一折的基线、H1 都有数值时才成对计入，避免两侧中位数来自不同折集合。
    let pairs = fold_pairs(&folds);
    let valid = pairs.len();
    let improved = pairs.iter().filter(|(b, a)| a > b).count();
    let bm = median(pairs.iter().map(|(b, _)| *b).collect());
    let am = median(pairs.iter().map(|(_, a)| *a).collect());
    let passed = fold_gate(valid, bm, am, improved);
    Some(json!({
        "k": k,
        "folds": folds,
        "valid": valid,
        "baseline_median": bm,
        "arx_median": am,
        "improved": improved,
        "fold_passed": passed,
        "cross_log_required": true,
    }))
}

// 单轴小信号阶跃。仅比较简化并联控制器，不模拟固件的限幅保护和滤波链。
// 多阶 ARX-OE 模型的闭环仿真：阶次/延迟沿用 H1 selected，theta = [c,a...,b...]。
// 与一阶 simulate 相同：10°/s 目标、2 秒、并联 PID、仅改单项参数、相同代价和约束。
#[allow(clippy::too_many_arguments)]
fn simulate_arx(
    theta: &[f64],
    na: usize,
    nb: usize,
    delay: usize,
    hz: f64,
    g: &Gains,
    pid: [f64; 3],
) -> Option<(f64, Vec<f64>, f64)> {
    if theta.len() != 1 + na + nb {
        return None;
    }
    let target = 10_f64.to_radians();
    let n = (hz * 2.) as usize;
    let mut u = vec![0.; n];
    let mut hist_y = vec![0.; na];
    let mut trace = Vec::with_capacity(n);
    let (mut integral, mut score, mut peak) = (0., 0., 0_f64);
    let mut y = 0.;
    for i in 0..n {
        let prev = y;
        // 与一阶 simulate 一致，忽略截距（模型只表示偏离工作点的增量动态）。
        let mut next = 0.;
        for j in 0..na {
            next += theta[1 + j] * hist_y[j];
        }
        for j in 0..nb {
            let k = i as isize - delay as isize - j as isize;
            if k >= 0 {
                next += theta[1 + na + j] * u[k as usize];
            }
        }
        y = next;
        let e = target - y;
        integral += e / hz;
        u[i] = g.k * (pid[0] * e + pid[1] * integral - pid[2] * (y - prev) * hz) + g.ff * target;
        if !u[i].is_finite() || u[i].abs() >= 1. || y.abs() > 2. * target {
            return None;
        }
        trace.push(y.to_degrees());
        peak = peak.max(y / target);
        score += ((e / target).abs() + 0.1 * u[i].abs()) / hz;
        if na > 0 {
            for j in (1..na).rev() {
                hist_y[j] = hist_y[j - 1];
            }
            hist_y[0] = y;
        }
    }
    if (y / target - 1.).abs() > 0.2 {
        return None;
    }
    Some((score + 0.5 * (peak - 1.).max(0.), trace, peak))
}

#[allow(clippy::too_many_arguments)]
fn compare_arx(
    theta: &[f64],
    na: usize,
    nb: usize,
    delay: usize,
    hz: f64,
    g: &Gains,
    prefix: &str,
) -> Value {
    let Some((base, current, peak)) = simulate_arx(theta, na, nb, delay, hz, g, g.pid) else {
        return json!({"reason": i18n::tr!("be.lt_filter.rate_model.baseline_simulation_out_of_bounds")});
    };
    let mut best = base;
    let mut candidate = g.pid;
    let mut trace = Vec::new();
    let px = prefix.starts_with("MC_");
    let yaw = prefix == "ATC_RAT_YAW";
    let mut step = 0;
    for index in 0..3 {
        let steps: &[i32] = if px {
            &[-10, 5, 10, 20, 25, 30]
        } else if yaw || index == 1 {
            &[-10, 10]
        } else {
            &[-25, -10, 50]
        };
        for &pct in steps {
            let mut pid = g.pid;
            pid[index] *= 1. + pct as f64 / 100.;
            if let Some((score, y, max)) = simulate_arx(theta, na, nb, delay, hz, g, pid)
                && score < best
                && max <= peak.max(1.) + 1e-6
            {
                best = score;
                candidate = pid;
                trace = y;
                step = pct;
            }
        }
    }
    let stride = (current.len() / 300).max(1);
    let mut out = json!({"na":na,"nb":nb,"delay":delay,"pid":g.pid,"ff":g.ff,"k":g.k,"step":step,"base":base,
        "t":(0..current.len()).step_by(stride).map(|i|i as f64/hz).collect::<Vec<_>>(),
        "current":current.iter().step_by(stride).collect::<Vec<_>>()});
    if best < base * 0.98 {
        out["candidate"] = json!(candidate);
        out["score"] = json!(best);
        out["response"] = json!(trace.iter().step_by(stride).collect::<Vec<_>>());
    } else {
        out["reason"] = json!(i18n::tr!(
            "be.lt_filter.rate_model.no_candidate_with_2pct_improvement"
        ));
    }
    out
}

fn simulate(m: &Model, hz: f64, g: &Gains, pid: [f64; 3]) -> Option<(f64, Vec<f64>, f64)> {
    let target = 10_f64.to_radians();
    let n = (hz * 2.) as usize;
    let mut u = vec![0.; n];
    let mut trace = Vec::with_capacity(n);
    let (mut y, mut integral, mut score, mut peak) = (0., 0., 0., 0_f64);
    for i in 0..n {
        let prev = y;
        y = m.a * prev
            + if i >= m.delay {
                m.b * u[i - m.delay]
            } else {
                0.
            };
        let e = target - y;
        integral += e / hz;
        u[i] = g.k * (pid[0] * e + pid[1] * integral - pid[2] * (y - prev) * hz) + g.ff * target;
        if !u[i].is_finite() || u[i].abs() >= 1. || y.abs() > 2. * target {
            return None;
        }
        trace.push(y.to_degrees());
        peak = peak.max(y / target);
        score += ((e / target).abs() + 0.1 * u[i].abs()) / hz;
    }
    if (y / target - 1.).abs() > 0.2 {
        return None;
    }
    Some((score + 0.5 * (peak - 1.).max(0.), trace, peak))
}

fn compare(m: &Model, hz: f64, g: &Gains, prefix: &str) -> Value {
    let Some((base, current, peak)) = simulate(m, hz, g, g.pid) else {
        return json!({"reason": i18n::tr!("be.lt_filter.rate_model.baseline_simulation_out_of_bounds")});
    };
    let mut best = base;
    let mut candidate = g.pid;
    let mut trace = Vec::new();
    let px = prefix.starts_with("MC_");
    let yaw = prefix == "ATC_RAT_YAW";
    let mut step = 0;
    for index in 0..3 {
        let steps: &[i32] = if px {
            &[-10, 5, 10, 20, 25, 30]
        } else if yaw || index == 1 {
            &[-10, 10]
        } else {
            &[-25, -10, 50]
        };
        for &pct in steps {
            let mut pid = g.pid;
            pid[index] *= 1. + pct as f64 / 100.;
            if let Some((score, y, max)) = simulate(m, hz, g, pid)
                && score < best
                && max <= peak.max(1.) + 1e-6
            {
                best = score;
                candidate = pid;
                trace = y;
                step = pct;
            }
        }
    }
    let stride = (current.len() / 300).max(1);
    let mut out = json!({"pid":g.pid,"ff":g.ff,"k":g.k,"step":step,"base":base,"t":(0..current.len()).step_by(stride).map(|i|i as f64/hz).collect::<Vec<_>>(),
        "current":current.iter().step_by(stride).collect::<Vec<_>>()});
    if best < base * 0.98 {
        out["candidate"] = json!(candidate);
        out["score"] = json!(best);
        out["response"] = json!(trace.iter().step_by(stride).collect::<Vec<_>>());
    } else {
        out["reason"] = json!(i18n::tr!(
            "be.lt_filter.rate_model.no_candidate_with_2pct_improvement"
        ));
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub fn analyze(
    log: &LogFile,
    prefix: &str,
    raw: &[(u64, f64)],
    t: &[f64],
    rates: &[f64],
    hz: f64,
    reference: &Value,
    arx: bool,
) -> Value {
    if hz < 50. || t.len() < 200 || t.len() as f64 / hz < 4. {
        return json!({"reason": i18n::tr!(
            "be.lt_filter.rate_model.insufficient_measured_samples",
            "hz" => format!("{hz:.2}"),
            "points" => t.len(),
            "duration" => format!("{:.2}", t.len() as f64 / hz)
        )});
    }

    let mut u = Vec::new();
    let mut i = 0;
    for &s in t {
        let time = (s * 1e6).round() as u64;
        while i < raw.len() && raw[i].0 <= time {
            i += 1;
        }
        if i == 0 || (time - raw[i - 1].0) as f64 > 1.5e6 / hz || !raw[i - 1].1.is_finite() {
            return json!({"reason": i18n::tr!("be.lt_filter.rate_model.control_output_missing_or_gap")});
        }
        u.push(raw[i - 1].1);
    }
    let y: Vec<_> = rates.iter().map(|v| v.to_radians()).collect();
    let cut = y.len() * 7 / 10;
    for (label, part) in [
        (i18n::tr!("be.lt_filter.common.training_segment"), &u[..cut]),
        (
            i18n::tr!("be.lt_filter.common.validation_segment"),
            &u[cut..],
        ),
    ] {
        let sigma = (energy(part) / part.len() as f64).sqrt();
        let peak = part.iter().map(|v| v.abs()).fold(0., f64::max);
        if sigma < 0.005 {
            return json!({"reason": i18n::tr!(
                "be.lt_filter.rate_model.control_output_std_below",
                "label" => label,
                "sigma" => format!("{sigma:.5}")
            )});
        }
        if peak >= 0.98 {
            return json!({"reason": i18n::tr!(
                "be.lt_filter.rate_model.control_output_peak_near_saturation",
                "label" => label,
                "peak" => format!("{peak:.4}")
            )});
        }
    }
    let training = 0..cut;
    let validation = cut..y.len();
    report(
        log,
        prefix,
        hz,
        &t.iter()
            .copied()
            .zip(u)
            .zip(y)
            .map(|((t, u), y)| [t, u, y])
            .collect::<Vec<_>>(),
        std::slice::from_ref(&training),
        std::slice::from_ref(&validation),
        reference,
        arx,
    )
}

pub(super) fn outputs(log: &LogFile, axis: &str) -> (&'static str, Vec<(u64, f64)>) {
    let (ap, field, px, index) = match axis {
        "roll" => ("ATC_RAT_RLL", "ROut", "MC_ROLLRATE", "xyz[0]"),
        "pitch" => ("ATC_RAT_PIT", "POut", "MC_PITCHRATE", "xyz[1]"),
        _ => ("ATC_RAT_YAW", "YOut", "MC_YAWRATE", "xyz[2]"),
    };
    let (prefix, mut raw) = if log.kind == logparse::FileKind::Ulog {
        (px, log.series("vehicle_torque_setpoint", index))
    } else {
        (ap, log.series("RATE", field))
    };
    raw.sort_by_key(|r| r.0);
    (prefix, raw)
}

#[allow(clippy::too_many_arguments)]
pub fn bursts(
    log: &LogFile,
    prefix: &str,
    raw: &[(u64, f64)],
    pv: &[(u64, f64)],
    spans: &[Range<usize>],
    hz: f64,
    reference: &Value,
    arx: bool,
) -> Value {
    let mut samples = vec![];
    let mut good = vec![];
    let (mut short, mut missing, mut saturated, mut flat) = (0, 0, 0, 0);

    for r in spans {
        if r.len() < 32 {
            short += 1;
            continue;
        }
        let start = samples.len();
        let mut last = None;
        let mut valid = true;
        for &(time, v) in &pv[r.clone()] {
            if last.is_some_and(|prev| ((time - prev) as f64) < 0.5e6 / hz) {
                continue;
            }
            last = Some(time);
            let Ok(i) = raw.binary_search_by_key(&time, |z| z.0) else {
                missing += 1;
                valid = false;
                break;
            };
            let u = raw[i].1;
            if !u.is_finite() || u.abs() >= 0.98 {
                if u.is_finite() {
                    saturated += 1;
                } else {
                    missing += 1;
                }
                valid = false;
                break;
            }
            samples.push([time as f64 / 1e6, u, v.to_radians()]);
        }
        let inputs = samples[start..].iter().map(|z| z[1]).collect::<Vec<_>>();
        if valid && inputs.len() < 32 {
            short += 1;
            valid = false;
        }
        if valid && energy(&inputs) / (inputs.len() as f64) < 0.000025 {
            flat += 1;
            valid = false;
        }
        if !valid {
            samples.truncate(start);
        } else {
            good.push(start..samples.len());
        }
    }
    let detail = i18n::tr!(
        "be.lt_filter.rate_model.burst_segment_summary",
        "valid" => good.len(),
        "total" => spans.len(),
        "short" => short,
        "missing" => missing,
        "saturated" => saturated,
        "flat" => flat
    );
    if good.len() < 3 {
        return json!({"reason":detail});
    }
    let cut = good.len() * 7 / 10;
    let warm = ((hz * 0.1).ceil() as usize).min(good.iter().map(|r| r.len() / 4).min().unwrap());
    let test = good[cut..]
        .iter()
        .map(|r| r.start + warm..r.end)
        .collect::<Vec<_>>();
    let mut out = report(
        log,
        prefix,
        hz,
        &samples,
        &good[..cut],
        &test,
        reference,
        arx,
    );
    out["filter"] = json!(detail);
    out["training"] = json!(cut);
    out["validation"] = json!(test.len());
    out
}

#[allow(clippy::too_many_arguments)]
fn report(
    log: &LogFile,
    prefix: &str,
    hz: f64,
    samples: &[[f64; 3]],
    training: &[Range<usize>],
    test: &[Range<usize>],
    reference: &Value,
    arx: bool,
) -> Value {
    let u = samples.iter().map(|z| z[1]).collect::<Vec<_>>();
    let y = samples.iter().map(|z| z[2]).collect::<Vec<_>>();
    let mut cross = json!({"prefix":prefix});
    if reference["prefix"] == prefix {
        if let Some(rate) = reference["hz"].as_f64()
            && (rate / hz - 1.).abs() <= 0.02
            && let Ok(frozen) = serde_json::from_value::<[f64; 4]>(reference["coeff"].clone())
            && (training.len() == 1
                || frozen[3] <= (test[0].start - training.last().unwrap().end) as f64)
            && let Some(other) = validate(&u, &y, test, frozen)
        {
            cross["cross_r2"] = json!(other.r2);
        } else {
            cross["cross_reason"] = json!(i18n::tr!(
                "be.lt_filter.rate_model.reference_model_incompatible"
            ));
        }
    }
    let Some(coeff) = train(&u, &y, hz, training) else {
        cross["reason"] = json!(i18n::tr!(
            "be.lt_filter.rate_model.unable_to_identify_stable_first_order_model"
        ));
        return cross;
    };
    if training.len() > 1 && coeff[3] > (test[0].start - training.last().unwrap().end) as f64 {
        cross["reason"] = json!(i18n::tr!(
            "be.lt_filter.rate_model.pulse_shorter_than_warmup"
        ));
        return cross;
    }
    let Some(m) = validate(&u, &y, test, coeff) else {
        return json!({"reason": i18n::tr!("be.lt_filter.rate_model.validation_variance_too_low_or_invalid_prediction")});
    };
    let first = test[0].clone();
    let stride = (first.len() / 400).max(1);
    let mut out = json!({"prefix":prefix,"gain":m.b/(1.-m.a),"tau_ms":-1000./(hz*m.a.ln()),"delay_ms":1000.*m.delay as f64/hz,"r2":m.r2,
        "reference":{"prefix":prefix,"hz":hz,"coeff":coeff},
        "t":samples[first.clone()].iter().step_by(stride).map(|z|z[0]).collect::<Vec<_>>(),
        "actual":samples[first.clone()].iter().step_by(stride).map(|z|z[2].to_degrees()).collect::<Vec<_>>(),
        "predicted":m.prediction[..first.len()].iter().step_by(stride).map(|v|v.to_degrees()).collect::<Vec<_>>()});
    if arx && let Some(mut compare) = arx_compare(&u, &y, hz, training, test, coeff, m.r2) {
        let mut fold_passed = false;
        if let Some(folds) = arx_folds(samples, hz, training, test) {
            fold_passed = folds["fold_passed"].as_bool().unwrap_or(false);
            compare["folds"] = folds;
        }
        // 只有四折配对复验通过才允许用多阶模型做候选仿真；跨日志验证仍是待办。
        if fold_passed && let Some(g) = gains(log, prefix) {
            let selected = compare["selected"].clone();
            let (Some(na), Some(nb), Some(delay)) = (
                selected["na"].as_u64().map(|v| v as usize),
                selected["nb"].as_u64().map(|v| v as usize),
                selected["delay"].as_u64().map(|v| v as usize),
            ) else {
                out["arx"] = compare;
                return out;
            };
            if let Some(theta) = selected["coeff"].as_array() {
                let theta: Vec<f64> = theta.iter().filter_map(|v| v.as_f64()).collect();
                if theta.len() == 1 + na + nb {
                    compare["optimization"] = compare_arx(&theta, na, nb, delay, hz, &g, prefix);
                }
            }
        }
        out["arx"] = compare;
    }
    if cross["cross_r2"].is_number() {
        out["cross_r2"] = cross["cross_r2"].clone();
    }
    if cross["cross_reason"].is_string() {
        out["cross_reason"] = cross["cross_reason"].clone();
    }
    if training.len() > 1 && samples.len() as f64 / hz < 4. {
        out["reason"] = json!(i18n::tr!(
            "be.lt_filter.rate_model.insufficient_high_rate_samples",
            "duration" => format!("{:.3}", samples.len() as f64 / hz)
        ));
        return out;
    }

    if m.r2 < 0.8 {
        out["reason"] = json!(i18n::tr!(
            "be.lt_filter.rate_model.holdout_r2_below_threshold"
        ));
    } else if reference["prefix"] == prefix && !out["cross_r2"].as_f64().is_some_and(|v| v >= 0.8) {
        out["reason"] = json!(i18n::tr!(
            "be.lt_filter.rate_model.reference_failed_cross_log_validation"
        ));
    } else if let Some(g) = gains(log, prefix) {
        out["simulation"] = compare(&m, hz, &g, prefix);
    } else {
        out["reason"] = json!(i18n::tr!(
            "be.lt_filter.rate_model.pid_ff_or_k_parameters_invalid"
        ));
    }
    out
}
#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)] // 测试里刻意传单段 Range 切片
mod tests {
    use super::*;
    #[test]
    fn separated_pulses_reset_prediction_state() {
        let mut u = vec![0.; 600];
        let mut y = vec![0.; 600];
        for i in 0..600 {
            u[i] = (i as f64 * 0.4).sin() * 0.1;
            if i % 100 == 0 {
                y[i] = if i % 200 == 0 { 2. } else { -2. };
            } else {
                y[i] = 0.92 * y[i - 1] + 0.3 * u[i - 1];
            }
        }
        let coeff = train(&u, &y, 100., &[0..100, 100..200, 200..300, 300..400]).unwrap();
        let m = validate(&u, &y, &[410..500, 510..600], coeff).unwrap();
        assert!(m.r2 > 0.999);
        assert_eq!(m.prediction.len(), 180);
    }
    #[test]
    fn rejects_missing_or_changed_gains() {
        let mut log = LogFile::default();
        assert!(gains(&log, "ATC_RAT_RLL").is_none());
        for key in ["P", "I", "D", "FF"] {
            log.params.push((format!("ATC_RAT_RLL_{key}"), 0.1));
        }
        assert!(gains(&log, "ATC_RAT_RLL").is_some());
        log.param_history.push(logparse::ParamSample {
            name: "ATC_RAT_RLL_P".into(),
            time_us: 1000,
            value: 0.2,
        });
        assert!(gains(&log, "ATC_RAT_RLL").is_none());
    }

    #[test]
    fn both_firmwares_validate_before_comparing() {
        use logparse::{FieldKind, FieldLayout, FileKind, Format};
        for (kind, msg, field, prefix) in [
            (FileKind::DataFlash, "RATE", "ROut", "ATC_RAT_RLL"),
            (
                FileKind::Ulog,
                "vehicle_torque_setpoint",
                "xyz[0]",
                "MC_ROLLRATE",
            ),
        ] {
            let mut log = LogFile::with_kind(kind);
            log.upsert_format(Format {
                type_id: 1,
                length: 4,
                computed_length: 4,
                unsupported: None,
                time_field: None,
                time_scale: 1,
                name: msg.into(),
                format: "f".into(),
                columns: vec![field.into()],
                fields: vec![FieldLayout {
                    name: field.into(),
                    offset: 0,
                    kind: FieldKind::F32,
                }],
            });
            for (key, value) in [("P", 0.2), ("I", 0.8), ("D", 0.001), ("FF", 0.), ("K", 1.)] {
                log.params.push((format!("{prefix}_{key}"), value));
            }
            let mut t = vec![];
            let mut rates = vec![];
            let mut y = 0_f64;
            for k in 0..1000 {
                let u = 0.15 * (k as f64 * 0.17).sin();
                t.push(k as f64 / 100.);
                rates.push(y.to_degrees());
                log.push_record(1, k * 10000, &(u as f32).to_le_bytes());
                y = 0.95 * y + 0.25 * u;
            }
            let (prefix, raw) = outputs(&log, "roll");
            let out = analyze(&log, prefix, &raw, &t, &rates, 100., &Value::Null, true);
            assert_eq!(out["prefix"], prefix);
            assert!(out["simulation"]["candidate"].is_array());
            let sim = &out["simulation"];
            assert_eq!(
                (0..3)
                    .filter(|&i| sim["pid"][i] != sim["candidate"][i])
                    .count(),
                1
            );
            let check = analyze(
                &log,
                prefix,
                &raw,
                &t,
                &rates,
                100.,
                &out["reference"],
                true,
            );
            assert!(check["cross_r2"].as_f64().unwrap() > 0.999);
            let mut invalid = out["reference"].clone();
            invalid["hz"] = json!(200.);
            assert!(
                analyze(&log, prefix, &raw, &t, &rates, 100., &invalid, true)["cross_reason"]
                    .is_string()
            );
            for v in &mut rates[700..] {
                *v = -*v;
            }
            let rejected = analyze(&log, prefix, &raw, &t, &rates, 100., &Value::Null, true);
            assert!(rejected["simulation"].is_null());
            assert!(rejected["r2"].as_f64().unwrap() < 0.);
        }
    }
    #[test]
    fn recovers_delay_and_rejects_changed_plant() {
        let identify = |u: &[f64], y: &[f64], hz: f64| {
            let coeff = train(u, y, hz, std::slice::from_ref(&(0..700)))?;
            validate(u, y, std::slice::from_ref(&(700..1000)), coeff)
        };
        let mut seed = 42_u32;
        let u: Vec<_> = (0..1000)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                seed as i32 as f64 / 1e10
            })
            .collect();
        let mut y = vec![0.; u.len()];
        for i in 4..y.len() {
            y[i] = 0.95 * y[i - 1] + 0.25 * u[i - 4] + 0.001;
        }
        let m = identify(&u, &y, 100.).unwrap();
        assert_eq!(m.delay, 4);
        assert!((m.b / (1. - m.a) - 5.).abs() < 1e-5);
        assert!(m.r2 > 0.999);
        let mut g = Gains {
            pid: [0.2, 0.8, 0.001],
            k: 1.,
            ff: 0.,
        };
        let result = compare(&m, 100., &g, "ATC_RAT_RLL");
        assert!(result["score"].as_f64().unwrap() < result["base"].as_f64().unwrap() * 0.98);
        g.k = 100.;
        assert!(compare(&m, 100., &g, "ATC_RAT_RLL")["candidate"].is_null());
        for v in &mut y[700..] {
            *v = -*v;
        }
        assert!(identify(&u, &y, 100.).unwrap().r2 < 0.);
        assert!(identify(&vec![0.; 1000], &y, 100.).is_none());
    }

    #[test]
    fn multi_order_arx_oe_recovers_second_order_plant() {
        let n = 3000;
        let mut seed = 7u32;
        let u: Vec<_> = (0..n)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                seed as i32 as f64 / 1e9
            })
            .collect();
        let mut noise = 99u32;
        let mut y = vec![0.; n];
        for k in 8..n {
            noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
            y[k] = 0.8 * y[k - 1] - 0.15 * y[k - 2]
                + 0.2 * u[k - 3]
                + 0.1 * u[k - 4]
                + noise as i32 as f64 / 1e9 * 1e-3;
        }
        let cmp = arx_compare(
            &u,
            &y,
            100.,
            &[8..2100],
            &[2100..3000],
            [0.8, 0.2, 0., 3.],
            0.,
        )
        .unwrap();
        let selected = &cmp["selected"];
        assert_eq!(selected["na"], 2);
        assert_eq!(selected["nb"], 2);
        assert_eq!(selected["delay"], 3);
        assert!(selected["r2"].as_f64().unwrap() > 0.999);
        assert!(
            cmp["models"]
                .as_array()
                .unwrap()
                .windows(2)
                .all(|w| { w[0]["bic"].as_f64().unwrap() <= w[1]["bic"].as_f64().unwrap() })
        );
    }

    #[test]
    fn folds_use_four_blocks_and_require_cross_log_verification() {
        let n = 3000;
        let mut seed = 7u32;
        let u: Vec<_> = (0..n)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                seed as i32 as f64 / 1e9
            })
            .collect();
        let mut noise = 99u32;
        let mut y = vec![0.; n];
        for k in 8..n {
            noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
            y[k] = 0.8 * y[k - 1] - 0.15 * y[k - 2]
                + 0.2 * u[k - 3]
                + 0.1 * u[k - 4]
                + noise as i32 as f64 / 1e9 * 1e-3;
        }
        let samples: Vec<_> = (0..n).map(|i| [i as f64 / 100., u[i], y[i]]).collect();
        let f = arx_folds(&samples, 100., &[0..2100], &[2100..3000]).unwrap();
        assert_eq!(f["k"], 4);
        assert_eq!(f["valid"], 4);
        assert_eq!(f["folds"].as_array().unwrap().len(), 4);
        assert_eq!(f["cross_log_required"], true);
        assert!(f["fold_passed"].is_boolean());
        assert!(f["baseline_median"].is_number());
        assert!(f["arx_median"].is_number());
        assert_eq!(f["folds"][3]["end_s"], 29.99);
    }

    #[test]
    fn arx_validate_round_trips_the_refined_one_order_baseline() {
        let mut seed = 11u32;
        let u: Vec<_> = (0..1200)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                seed as i32 as f64 / 1e9
            })
            .collect();
        let mut y = vec![0.; 1200];
        for i in 3..y.len() {
            y[i] = 0.9 * y[i - 1] + 0.2 * u[i - 3];
        }
        let coeff = train(&u, &y, 100., &[0..840]).unwrap();
        let m = validate(&u, &y, &[840..1200], coeff).unwrap();
        let theta = [coeff[2], coeff[0], coeff[1]];
        let r = arx_validate(&u, &y, &[840..1200], 1, 1, m.delay, &theta).unwrap();
        assert!((r - m.r2).abs() < 1e-9);
    }

    #[test]
    fn median_averages_middle_values_and_fold_gate_is_strict() {
        assert_eq!(median(vec![4., 1., 3., 2.]), Some(2.5));
        assert_eq!(median(vec![3., 1., 2.]), Some(2.));
        assert_eq!(median(Vec::new()), None);
        let folds = [
            json!({"baseline_r2": 0.8, "arx_r2": 0.9}),
            json!({"baseline_r2": 0.8}),
            json!({"baseline_r2": 0.8, "arx_r2": null}),
        ];
        assert_eq!(fold_pairs(&folds), vec![(0.8, 0.9)]);
        assert!(fold_gate(4, Some(0.80), Some(0.86), 3));
        assert!(!fold_gate(4, Some(0.80), Some(0.84), 4));
        assert!(!fold_gate(4, Some(0.79), Some(0.90), 4));
        assert!(!fold_gate(4, Some(0.80), Some(0.86), 2));
        assert!(!fold_gate(2, Some(0.90), Some(0.95), 2));
    }

    #[test]
    fn first_order_simulate_arx_matches_one_order_simulate() {
        let g = Gains {
            pid: [0.2, 0.8, 0.001],
            k: 1.,
            ff: 0.,
        };
        let m = Model {
            a: 0.95,
            b: 0.25,
            delay: 4,
            r2: 1.,
            prediction: vec![],
        };
        let old = simulate(&m, 100., &g, g.pid).unwrap();
        let new = simulate_arx(&[0., 0.95, 0.25], 1, 1, 4, 100., &g, g.pid).unwrap();
        assert_eq!(old.0, new.0);
        assert_eq!(old.1, new.1);
        assert_eq!(old.2, new.2);
    }
}
