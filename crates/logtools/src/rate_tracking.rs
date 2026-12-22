//! 同时刻角速度跟踪统计。斜率描述闭环响应，不是控制器增益。
use super::{Ctl, FileKind, LogFile, ToolError};
use serde_json::{Value, json};

pub fn run(log: &LogFile, params: &Value, ctl: &mut Ctl<'_>) -> Result<Value, ToolError> {
    let (begin, end) = match (params.get("time_start_s"), params.get("time_end_s")) {
        (None, None) => (0, u64::MAX),
        (Some(a), Some(b)) if a.as_f64().is_some_and(|v| v >= 0.) && b.as_f64() > a.as_f64() => (
            (a.as_f64().unwrap() * 1e6).ceil() as u64,
            (b.as_f64().unwrap() * 1e6).floor() as u64,
        ),
        _ => return Err(ToolError::BadParams("时间窗无效".into())),
    };
    let mut atun = [vec![], vec![], vec![]];
    if log.kind == FileKind::DataFlash
        && let Some(fmt) = log.format_by_name("ATUN")
    {
        for msg in log
            .messages
            .iter()
            .filter(|m| m.type_id == fmt.type_id && (begin..=end).contains(&m.time_us))
        {
            let read = |field: &str| log.field(msg, field)?.as_f64().filter(|x| x.is_finite());
            let Some(axis) = read("Axis") else { continue };
            if ![0., 1., 2.].contains(&axis) {
                continue;
            }
            let values = ["TuneStep", "Targ", "Min", "Max", "RP", "RD", "SP"].map(read);
            atun[axis as usize].push(json!({"time":msg.time_us as f64/1e6,"values":values}));
        }
    }
    let tuning = atun.iter().any(|a| !a.is_empty());
    let mut rows = Vec::new();
    for (axis, ap, px) in [
        ("roll", "R", "xyz[0]"),
        ("pitch", "P", "xyz[1]"),
        ("yaw", "Y", "xyz[2]"),
    ] {
        ctl.checkpoint()?;
        let (target, actual) = match log.kind {
            FileKind::DataFlash => (("RATE", format!("{ap}Des")), ("RATE", ap.to_string())),
            FileKind::Ulog => (
                ("vehicle_rates_setpoint", axis.into()),
                ("vehicle_angular_velocity", px.into()),
            ),
            _ => return Err(ToolError::BadParams("只支持 DataFlash 和 ULog".into())),
        };
        let series = |(msg, field): (&str, String)| {
            let mut rows = log.series(msg, &field);
            rows.retain(|(t, v)| (begin..=end).contains(t) && v.is_finite());
            if log.kind == FileKind::Ulog {
                for (_, v) in &mut rows {
                    *v = v.to_degrees();
                }
            }
            rows.sort_by_key(|r| r.0);
            rows
        };
        let (sp, pv) = (series(target), series(actual));
        let mut row = fit(&sp, &pv);
        row["dynamics"] = dynamics(&sp, &pv, Some((log, axis, &params["reference"])));
        row["atun"] = json!(atun[rows.len()]);
        if tuning && row["dynamics"]["model"]["simulation"].is_object() {
            let model = &mut row["dynamics"]["model"];
            model.as_object_mut().unwrap().remove("simulation");
            model["reason"] = json!("选区包含 AutoTune，试调期间增益可能变化，不生成固定 PID 候选");
        }
        row["axis"] = json!(axis);
        rows.push(row);
    }
    Ok(json!({"rows":rows}))
}

