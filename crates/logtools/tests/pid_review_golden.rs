//! PIDReview 黄金对标测试：真实 WebTools PIDReview（上游 6a1e594）在 Edge 无头里跑出的结果。
//!
//! 夹具目录：tests/fixtures/pid_review/（只放 golden 与参考输出；真实日志集中到共享夹具）
//!   - golden_apm_2026-08-03.json   60 MB 真实 Copter 日志（>8MB 未入库；按 hash/大小校验，缺失时跳过）
//!   - golden_apm_copter.json       apm-copter.bin（3.6 MB，唯一真源 tests/fixtures/_shared/logs/apm-copter.bin）
//!   - golden_sample_plane.json     sample.bin（3.9 MB，Plane，唯一真源 tests/fixtures/_shared/logs/sample.bin）
//!     共享日志的来源/大小/SHA-256 见 tests/fixtures/_shared/logs/README.md；golden 里的
//!     `log.fixture` 仍保留历史相对路径（`logs/...`），测试经 `golden_log_path()` 映射到共享目录。
//!
//! 参考来源、提交、算法与容差见 golden 的 meta 字段与 src/pid_review.rs 头注释。
//! 说明：参考页面只画图不导出；FFT 均值数组由参考页 run_batch_fft 的原始逐窗谱按 redraw() 的
//! 平均公式复算（与页面显示同一公式/同一窗口范围）；阶跃均值/统计直接读参考页 last_step_stats
//! 与 step_plot，是对照值。60MB 日志上 WebTools 的阶跃估计在 512 窗下因 25 Hz 正则化超出
//! Nyquist 而退化（见 warnings），黄金仍按真实参考值（unreliable/近 0）断言；正常量纲的
//! 阶跃指标在 case D（fft_window=128，time 380–420 s，RATE_Y）上对照：final≈0.6876、
//! rise≈0.1998 s、peak≈0.7260、overshoot≈5.57%、settling≈0.3516 s。
//! 合成信号/公式单测见 src/pid_review.rs 的 #[cfg(test)]。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use logtools::{Ctl, pid_review};
use serde_json::{Value, json};

mod common;

const PARAM_KEYS: [&str; 12] = [
    "KP",
    "KI",
    "KD",
    "FF",
    "D_FF",
    "I_max",
    "Target_filter",
    "Notch_target",
    "Error_filter",
    "Notch_error",
    "D_filter",
    "Slew_max",
];

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pid_review")
}

/// 把 golden 中的历史夹具相对路径（如 `logs/sample.bin`）映射到共享日志目录。
fn golden_log_path(g: &Value) -> PathBuf {
    let rel = g["log"]["fixture"].as_str().expect("golden log.fixture");
    let name = rel.strip_prefix("logs/").unwrap_or(rel);
    common::shared_log(name)
}

fn workspace_log(rel_hint: &str) -> PathBuf {
    // golden 的 path_hint 相对仓库工作区根（例如 "data/logs/2026-08-03 14-05-28.bin"）
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel_hint)
}

fn downsample_indices(n: usize, max_points: usize) -> Vec<usize> {
    if n == 0 {
        return vec![];
    }
    if n <= max_points {
        return (0..n).collect();
    }
    let stride = ((n - 1) as f64 / (max_points - 1) as f64).ceil().max(1.0) as usize;
    let mut v: Vec<usize> = (0..n).step_by(stride).collect();
    if *v.last().unwrap() != n - 1 {
        v.push(n - 1);
    }
    v
}

fn close(got: &Value, exp: &Value, atol: f64, rtol: f64, ctx: &str) {
    match exp {
        Value::Null => assert!(got.is_null(), "{ctx}: expected null, got {got}"),
        Value::Number(n) => {
            let e = n.as_f64().unwrap();
            let g = got
                .as_f64()
                .unwrap_or_else(|| panic!("{ctx}: expected number {e}, got {got}"));
            assert!(
                (g - e).abs() <= atol + rtol * e.abs(),
                "{ctx}: got {g}, expected {e} (atol={atol}, rtol={rtol})"
            );
        }
        _ => panic!("{ctx}: unsupported expected JSON {exp}"),
    }
}

