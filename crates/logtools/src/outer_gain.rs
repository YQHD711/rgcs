//! Outer-loop P sensitivity on recorded commands. Never change I/D or fit to validation data.
use logparse::{FileKind, LogFile};
use serde_json::{Value, json};

type Scores = Vec<Option<f64>>;
const STEPS: [f64; 2] = [-0.10, 0.10];

// 经验法只试 ±10%。模型寻优在同样的约束下搜索 −50%…+100%（5% 步距）的 P 候选。
fn steps_for(optimize: bool) -> Vec<f64> {
    if !optimize {
        return STEPS.to_vec();
    }
    (-10..=20)
        .filter(|i| *i != 0)
        .map(|i| i as f64 * 0.05)
        .collect()
}

// [seconds, target, measured, downstream command]. Fit dy/dt = b*u(t-delay) + c.
fn evaluate(data: &[[f64; 4]], p: f64, floor: f64, steps: &[f64]) -> Result<(f64, Scores), String> {
    let n = data.len();
    if n < 100 || data[n - 1][0] - data[0][0] < 8. {
        return Err(i18n::tr!(
            "be.lt_filter.outer_gain.insufficient_segment",
            "n" => n,
            "seconds" => format!(
                "{:.2}",
                data.last()
                    .zip(data.first())
                    .map_or(0., |(b, a)| b[0] - a[0])
            )
        ));
    }
    let dt = (data[n - 1][0] - data[0][0]) / (n - 1) as f64;
    let cut = n * 7 / 10;
    let maxlag = ((0.3 / dt).floor() as usize).min(cut / 4);
    let derivative = |i: usize| (data[i + 1][2] - data[i][2]) / (data[i + 1][0] - data[i][0]);
    let count = (cut - 1 - maxlag) as f64;
    let mut best = None;
    let mut loss = f64::INFINITY;
    for lag in 0..=maxlag {
        let (mut x, mut y, mut xx, mut xy) = (0., 0., 0., 0.);
        for i in maxlag..cut - 1 {
            let u = data[i - lag][3];
            let d = derivative(i);
            x += u;
            y += d;
            xx += u * u;
            xy += u * d;
        }
        let var = xx - x * x / count;
        if var <= 1e-9 {
            continue;
        }
        let b = (xy - x * y / count) / var;
        if !(0.15..=2.).contains(&b) {
            continue;
        }
        let c = (y - b * x) / count;
        let err = (maxlag..cut - 1)
            .map(|i| (derivative(i) - b * data[i - lag][3] - c).powi(2))
            .sum::<f64>();
        if err < loss {
            best = Some((lag, b, c));
            loss = err;
        }
    }
    let (lag, b, c) = best
        .ok_or_else(|| i18n::tr!("be.lt_filter.outer_gain.unstable_command_response_relation"))?;
    let test = cut + lag..n - 1;
    let avg = test.clone().map(derivative).sum::<f64>() / test.len() as f64;
    let var = test
        .clone()
        .map(|i| (derivative(i) - avg).powi(2))
        .sum::<f64>();
    let residual = test
        .clone()
        .map(|i| (derivative(i) - b * data[i - lag][3] - c).powi(2))
        .sum::<f64>();
    if var <= 1e-9 {
        return Err(i18n::tr!(
            "be.lt_filter.outer_gain.validation_variance_too_small",
            "var" => format!("{var:.2e}")
        ));
    }
    if residual > 0.2 * var {
        return Err(i18n::tr!(
            "be.lt_filter.outer_gain.validation_r2_below_threshold",
            "r_squared" => format!("{:.4}", 1. - residual / var)
        ));
    }
    for (label, part) in [
        (
            i18n::tr!("be.lt_filter.common.training_segment"),
            &data[..cut],
        ),
        (
            i18n::tr!("be.lt_filter.common.validation_segment"),
            &data[cut..],
        ),
    ] {
        let mean = part.iter().map(|v| v[1]).sum::<f64>() / part.len() as f64;
        let sigma =
            (part.iter().map(|v| (v[1] - mean).powi(2)).sum::<f64>() / part.len() as f64).sqrt();
        if sigma < floor {
            return Err(i18n::tr!(
                "be.lt_filter.outer_gain.target_sigma_below_floor",
                "label" => label,
                "sigma" => format!("{sigma:.4}"),
                "floor" => floor,
                "unit" => if floor == 0.5 {
                    "°"
                } else if floor == 0.05 {
                    "m/s"
                } else {
                    "m"
                }
            ));
        }
    }
    let scores = steps
        .iter()
        .map(|&step| {
            let gain = p * (1. + step);
            if gain * b * dt * (lag + 1) as f64 >= 0.8 {
                return None;
            }
            // Replay deviations from the logged trajectory, keeping other commands fixed.
            let mut delta = vec![0.; n - cut];
            let (mut base, mut trial, mut peak, mut new_peak, mut power, mut new_power) =
                (0., 0., 0_f64, 0_f64, 0., 0.);
            for i in test.clone() {
                let j = i - lag;
                let u = data[j][3];
                let du = (gain - p) * (data[j][1] - data[j][2]) - gain * delta[j - cut];
                let h = data[i + 1][0] - data[i][0];
                delta[i + 1 - cut] = delta[i - cut] + h * b * du;
                let e = data[i + 1][1] - data[i + 1][2];
                let predicted = e - delta[i + 1 - cut];
                base += e * e * h;
                trial += predicted * predicted * h;
                peak = peak.max(e.abs());
                new_peak = new_peak.max(predicted.abs());
                power += u * u * h;
                new_power += (u + du).powi(2) * h;
            }
            let improvement = 1. - (trial / base).sqrt();
            (base > 1e-9 && improvement >= 0.02 && new_peak <= peak && new_power <= power * 1.21)
                .then_some(improvement)
        })
        .collect::<Vec<_>>();
    Ok((1. - residual / var, scores))
}