fn fit(sp: &[(u64, f64)], pv: &[(u64, f64)]) -> Value {
    // 设定值零阶保持，跨越两倍典型周期的断档不参与统计。
    let mut gaps: Vec<_> = sp
        .windows(2)
        .map(|w| w[1].0 - w[0].0)
        .filter(|dt| *dt > 0)
        .collect();
    let mid = gaps.len() / 2;
    let limit = if gaps.is_empty() {
        0
    } else {
        gaps.select_nth_unstable(mid).1.saturating_mul(2)
    };
    let (mut i, mut n) = (0, 0usize);
    let (mut mx, mut my, mut xx, mut yy, mut xy, mut err) = (0., 0., 0., 0., 0., 0.);
    for &(t, y) in pv {
        while i < sp.len() && sp[i].0 <= t {
            i += 1;
        }
        if i == 0 || t > sp.last().unwrap().0 || t - sp[i - 1].0 > limit {
            continue;
        }
        let x = sp[i - 1].1;
        n += 1;
        let dx = x - mx;
        let dy = y - my;
        mx += dx / n as f64;
        my += dy / n as f64;
        xx += dx * (x - mx);
        yy += dy * (y - my);
        xy += dx * (y - my);
        err += (x - y).powi(2);
    }
    let mut out = json!({"paired":n,"samples":pv.len(),"targets":sp.len()});
    if n > 0 {
        out["rmse"] = json!((err / n as f64).sqrt());
        out["bias"] = json!(my - mx);
    }
    // 仅用于筛查的最低样本和目标变化量，不能据此判定可调参。
    let note = if sp.is_empty() || pv.is_empty() {
        "缺目标或反馈"
    } else if n == 0 {
        "时间未对齐"
    } else if n < 32 || n * 5 < pv.len() * 4 || i < 8 {
        "配对样本不足"
    } else if xx / (n as f64) < 1. {
        "目标变化不足"
    } else if yy <= 0. {
        "反馈无变化"
    } else {
        out["slope"] = json!(xy / xx);
        out["r2"] = json!((xy * xy / (xx * yy)).clamp(0., 1.));
        "可查看跟踪关系"
    };
    out["note"] = json!(note);
    out
}