fn canonical(axis_id: &str) -> &'static str {
    match axis_id {
        "RATE_R" | "PIDR" | "PIQR" => "roll",
        "RATE_P" | "PIDP" | "PIQP" => "pitch",
        "RATE_Y" | "PIDY" | "PIQY" => "yaw",
        "PIDS" => "steer",
        "PIDA" => "speed",
        other => panic!("unknown axis id {other}"),
    }
}

fn test_params(case: &Value, axis_id: &str) -> Value {
    let p = &case["params"];
    let mut params = json!({
        "axis": canonical(axis_id),
        "source": if axis_id.starts_with("RATE") { "rate" } else { "pid" },
        "fft_window": p["fft_window"],
    });
    if let Some(v) = p.get("time_start_s").and_then(|v| v.as_f64()) {
        params["time_start_s"] = json!(v);
    }
    if let Some(v) = p.get("time_end_s").and_then(|v| v.as_f64()) {
        params["time_end_s"] = json!(v);
    }
    params
}

fn run_with(log: &logparse::LogFile, params: &Value) -> Value {
    let cancel = AtomicBool::new(false);
    let mut prog = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut prog);
    pid_review::run(log, params, &mut ctl).unwrap_or_else(|e| panic!("pid_review run failed: {e}"))
}

fn run_axis(log: &logparse::LogFile, case: &Value, axis_id: &str) -> Value {
    let params = test_params(case, axis_id);
    run_with(log, &params)
}

fn golden_key_to_channel(k: &str) -> &'static str {
    match k {
        "Tar" => "target",
        "Act" => "response",
        "Out" => "output",
        "Err" => "error",
        "P" => "p",
        "I" => "i",
        "D" => "d",
        "FF" => "ff",
        "DFF" => "dff",
        other => panic!("unknown golden key {other}"),
    }
}

fn compare_segments(got: &Value, golden_axis: &Value, ctx: &str) {
    let gp = golden_axis["param_sets"].as_array().unwrap();
    let gs = got["segments"]
        .as_array()
        .unwrap_or_else(|| panic!("{ctx}: segments missing"));
    assert_eq!(gs.len(), gp.len(), "{ctx}: segment count");
    for (i, g) in gp.iter().enumerate() {
        let s = &gs[i];
        close(
            &s["start_s"],
            &g["start_time"],
            1e-9,
            0.0,
            &format!("{ctx} seg{i} start"),
        );
        close(
            &s["end_s"],
            &g["end_time"],
            1e-9,
            0.0,
            &format!("{ctx} seg{i} end"),
        );
        for k in PARAM_KEYS {
            let gv = g.get(k).cloned().unwrap_or(Value::Null);
            close(
                &s["params"][k],
                &gv,
                1e-12,
                1e-12,
                &format!("{ctx} seg{i} param {k}"),
            );
        }
        assert!(s["param_names"].is_object());
    }
}

