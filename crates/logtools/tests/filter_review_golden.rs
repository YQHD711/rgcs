//! FilterReview 黄金回归：真实 WebTools FilterReview @ 6a1e594 的输出对照。
//!
//! 参考生成（详见 golden.json 的 meta）：
//! - 上游 G:/RGCS/.tmp/webtools-upstream（commit 6a1e594）的 FilterReview + Libraries，
//!   modules 用 G:/RGCS/.tmp/webtools-mirror 补齐（fft.js 4.0.4 dist / JsDataflashParser / plotly）。
//! - Edge headless + CDP 真实加载 `fixtures/filter_review/filter_review_window.bin`（经 #fileItem 上传），
//!   设 TimeStart=142 / TimeEnd=150，调用页面 re_calc()；PSD 数组在 ScalePSD 模式下从
//!   `fft_plot.data[get_FFT_data_index(0,plot_type,axis)].y` 读取；Bode 在 dB 模式下读取
//!   `Bode.data[2].y` / `Bode.data[3].y`，并按我们的 1000 点抽稀索引取样保存。
//! - 输入日志：data/logs/2026-10-05 13-01-31.bin（14.7 MB，>8MB 不入库；sha256 记录在 golden.meta）。
//!   入库 fixture 是从中截取的 11 s（140.5..151.5 s）DataFlash 片段（1.6 MB），保留 FMT/FMTU/UNIT/MULT、
//!   PARM/VER、GYR 原始前后滤波实例、FTN1/FTN2/FTNS、RATE/ATT/POS/BAT/RCOU/IMU；参考与实现都跑同一 fixture。
//! - 参考版本：上游 FilterReview.js（6a1e594，106091 bytes）与 mirror modules；日志 SHA-256 见 meta。
//!
//! 容差（golden.tolerance）：
//! - PSD dB / 幅值 dB：1e-4 dB（实际 f64 参考与 fft.js 最大差 ~1e-10 dB；仅 < -150 dB 的近 Nyquist
//!   小值有 ~1e-5 dB 浮点噪声）。
//! - Bode 幅值 1e-3 dB（Nyquist 附近极深零点处差 ~2e-5 dB），相位 1e-3 deg。
//! - RMS（由全量 PSD 积分）相对误差 1e-6；候选差值 dB 绝对误差 1e-4。
//! - 已知差异（有意，非黄金不符）：
//!   * 估计谱在 Nyquist bin（index 512）恰为 0（低通 biquad 在 z=-1 的零点；raw 量化噪声 q=0），
//!     10log10(0) = -Infinity → WebTools JSON 与 RGCS 都落为 null（RGCS 另标 non_finite_values）。
//!   * 上游 PSD 模式下 Bode 幅度误用 10log10(|H|)；本实现始终输出正确的 20log10(|H|)，黄金在 dB 模式读取。
//!   * 自动时间窗在本文件 default_auto_window_matches_reference 中单独验证（显式时间窗测试不依赖该逻辑）。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use logtools::filter_review;
use logtools::{Ctl, ToolError};
use serde_json::{Value, json};

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/filter_review")
}

fn golden() -> Value {
    let text = fs::read_to_string(dir().join("golden.json")).expect("read golden.json");
    serde_json::from_str(&text).expect("parse golden.json")
}

fn try_run(params: &Value) -> Result<Value, ToolError> {
    let log =
        logparse::parse_file(&dir().join("filter_review_window.bin")).expect("parse fixture .bin");
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    filter_review::run(&log, params, &mut ctl)
}

fn run(params: &Value) -> Value {
    try_run(params).expect("filter_review::run failed")
}

fn num_array<'a>(v: &'a Value, label: &str) -> &'a Vec<Value> {
    v.as_array()
        .unwrap_or_else(|| panic!("{label}: expected an array, got {v}"))
}

fn assert_series(actual: &Value, expected: &Value, label: &str, tol: f64) {
    let a = num_array(actual, label);
    let e = num_array(expected, &format!("{label} (golden)"));
    assert_eq!(
        a.len(),
        e.len(),
        "{label}: length mismatch actual={} expected={}",
        a.len(),
        e.len()
    );
    let mut worst = 0.0f64;
    let mut worst_i = 0usize;
    let mut nulls = 0usize;
    for (i, (av, ev)) in a.iter().zip(e.iter()).enumerate() {
        match (av.as_f64(), ev.as_f64()) {
            (Some(x), Some(y)) => {
                let d = (x - y).abs();
                if d > worst {
                    worst = d;
                    worst_i = i;
                }
                assert!(
                    d <= tol,
                    "{label}[{i}]: actual={x} expected={y} diff={d} > tol {tol}"
                );
            }
            (None, None) => nulls += 1,
            _ => panic!("{label}[{i}]: null mismatch actual={av} expected={ev}"),
        }
    }
    let _ = (worst, worst_i, nulls);
}

