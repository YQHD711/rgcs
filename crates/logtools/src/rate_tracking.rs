//! 同时刻角速度跟踪统计。斜率描述闭环响应，不是控制器增益。
use super::{Ctl, FileKind, LogFile, ToolError};
use serde_json::{Value, json};

// Completion messages describe trial results, not proof of persistence.
fn native_message(result: &mut Value, axis: &str, time: f64, line: &str) {
    if line == "Started" {
        *result = json!({});
        return;
    }
    if line == "Stopped" {
        result["stopped"] = json!(time);
        return;
    }
    let Some(text) = line.strip_prefix(axis).and_then(|s| s.strip_prefix(' ')) else {
        return;
    };
    if text == "complete" {
        *result = json!({"complete":time});
        return;
    }
    let Some(done) = result["complete"].as_f64() else {
        return;
    };
    if !(0.0..=2.).contains(&(time - done)) || result["stopped"].is_number() {
        return;
    }
    let number = |s: &str| {
        s.trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.)
    };
    if let Some(values) = text.strip_prefix("Rate: ") {
        for v in values.split(',') {
            if let Some((key, val)) = v.trim().split_once(':')
                && matches!(key, "P" | "I" | "D")
                && let Some(n) = number(val)
            {
                result[key] = json!(n);
            }
        }
    } else if let Some(value) = text
        .strip_prefix("Angle P:")
        .and_then(|s| s.split(',').next())
        .and_then(number)
    {
        result["angle"] = json!(value);
    }
}

fn native_results(log: &LogFile, begin: u64, end: u64) -> [Value; 3] {
    let mut results = [json!({}), json!({}), json!({})];
    let Some(fmt) = log.format_by_name("MSG") else {
        return results;
    };
    for m in log
        .messages
        .iter()
        .filter(|m| m.type_id == fmt.type_id && (begin..=end).contains(&m.time_us))
    {
        let Some(field) = log.field(m, "Message") else {
            continue;
        };
        if let Some(text) = field
            .as_str()
            .as_deref()
            .and_then(|s| s.strip_prefix("AutoTune: "))
        {
            for (result, axis) in results.iter_mut().zip(["Roll", "Pitch", "Yaw"]) {
                native_message(result, axis, m.time_us as f64 / 1e6, text.trim());
            }
        }
    }
    results
}

fn quality(
    out: &mut Value,
    xx: f64,
    n: usize,
    targets: usize,
    total: usize,
    floor: f64,
    unit: &str,
) {
    if n == 0 {
        return;
    }
    let sigma = (xx / n as f64).sqrt();
    out["sigma"] = json!(sigma);
    out["floor"] = json!(floor);
    if n < 32 || n * 5 < total * 4 || targets < 8 {
        out["note"] = json!(i18n::tr!(
            "be.lt_filter.rate_tracking.note_paired_coverage",
            "n" => n,
            "coverage" => format!("{:.1}", 100. * n as f64 / total as f64),
            "targets" => targets
        ));
    } else if sigma < floor {
        out["note"] = json!(i18n::tr!(
            "be.lt_filter.rate_tracking.note_target_sigma",
            "sigma" => format!("{sigma:.3}"),
            "floor" => floor,
            "unit" => unit
        ));
    }
}

