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
    if !(0. < a && a < 1. && b > 0. && d >= 1. && d <= 200. && d.fract() == 0.) {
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

// 单轴小信号阶跃。仅比较简化并联控制器，不模拟固件的限幅保护和滤波链。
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
        return json!({"reason":"基线仿真超限或末值偏差过大"});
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
        out["reason"] = json!("没有达到 2% 改善且不增加超调的候选");
    }
    out
}

pub fn analyze(
    log: &LogFile,
    prefix: &str,
    raw: &[(u64, f64)],
    t: &[f64],
    rates: &[f64],
    hz: f64,
    reference: &Value,
) -> Value {
    if hz < 50. || t.len() < 200 || t.len() as f64 / hz < 4. {
        return json!({"reason":format!("实测 {hz:.2} Hz、{} 点、{:.2} 秒，需 ≥50 Hz、≥200 点且 ≥4 秒",t.len(),t.len() as f64/hz)});
    }

    let mut u = Vec::new();
    let mut i = 0;
    for &s in t {
        let time = (s * 1e6).round() as u64;
        while i < raw.len() && raw[i].0 <= time {
            i += 1;
        }
        if i == 0 || (time - raw[i - 1].0) as f64 > 1.5e6 / hz || !raw[i - 1].1.is_finite() {
            return json!({"reason":"控制输出缺失、断档或未覆盖分析窗"});
        }
        u.push(raw[i - 1].1);
    }
    let y: Vec<_> = rates.iter().map(|v| v.to_radians()).collect();
    let cut = y.len() * 7 / 10;
    for (label, part) in [("训练段", &u[..cut]), ("验证段", &u[cut..])] {
        let sigma = (energy(part) / part.len() as f64).sqrt();
        let peak = part.iter().map(|v| v.abs()).fold(0., f64::max);
        if sigma < 0.005 {
            return json!({"reason":format!("{label}控制输出标准差 {sigma:.5} < 0.005")});
        }
        if peak >= 0.98 {
            return json!({"reason":format!("{label}控制输出峰值 {peak:.4} ≥ 0.98，接近饱和")});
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

pub fn bursts(
    log: &LogFile,
    prefix: &str,
    raw: &[(u64, f64)],
    pv: &[(u64, f64)],
    spans: &[Range<usize>],
    hz: f64,
    reference: &Value,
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
    let detail = format!(
        "有效 {}/{} 段（需 ≥3）· 少于 32 点 {short} 段 · 输出缺失 {missing} 段 · 峰值 ≥0.98 有 {saturated} 段 · 输出标准差 <0.005 有 {flat} 段",
        good.len(),
        spans.len()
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
    let mut out = report(log, prefix, hz, &samples, &good[..cut], &test, reference);
    out["filter"] = json!(detail);
    out["training"] = json!(cut);
    out["validation"] = json!(test.len());
    out
}

fn report(
    log: &LogFile,
    prefix: &str,
    hz: f64,
    samples: &[[f64; 3]],
    training: &[Range<usize>],
    test: &[Range<usize>],
    reference: &Value,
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
            cross["cross_reason"] = json!("参考模型不兼容，需同轴、同固件且采样率差不超过 2%");
        }
    }
    let Some(coeff) = train(&u, &y, hz, training) else {
        cross["reason"] = json!("无法辨识稳定的正增益一阶模型");
        return cross;
    };
    if training.len() > 1 && coeff[3] > (test[0].start - training.last().unwrap().end) as f64 {
        cross["reason"] = json!("脉冲短于模型所需预热时间");
        return cross;
    }
    let Some(m) = validate(&u, &y, test, coeff) else {
        return json!({"reason":"验证段角速度离差平方和低于 1e-8，或预测值无效"});
    };
    let first = test[0].clone();
    let stride = (first.len() / 400).max(1);
    let mut out = json!({"prefix":prefix,"gain":m.b/(1.-m.a),"tau_ms":-1000./(hz*m.a.ln()),"delay_ms":1000.*m.delay as f64/hz,"r2":m.r2,
        "reference":{"prefix":prefix,"hz":hz,"coeff":coeff},
        "t":samples[first.clone()].iter().step_by(stride).map(|z|z[0]).collect::<Vec<_>>(),
        "actual":samples[first.clone()].iter().step_by(stride).map(|z|z[2].to_degrees()).collect::<Vec<_>>(),
        "predicted":m.prediction[..first.len()].iter().step_by(stride).map(|v|v.to_degrees()).collect::<Vec<_>>()});
    if cross["cross_r2"].is_number() {
        out["cross_r2"] = cross["cross_r2"].clone();
    }
    if cross["cross_reason"].is_string() {
        out["cross_reason"] = cross["cross_reason"].clone();
    }
    if training.len() > 1 && samples.len() as f64 / hz < 4. {
        out["reason"] = json!(format!(
            "有效高速样本 {:.3} 秒 < 4 秒，仅显示拟合结果",
            samples.len() as f64 / hz
        ));
        return out;
    }

    if m.r2 < 0.8 {
        out["reason"] = json!("留出段 R² 低于 0.80，停止候选比较");
    } else if reference["prefix"] == prefix && !out["cross_r2"].as_f64().is_some_and(|v| v >= 0.8) {
        out["reason"] = json!("参考模型未通过跨日志验证，停止候选比较");
    } else if let Some(g) = gains(log, prefix) {
        out["simulation"] = compare(&m, hz, &g, prefix);
    } else {
        out["reason"] = json!("PID、FF 或 K 参数不完整、无效或发生变化");
    }
    out
}
#[cfg(test)]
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
            let out = analyze(&log, prefix, &raw, &t, &rates, 100., &Value::Null);
            assert_eq!(out["prefix"], prefix);
            assert!(out["simulation"]["candidate"].is_array());
            let sim = &out["simulation"];
            assert_eq!(
                (0..3)
                    .filter(|&i| sim["pid"][i] != sim["candidate"][i])
                    .count(),
                1
            );
            let check = analyze(&log, prefix, &raw, &t, &rates, 100., &out["reference"]);
            assert!(check["cross_r2"].as_f64().unwrap() > 0.999);
            let mut invalid = out["reference"].clone();
            invalid["hz"] = json!(200.);
            assert!(
                analyze(&log, prefix, &raw, &t, &rates, 100., &invalid)["cross_reason"].is_string()
            );
            for v in &mut rates[700..] {
                *v = -*v;
            }
            let rejected = analyze(&log, prefix, &raw, &t, &rates, 100., &Value::Null);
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
}