fn compare_frequency(got: &Value, golden_axis: &Value, ctx: &str) {
    let gf = &got["frequency"];
    assert!(gf["available"].is_boolean(), "{ctx}: frequency.available");
    let segs = gf["segments"].as_array().unwrap();
    let gtests = golden_axis["tests"].as_array().unwrap();
    let mut compared = 0usize;
    for gt in gtests {
        let fft = gt.get("fft").filter(|v| !v.is_null());
        let selected = fft.and_then(|f| f.get("selected")).filter(|v| !v.is_null());
        let Some(sel) = selected else {
            assert!(
                !segs.iter().any(|s| s["segment"] == gt["index"]),
                "{ctx}: unexpected FFT segment {} (golden has none)",
                gt["index"]
            );
            continue;
        };
        let seg_idx = gt["index"].as_u64().unwrap();
        let seg = segs
            .iter()
            .find(|s| s["segment"].as_u64() == Some(seg_idx))
            .unwrap_or_else(|| panic!("{ctx}: missing FFT segment {seg_idx}"));
        assert_eq!(
            seg["window_count"].as_u64().unwrap(),
            sel["window_count"].as_u64().unwrap(),
            "{ctx} seg{seg_idx} window_count"
        );
        let bins = fft.unwrap()["frequency_bins"].as_array().unwrap();
        let rl = bins.len();
        let idx = downsample_indices(rl, 2000);
        let freq = gf["freq_hz"].as_array().unwrap();
        assert_eq!(freq.len(), idx.len(), "{ctx}: freq_hz downsampled len");
        for (i, &b) in idx.iter().enumerate() {
            close(
                &freq[i],
                &bins[b],
                1e-9,
                1e-9,
                &format!("{ctx} seg{seg_idx} freq[{i}]"),
            );
        }
        for (gkey, gvals) in sel["keys"].as_object().unwrap() {
            let ch = golden_key_to_channel(gkey);
            let ours = &seg["keys"][ch];
            assert!(
                ours.is_object(),
                "{ctx} seg{seg_idx}: missing key channel {ch} ({gkey})"
            );
            let gdb = gvals["amplitude_db"].as_array().unwrap();
            let odb = ours["amplitude_db"].as_array().unwrap();
            assert_eq!(odb.len(), idx.len());
            for (i, &b) in idx.iter().enumerate() {
                close(
                    &odb[i],
                    &gdb[b],
                    0.002,
                    0.0,
                    &format!("{ctx} seg{seg_idx} {ch} amp_db[{i}]"),
                );
            }
            let olin = ours["amplitude"].as_array().unwrap();
            for (i, &b) in idx.iter().enumerate() {
                if let Some(db) = gdb[b].as_f64() {
                    let exp = 10f64.powf(db / 20.0);
                    close(
                        &olin[i],
                        &json!(exp),
                        1e-7,
                        1e-7,
                        &format!("{ctx} seg{seg_idx} {ch} linear[{i}]"),
                    );
                } else {
                    // 参考 dB 为 null（幅值 0 / -Infinity）；线性幅值应为 0（或 null）
                    let ok = olin[i].is_null() || olin[i].as_f64() == Some(0.0);
                    assert!(
                        ok,
                        "{ctx} seg{seg_idx} {ch} linear[{i}] expected 0/null, got {}",
                        olin[i]
                    );
                }
            }
            if let Some(gpsd) = gvals.get("psd_db").and_then(|v| v.as_array()) {
                let opsd = ours["psd_db"].as_array().unwrap();
                assert_eq!(opsd.len(), idx.len());
                for (i, &b) in idx.iter().enumerate() {
                    close(
                        &opsd[i],
                        &gpsd[b],
                        0.002,
                        0.0,
                        &format!("{ctx} seg{seg_idx} {ch} psd_db[{i}]"),
                    );
                }
            }
        }
        // RGCS 扩展：H1 频响数组长度与抽稀一致、无 NaN（JSON 合法）
        let tr = &seg["transfer"];
        for k in ["magnitude", "magnitude_db", "phase_deg", "coherence"] {
            assert_eq!(
                tr[k].as_array().unwrap().len(),
                idx.len(),
                "{ctx}: transfer.{k} len"
            );
        }
        compared += 1;
    }
    if compared > 0 {
        assert!(
            gf["available"].as_bool().unwrap(),
            "{ctx}: frequency.available should be true"
        );
        assert_eq!(
            gf["fft_window"].as_u64().unwrap() as usize,
            golden_axis["tests"][0]["fft"]["window_size"]
                .as_u64()
                .unwrap() as usize,
            "{ctx}: fft_window"
        );
    }
}

