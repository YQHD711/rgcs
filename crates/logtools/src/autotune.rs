//! AutoTune summaries and detail packets share a clock, not a trial identifier.
use logparse::{FileKind, LogFile};
use serde_json::{Value, json};

type Sample = (u64, f64, f64);

/// ArduPilot Copter / QuadPlane `TuneType` enum: the step number selects which
/// channel `Targ` (and the measured `Min` / `Max`) is expressed in.
pub(super) fn stage(step: f64) -> Option<(&'static str, &'static str)> {
    if !step.is_finite() || step.fract() != 0. {
        return None;
    }
    match step as i64 {
        0 => Some(("RATE_D_UP", "rate")),
        1 => Some(("RATE_D_DOWN", "rate")),
        2 => Some(("RATE_P_UP", "rate")),
        3 => Some(("RATE_FF_UP", "rate")),
        4 => Some(("ANGLE_P_DOWN", "angle")),
        5 => Some(("ANGLE_P_UP", "angle")),
        6 => Some(("MAX_GAINS", "other")),
        7 => Some(("TUNE_CHECK", "other")),
        8 => Some(("TUNE_COMPLETE", "other")),
        _ => None,
    }
}

pub(super) fn read(
    log: &LogFile,
    selection: Option<std::ops::RangeInclusive<u64>>,
) -> ([Vec<Value>; 3], Value, Vec<(u64, u64)>) {
    let mut trials = [vec![], vec![], vec![]];
    let mut samples = vec![];
    let mut blocks = vec![];
    if log.kind != FileKind::DataFlash {
        return (trials, Value::Null, blocks);
    }
    let id = |key| log.format_by_name(key).map(|f| f.type_id);
    let (atun, atde, msg) = (id("ATUN"), id("ATDE"), id("MSG"));
    let mut started = None;
    let mut first = None;
    let mut last = 0;
    for m in &log.messages {
        let t = m.time_us;
        if Some(m.type_id) == msg {
            let Some(line) = log.field(m, "Message").and_then(|v| v.as_str()) else {
                continue;
            };
            match line.trim() {
                "AutoTune: Started" => {
                    started.get_or_insert(t);
                }
                "AutoTune: Stopped" => {
                    if let Some(start) = started.take() {
                        blocks.push((start, t))
                    }
                }
                _ => {}
            }
            continue;
        }
        if Some(m.type_id) != atun && Some(m.type_id) != atde {
            continue;
        }
        first.get_or_insert(t);
        last = last.max(t);
        if !selection.as_ref().is_some_and(|range| range.contains(&t)) {
            continue;
        }
        let read = |field: &str| log.field(m, field)?.as_f64().filter(|v| v.is_finite());
        if Some(m.type_id) == atde {
            if let (Some(a), Some(r)) = (read("Angle"), read("Rate")) {
                samples.push((t, a, r));
            }
        } else if let Some(axis) = read("Axis")
            && [0., 1., 2.].contains(&axis)
        {
            let values = ["TuneStep", "Targ", "Min", "Max", "RP", "RD", "SP"].map(read);
            let mut trial = json!({"time":t as f64/1e6,"values":values});
            if let Some((name, kind)) = values[0].and_then(stage) {
                trial["stage"] = json!(name);
                trial["kind"] = json!(kind);
            }
            trials[axis as usize].push(trial);
        }
    }
    if let Some(t) = started {
        blocks.push((t, u64::MAX))
    }
    // With missing session markers, conservatively exclude the whole trial sequence.
    if let Some(t) = first
        && (!blocks.iter().any(|&(a, b)| a <= t && t <= b)
            || !blocks.iter().any(|&(a, b)| a <= last && last <= b))
    {
        blocks.push((t.saturating_sub(2_000_000), last.saturating_add(2_000_000)));
    }
    blocks.sort_unstable();
    let stats = pair(&mut trials, &mut samples);
    (trials, stats, blocks)
}