pub fn run(log: &LogFile, params: &Value, ctl: &mut Ctl<'_>) -> Result<Value, ToolError> {
    let (begin, end) = match (params.get("time_start_s"), params.get("time_end_s")) {
        (None, None) => (0, u64::MAX),
        (Some(a), Some(b)) if a.as_f64().is_some_and(|v| v >= 0.) && b.as_f64() > a.as_f64() => (
            (a.as_f64().unwrap() * 1e6).ceil() as u64,
            (b.as_f64().unwrap() * 1e6).floor() as u64,
        ),
        _ => {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_filter.rate_tracking.time_window_invalid"
            )));
        }
    };
    let optimize_gain = match params["gain_mode"].as_str() {
        None | Some("empirical") => false,
        Some("model") => true,
        Some(_) => {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_filter.rate_tracking.gain_mode_invalid"
            )));
        }
    };
    if let Some(layer) = params["layer"].as_str().filter(|s| *s != "rate") {
        return outer(log, layer, begin, end, ctl, optimize_gain);
    }
    let (atun, detail, blocks) = super::autotune::read(log, Some(begin..=end));
    let native = native_results(log, begin, end);
    let tuning = blocks.iter().any(|&(a, b)| a <= end && b >= begin);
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
            _ => {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_filter.rate_tracking.unsupported_log_kind"
                )));
            }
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
        let frequency = |points: &[(u64, f64)]| {
            let mut dt = points
                .windows(2)
                .filter_map(|w| w[1].0.checked_sub(w[0].0).filter(|d| *d > 0))
                .collect::<Vec<_>>();
            if dt.is_empty() {
                return None;
            }
            let mid = dt.len() / 2;
            Some(1e6 / (*dt.select_nth_unstable(mid).1 as f64))
        };
        let (prefix, mut output) = super::rate_model::outputs(log, axis);
        output.retain(|(t, _)| (begin..=end).contains(t));
        let hz = frequency(&output);
        let ctx = Context {
            log,
            prefix,
            reference: &params["reference"],
            raw: &output,
            scan: false,
        };
        row["dynamics"] = dynamics(&sp, &pv, Some(ctx));
        if params["scan"] == true && (tuning || hz.is_some_and(|v| v >= 50.)) {
            let (lo, hi) = log.time_range_us().unwrap_or_default();
            let mut windows = vec![];
            let mut tested = 0;
            let mut limited = false;
            let mut eligible = 0;
            let mut top: Vec<(f64, Value)> = Vec::new();
            let clean = super::autotune::clean(lo.max(begin), hi.min(end), &blocks);
            for (mut start, stop) in clean {
                while stop.saturating_sub(start) >= 4_000_000 && tested < 120 {
                    ctl.checkpoint()?;
                    let finish = start.saturating_add(12_000_000).min(stop);
                    let section = |v: &Vec<(u64, f64)>| {
                        v.partition_point(|z| z.0 < start)..v.partition_point(|z| z.0 <= finish)
                    };
                    let x = &sp[section(&sp)];
                    let y = &pv[section(&pv)];
                    let raw = &output[section(&output)];
                    if frequency(raw).is_some_and(|v| v >= 50.)
                        && frequency(x).is_some_and(|v| v >= 50.)
                        && frequency(y).is_some_and(|v| v >= 50.)
                    {
                        eligible += 1;
                        let result = dynamics(
                            x,
                            y,
                            Some(Context {
                                raw,
                                scan: true,
                                ..ctx
                            }),
                        );
                        let m = &result["model"];
                        let sim = &m["simulation"];
                        if sim["candidate"].is_array() {
                            windows.push(json!({"start":start as f64/1e6,"end":finish as f64/1e6,"r2":m["r2"],"candidate":sim["candidate"]}));
                        }
                        if let Some(r2) = m["r2"].as_f64() {
                            top.push((
                                r2,
                                json!({"start":start as f64/1e6,"end":finish as f64/1e6,"r2":r2}),
                            ));
                        }
                    }
                    tested += 1;
                    start = finish;
                }
                limited |= stop.saturating_sub(start) >= 4_000_000;
            }
            top.sort_by(|a, b| b.0.total_cmp(&a.0));
            top.truncate(12);
            row["scan"] = json!({"windows":windows,"count":tested,"eligible":eligible,"excluded":tuning,"limited":limited,"top":top.into_iter().map(|(_, v)| v).collect::<Vec<_>>()});
        }
        let original = ["P", "I", "D"].map(|key| {
            let name = format!("{prefix}_{key}");
            json!({"name":name,"value":log.params.iter().find(|(n,_)|n==&name).map(|v|v.1)})
        });
        row["original"] = json!(original);
        row["sampling"] = json!([frequency(&sp), frequency(&pv), hz]);
        if log.kind == FileKind::Ulog
            && hz.is_some_and(|h| h < 50.)
            && row["dynamics"]["model"].is_object()
        {
            row["dynamics"]["model"] =
                json!({"reason": i18n::tr!("be.lt_filter.rate_tracking.torque_sampling_too_low")});
        }
        row["native"] = native[rows.len()].clone();
        if row["native"]["complete"].is_number() {
            let angle = ["ATC_ANG_RLL_P", "ATC_ANG_PIT_P", "ATC_ANG_YAW_P"][rows.len()];
            row["native"]["angleName"] = json!(angle);
            row["native"]["angleOriginal"] =
                json!(log.params.iter().find(|(k, _)| k == angle).map(|v| v.1));
        }
        row["atde"] = detail.clone();
        row["atun"] = json!(atun[rows.len()]);
        if tuning && row["dynamics"]["model"]["simulation"].is_object() {
            let model = &mut row["dynamics"]["model"];
            model.as_object_mut().unwrap().remove("simulation");
            model["reason"] = json!(i18n::tr!(
                "be.lt_filter.rate_tracking.selection_contains_autotune"
            ));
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
        i18n::tr!("be.lt_filter.rate_tracking.note_missing_target_or_feedback")
    } else if n == 0 {
        i18n::tr!("be.lt_filter.rate_tracking.note_time_unaligned")
    } else if n < 32 || n * 5 < pv.len() * 4 || i < 8 {
        i18n::tr!("be.lt_filter.rate_tracking.note_insufficient_pairs")
    } else if xx / (n as f64) < 1. {
        i18n::tr!("be.lt_filter.rate_tracking.note_target_variation_too_small")
    } else if yy <= 0. {
        i18n::tr!("be.lt_filter.rate_tracking.note_no_feedback_variation")
    } else {
        out["slope"] = json!(xy / xx);
        out["r2"] = json!((xy * xy / (xx * yy)).clamp(0., 1.));
        i18n::tr!("be.lt_filter.rate_tracking.note_tracking_relation_viewable")
    };
    out["note"] = json!(note);
    quality(&mut out, xx, n, i, pv.len(), 1., "°/s");
    out
}