fn compare_step(got: &Value, golden_axis: &Value, ctx: &str) {
    let step = &got["step_response"];
    let gstep = &golden_axis["step"];
    let gstats = &gstep["stats"];
    let gtime = gstep["mean_time"].as_array().unwrap();
    let gresp = gstep["mean_response"].as_array().unwrap();
    let tests = step["tests"].as_array().unwrap();
    assert_eq!(
        tests.len(),
        golden_axis["param_sets"].as_array().unwrap().len(),
        "{ctx}: step tests count"
    );
    let t0 = &tests[0];
    if gtime.is_empty() {
        assert_eq!(
            t0["estimate_count"].as_u64().unwrap(),
            0,
            "{ctx}: expected no step estimates"
        );
        assert!(gstep["stats"].is_null());
        assert!(
            step["stats"].is_null(),
            "{ctx}: primary stats should be null"
        );
    } else {
        let ot = t0["time_s"].as_array().unwrap();
        let or = t0["response"].as_array().unwrap();
        assert_eq!(ot.len(), gtime.len(), "{ctx}: step time len");
        assert_eq!(or.len(), gresp.len(), "{ctx}: step response len");
        for i in 0..gtime.len() {
            close(
                &ot[i],
                &gtime[i],
                1e-9,
                1e-12,
                &format!("{ctx} step time[{i}]"),
            );
            close(
                &or[i],
                &gresp[i],
                1e-7,
                1e-6,
                &format!("{ctx} step resp[{i}]"),
            );
        }
        assert!(t0["estimate_count"].as_u64().unwrap() > 0);
    }
    if gstats.is_null() {
        assert!(
            t0["stats"].is_null(),
            "{ctx}: expected step stats null, got {}",
            t0["stats"]
        );
        assert!(step["stats"].is_null());
        return;
    }
    let ost = &t0["stats"];
    assert!(ost.is_object(), "{ctx}: step stats missing");
    close(
        &ost["final"],
        &gstats["final"],
        1e-6,
        1e-6,
        &format!("{ctx} step final"),
    );
    let gun = gstats
        .get("unreliable")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    assert_eq!(
        ost["unreliable"].as_bool().unwrap(),
        gun,
        "{ctx}: unreliable flag"
    );
    if gun {
        for k in [
            "rise_time_s",
            "peak",
            "peak_time_s",
            "overshoot_pct",
            "settling_time_s",
        ] {
            assert!(
                ost[k].is_null(),
                "{ctx}: unreliable stats should have null {k}, got {}",
                ost[k]
            );
        }
    } else {
        close(
            &ost["rise_time_s"],
            &gstats["rise_time"],
            1e-6,
            1e-6,
            &format!("{ctx} step rise"),
        );
        close(
            &ost["peak"],
            &gstats["peak"],
            1e-6,
            1e-6,
            &format!("{ctx} step peak"),
        );
        close(
            &ost["peak_time_s"],
            &gstats["peak_time"],
            1e-6,
            1e-6,
            &format!("{ctx} step peak_time"),
        );
        close(
            &ost["overshoot_pct"],
            &gstats["overshoot"],
            1e-4,
            1e-4,
            &format!("{ctx} step overshoot"),
        );
        close(
            &ost["settling_time_s"],
            &gstats["settling_time"],
            1e-6,
            1e-6,
            &format!("{ctx} step settling"),
        );
        assert_eq!(
            ost["settled"].as_bool().unwrap(),
            !gstats["settling_time"].is_null()
        );
    }
}