fn pair(trials: &mut [Vec<Value>; 3], samples: &mut [Sample]) -> Value {
    samples.sort_by_key(|s| s.0);
    let mut summaries = trials.iter_mut().flatten().collect::<Vec<_>>();
    let time = |v: &Value| (v["time"].as_f64().unwrap() * 1e6).round() as u64;
    summaries.sort_by_key(|v| time(v));
    let mut next = 0;
    let mut unmatched = 0;
    let mut total = 0;
    for part in samples.chunk_by(|a, b| b.0 - a.0 <= 50_000) {
        total += 1;
        let start = part[0].0;
        let end = part.last().unwrap().0;
        while next < summaries.len() && time(summaries[next]) < end {
            next += 1;
        }
        if next == summaries.len() || time(summaries[next]) - end > 20_000 {
            unmatched += 1;
            continue;
        }
        let stride = part.len().div_ceil(64);
        let trace = part
            .iter()
            .enumerate()
            .filter(|(i, _)| i % stride == 0 || i + 1 == part.len())
            .map(|(_, s)| [(s.0 - start) as f64 / 1000., s.1, s.2])
            .collect::<Vec<_>>();
        let peak = part.iter().max_by(|a, b| a.2.total_cmp(&b.2)).unwrap();
        summaries[next]["detail"] = json!({"start":start as f64/1e6,"count":part.len(),"duration":(end-start) as f64/1000.,
            "ratePeak":peak.2,"peakMs":(peak.0-start) as f64/1000.,"anglePeak":part.iter().map(|s|s.1).fold(f64::NEG_INFINITY,f64::max),"trace":trace});
        let summary = &mut summaries[next];
        let peak = match summary["kind"].as_str() {
            Some("rate") => summary["detail"]["ratePeak"].as_f64(),
            Some("angle") => summary["detail"]["anglePeak"].as_f64(),
            _ => None,
        };
        if let (Some(peak), Some(targ)) = (peak, summary["values"][1].as_f64())
            && targ.abs() > 0.
        {
            summary["detail"]["responsePeak"] = json!(peak);
            summary["detail"]["targetPct"] = json!(100. * peak.abs() / targ.abs());
        }
        next += 1;
    }
    json!({"total":total,"unmatched":unmatched,"samples":samples.len()})
}

pub(super) fn clean(mut start: u64, end: u64, blocks: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut ranges = vec![];
    for &(a, b) in blocks {
        if a > end {
            break;
        }
        if b < start {
            continue;
        }
        if a > start {
            ranges.push((start, a - 1));
        }
        if b >= end {
            return ranges;
        }
        start = b + 1;
    }
    if start <= end {
        ranges.push((start, end));
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tune_step_selects_the_target_channel() {
        assert_eq!(stage(0.), Some(("RATE_D_UP", "rate")));
        assert_eq!(stage(2.), Some(("RATE_P_UP", "rate")));
        assert_eq!(stage(4.), Some(("ANGLE_P_DOWN", "angle")));
        assert_eq!(stage(5.), Some(("ANGLE_P_UP", "angle")));
        assert_eq!(stage(7.), Some(("TUNE_CHECK", "other")));
        assert_eq!(stage(9.), None);
        assert_eq!(stage(1.5), None);
        let mut samples = vec![(1000, 1., 2.), (3500, 2., 4.)];
        let mut trials = [
            vec![
                json!({"time":0.004,"values":[5.,14.,12.,13.,0.1,0.2,4.5],"kind":"angle","stage":"ANGLE_P_UP"}),
            ],
            vec![
                json!({"time":0.004,"values":[0.,130.,120.,130.,0.1,0.2,4.5],"kind":"rate","stage":"RATE_D_UP"}),
            ],
            vec![],
        ];
        pair(&mut trials, &mut samples);
        let angle = trials[0][0]["detail"]["targetPct"].as_f64().unwrap();
        assert!((angle - 200. / 14.).abs() < 1e-9);
        assert_eq!(trials[0][0]["detail"]["responsePeak"], 2.);
        assert!(trials[1][0]["detail"].is_null());
    }
    #[test]
    fn match_only_immediately_preceding_burst_once() {
        let mut samples = vec![
            (1000, 1., 2.),
            (3500, 2., 4.),
            (102000, 3., 6.),
            (104500, 4., 8.),
        ];
        let mut trials = [
            vec![json!({"time":0.106}), json!({"time":0.107})],
            vec![json!({"time":0.300})],
            vec![],
        ];
        let stats = pair(&mut trials, &mut samples);
        assert_eq!(stats["unmatched"], 1);
        assert_eq!(stats["samples"], 4);
        assert_eq!(trials[0][0]["detail"]["count"], 2);
        assert_eq!(trials[0][0]["detail"]["ratePeak"], 8.);
        assert_eq!(trials[0][0]["detail"]["peakMs"], 2.5);
        assert_eq!(trials[0][0]["detail"]["anglePeak"], 4.);
        assert_eq!(trials[0][0]["detail"]["duration"], 2.5);
        assert_eq!(trials[0][0]["detail"]["trace"][1][0], 2.5);
        assert!(trials[0][1]["detail"].is_null());
        assert!(trials[1][0]["detail"].is_null());
    }
    #[test]
    fn windows_cannot_span_autotune() {
        let spans = clean(0, 50, &[(10, 20), (18, 25), (40, 60)]);
        assert_eq!(spans, vec![(0, 9), (26, 39)]);
        assert!(clean(12, 15, &[(10, 20)]).is_empty());
        assert_eq!(clean(10, 30, &[]), vec![(10, 30)]);
    }
}