fn outer_pairs(sp: &[(u64, f64)], pv: &[(u64, f64)], yaw: bool) -> (Vec<[f64; 3]>, u64) {
    let mut gaps = sp
        .windows(2)
        .filter_map(|w| w[1].0.checked_sub(w[0].0).filter(|d| *d > 0))
        .collect::<Vec<_>>();
    gaps.sort_unstable();
    let limit = gaps
        .get(gaps.len() / 2)
        .copied()
        .unwrap_or(0)
        .saturating_mul(2);
    let mut pairs: Vec<[f64; 3]> = vec![];
    let mut i = 0;
    let wrap = |v: f64| (v + 180.).rem_euclid(360.) - 180.;
    for &(t, y) in pv {
        while i < sp.len() && sp[i].0 <= t {
            i += 1;
        }
        if i == 0 || t > sp.last().unwrap().0 || t - sp[i - 1].0 > limit || !y.is_finite() {
            continue;
        }
        let mut x = sp[i - 1].1;
        if !x.is_finite() {
            continue;
        }
        let mut err = y - x;
        if yaw {
            err = wrap(err);
            if let Some(last) = pairs.last() {
                x = last[1] + wrap(x - last[1]);
            }
        }
        pairs.push([t as f64 / 1e6, x, x + err]);
    }
    (pairs, limit)
}

#[cfg(test)]
fn outer_fit(sp: &[(u64, f64)], pv: &[(u64, f64)], yaw: bool, floor: f64) -> Value {
    let (pairs, limit) = outer_pairs(sp, pv, yaw);
    outer_metrics(sp, pv, &pairs, limit, floor)
}