fn choose(scores: &[Scores]) -> Option<usize> {
    let n = scores.iter().map(Vec::len).min().unwrap_or(0);
    (0..n)
        .filter(|&i| scores.iter().all(|s| s[i].is_some()))
        .max_by(|&a, &b| {
            let total = |i: usize| scores.iter().filter_map(|s| s[i]).sum::<f64>();
            total(a).total_cmp(&total(b))
        })
}

fn params(log: &LogFile, layer: &str, j: usize) -> Vec<String> {
    let px = log.kind == FileKind::Ulog;
    if layer == "angle" {
        let name = if px {
            ["MC_ROLL_P", "MC_PITCH_P", "MC_YAW_P"][j]
        } else {
            ["ATC_ANG_RLL_P", "ATC_ANG_PIT_P", "ATC_ANG_YAW_P"][j]
        };
        return vec![name.into()];
    }
    let z = j == 2;
    let vel = layer == "velocity";
    let mut base = if px {
        if z { "MPC_Z" } else { "MPC_XY" }.to_owned()
    } else {
        if z { "PSC_D" } else { "PSC_NE" }.to_owned()
    };
    if vel {
        base.push_str("_VEL")
    } else if !px {
        base.push_str("_POS")
    }
    if !px && !log.params.iter().any(|(k, _)| *k == format!("{base}_P")) {
        let old = format!(
            "PSC_{}{}",
            if vel { "VEL" } else { "POS" },
            if z { "Z" } else { "XY" }
        );
        if log.params.iter().any(|(k, _)| *k == format!("{old}_P")) {
            base = old;
        }
    }
    let suffix = if px && vel { "_ACC" } else { "" };
    let terms: &[&str] = if !vel {
        &["P"]
    } else if z && !px {
        &["P", "I"]
    } else {
        &["P", "I", "D"]
    };
    terms
        .iter()
        .map(|term| format!("{base}_{term}{suffix}"))
        .collect()
}