fn assert_rel(actual: f64, expected: f64, label: &str, rel: f64) {
    let d = (actual - expected).abs();
    let lim = rel * expected.abs().max(1e-12);
    assert!(
        d <= lim,
        "{label}: actual={actual} expected={expected} diff={d} > {lim}"
    );
}

fn json_f64(v: &Value, label: &str) -> f64 {
    v.as_f64()
        .unwrap_or_else(|| panic!("{label}: expected a number, got {v}"))
}

/// 把 golden 的候选覆盖项套到当前导出的 .param 文本上（逐行 NAME,VALUE），期望候选导出逐字节一致。
fn expected_param_text(golden: &Value, overrides: &Value) -> String {
    let base = golden["current"]["param_text"]
        .as_str()
        .expect("param_text");
    let mut lines: Vec<String> = base.lines().map(|l| l.to_string()).collect();
    if let Some(map) = overrides.as_object() {
        for (k, v) in map {
            let val = v
                .as_f64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
                .expect("override number") as f32;
            let text = format!("{val}");
            let mut found = false;
            for line in lines.iter_mut() {
                if let Some((name, _)) = line.split_once(',') {
                    if name == k {
                        *line = format!("{k},{text}");
                        found = true;
                    }
                }
            }
            assert!(found, "override {k} is not in the exported parameter list");
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

#[test]
fn golden_filter_review_matches_real_webtools() {
    let g = golden();
    let tol = &g["tolerance"];
    let tol_psd = json_f64(&tol["psd_db_abs"], "tol.psd_db_abs");
    let tol_amp = json_f64(&tol["amp_db_abs"], "tol.amp_db_abs");
    let tol_bode = json_f64(&tol["bode_amp_db_abs"], "tol.bode_amp_db_abs");
    let tol_phase = json_f64(&tol["bode_phase_deg_abs"], "tol.bode_phase_deg_abs");
    let tol_rms = json_f64(&tol["rms_rel"], "tol.rms_rel");

    // 候选与参考顺序一致
    let cands: Vec<Value> = g["candidates"]
        .as_array()
        .expect("candidates")
        .iter()
        .map(|c| {
            json!({
                "name": c["name"],
                "overrides": c["overrides"],
            })
        })
        .collect();
    let params = json!({
        "time_start_s": g["meta"]["params"]["time_start_s"],
        "time_end_s": g["meta"]["params"]["time_end_s"],
        "window_size": g["meta"]["params"]["window_size"],
        "candidates": cands,
    });
    let out = run(&params);

    // ---- 顶层 / 元数据 ----
    assert_eq!(out["schema"], 1);
    assert_eq!(out["kind"], "filter_review");
    assert_eq!(out["source"]["sample_source"], "raw");
    assert_eq!(out["source"]["window_size"], 1024);
    assert_eq!(out["source"]["window_overlap"], 0.5);
    assert_eq!(out["source"]["windowing"], "hann");
    assert_eq!(out["source"]["quantization_noise"], 0.0);
    assert_rel(
        json_f64(&out["source"]["average_sample_rate_hz"], "avg_fs"),
        json_f64(&g["meta"]["average_sample_rate_hz"], "golden avg_fs"),
        "average_sample_rate_hz",
        1e-12,
    );
    assert_rel(
        json_f64(&out["source"]["frequency_resolution_hz"], "resolution"),
        json_f64(&g["meta"]["frequency_resolution_hz"], "golden resolution"),
        "frequency_resolution_hz",
        1e-12,
    );
    assert_rel(
        json_f64(&out["source"]["gyro_rate_hz"], "gyro_rate"),
        json_f64(&g["meta"]["gyro_rate_hz"], "golden gyro_rate"),
        "gyro_rate_hz",
        1e-12,
    );
    assert_eq!(
        out["time_window"]["windows_total"].as_u64(),
        g["meta"]["windows_total"].as_u64()
    );
    assert_eq!(
        out["time_window"]["windows_used"].as_u64(),
        g["meta"]["windows_used"].as_u64()
    );
    assert_eq!(out["time_window"]["start_s"], 142.0);
    assert_eq!(out["time_window"]["end_s"], 150.0);
    assert_eq!(out["noise_band_hz"], json!([20.0, 1000.0]));
    // 数据范围（fixture 140.5..151.5 s）
    let ds = json_f64(&out["time_window"]["data_start_s"], "data_start_s");
    let de = json_f64(&out["time_window"]["data_end_s"], "data_end_s");
    assert!((140.5..141.0).contains(&ds), "data_start_s={ds}");
    assert!((151.4..151.6).contains(&de), "data_end_s={de}");

    // ---- 当前滤波配置解读 ----
    let cf = &out["current_filters"];
    assert_eq!(cf["filter_version"], 3);
    assert_eq!(cf["lowpass"]["param"], "INS_GYRO_FILTER");
    assert_eq!(cf["lowpass"]["hz"], 32.0);
    assert_eq!(cf["lowpass"]["enabled"], true);
    let notches = cf["notches"].as_array().expect("notches");
    assert_eq!(notches.len(), 4);
    let n1 = &notches[0];
    assert_eq!(n1["prefix"], "INS_HNTCH_");
    assert_eq!(n1["enabled"], true);
    assert_eq!(n1["effective_enabled"], true);
    assert_eq!(n1["mode"], 4);
    assert_eq!(n1["mode_name"], "Dynamic FFT");
    assert_eq!(
        n1["tracking_kind"], "fft_fixed",
        "with REF=0 FFT tracking is equivalent to a fixed frequency"
    );
    assert_eq!(n1["params"]["ENABLE"], 1.0);
    assert_eq!(n1["params"]["MODE"], 4.0);
    assert_eq!(n1["params"]["FREQ"], 80.0);
    assert_eq!(n1["params"]["BW"], 40.0);
    assert_eq!(n1["params"]["ATT"], 40.0);
    assert_eq!(n1["params"]["REF"], 0.0);
    assert_eq!(n1["params"]["FM_RAT"], 1.0);
    assert_eq!(n1["params"]["HMNCS"], 3.0);
    assert_eq!(n1["params"]["OPTS"], 0.0);
    assert_eq!(n1["harmonics"], json!([1, 2]));
    assert_eq!(n1["num_composite_notches"], 1);
    assert_eq!(n1["target_hz"]["min"], 80.0);
    assert_eq!(n1["target_hz"]["max"], 80.0);
    let biquads = n1["biquads"].as_array().expect("biquads");
    assert_eq!(biquads.len(), 2);
    assert!((json_f64(&biquads[0]["center_hz"], "bq0 center") - 80.0).abs() < 1e-9);
    assert!((json_f64(&biquads[1]["center_hz"], "bq1 center") - 160.0).abs() < 1e-9);
    assert!((json_f64(&biquads[0]["attenuation_db"], "bq0 att") - 40.0).abs() < 1e-9);
    for (k, notch) in notches.iter().enumerate().skip(1) {
        assert_eq!(
            notch["enabled"],
            false,
            "notch {} should be disabled",
            k + 1
        );
        assert_eq!(notch["effective_enabled"], false);
        assert!(notch["target_hz"].is_null());
    }
    // raw_params 与日志/缺省一致
    assert_eq!(cf["raw_params"]["INS_GYRO_FILTER"], 32.0);
    assert_eq!(cf["raw_params"]["INS_HNTCH_MODE"], 4.0);
    // 当前 Bode 探针（与参考整条 Bode 一致）
    let cur_probes = cf["attenuation_at_hz"].as_array().expect("current probes");
    let g_probes = g["current"]["probes"].as_array().expect("golden probes");
    assert_eq!(cur_probes.len(), g_probes.len());
    for (a, e) in cur_probes.iter().zip(g_probes.iter()) {
        assert_eq!(a["hz"].as_f64(), e["hz"].as_f64());
        let d = (json_f64(&a["db"], "probe db") - json_f64(&e["db"], "golden probe db")).abs();
        assert!(
            d <= tol_bode,
            "current attenuation probe {} Hz: diff={d}",
            e["hz"]
        );
    }

    // ---- 通道 / 轴 PSD ----
    let channels = out["channels"].as_array().expect("channels");
    assert_eq!(channels.len(), 1, "only IMU0 has enough data");
    let ch = &channels[0];
    assert_eq!(ch["sensor"], 0);
    assert_rel(
        json_f64(&ch["sample_rate_hz"], "channel sample_rate_hz"),
        json_f64(&g["meta"]["average_sample_rate_hz"], "golden avg_fs"),
        "channel sample_rate_hz",
        1e-12,
    );
    assert_eq!(ch["window_size"], 1024);
    assert_eq!(ch["windows_used"], 22);
    assert_eq!(ch["windows_total"], 26);
    assert_eq!(ch["post_logged_available"], true);
    assert_eq!(ch["post_windows_used"], 22);
    let axes = ch["axes"].as_array().expect("axes");
    assert_eq!(axes.len(), 3);
    let ref_cur = &g["current"];
    for (a, axis) in axes.iter().enumerate() {
        let label = ["x", "y", "z"][a];
        assert_eq!(axis["axis"], label);
        let freq = num_array(&axis["frequency_hz"], "frequency_hz");
        assert_eq!(freq.len(), 513);
        assert_eq!(freq[0], 0.0);
        assert_rel(
            json_f64(&freq[1], "freq[1]"),
            json_f64(&g["meta"]["frequency_resolution_hz"], "golden resolution"),
            "frequency step",
            1e-12,
        );
        assert_series(
            &axis["psd_db"]["pre"],
            &ref_cur["pre_psd_db"][a],
            &format!("axis {label} pre psd_db"),
            tol_psd,
        );
        assert_series(
            &axis["psd_db"]["post_logged"],
            &ref_cur["post_psd_db"][a],
            &format!("axis {label} post_logged psd_db"),
            tol_psd,
        );
        assert_series(
            &axis["psd_db"]["estimated_current"],
            &ref_cur["est_psd_db"][a],
            &format!("axis {label} estimated_current psd_db"),
            tol_psd,
        );
        assert_series(
            &axis["amplitude_db"]["pre"],
            &ref_cur["pre_amp_db"][a],
            &format!("axis {label} pre amplitude_db"),
            tol_amp,
        );
        // 估计谱 Nyquist bin 为 0 → null（双方一致），并置 non_finite_values
        assert!(axis["psd_db"]["estimated_current"][512].is_null());
        assert_eq!(axis["non_finite_values"], true);

        // 频段 RMS
        for (key, exp) in [
            ("pre", &ref_cur["band_rms"]["pre"][a]),
            ("post_logged", &ref_cur["band_rms"]["post_logged"][a]),
            (
                "estimated_current",
                &ref_cur["band_rms"]["estimated_current"][a],
            ),
        ] {
            let actual = json_f64(&axis["rms"][key], &format!("axis {label} rms {key}"));
            let expected = json_f64(exp, &format!("golden axis {label} rms {key}"));
            assert_rel(
                actual,
                expected,
                &format!("axis {label} rms {key}"),
                tol_rms,
            );
        }
        // 频段峰值：由 golden 全量 PSD 与我们的 bin 频率重算 argmax（含 20..1000 Hz 边界）
        for (key, exp_db) in [
            ("pre", &ref_cur["pre_psd_db"][a]),
            ("post_logged", &ref_cur["post_psd_db"][a]),
            ("estimated_current", &ref_cur["est_psd_db"][a]),
        ] {
            let expected_arr = num_array(exp_db, "golden psd");
            let mut best = (f64::NAN, f64::NEG_INFINITY);
            for (k, fv) in freq.iter().enumerate() {
                let f = fv.as_f64().unwrap();
                if !(20.0..=1000.0).contains(&f) {
                    continue;
                }
                if let Some(p) = expected_arr[k].as_f64() {
                    if p > best.1 {
                        best = (f, p);
                    }
                }
            }
            let peak = &axis["peak_in_band"][key];
            assert!(
                !peak.is_null(),
                "axis {label} {key}: peak_in_band must not be null"
            );
            let pf = json_f64(&peak["hz"], "peak hz");
            let pd = json_f64(&peak["psd_db"], "peak psd_db");
            assert_eq!(pf, best.0, "axis {label} {key}: peak frequency");
            assert!(
                (pd - best.1).abs() <= tol_psd,
                "axis {label} {key}: peak dB"
            );
        }
    }

    // ---- 当前 Bode（1000 点抽稀）----
    let gb = &g["current"]["bode"];
    let ob = &cf["bode"];
    assert_eq!(ob["sensor"], 0);
    assert_series(&ob["freq_hz"], &gb["freq_hz"], "current bode freq_hz", 1e-9);
    assert_series(
        &ob["magnitude_db"],
        &gb["magnitude_db"],
        "current bode magnitude_db",
        tol_bode,
    );
    assert_series(
        &ob["phase_deg"],
        &gb["phase_deg"],
        "current bode phase_deg",
        tol_phase,
    );
    let bode_len = num_array(&ob["freq_hz"], "bode freq").len();
    assert!(
        bode_len <= 2000,
        "decimated Bode should have <= 2000 points, got {bode_len}"
    );

    // ---- 当前 .param 导出（逐字节对照 WebTools Save Parameters）----
    assert_eq!(
        out["param_export"]["current"]
            .as_str()
            .expect("current param text"),
        ref_cur["param_text"].as_str().expect("golden param_text"),
        "current .param export should match WebTools Save Parameters byte for byte (41 lines, same order, f32 shortest round-trip format)"
    );

    // ---- 候选 ----
    let comparisons = out["comparisons"].as_array().expect("comparisons");
    let g_cands = g["candidates"].as_array().expect("golden candidates");
    assert_eq!(comparisons.len(), g_cands.len());
    for (comp, gc) in comparisons.iter().zip(g_cands.iter()) {
        let name = gc["name"].as_str().unwrap();
        assert_eq!(comp["name"], name, "candidate order/names");
        assert_eq!(comp["valid"], true);
        // 覆盖项回显
        for (k, v) in gc["overrides"].as_object().unwrap() {
            let ev = v
                .as_f64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
                .expect("golden override number");
            let av = json_f64(&comp["overrides"][k], &format!("overrides[{k}]"));
            assert!(
                (av - ev).abs() <= 1e-12,
                "candidate {name} overrides[{k}]: actual={av} expected={ev}"
            );
        }
        // 候选的 .param 文本（同序同格式，覆盖项生效）
        let expected_text = expected_param_text(&g, &gc["overrides"]);
        assert_eq!(
            comp["param_text"].as_str().expect("candidate param_text"),
            expected_text,
            "candidate {name} .param export"
        );
        let caxes = comp["channels"][0]["axes"]
            .as_array()
            .expect("candidate axes");
        let rms_arr = gc["band_rms"].as_array().expect("golden band_rms");
        let delta_arr = gc["delta_db_vs_current"].as_array().expect("golden delta");
        for (a, caxis) in caxes.iter().enumerate() {
            assert_series(
                &caxis["predicted_psd_db"],
                &gc["est_psd_db"][a],
                &format!("candidate {name} axis {a} predicted_psd_db"),
                tol_psd,
            );
            assert_eq!(
                num_array(&caxis["predicted_psd_db"], "pred").len(),
                513,
                "candidate {name} axis {a} point count"
            );
            let actual_rms = json_f64(&caxis["band_rms_dps"], "candidate band_rms");
            let expected_rms = json_f64(&rms_arr[a], "golden candidate band_rms");
            assert_rel(
                actual_rms,
                expected_rms,
                &format!("candidate {name} axis {a} band_rms"),
                tol_rms,
            );
            let actual_delta = json_f64(&caxis["delta_db_vs_current"], "candidate delta");
            let expected_delta = json_f64(&delta_arr[a], "golden candidate delta");
            assert!(
                (actual_delta - expected_delta).abs() <= 1e-4,
                "candidate {name} axis {a} delta_db: actual={actual_delta} expected={expected_delta}"
            );
            let peak = &caxis["peak_in_band"];
            assert!(!peak.is_null(), "candidate {name} axis {a} peak_in_band");
        }
        // overall
        let actual_overall = json_f64(&comp["overall"]["band_rms_dps"], "overall rms");
        let expected_overall = json_f64(&gc["overall"]["band_rms_dps"], "golden overall rms");
        assert_rel(
            actual_overall,
            expected_overall,
            &format!("candidate {name} overall rms"),
            tol_rms,
        );
        let actual_od = json_f64(&comp["overall"]["delta_db_vs_current"], "overall delta");
        let expected_od = json_f64(
            &gc["overall"]["delta_db_vs_current"],
            "golden overall delta",
        );
        assert!(
            (actual_od - expected_od).abs() <= 1e-4,
            "candidate {name} overall delta: actual={actual_od} expected={expected_od}"
        );
        // Bode（候选整套滤波器的频响；含 throttle 动态跟踪候选）
        let gcb = &gc["bode"];
        let ocb = &comp["bode"];
        assert_series(
            &ocb["freq_hz"],
            &gcb["freq_hz"],
            &format!("candidate {name} bode freq"),
            1e-9,
        );
        assert_series(
            &ocb["magnitude_db"],
            &gcb["magnitude_db"],
            &format!("candidate {name} bode magnitude_db"),
            tol_bode,
        );
        assert_series(
            &ocb["phase_deg"],
            &gcb["phase_deg"],
            &format!("candidate {name} bode phase_deg"),
            tol_phase,
        );
        // 衰减探针（80 Hz 等关键频点）
        let probes = comp["attenuation_at_hz"]
            .as_array()
            .expect("candidate probes");
        let gprobes = gc["probes"].as_array().expect("golden candidate probes");
        assert_eq!(probes.len(), gprobes.len());
        for (pa, pe) in probes.iter().zip(gprobes.iter()) {
            assert_eq!(
                pa["hz"].as_f64(),
                pe["hz"].as_f64(),
                "candidate {name} probe hz"
            );
            let d =
                (json_f64(&pa["db"], "probe db") - json_f64(&pe["db"], "golden probe db")).abs();
            assert!(
                d <= tol_bode,
                "candidate {name} attenuation probe {} Hz: diff={d}",
                pe["hz"]
            );
        }
    }

    // ---- 推荐：按 overall band RMS 最小 ----
    let mut best: Option<(String, f64)> = None;
    for gc in g_cands {
        let r = json_f64(&gc["overall"]["band_rms_dps"], "golden overall");
        if best.as_ref().map(|(_, br)| r < *br).unwrap_or(true) {
            best = Some((gc["name"].as_str().unwrap().to_string(), r));
        }
    }
    let (best_name, _) = best.expect("at least one candidate");
    assert_eq!(
        out["recommended"], best_name,
        "recommendation should be the candidate with the lowest band RMS"
    );
    assert_eq!(out["param_export"]["suggested"]["name"], best_name);
    let best_comp = comparisons
        .iter()
        .find(|c| c["name"] == best_name)
        .expect("best comparison");
    assert_eq!(
        out["param_export"]["suggested"]["text"], best_comp["param_text"],
        "suggested parameter export should be the best candidate's .param text"
    );
    let recs = out["recommendations"].as_array().expect("recommendations");
    assert_eq!(recs.len(), g_cands.len());
    for w in recs.windows(2) {
        let a = json_f64(&w[0]["band_rms_dps"], "rec rms");
        let b = json_f64(&w[1]["band_rms_dps"], "rec rms");
        assert!(
            a <= b + 1e-15,
            "recommendations should be sorted by RMS ascending"
        );
    }
}

#[test]
fn default_auto_window_matches_reference() {
    let g = golden();
    // 不传 time_start_s/time_end_s/window_size/candidates：应自动按 RATE.AOut 首末正油门内缩 1 s
    let out = run(&json!({}));
    assert_eq!(out["time_window"]["throttle_auto_window"], true);
    assert_eq!(out["time_window"]["start_s"], 142.0);
    assert_eq!(out["time_window"]["end_s"], 150.0);
    assert_eq!(out["time_window"]["windows_used"], 22);
    assert_eq!(out["comparisons"].as_array().unwrap().len(), 0);
    assert_eq!(out["recommended"], "current");
    assert_eq!(
        out["param_export"]["suggested"]["text"], g["current"]["param_text"],
        "with no candidates the suggested export equals the current parameters"
    );
    // 自动窗口下的 pre 谱应与参考（显式 142..150）一致
    let axes = out["channels"][0]["axes"].as_array().unwrap();
    let tol = json_f64(&g["tolerance"]["psd_db_abs"], "tol");
    for (a, axis) in axes.iter().enumerate() {
        assert_series(
            &axis["psd_db"]["pre"],
            &g["current"]["pre_psd_db"][a],
            &format!("auto-window axis {a} pre"),
            tol,
        );
    }
    // 可选传感器参数
    let out_s0 = run(&json!({"sensor": 0, "bode": false}));
    assert_eq!(out_s0["channels"].as_array().unwrap().len(), 1);
    assert!(
        out_s0["current_filters"]["bode"].is_null(),
        "with bode=false current_filters.bode should be null"
    );
}

#[test]
fn bad_params_are_rejected() {
    let bad_cases: Vec<(&str, Value)> = vec![
        (
            "time_end <= time_start",
            json!({"time_start_s": 150, "time_end_s": 142}),
        ),
        (
            "window_size not a power of two",
            json!({"window_size": 1000}),
        ),
        ("window_size too small", json!({"window_size": 8})),
        ("window_size too large", json!({"window_size": 131072})),
        (
            "windows_per_batch out of range",
            json!({"windows_per_batch": 0}),
        ),
        ("filter_version out of range", json!({"filter_version": 5})),
        ("sensor out of range", json!({"sensor": 3})),
        ("invalid sample_source", json!({"sample_source": "imu"})),
        (
            "sample_source=batch but the log has no ISBH/ISBD",
            json!({"sample_source": "batch"}),
        ),
        (
            "time window does not overlap the data",
            json!({"time_start_s": 10, "time_end_s": 20}),
        ),
        (
            "band_start too large",
            json!({"band_start_hz": 2000, "band_end_hz": 3000}),
        ),
        (
            "candidates not an array",
            json!({"candidates": {"name": "x"}}),
        ),
        (
            "candidate has an unknown override key",
            json!({"candidates": [{"name": "x", "overrides": {"INS_FAKE": 1}}]}),
        ),
        (
            "candidate override key has an unknown extra field",
            json!({"candidates": [{"name": "x", "title": "t", "overrides": {"INS_GYRO_FILTER": 20}}]}),
        ),
        (
            "candidate has empty overrides",
            json!({"candidates": [{"name": "x", "overrides": {}}]}),
        ),
        (
            "duplicate candidate names",
            json!({"candidates": [{"name": "a", "overrides": {"INS_GYRO_FILTER": 20}}, {"name": "a", "overrides": {"INS_GYRO_FILTER": 16}}]}),
        ),
        (
            "candidate low-pass >= Nyquist",
            json!({"candidates": [{"name": "x", "overrides": {"INS_GYRO_FILTER": 2000}}]}),
        ),
        (
            "candidate low-pass is negative",
            json!({"candidates": [{"name": "x", "overrides": {"INS_GYRO_FILTER": -1}}]}),
        ),
        (
            "candidate mode invalid",
            json!({"candidates": [{"name": "x", "overrides": {"INS_HNTCH_MODE": 9}}]}),
        ),
        (
            "candidate enabled but FREQ=0",
            json!({"candidates": [{"name": "x", "overrides": {"INS_HNTCH_ENABLE": 1, "INS_HNTCH_FREQ": 0}}]}),
        ),
        (
            "candidate enabled but BW=0",
            json!({"candidates": [{"name": "x", "overrides": {"INS_HNTCH_ENABLE": 1, "INS_HNTCH_BW": 0}}]}),
        ),
        (
            "candidate ATT out of range",
            json!({"candidates": [{"name": "x", "overrides": {"INS_HNTCH_ATT": 200}}]}),
        ),
        (
            "candidate ENABLE not 0/1",
            json!({"candidates": [{"name": "x", "overrides": {"INS_HNTCH_ENABLE": 2}}]}),
        ),
        (
            "candidate REF out of range",
            json!({"candidates": [{"name": "x", "overrides": {"INS_HNTCH_REF": 3}}]}),
        ),
        (
            "candidate FM_RAT out of range",
            json!({"candidates": [{"name": "x", "overrides": {"INS_HNTCH_FM_RAT": 0.01}}]}),
        ),
        (
            "candidate HMNCS not an integer",
            json!({"candidates": [{"name": "x", "overrides": {"INS_HNTCH_HMNCS": 1.5}}]}),
        ),
        (
            "candidate parameter not numeric",
            json!({"candidates": [{"name": "x", "overrides": {"INS_GYRO_FILTER": "abc"}}]}),
        ),
        (
            "candidate value is the NaN string",
            json!({"candidates": [{"name": "x", "overrides": {"INS_GYRO_FILTER": "NaN"}}]}),
        ),
    ];
    for (label, p) in bad_cases {
        let err = try_run(&p).expect_err(&format!("{label}: should return BadParams"));
        assert_eq!(err.code(), "bad_params", "{label}: error code; got {err:?}");
    }
    // params 必须是对象
    let log = logparse::parse_file(&dir().join("filter_review_window.bin")).expect("parse fixture");
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    let err = filter_review::run(&log, &json!([]), &mut ctl)
        .expect_err("array params should be rejected");
    assert_eq!(err.code(), "bad_params");
    // 取消：入口即检查
    let cancel2 = AtomicBool::new(true);
    let mut progress2 = |_: &str, _: f32| {};
    let mut ctl2 = Ctl::new(&cancel2, &mut progress2);
    let err = filter_review::run(&log, &json!({}), &mut ctl2)
        .expect_err("cancelled should return Cancelled");
    assert_eq!(err.code(), "cancelled");
}

#[test]
fn candidate_effective_disabled_warns_for_unimplemented_tracking() {
    // RPM 跟踪 / FFT dynamic 未实现：预测中按未启用处理（effective_enabled=false），原始参数保留，有 warning
    let out = i18n::with_locale(i18n::Locale::En, || {
        run(&json!({
            "time_start_s": 142, "time_end_s": 150, "bode": false,
            "candidates": [
                {"name": "rpm_track", "overrides": {"INS_HNTCH_MODE": 2}},
                {"name": "fft_dynamic", "overrides": {"INS_HNTCH_MODE": 4, "INS_HNTCH_OPTS": 2, "INS_HNTCH_REF": 0.24}}
            ]
        }))
    });
    let comps = out["comparisons"].as_array().unwrap();
    for (name, kind) in [("rpm_track", "unsupported"), ("fft_dynamic", "unsupported")] {
        let c = comps.iter().find(|x| x["name"] == name).expect(name);
        let n1 = &c["filters"]["notches"][0];
        assert_eq!(n1["tracking_kind"], kind, "{name}");
        assert_eq!(
            n1["effective_enabled"], false,
            "{name}: should be disabled in prediction"
        );
        assert_eq!(n1["enabled"], true, "{name}: raw ENABLE is still 1");
        let warns = c["warnings"].as_array().unwrap();
        assert!(
            !warns.is_empty(),
            "{name}: should carry a warning about being unimplemented"
        );
        assert!(
            warns
                .iter()
                .any(|w| w.as_str().unwrap_or("").contains("has not been ported")),
            "{name}: warnings={warns:?}"
        );
    }
    // 两个候选的预测谱应一致（都只剩 32 Hz 低通）
    let a = &comps[0]["channels"][0]["axes"][0]["predicted_psd_db"];
    let b = &comps[1]["channels"][0]["axes"][0]["predicted_psd_db"];
    assert_series(a, b, "rpm_track vs fft_dynamic predicted", 1e-9);
}

#[test]
fn freq_bands_and_sensor_and_window_errors() {
    // 自定义频段：RMS 只在指定频段积分，peak 也在该频段内
    let out = run(&json!({
        "time_start_s": 142, "time_end_s": 150, "bode": false,
        "band_start_hz": 60, "band_end_hz": 120
    }));
    assert_eq!(out["noise_band_hz"], json!([60.0, 120.0]));
    let axis = &out["channels"][0]["axes"][0];
    let rms = json_f64(&axis["rms"]["pre"], "rms");
    let ref_arr = golden();
    let g = &ref_arr["current"]["pre_psd_db"][0];
    let bins = num_array(&axis["frequency_hz"], "freq");
    let df = json_f64(&bins[1], "df");
    let mut sum = 0.0;
    for (k, fv) in bins.iter().enumerate() {
        let f = fv.as_f64().unwrap();
        if (60.0..=120.0).contains(&f) {
            if let Some(db) = g[k].as_f64() {
                sum += 10f64.powf(db / 10.0);
            }
        }
    }
    let expected = (sum * df).sqrt();
    assert_rel(rms, expected, "custom band pre rms", 1e-6);
    let peak_hz = json_f64(&axis["peak_in_band"]["pre"]["hz"], "peak hz");
    assert!(
        (60.0..=120.0).contains(&peak_hz),
        "peak should be within the band: {peak_hz}"
    );
    // sensor=1 没有数据 → BadParams
    let err = i18n::with_locale(i18n::Locale::En, || {
        try_run(&json!({"sensor": 1, "bode": false})).unwrap_err()
    });
    assert_eq!(err.code(), "bad_params");
    assert!(err.to_string().contains("no usable gyro data"), "err={err}");
}

#[test]
fn cancellation_is_observed_during_long_fft_work() {
    use std::sync::atomic::Ordering;
    let log = logparse::parse_file(&dir().join("filter_review_window.bin")).expect("parse fixture");
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, pct: f32| {
        // 进入 FFT 阶段后请求取消；run 必须在下一个 checkpoint 返回 Cancelled
        if pct >= 18.0 {
            cancel.store(true, Ordering::Relaxed);
        }
    };
    let mut ctl = Ctl::new(&cancel, &mut progress);
    let err = filter_review::run(
        &log,
        &json!({"time_start_s": 142, "time_end_s": 150, "candidates": [
            {"name": "c1", "overrides": {"INS_GYRO_FILTER": 20}}
        ]}),
        &mut ctl,
    )
    .expect_err("should return cancelled once the cancel flag is set");
    assert_eq!(err.code(), "cancelled", "err={err:?}");
}