fn outer_metrics(
    sp: &[(u64, f64)],
    pv: &[(u64, f64)],
    pairs: &[[f64; 3]],
    limit: u64,
    floor: f64,
) -> Value {
    let n = pairs.len();
    let mut out = json!({"targets":sp.iter().filter(|v|v.1.is_finite()).count(),"samples":pv.len(),"paired":n});
    if n == 0 {
        out["note"] = json!(if !sp.iter().any(|v| v.1.is_finite()) {
            i18n::tr!("be.lt_filter.rate_tracking.note_missing_valid_target")
        } else if !pv.iter().any(|v| v.1.is_finite()) {
            i18n::tr!("be.lt_filter.rate_tracking.note_missing_valid_feedback")
        } else {
            i18n::tr!("be.lt_filter.rate_tracking.note_time_unaligned")
        });
        return out;
    }
    let mean = |j: usize| pairs.iter().map(|p| p[j]).sum::<f64>() / n as f64;
    let (mx, my) = (mean(1), mean(2));
    let (mut xx, mut xy, mut yy, mut err, mut peak) = (0., 0., 0., 0., 0_f64);
    for &[_, x, y] in pairs {
        xx += (x - mx).powi(2);
        xy += (x - mx) * (y - my);
        yy += (y - my).powi(2);
        err += (x - y).powi(2);
        peak = peak.max((x - y).abs());
    }
    out["rmse"] = json!((err / n as f64).sqrt());
    out["bias"] = json!(my - mx);
    out["peak"] = json!(peak);
    let count = sp
        .iter()
        .filter(|r| r.1.is_finite() && r.0 as f64 / 1e6 <= pairs[n - 1][0])
        .count();
    let note = if n < 32 || n * 5 < pv.len() * 4 || count < 8 {
        i18n::tr!("be.lt_filter.rate_tracking.note_insufficient_pairs")
    } else if xx / (n as f64) < floor * floor {
        i18n::tr!("be.lt_filter.rate_tracking.note_target_variation_small_check_steady_state")
    } else if yy <= 0. {
        i18n::tr!("be.lt_filter.rate_tracking.note_no_feedback_variation")
    } else {
        out["slope"] = json!(xy / xx);
        out["r2"] = json!((xy * xy / (xx * yy)).clamp(0., 1.));
        i18n::tr!("be.lt_filter.rate_tracking.note_tracking_relation_viewable")
    };
    out["note"] = json!(note);
    quality(
        &mut out,
        xx,
        n,
        count,
        pv.len(),
        floor,
        if floor == 0.5 {
            "°"
        } else if floor == 0.05 {
            "m/s"
        } else {
            "m"
        },
    );
    // 保留每桶最大误差点，断档插入空值。
    let mut trace = vec![];
    let mut last = None;
    for chunk in pairs.chunks(n.div_ceil(600)) {
        let p = chunk
            .iter()
            .max_by(|a, b| (a[1] - a[2]).abs().total_cmp(&(b[1] - b[2]).abs()))
            .unwrap();
        if let Some(prev) = last
            && chunk[0][0] - prev > (limit as f64 / 1e6).max(0.5)
        {
            trace.push(json!([(chunk[0][0] + prev) * 0.5, null, null]));
        }
        trace.push(json!(p));
        last = Some(chunk.last().unwrap()[0]);
    }
    out["trace"] = json!(trace);
    out
}

fn px_angles(log: &LogFile, target: bool) -> [Vec<(u64, f64)>; 3] {
    let mut out = [vec![], vec![], vec![]];
    let topic = if target {
        "vehicle_attitude_setpoint"
    } else {
        "vehicle_attitude"
    };
    let Some(fmt) = log.format_by_name(topic) else {
        return out;
    };
    let keys = if target {
        ["q_d[0]", "q_d[1]", "q_d[2]", "q_d[3]"]
    } else {
        ["q[0]", "q[1]", "q[2]", "q[3]"]
    };
    for m in log.messages.iter().filter(|m| m.type_id == fmt.type_id) {
        let read = |k: &str| log.field(m, k)?.as_f64();
        let [w, x, y, z] = keys.map(|k| read(k).unwrap_or(f64::NAN));
        let norm = w * w + x * x + y * y + z * z;
        let angles = if norm.is_finite() && norm > 1e-12 {
            [
                (2. * (w * x + y * z)).atan2(norm - 2. * (x * x + y * y)),
                (2. * (w * y - z * x) / norm).clamp(-1., 1.).asin(),
                (2. * (w * z + x * y)).atan2(norm - 2. * (y * y + z * z)),
            ]
        } else if target {
            ["roll_body", "pitch_body", "yaw_body"].map(|k| read(k).unwrap_or(f64::NAN))
        } else {
            [f64::NAN; 3]
        };
        for (v, a) in out.iter_mut().zip(angles) {
            v.push((m.time_us, a.to_degrees()));
        }
    }
    out
}

