//! 三轴角速度离线辨识，内部角速度单位 rad/s。
use logparse::LogFile;
use serde_json::{Value, json};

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
fn identify(u: &[f64], y: &[f64], hz: f64) -> Option<Model> {
    let cut = y.len() * 7 / 10;
    let max_delay = (hz * 0.1).ceil() as usize;
    if cut <= max_delay + 32 || y.len() - cut < 32 {
        return None;
    }
    let mut best = None;
    let mut loss = f64::INFINITY;
    let prev = &y[max_delay - 1..cut - 1];
    let actual = &y[max_delay..cut];
    let (mx, my) = (mean(prev), mean(actual));
    let xx = energy(prev);
    for delay in 1..=max_delay {
        let input = &u[max_delay - delay..cut - delay];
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
        let err = (max_delay..cut)
            .map(|k| (y[k] - a * y[k - 1] - b * u[k - delay] - c).powi(2))
            .sum::<f64>();
        if err < loss {
            loss = err;
            best = Some((a, b, c, delay));
        }
    }
    let (a, b, c, delay) = best?;
    let var = energy(&y[cut..]);
    if var < 1e-8 {
        return None;
    }
    let mut state = y[cut - 1];
    let prediction: Vec<_> = (cut..y.len())
        .map(|i| {
            state = a * state + b * u[i - delay] + c;
            state
        })
        .collect();
    let err = prediction
        .iter()
        .zip(&y[cut..])
        .map(|(p, z)| (p - z).powi(2))
        .sum::<f64>();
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

fn compare(m: &Model, hz: f64, g: &Gains) -> Value {
    let Some((base, current, peak)) = simulate(m, hz, g, g.pid) else {
        return json!({"reason":"基线仿真超限或末值偏差过大"});
    };
    let mut best = base;
    let mut candidate = g.pid;
    let mut trace = Vec::new();
    for p in [0.95, 1., 1.05] {
        for i in [0.95, 1., 1.05] {
            for d in [0.95, 1., 1.05] {
                let pid = [g.pid[0] * p, g.pid[1] * i, g.pid[2] * d];
                if let Some((score, y, max)) = simulate(m, hz, g, pid)
                    && score < best
                    && max <= peak.max(1.) + 1e-6
                {
                    best = score;
                    candidate = pid;
                    trace = y;
                }
            }
        }
    }
    let stride = (current.len() / 300).max(1);
    let mut out = json!({"pid":g.pid,"base":base,"t":(0..current.len()).step_by(stride).map(|i|i as f64/hz).collect::<Vec<_>>(),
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

pub fn analyze(log: &LogFile, axis: &str, t: &[f64], rates: &[f64], hz: f64) -> Value {
    if hz < 50. || t.len() < 200 || t.len() as f64 / hz < 4. {
        return json!({"reason":"辨识需至少 50 Hz、4 秒连续样本"});
    }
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
    for part in [&u[..cut], &u[cut..]] {
        if energy(part) / (part.len() as f64) < 0.000025 || part.iter().any(|v| v.abs() >= 0.98) {
            return json!({"reason":"控制输出激励不足或接近饱和"});
        }
    }
    let Some(m) = identify(&u, &y, hz) else {
        return json!({"reason":"无法辨识稳定的正增益一阶模型"});
    };
    let stride = (m.prediction.len() / 400).max(1);
    let mut out = json!({"prefix":prefix,"gain":m.b/(1.-m.a),"tau_ms":-1000./(hz*m.a.ln()),"delay_ms":1000.*m.delay as f64/hz,"r2":m.r2,
        "t":t[cut..].iter().step_by(stride).collect::<Vec<_>>(),
        "actual":rates[cut..].iter().step_by(stride).collect::<Vec<_>>(),
        "predicted":m.prediction.iter().step_by(stride).map(|v|v.to_degrees()).collect::<Vec<_>>()});
    if m.r2 < 0.8 {
        out["reason"] = json!("留出段 R² 低于 0.80，停止候选比较");
    } else if let Some(g) = gains(log, prefix) {
        out["simulation"] = compare(&m, hz, &g);
    } else {
        out["reason"] = json!("PID、FF 或 K 参数不完整、无效或发生变化");
    }
    out
}
#[cfg(test)]
mod tests {
    use super::*;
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
            let out = analyze(&log, "roll", &t, &rates, 100.);
            assert_eq!(out["prefix"], prefix);
            assert!(out["simulation"]["candidate"].is_array());
            for v in &mut rates[700..] {
                *v = -*v;
            }
            let rejected = analyze(&log, "roll", &t, &rates, 100.);
            assert!(rejected["simulation"].is_null());
            assert!(rejected["r2"].as_f64().unwrap() < 0.);
        }
    }
    #[test]
    fn recovers_delay_and_rejects_changed_plant() {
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
        let result = compare(&m, 100., &g);
        assert!(result["score"].as_f64().unwrap() < result["base"].as_f64().unwrap() * 0.98);
        g.k = 100.;
        assert!(compare(&m, 100., &g)["candidate"].is_null());
        for v in &mut y[700..] {
            *v = -*v;
        }
        assert!(identify(&u, &y, 100.).unwrap().r2 < 0.);
        assert!(identify(&vec![0.; 1000], &y, 100.).is_none());
    }
}