fn command(log: &LogFile, layer: &str, j: usize) -> Vec<(u64, f64)> {
    let angle = layer == "angle";
    let mut raw = if log.kind == FileKind::Ulog {
        match layer {
            "angle" => log.series("vehicle_rates_setpoint", ["roll", "pitch", "yaw"][j]),
            "velocity" => log.series(
                "vehicle_local_position_setpoint",
                &format!("acceleration[{j}]"),
            ),
            _ => log.series("vehicle_local_position_setpoint", ["vx", "vy", "vz"][j]),
        }
    } else if angle {
        log.series("RATE", ["RDes", "PDes", "YDes"][j])
    } else {
        let dir = ["N", "E", "D"][j];
        log.series(
            &format!("PSC{dir}"),
            &format!("T{}{dir}", if layer == "velocity" { "A" } else { "V" }),
        )
    };
    if angle && log.kind == FileKind::Ulog {
        for (_, v) in &mut raw {
            *v = v.to_degrees();
        }
    }
    raw.sort_by_key(|r| r.0);
    raw
}

// Rank by command activity only. Never choose a segment by validation score.
fn motion_window(data: &[[f64; 4]], dt: f64) -> &[[f64; 4]] {
    let size = (20. / dt).round().max(100.) as usize;
    if data.len() <= size {
        return data;
    }
    let variance = |part: &[[f64; 4]]| {
        let avg = part.iter().map(|v| v[1]).sum::<f64>() / part.len() as f64;
        part.iter().map(|v| (v[1] - avg).powi(2)).sum::<f64>() / part.len() as f64
    };
    let activity = |part: &[[f64; 4]]| {
        let cut = part.len() * 7 / 10;
        variance(&part[..cut]).min(variance(&part[cut..]))
    };
    let mut best = data;
    let mut score = activity(data);
    for start in (0..=data.len() - size)
        .step_by(size / 4)
        .chain(std::iter::once(data.len() - size))
    {
        let window = &data[start..start + size];
        let energy = activity(window);
        if energy > score {
            best = window;
            score = energy;
        }
    }
    best
}

fn score(
    log: &LogFile,
    layer: &str,
    j: usize,
    pairs: &[[f64; 3]],
    p: f64,
    window: &mut Value,
    steps: &[f64],
) -> Result<(f64, Scores), String> {
    let raw = command(log, layer, j);
    if raw.is_empty() {
        return Err(i18n::tr!(
            "be.lt_filter.outer_gain.missing_downstream_command"
        ));
    }
    let mut gaps = pairs
        .windows(2)
        .map(|w| w[1][0] - w[0][0])
        .filter(|v| *v > 0.)
        .collect::<Vec<_>>();
    gaps.sort_by(f64::total_cmp);
    let dt = *gaps
        .get(gaps.len() / 2)
        .ok_or_else(|| i18n::tr!("be.lt_filter.common.missing_paired_data"))?;
    if dt > 0.11 {
        return Err(i18n::tr!(
            "be.lt_filter.outer_gain.sample_rate_below_about_10hz"
        ));
    }
    let mut points: Vec<[f64; 4]> = vec![];
    let mut best = vec![];
    let mut k = 0;
    for &[t, x, y] in pairs {
        let us = (t * 1e6).round() as u64;
        while k < raw.len() && raw[k].0 <= us {
            k += 1;
        }
        let valid = k > 0 && raw[k - 1].1.is_finite() && (us - raw[k - 1].0) as f64 <= 1.5e6 * dt;
        if !valid
            || points
                .last()
                .is_some_and(|v| !(0.5 * dt..=1.6 * dt).contains(&(t - v[0])))
        {
            if points.len() > best.len() {
                std::mem::swap(&mut points, &mut best);
            }
            points.clear();
        }
        if valid {
            points.push([t, x, y, raw[k - 1].1]);
        }
    }
    if points.len() > best.len() {
        best = points;
    }
    let best = motion_window(&best, dt);
    if let (Some(first), Some(last)) = (best.first(), best.last()) {
        *window = json!([first[0], last[0]]);
    }
    if layer == "angle" && best.iter().any(|v| (v[1] - v[2]).abs() > 25.) {
        return Err(i18n::tr!(
            "be.lt_filter.outer_gain.attitude_error_exceeds_small_angle_range"
        ));
    }
    evaluate(
        best,
        p,
        match layer {
            "angle" => 0.5,
            "velocity" => 0.05,
            _ => 0.1,
        },
        steps,
    )
}