fn outer(
    log: &LogFile,
    layer: &str,
    begin: u64,
    end: u64,
    ctl: &mut Ctl<'_>,
    optimize_gain: bool,
) -> Result<Value, ToolError> {
    let px = log.kind == FileKind::Ulog;
    let angle = layer == "angle";
    let vel = layer == "velocity";
    if !matches!(layer, "angle" | "velocity" | "position")
        || (!px && log.kind != FileKind::DataFlash)
    {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_filter.rate_tracking.unsupported_outer_layer_or_log_format"
        )));
    }
    let mut angles = (angle && px).then(|| (px_angles(log, true), px_angles(log, false)));
    let native = native_results(log, begin, end);
    let mut rows = vec![];
    let mut paired = vec![];
    for j in 0..3 {
        ctl.checkpoint()?;
        let axis = if angle {
            ["roll", "pitch", "yaw"][j]
        } else {
            ["north", "east", "down"][j]
        };
        let dir = ["N", "E", "D"][j];
        let (mut sp, mut pv, source) = if let Some((a, b)) = &mut angles {
            (
                std::mem::take(&mut a[j]),
                std::mem::take(&mut b[j]),
                "vehicle_attitude_setpoint → vehicle_attitude".into(),
            )
        } else if angle {
            let f = ["Roll", "Pitch", "Yaw"][j];
            (
                log.series("ATT", &format!("Des{f}")),
                log.series("ATT", f),
                format!("ATT.Des{f} → ATT.{f}"),
            )
        } else if px {
            let field = if vel {
                ["vx", "vy", "vz"][j]
            } else {
                ["x", "y", "z"][j]
            };
            let mut msg = "vehicle_local_position_setpoint";
            let mut key = field.to_owned();
            let mut set = log.series(msg, field);
            if !set
                .iter()
                .any(|(t, v)| (begin..=end).contains(t) && v.is_finite())
            {
                msg = "trajectory_setpoint";
                key = format!("{}[{j}]", if vel { "velocity" } else { "position" });
                set = log.series(msg, &key);
                if set.is_empty() {
                    key = field.into();
                    set = log.series(msg, field);
                }
            }
            (
                set,
                log.series("vehicle_local_position", field),
                format!("{msg}.{key} → vehicle_local_position.{field}"),
            )
        } else {
            let msg = format!("PSC{dir}");
            let f = format!("{}{dir}", if vel { "V" } else { "P" });
            (
                log.series(&msg, &format!("T{f}")),
                log.series(&msg, &f),
                format!("{msg}.T{f} → {msg}.{f}"),
            )
        };
        for v in [&mut sp, &mut pv] {
            v.retain(|(t, _)| (begin..=end).contains(t));
            v.sort_by_key(|r| r.0);
        }
        let (pairs, limit) = outer_pairs(&sp, &pv, axis == "yaw");
        let mut r = outer_metrics(
            &sp,
            &pv,
            &pairs,
            limit,
            if angle {
                0.5
            } else if vel {
                0.05
            } else {
                0.1
            },
        );
        r["axis"] = json!(axis);
        if angle {
            r["native"] = native[j].clone();
        }
        paired.push(pairs);
        r["source"] = json!(source);
        rows.push(r);
    }
    let (_, _, blocks) = super::autotune::read(log, None);
    let tuning = blocks.iter().any(|&(a, b)| a <= end && b >= begin);
    if tuning {
        for (row, points) in rows.iter_mut().zip(&mut paired) {
            let n = points.len();
            points.retain(|s| {
                let time = (s[0] * 1e6).round() as u64;
                !blocks.iter().any(|&(a, b)| a <= time && time <= b)
            });
            row["excluded"] = json!(n - points.len());
        }
    }
    super::outer_gain::attach(
        log,
        layer,
        &mut rows,
        &paired,
        tuning && paired.iter().all(Vec::is_empty),
        optimize_gain,
    );
    Ok(json!({"rows":rows,"layer":layer,"px4":px}))
}