fn dynamics(
    sp: &[(u64, f64)],
    pv: &[(u64, f64)],
    context: Option<(&LogFile, &str, &Value)>,
) -> Value {
    use tuning::freq;
    let seconds = |v: &[(u64, f64)]| {
        v.iter()
            .map(|&(t, x)| (t as f64 / 1e6, x))
            .collect::<Vec<_>>()
    };
    let (a, b) = (seconds(sp), seconds(pv));
    let unavailable = json!({"reason":"无足够连续的目标和反馈样本"});
    let (Some(fa), Some(fb)) = (freq::estimate_fs(&a), freq::estimate_fs(&b)) else {
        return unavailable;
    };
    let fs = fa.min(fb);
    if !(10.0..=2000.).contains(&fs) {
        return json!({"reason":"采样率超出 10–2000 Hz 分析范围"});
    }
    // 每段最多 12 秒，半窗重叠。两路都不能跨断档插值。
    let mut best = None;
    let mut score = 1.;
    let mut full = false;
    let mut i = 0;
    let mut j = 0;
    while i < a.len() && j < b.len() {
        let start = a[i].0.max(b[j].0);
        let mut u = i;
        let mut v = j;
        while u + 1 < a.len() && a[u + 1].0 <= start + 12. && a[u + 1].0 - a[u].0 <= 2.5 / fa {
            u += 1;
        }
        while v + 1 < b.len() && b[v + 1].0 <= start + 12. && b[v + 1].0 - b[v].0 <= 2.5 / fb {
            v += 1;
        }
        let end = a[u].0.min(b[v].0);
        let n = ((end - start) * fs).floor() as usize;
        if n >= 32 && end - start >= 1. {
            let t: Vec<_> = (0..n).map(|k| start + k as f64 / fs).collect();
            let x = freq::resample(&a[i..=u], &t);
            let avg = x.iter().sum::<f64>() / n as f64;
            let variance = x.iter().map(|z| (z - avg).powi(2)).sum::<f64>() / n as f64;
            let eligible = n as f64 / fs >= 4. && fs >= 50.;
            if variance > 1. && ((eligible && !full) || (full == eligible && variance > score)) {
                full = eligible;
                score = variance;
                let y = freq::resample(&b[j..=v], &t);
                best = Some((t, x, y));
            }
        }
        let next = if end - start > 6. { start + 6. } else { end };
        if a[u].0 <= next {
            i = u + 1;
        } else {
            while i < u && a[i + 1].0 <= next {
                i += 1;
            }
        }
        if b[v].0 <= next {
            j = v + 1;
        } else {
            while j < v && b[j + 1].0 <= next {
                j += 1;
            }
        }
    }
    // AutoTune 的高速记录只覆盖每次短脉冲，间隔内恢复低速记录。
    if !full && fs >= 50. && sp.len() == pv.len() && sp.iter().zip(pv).all(|(a, b)| a.0 == b.0) {
        let mut spans = Vec::new();
        let mut strongest = 0_f64;
        let mut jump = 0_f64;
        let mut first = 0;
        for end in 1..=sp.len() {
            if end < sp.len() && (sp[end].0 - sp[end - 1].0) as f64 <= 2.5e6 / fs {
                continue;
            }
            let n = end - first;
            if n >= 32 && (sp[end - 1].0 - sp[first].0) as f64 >= 80000. {
                let x = &sp[first..end];
                let mean = x.iter().map(|z| z.1).sum::<f64>() / n as f64;
                let sigma = (x.iter().map(|z| (z.1 - mean).powi(2)).sum::<f64>() / n as f64).sqrt();
                // 高速记录常始于指令切换之后，平台内部标准差为零。
                let edge = if first > 0 && sp[first].0 - sp[first - 1].0 <= 150000 {
                    (x[0].1 - sp[first - 1].1).abs()
                } else {
                    0.
                };
                if sigma > 1. || edge >= 10. {
                    jump = jump.max(edge);
                    spans.push(first..end);
                    strongest = strongest.max(sigma);
                }
            }
            first = end;
        }
        if !spans.is_empty() && best.is_none() {
            let pulse = spans
                .iter()
                .max_by(|a, b| sp[a.start].1.abs().total_cmp(&sp[b.start].1.abs()))
                .unwrap()
                .clone();
            let stride = (pulse.len() / 500).max(1);
            let trace = sp[pulse.clone()]
                .iter()
                .zip(&pv[pulse])
                .step_by(stride)
                .map(|(x, y)| [x.0 as f64 / 1e6, x.1, y.1])
                .collect::<Vec<_>>();
            let mut out = json!({"trace":trace,"bursts":spans.len(),"sigma":strongest,"jump":jump,"hz":fs,
                "active_s":spans.iter().map(|r|(sp[r.end-1].0-sp[r.start].0) as f64/1e6).sum::<f64>(),
                "reason":"短脉冲分段分析，未跨间隔计算连续频谱或阶跃"});
            if let Some((log, axis, reference)) = context {
                out["model"] = super::rate_model::bursts(log, axis, pv, &spans, fs, reference);
            }
            return out;
        }
    }
    let Some((t, x, y)) = best else {
        return json!({"reason":"未找到可用片段，请检查采样连续性、目标变化和选区长度"});
    };
    let mut out = json!({"start":t[0],"end":t.last(),"hz":fs});
    if let Some((log, axis, reference)) = context {
        out["model"] = super::rate_model::analyze(log, axis, &t, &y, fs, reference);
    }
    let max_lag = (fs * 0.25).floor() as usize;
    let n = x.len() - max_lag;
    let xm = x[..n].iter().sum::<f64>() / n as f64;
    let xx = x[..n].iter().map(|z| (z - xm).powi(2)).sum::<f64>();
    let mut peak = 0.6;
    let mut lag = None;
    for k in 0..=max_lag {
        let ys = &y[k..k + n];
        let ym = ys.iter().sum::<f64>() / n as f64;
        let (mut xy, mut yy) = (0., 0.);
        for (&vx, &vy) in x.iter().zip(ys) {
            xy += (vx - xm) * (vy - ym);
            yy += (vy - ym).powi(2);
        }
        let r = xy / (xx * yy).sqrt();
        if r > peak {
            peak = r;
            lag = Some(k);
        }
    }
    if let Some(k) = lag.filter(|k| *k < max_lag) {
        out["lag_ms"] = json!(k as f64 * 1000. / fs);
        out["correlation"] = json!(peak);
    }
    // 稳定平台之间的单次突变，保留首个合格响应。
    let pre = (fs * 0.15).ceil() as usize;
    let post = (fs * 0.5).ceil() as usize;
    for k in pre..x.len() - post {
        let delta = x[k] - x[k - 1];
        if delta.abs() < 20. {
            continue;
        }
        let tol = delta.abs() * 0.1;
        if x[k - pre..k].iter().any(|z| (z - x[k - 1]).abs() > tol)
            || x[k..k + post].iter().any(|z| (z - x[k]).abs() > tol)
        {
            continue;
        }
        let base = y[k - pre..k].iter().sum::<f64>() / pre as f64;
        if (base - x[k - 1]).abs() > tol || y[k - pre..k].iter().any(|z| (z - base).abs() > tol) {
            continue;
        }
        let response: Vec<_> = y[k..k + post].iter().map(|z| (z - base) / delta).collect();
        let crossing = |p| response.iter().position(|v| *v >= p);
        if let (Some(lo), Some(hi)) = (crossing(0.1), crossing(0.9)) {
            let overshoot = (response.iter().copied().fold(1., f64::max) - 1.) * 100.;
            out["step"] =
                json!({"time":t[k],"rise_ms":(hi-lo) as f64*1000./fs,"overshoot":overshoot});
            break;
        }
    }
    let samples = |v: &[f64]| t.iter().copied().zip(v.iter().copied()).collect::<Vec<_>>();
    let size = if x.len() > 2304 {
        512
    } else if x.len() > 1152 {
        256
    } else if x.len() > 576 {
        128
    } else {
        64
    };
    let Some(mut fr) = freq::estimate(&samples(&x), &samples(&y), fs, size).filter(|r| r.segs >= 8)
    else {
        out["reason"] = json!("频谱平均不足 8 段");
        return out;
    };
    let floor = fr.input_power.iter().skip(1).copied().fold(0., f64::max) * 0.0001;
    let mut bins = Vec::new();
    for k in 0..fr.freqs.len() {
        if k == 0 || fr.input_power[k] <= floor {
            fr.coh[k] = 0.;
            continue;
        }
        let db = 20. * fr.mag(k).log10();
        bins.push(json!([fr.freqs[k], db, fr.phase_deg(k), fr.coh[k]]));
    }
    let m = freq::margins(&fr, 0.6);
    if m.plausible && fr.coh.iter().filter(|c| **c >= 0.6).count() >= 5 {
        out["phase_margin"] = json!(m.phase_margin_deg);
        out["cross"] = json!(m.cross_hz);
        out["gain_margin"] = json!(m.gain_margin_db);
    }
    out["bins"] = json!(bins);
    out["segments"] = json!(fr.segs);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broadband_linear_response() {
        let mut seed = 42_u32;
        let x: Vec<_> = (0..2000)
            .map(|i| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (i * 5000, (seed as i32) as f64 / 1e8)
            })
            .collect();
        let y: Vec<_> = x.iter().map(|&(t, v)| (t, v * 0.5)).collect();
        let d = dynamics(&x, &y, None);
        let bins = d["bins"].as_array().unwrap();
        assert!(bins.len() > 50);
        for b in bins {
            assert!((b[1].as_f64().unwrap() + 6.0206).abs() < 0.001);
            assert!(b[3].as_f64().unwrap() > 0.999);
        }
    }

    #[test]
    fn delayed_step_and_dropout() {
        let sp: Vec<_> = (0..1000)
            .map(|i| (i * 10000, if i >= 200 { 30. } else { 0. }))
            .collect();
        let pv: Vec<_> = (0..1000)
            .map(|i| (i * 10000, if i >= 205 { 30. } else { 0. }))
            .collect();
        let d = dynamics(&sp, &pv, None);
        assert!((d["lag_ms"].as_f64().unwrap() - 50.).abs() < 0.01);
        assert!(d["step"]["overshoot"].as_f64().unwrap().abs() < 1e-6);
        assert!(dynamics(&sp[..200], &pv, None)["lag_ms"].is_null());
        let sparse: Vec<_> = sp
            .iter()
            .copied()
            .filter(|(t, _)| *t < 1_900_000 || *t > 2_100_000)
            .collect();
        assert!(dynamics(&sparse, &pv, None)["step"].is_null());
    }

    #[test]
    fn aligns_only_fresh_commands_and_preserves_fit() {
        let sp: Vec<_> = (0..100).map(|i| (i * 10000, i as f64)).collect();
        let mut pv: Vec<_> = sp.iter().map(|&(t, x)| (t + 500, x * 2. + 3.)).collect();
        pv.push((2_000_000, 500.));
        let result = fit(&sp, &pv);
        assert_eq!(result["paired"], 99);
        assert_eq!(result["slope"], 2.);
        assert_eq!(result["r2"], 1.);
    }

    #[test]
    fn refuses_flat_inputs_and_disjoint_samples() {
        let sp: Vec<_> = (0..100).map(|i| (i * 10000, 0.)).collect();
        assert!(fit(&sp, &sp)["slope"].is_null());
        assert_eq!(fit(&sp, &[(2_000_000, 1.)])["paired"], 0);
        assert!(fit(&[], &sp)["rmse"].is_null());
    }

    #[test]
    fn mixed_rate_twitches_are_not_flat_commands() {
        let mut x = vec![];
        for j in 0..10 {
            for k in 0..80 {
                x.push((j * 1000000 + k * 2500, 80.));
            }
            for k in 3..10 {
                x.push((j * 1000000 + k * 100000, 0.));
            }
        }
        let d = dynamics(&x, &x, None);
        assert_eq!(d["bursts"], 9);
        assert_eq!(d["jump"], 80.);
        assert!(d["bins"].is_null());
        for v in &mut x {
            v.1 = 0.;
        }
        assert!(dynamics(&x, &x, None)["bursts"].is_null());
    }
}