struct FlatSeries {
    time: Vec<f64>,
    seg: Vec<usize>,
    ch: Vec<(&'static str, Vec<f64>)>,
}

fn flatten_time_series(ts: &Value) -> FlatSeries {
    let mut time = vec![];
    let mut seg = vec![];
    let mut chans: Vec<(&'static str, Vec<f64>)> = vec![];
    let sets = ts["sets"].as_array().unwrap();
    // 先从所有批次收集通道名（各 set 可能通道一致）
    let mut names: Vec<&'static str> = vec![];
    for set in sets {
        for b in set["batches"].as_array().unwrap() {
            for k in b.as_object().unwrap().keys() {
                if k == "time" {
                    continue;
                }
                let name = golden_key_to_channel(k);
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
    }
    for n in &names {
        chans.push((n, vec![]));
    }
    for (si, set) in sets.iter().enumerate() {
        for b in set["batches"].as_array().unwrap() {
            let t = b["time"].as_array().unwrap();
            for (k, v) in b.as_object().unwrap() {
                if k == "time" {
                    continue;
                }
                let name = golden_key_to_channel(k);
                let pos = chans.iter().position(|(n, _)| *n == name).unwrap();
                let vals = v.as_array().unwrap();
                assert_eq!(vals.len(), t.len());
                chans[pos]
                    .1
                    .extend(vals.iter().map(|x| x.as_f64().unwrap()));
            }
            time.extend(t.iter().map(|x| x.as_f64().unwrap()));
            seg.extend(std::iter::repeat_n(si, t.len()));
        }
    }
    FlatSeries {
        time,
        seg,
        ch: chans,
    }
}

fn exp_basic(v: &[f64]) -> (f64, f64, f64, f64) {
    let n = v.len() as f64;
    let min = v.iter().cloned().fold(f64::INFINITY, f64::min);
    let max = v.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let mean = v.iter().sum::<f64>() / n;
    let rms = (v.iter().map(|x| x * x).sum::<f64>() / n).sqrt();
    (min, max, mean, rms)
}

fn compare_stats_obj(got: &Value, chans: &[(&'static str, Vec<f64>)], ctx: &str) {
    if chans.is_empty() {
        assert!(
            got.is_null(),
            "{ctx}: expected null stats for empty segment"
        );
        return;
    }
    assert!(got.is_object(), "{ctx}: stats missing");
    for (name, vals) in chans {
        if vals.is_empty() {
            continue;
        }
        let (min, max, mean, rms) = exp_basic(vals);
        let o = &got[*name];
        assert!(o.is_object(), "{ctx}: stats.{name} missing");
        close(
            &o["min"],
            &json!(min),
            1e-7,
            1e-7,
            &format!("{ctx} {name}.min"),
        );
        close(
            &o["max"],
            &json!(max),
            1e-7,
            1e-7,
            &format!("{ctx} {name}.max"),
        );
        close(
            &o["mean"],
            &json!(mean),
            1e-7,
            1e-7,
            &format!("{ctx} {name}.mean"),
        );
        close(
            &o["rms"],
            &json!(rms),
            1e-7,
            1e-7,
            &format!("{ctx} {name}.rms"),
        );
    }
    let get = |n: &str| {
        chans
            .iter()
            .find(|(k, _)| *k == n)
            .map(|(_, v)| v.as_slice())
    };
    if let (Some(t), Some(r)) = (get("target"), get("response")) {
        let n = t.len() as f64;
        let mx = t.iter().sum::<f64>() / n;
        let my = r.iter().sum::<f64>() / n;
        let mut sxx = 0.0;
        let mut syy = 0.0;
        let mut sxy = 0.0;
        let mut se = 0.0;
        let mut maxe = 0.0f64;
        for i in 0..t.len() {
            let dx = t[i] - mx;
            let dy = r[i] - my;
            sxx += dx * dx;
            syy += dy * dy;
            sxy += dx * dy;
            let e = t[i] - r[i];
            se += e * e;
            maxe = maxe.max(e.abs());
        }
        let rmse = (se / n).sqrt();
        let corr = if sxx > 0.0 && syy > 0.0 {
            Some(sxy / (sxx * syy).sqrt())
        } else {
            None
        };
        close(
            &got["rmse"],
            &json!(rmse),
            1e-7,
            1e-7,
            &format!("{ctx} rmse"),
        );
        close(
            &got["max_abs_error"],
            &json!(maxe),
            1e-7,
            1e-7,
            &format!("{ctx} max_abs_error"),
        );
        match corr {
            Some(c) => close(
                &got["correlation"],
                &json!(c),
                1e-7,
                1e-7,
                &format!("{ctx} correlation"),
            ),
            None => assert!(
                got["correlation"].is_null(),
                "{ctx}: correlation expected null"
            ),
        }
    }
}

fn compare_time_domain(got: &Value, golden_ts: &Value, ctx: &str) {
    let flat = flatten_time_series(golden_ts);
    let td = &got["time_domain"];
    let series = td["series"].as_object().unwrap();
    let n = flat.time.len();
    assert_eq!(
        td["sample_count"].as_u64().unwrap() as usize,
        n,
        "{ctx}: time_domain sample_count"
    );
    assert_eq!(
        got["time_window"]["sample_count"].as_u64().unwrap() as usize,
        n,
        "{ctx}: time_window sample_count"
    );
    let idx = downsample_indices(n, 2000);
    for key in [
        "time_s", "target", "response", "output", "error", "p", "i", "d", "ff", "dff",
    ] {
        let present_golden = flat.ch.iter().any(|(k, _)| *k == key) || key == "time_s";
        if !present_golden {
            continue;
        }
        let ours = series
            .get(key)
            .unwrap_or_else(|| panic!("{ctx}: series.{key} missing"));
        let ours = ours.as_array().unwrap();
        assert_eq!(ours.len(), idx.len(), "{ctx}: series.{key} len");
        if key == "time_s" {
            for (i, &b) in idx.iter().enumerate() {
                close(
                    &ours[i],
                    &json!(flat.time[b]),
                    1e-9,
                    1e-12,
                    &format!("{ctx} time_s[{i}]"),
                );
            }
            continue;
        }
        let gv = &flat.ch.iter().find(|(k, _)| *k == key).unwrap().1;
        for (i, &b) in idx.iter().enumerate() {
            close(
                &ours[i],
                &json!(gv[b]),
                1e-6,
                1e-7,
                &format!("{ctx} {key}[{i}]"),
            );
        }
    }
    let seg_idx = td["segment_index"].as_array().unwrap();
    assert_eq!(seg_idx.len(), idx.len());
    for (i, &b) in idx.iter().enumerate() {
        assert_eq!(
            seg_idx[i].as_u64().unwrap() as usize,
            flat.seg[b],
            "{ctx}: segment_index[{i}]"
        );
    }
    // 整体统计
    compare_stats_obj(&td["stats"], &flat.ch, &format!("{ctx} overall"));
    // 各 Test 统计
    let nseg = got["segments"].as_array().unwrap().len();
    for s in 0..nseg {
        let mut sub: Vec<(&'static str, Vec<f64>)> = vec![];
        for (name, vals) in &flat.ch {
            let sel: Vec<f64> = vals
                .iter()
                .zip(flat.seg.iter())
                .filter(|(_, sg)| **sg == s)
                .map(|(v, _)| *v)
                .collect();
            sub.push((name, sel));
        }
        let empty = sub.iter().all(|(_, v)| v.is_empty());
        if empty {
            assert!(
                got["segments"][s]["stats"].is_null(),
                "{ctx}: seg{s} stats should be null"
            );
        } else {
            compare_stats_obj(&got["segments"][s]["stats"], &sub, &format!("{ctx} seg{s}"));
        }
    }
}

fn verify_case(log: &logparse::LogFile, case: &Value, expected_vehicle: &str) {
    let selected = case["selected_axis"].as_str().unwrap();
    let base = format!("case {}", case["capture"].as_str().unwrap_or("?"));
    // 选中轴：时域 + 阶跃 + 频率
    let got_selected = run_axis(log, case, selected);
    assert_eq!(got_selected["schema"].as_u64().unwrap(), 1);
    assert_eq!(got_selected["kind"].as_str().unwrap(), "pid_review");
    assert_eq!(
        got_selected["vehicle"].as_str().unwrap(),
        expected_vehicle,
        "{base}: vehicle"
    );
    assert_eq!(
        got_selected["id"].as_str().unwrap(),
        selected,
        "{base}: selected id"
    );
    assert_eq!(got_selected["selected_axis"].as_str().unwrap(), selected);
    assert_eq!(got_selected["axis"].as_str().unwrap(), canonical(selected));
    assert!(got_selected["warnings"].is_array());
    let p = &case["params"];
    close(
        &got_selected["time_window"]["fft_window"],
        &p["fft_window"],
        0.0,
        0.0,
        &format!("{base}: fft_window"),
    );
    if let Some(v) = p.get("time_start_s").and_then(|v| v.as_f64()) {
        close(
            &got_selected["time_domain"]["series"]["time_s"][0],
            &json!(v),
            1.0,
            0.0,
            &format!("{base}: time start bound"),
        );
        close(
            &got_selected["time_window"]["start_s"],
            &json!(v),
            1e-9,
            0.0,
            &format!("{base}: start_s"),
        );
    }
    if let Some(v) = p.get("time_end_s").and_then(|v| v.as_f64()) {
        close(
            &got_selected["time_window"]["end_s"],
            &json!(v),
            1e-9,
            0.0,
            &format!("{base}: end_s"),
        );
    }
    if let Some(e) = p.get("effective_time_start_s").and_then(|v| v.as_f64()) {
        close(
            &got_selected["time_window"]["start_s"],
            &json!(e),
            1e-9,
            0.0,
            &format!("{base}: effective start_s"),
        );
    }
    if let Some(e) = p.get("effective_time_end_s").and_then(|v| v.as_f64()) {
        close(
            &got_selected["time_window"]["end_s"],
            &json!(e),
            1e-9,
            0.0,
            &format!("{base}: effective end_s"),
        );
    }
    // 顶层镜像与 axes[0] 一致
    assert_eq!(got_selected["axes"].as_array().unwrap().len(), 1);
    assert_eq!(
        got_selected["axes"][0]["step_response"],
        got_selected["step_response"]
    );
    assert_eq!(
        got_selected["axes"][0]["frequency"],
        got_selected["frequency"]
    );

    compare_time_domain(
        &got_selected,
        &case["time_series"],
        &format!("{base} time_domain"),
    );
    compare_step(
        &got_selected,
        &case["axes"][selected],
        &format!("{base} step"),
    );

    for (axis_id, golden_axis) in case["axes"].as_object().unwrap() {
        let got = if axis_id == selected {
            got_selected.clone()
        } else {
            run_axis(log, case, axis_id)
        };
        let ctx = format!("{base} axis {axis_id}");
        assert_eq!(got["id"].as_str().unwrap(), axis_id.as_str(), "{ctx}: id");
        assert_eq!(
            got["vehicle"].as_str().unwrap(),
            expected_vehicle,
            "{ctx}: vehicle"
        );
        compare_segments(&got, golden_axis, &ctx);
        compare_frequency(&got, golden_axis, &ctx);
        if axis_id == selected {
            compare_step(&got, golden_axis, &ctx);
        }
    }
}

fn load_golden(name: &str) -> Value {
    let p = fixtures().join(name);
    let s = fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()));
    serde_json::from_str(&s).expect("golden json")
}

#[test]
fn golden_apm_2026_08_03_large_log() {
    let g = load_golden("golden_apm_2026-08-03.json");
    let hint = g["log"]["path_hint"].as_str().unwrap();
    let path = workspace_log(hint);
    if !path.exists() {
        eprintln!(
            "SKIP golden_apm_2026_08_03: missing large log {} (hash only recorded; see golden meta)",
            path.display()
        );
        return;
    }
    let want_size = g["log"]["size_bytes"].as_u64().unwrap();
    let got_size = fs::metadata(&path).unwrap().len();
    assert_eq!(
        got_size, want_size,
        "log size does not match the golden record (SHA-256 is recorded in golden meta; expected {})",
        g["log"]["sha256"]
    );
    let log = logparse::parse_any_file(&path).expect("parse 60MB log");
    for case in g["cases"].as_array().unwrap() {
        verify_case(&log, case, "copter");
    }
}

#[test]
fn golden_apm_copter_small_log() {
    let g = load_golden("golden_apm_copter.json");
    let p = golden_log_path(&g);
    assert_eq!(
        fs::metadata(&p).unwrap().len(),
        g["log"]["size_bytes"].as_u64().unwrap()
    );
    let log = logparse::parse_any_file(&p).expect("parse apm-copter.bin");
    for case in g["cases"].as_array().unwrap() {
        verify_case(&log, case, "copter");
    }
}

#[test]
fn golden_sample_plane_small_log() {
    let g = load_golden("golden_sample_plane.json");
    let p = golden_log_path(&g);
    assert_eq!(
        fs::metadata(&p).unwrap().len(),
        g["log"]["size_bytes"].as_u64().unwrap()
    );
    let log = logparse::parse_any_file(&p).expect("parse sample.bin");
    for case in g["cases"].as_array().unwrap() {
        verify_case(&log, case, "plane");
    }
}

#[test]
fn params_validation_and_auto_axis() {
    let p = common::shared_log("sample.bin");
    let log = logparse::parse_any_file(&p).expect("parse sample.bin");
    // 默认：Plane 没有 RATE → 自动选 PIDR（roll/pid），结果自洽
    let got = run_with(&log, &json!({}));
    assert_eq!(got["vehicle"].as_str().unwrap(), "plane");
    assert_eq!(got["id"].as_str().unwrap(), "PIDR");
    assert_eq!(got["source"].as_str().unwrap(), "pid");
    assert_eq!(got["axis"].as_str().unwrap(), "roll");
    assert_eq!(got["time_window"]["fft_window"].as_u64().unwrap(), 512);
    assert!(got["warnings"].is_array());

    let expect_bad = |params: Value, needle: &str| {
        i18n::with_locale(i18n::Locale::En, || {
            let cancel = AtomicBool::new(false);
            let mut prog = |_: &str, _: f32| {};
            let mut ctl = Ctl::new(&cancel, &mut prog);
            let e = pid_review::run(&log, &params, &mut ctl).expect_err("expected BadParams");
            assert_eq!(e.code(), "bad_params", "params={params}: {e}");
            assert!(
                e.to_string().contains(needle),
                "params={params}: message {e} should contain {needle}"
            );
        });
    };
    expect_bad(json!({"fft_window": 500}), "fft_window");
    expect_bad(json!({"fft_window": 16}), "fft_window");
    expect_bad(
        json!({"time_start_s": 20.0, "time_end_s": 10.0}),
        "time_end_s",
    );
    expect_bad(json!({"time_start_s": -1.0}), "time_start_s");
    expect_bad(json!({"axis": "speed"}), "Unsupported axis");
    expect_bad(json!({"source": "magic"}), "source");
    expect_bad(json!({"vehicle": "boat"}), "vehicle");
    expect_bad(
        json!({"axis": "roll", "source": "rate"}),
        "No data or parameters for axis",
    );
    expect_bad(json!({"include_step": "yes"}), "include_step");

    // include_step=false：跳过阶跃估计但其他结果仍可用
    let got2 = run_with(&log, &json!({"include_step": false}));
    assert_eq!(got2["step_response"]["available"], false);
    assert_eq!(got2["step_response"]["tests"].as_array().unwrap().len(), 0);
    assert!(got2["frequency"]["available"].as_bool().unwrap());

    // apm-copter.bin 自动优先 RATE_R（与 WebTools 默认 PIDR 的差异见模块头注释）
    let c = common::shared_log("apm-copter.bin");
    let clog = logparse::parse_any_file(&c).expect("parse apm-copter.bin");
    let cgot = run_with(&clog, &json!({}));
    assert_eq!(cgot["vehicle"].as_str().unwrap(), "copter");
    assert_eq!(cgot["id"].as_str().unwrap(), "RATE_R");
    assert_eq!(cgot["source"].as_str().unwrap(), "rate");
    // 显式 source=pid 可复现 WebTools 默认的 PID 视图
    let pgot = run_with(&clog, &json!({"source": "pid"}));
    assert_eq!(pgot["id"].as_str().unwrap(), "PIDR");
    // RATE 消息被按轴字段读取（RDes/R/ROut），通道包含 output
    let ch = cgot["channels"].as_array().unwrap();
    assert!(ch.iter().any(|v| v == "output"));
    assert!(ch.iter().any(|v| v == "error"));
    // 多轴：pitch / yaw 可分别选择
    let ygot = run_with(&clog, &json!({"axis": "yaw"}));
    assert_eq!(ygot["id"].as_str().unwrap(), "RATE_Y");
    let p2 = run_with(&clog, &json!({"axis": "pitch", "source": "rate"}));
    assert_eq!(p2["id"].as_str().unwrap(), "RATE_P");
}
