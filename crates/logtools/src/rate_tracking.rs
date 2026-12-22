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
        let mut row = fit(&series(target), &series(actual));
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