#[derive(Clone, Copy)]
struct Context<'a> {
    log: &'a LogFile,
    prefix: &'a str,
    reference: &'a Value,
    raw: &'a [(u64, f64)],
    scan: bool,
}
fn dynamics(sp: &[(u64, f64)], pv: &[(u64, f64)], context: Option<Context<'_>>) -> Value {
    use tuning::freq;
    let seconds = |v: &[(u64, f64)]| {
        v.iter()
            .map(|&(t, x)| (t as f64 / 1e6, x))
            .collect::<Vec<_>>()
    };
    let (a, b) = (seconds(sp), seconds(pv));
    let unavailable = json!({"reason": i18n::tr!("be.lt_filter.rate_tracking.no_contiguous_target_feedback_samples")});
    let (Some(fa), Some(fb)) = (freq::estimate_fs(&a), freq::estimate_fs(&b)) else {
        return unavailable;
    };
    let fs = fa.min(fb);
    if !(9.9..=2000.).contains(&fs) {
        return json!({"reason": i18n::tr!("be.lt_filter.rate_tracking.sample_rate_out_of_range")});
    }
    // 每段最多 12 秒，高频窗每 2 秒移动一次。两路都不能跨断档插值。
    let mut best = None;
    let mut score = 0.;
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
            // One isolated manoeuvre can leave the entire validation suffix idle.
            // Prefer excitation in both portions without looking at the measured response.
            let activity = if eligible {
                let cut = n * 7 / 10;
                let power = |v: &[f64]| {
                    let m = v.iter().sum::<f64>() / v.len() as f64;
                    v.iter().map(|z| (z - m).powi(2)).sum::<f64>() / v.len() as f64
                };
                power(&x[..cut]).min(power(&x[cut..]))
            } else {
                variance
            };
            if variance > 1.
                && ((eligible && !full)
                    || (full == eligible && (best.is_none() || activity > score)))
            {
                full = eligible;
                score = activity;
                let y = freq::resample(&b[j..=v], &t);
                best = Some((t, x, y));
            }
        }
        let advance = if fs >= 50. { 2. } else { 6. };
        let next = if end - start > advance {
            start + advance
        } else {
            end
        };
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
                "reason": i18n::tr!("be.lt_filter.rate_tracking.short_pulse_segmented_analysis")});
            if let Some(Context {
                log,
                prefix,
                reference,
                raw,
                ..
            }) = context
            {
                out["model"] = super::rate_model::bursts(
                    log,
                    prefix,
                    raw,
                    pv,
                    &spans,
                    fs,
                    reference,
                    context.is_some_and(|c| !c.scan),
                );
            }
            return out;
        }
    }
    let Some((t, x, y)) = best else {
        return json!({"reason": i18n::tr!("be.lt_filter.rate_tracking.no_eligible_segment_found")});
    };
    let mut out = json!({"start":t[0],"end":t.last(),"hz":fs});
    if let Some(Context {
        log,
        prefix,
        reference,
        raw,
        ..
    }) = context
    {
        out["model"] = super::rate_model::analyze(
            log,
            prefix,
            raw,
            &t,
            &y,
            fs,
            reference,
            context.is_some_and(|c| !c.scan),
        );
    }
    if context.is_some_and(|c| c.scan) {
        return out;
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
        out["reason"] = json!(i18n::tr!(
            "be.lt_filter.rate_tracking.insufficient_spectrum_segments"
        ));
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
    fn rejects_unknown_gain_mode() {
        let log = LogFile::default();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut progress = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut progress);
        let err = run(&log, &json!({"layer":"angle", "gain_mode":"x"}), &mut ctl).unwrap_err();
        assert!(matches!(err, ToolError::BadParams(_)));
    }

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

    #[test]
    fn outer_units_gaps_and_heading_wrap() {
        let x: Vec<_> = (0..100).map(|i| (i * 100000, i as f64 / 100.)).collect();
        let y: Vec<_> = x.iter().map(|&(t, v)| (t, v * 0.8)).collect();
        let result = outer_fit(&x, &y, false, 0.05);
        assert!((result["slope"].as_f64().unwrap() - 0.8).abs() < 1e-8);
        let mut missing = x.clone();
        missing[10].1 = f64::NAN;
        assert_eq!(outer_fit(&missing, &y, false, 0.05)["paired"], 99);
        let wrap = outer_fit(
            &[(0, 359.), (100000, 1.)],
            &[(0, 1.), (100000, 3.)],
            true,
            0.5,
        );
        assert_eq!(wrap["rmse"], 2.);
        assert_eq!(wrap["bias"], 2.);
        assert_eq!(outer_fit(&[], &y, false, 0.05)["paired"], 0);
    }

    #[test]
    fn native_result_requires_axis_completion() {
        let mut result = json!({});
        let line = "Roll Rate: P:0.191, I:0.191, D:0.0065";
        native_message(&mut result, "Roll", 552., line);
        assert!(result["D"].is_null());
        native_message(&mut result, "Roll", 552.61, "Roll complete");
        native_message(&mut result, "Roll", 552.62, line);
        native_message(
            &mut result,
            "Roll",
            552.63,
            "Roll Angle P:8.283, Max Accel:54778",
        );
        native_message(&mut result, "Roll", 552.64, "Pitch Rate: P:1, I:2, D:3");
        native_message(&mut result, "Roll", 567.41, "Stopped");
        assert_eq!(result["P"], 0.191);
        assert_eq!(result["D"], 0.0065);
        assert_eq!(result["angle"], 8.283);
        assert_eq!(result["stopped"], 567.41);
    }
    #[test]
    fn flat_command_reports_measured_spread_and_cutoff() {
        let sp: Vec<_> = (0..100).map(|k| (k * 10000, 0.25)).collect();
        let row = fit(&sp, &sp);
        assert_eq!(row["sigma"], 0.);
        assert_eq!(row["floor"], 1.);
        assert!(row["note"].as_str().unwrap().contains("0.000"));
    }
}
