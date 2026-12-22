//! AutoTune summaries and detail packets share a clock, not a trial identifier.
use logparse::{FileKind, LogFile};
use serde_json::{Value, json};

type Sample = (u64, f64, f64);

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
            trials[axis as usize].push(json!({"time":t as f64/1e6,"values":values}));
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