pub fn attach(
    log: &LogFile,
    layer: &str,
    rows: &mut [Value],
    paired: &[Vec<[f64; 3]>],
    tuning: bool,
    optimize: bool,
) {
    let steps = steps_for(optimize);
    for j in 0..3 {
        let keys = params(log, layer, j);
        let mut changed = false;
        let items = keys
            .iter()
            .map(|key| {
                let value = log
                    .params
                    .iter()
                    .find(|(n, _)| n == key)
                    .map(|v| v.1)
                    .filter(|v| v.is_finite());
                changed |= log
                    .param_history
                    .iter()
                    .any(|r| r.name == *key && Some(r.value) != value)
                    || log
                        .params
                        .iter()
                        .any(|(n, v)| n == key && Some(*v) != value);
                json!({"name":key,"before":value,"value":value})
            })
            .collect::<Vec<_>>();
        let mut out =
            json!({"items":items, "method": if optimize { "model" } else { "empirical" }});
        if optimize {
            out["search"] = json!({"min_pct": steps[0] * 100., "max_pct": steps[steps.len() - 1] * 100., "step_pct": 5.});
        }
        let p = items[0]["before"].as_f64().unwrap_or(0.);
        let result = if tuning {
            Err(i18n::tr!(
                "be.lt_filter.outer_gain.selection_contains_autotune"
            ))
        } else if changed {
            Err(i18n::tr!("be.lt_filter.outer_gain.gain_changed_in_log"))
        } else if p <= 0.
            || items
                .iter()
                .any(|r| r["before"].as_f64().is_none_or(|v| v < 0.))
        {
            Err(i18n::tr!("be.lt_filter.outer_gain.missing_or_invalid_gain"))
        } else if rows[j]["source"]
            .as_str()
            .is_some_and(|x| x.starts_with("trajectory_setpoint"))
        {
            Err(i18n::tr!(
                "be.lt_filter.outer_gain.only_trajectory_setpoint"
            ))
        } else if rows[j]["slope"].is_null() {
            Err(rows[j]["note"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| i18n::tr!("be.lt_filter.common.missing_paired_data")))
        } else {
            score(log, layer, j, &paired[j], p, &mut out["window"], &steps)
        };
        match result {
            Ok((r2, scores)) => {
                out["r2"] = json!(r2);
                out["scores"] = json!(scores);
            }
            Err(reason) => out["reason"] = json!(reason),
        }
        rows[j]["gain"] = out;
    }
    let groups: &[&[usize]] = if layer == "angle" {
        &[&[0], &[1], &[2]]
    } else {
        &[&[0, 1], &[2]]
    };
    for group in groups {
        let mut steps = steps_for(optimize);
        let mut scores = group
            .iter()
            .map(|&j| {
                rows[j]["gain"]["scores"]
                    .as_array()
                    .map(|a| a.iter().map(|v| v.as_f64()).collect::<Vec<_>>())
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>();
        let mut choice = choose(&scores);
        // 模型寻优：粗扫选出可行峰后，用同一门槛对共同步长做逐级局部加密。
        // 多轴共享同一个 P 时，按组内各轴改善之和选同一个步长。
        if optimize && choice.is_some() {
            for _ in 0..4 {
                let k = choice.unwrap();
                let lo = steps[k.saturating_sub(1)];
                let hi = steps[(k + 1).min(steps.len() - 1)];
                let mut sub = Vec::with_capacity(42);
                for i in 0..=40 {
                    sub.push(lo + (hi - lo) * i as f64 / 40.);
                }
                sub.push(steps[k]);
                sub.sort_by(f64::total_cmp);
                sub.dedup();
                let mut next = Vec::new();
                for &j in *group {
                    let p = rows[j]["gain"]["items"][0]["before"].as_f64().unwrap_or(0.);
                    let mut window = Value::Null;
                    match score(log, layer, j, &paired[j], p, &mut window, &sub) {
                        Ok((_, s)) => next.push(s),
                        Err(_) => next.push(vec![None; sub.len()]),
                    }
                }
                match choose(&next) {
                    Some(next_choice) => {
                        steps = sub;
                        scores = next;
                        choice = Some(next_choice);
                    }
                    None => break,
                }
            }
        }
        for (pos, &j) in group.iter().enumerate() {
            let gain = &mut rows[j]["gain"];
            if let Some(k) = choice {
                gain["items"][0]["value"] =
                    json!(gain["items"][0]["before"].as_f64().unwrap() * (1. + steps[k]));
                gain["step"] = json!(steps[k] * 100.);
                gain["improvement"] = json!(scores[pos][k]);
                if optimize {
                    let width = (steps[1] - steps[0]) * 100.;
                    gain["search"]["resolved_step_pct"] = json!(width);
                }
            } else if gain["reason"].is_null() {
                gain["reason"] = json!(if group.len() == 2 {
                    i18n::tr!("be.lt_filter.outer_gain.no_candidate_passes_both_ne_axes")
                } else {
                    i18n::tr!("be.lt_filter.outer_gain.no_candidate_meets_constraints")
                });
            }
            gain.as_object_mut().unwrap().remove("scores");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replay_uses_frozen_response_and_rejects_changed_plant() {
        let mut y = 0.;
        let mut data = vec![];
        for k in 0..600 {
            let t = k as f64 * 0.05;
            let x = (t * 1.3).sin();
            let u = 2. * (x - y);
            data.push([t, x, y, u]);
            y += 0.05 * u;
        }
        let scores = evaluate(&data, 2., 0.1, &STEPS).unwrap();
        assert!(scores.0 > 0.99);
        assert!(scores.1[1].is_some());
        for sample in &mut data[420..] {
            sample[3] *= -1.;
        }
        assert!(evaluate(&data, 2., 0.1, &STEPS).is_err());
        assert!(evaluate(&data[..10], 2., 0.1, &STEPS).is_err());
    }

    #[test]
    fn shared_step_needs_both_axes() {
        assert_eq!(
            choose(&[vec![None, Some(0.06)], vec![Some(0.03), None]]),
            None
        );
        assert_eq!(
            choose(&[vec![None, Some(0.06)], vec![None, Some(0.04)]]),
            Some(1)
        );
    }

    #[test]
    fn records_original_without_fabricating_recommendation() {
        let mut log = LogFile::default();
        log.params.push(("PSC_POSXY_P".into(), 1.25));
        let mut rows = [json!({}), json!({}), json!({})];
        attach(
            &log,
            "position",
            &mut rows,
            &[vec![], vec![], vec![]],
            true,
            false,
        );
        for r in &rows[..2] {
            assert_eq!(r["gain"]["items"][0]["name"], "PSC_POSXY_P");
            assert_eq!(r["gain"]["items"][0]["before"], 1.25);
            assert!(r["gain"]["step"].is_null());
        }
        assert!(rows[2]["gain"]["items"][0]["before"].is_null());
        log.kind = FileKind::Ulog;
        assert_eq!(
            params(&log, "velocity", 2),
            ["MPC_Z_VEL_P_ACC", "MPC_Z_VEL_I_ACC", "MPC_Z_VEL_D_ACC"]
        );
    }

    #[test]
    fn model_search_is_a_superset_of_the_empirical_steps() {
        assert_eq!(steps_for(false), vec![-0.10, 0.10]);
        let m = steps_for(true);
        assert_eq!(m.len(), 30);
        assert!(m.contains(&-0.10) && m.contains(&0.10));
        assert_eq!(m[0], -0.5);
        assert_eq!(*m.last().unwrap(), 1.0);
        assert!(!m.contains(&0.0));
    }

    #[test]
    fn select_motion_instead_of_parked_tail() {
        let mut data = vec![];
        for i in 0..1200 {
            let t = i as f64 / 20.;
            data.push([t, if t < 20. { t.sin() } else { 0. }, 0., 0.]);
        }
        let w = motion_window(&data, 0.05);
        assert!(w.last().unwrap()[0] < 25.);
        let end = w.last().unwrap()[0];
        for v in &mut data {
            v[2] = v[0].cos();
        }
        assert_eq!(motion_window(&data, 0.05).last().unwrap()[0], end);
    }
}
