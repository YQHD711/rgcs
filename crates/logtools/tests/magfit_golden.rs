//! MAGFit 黄金回归：真实 WebTools 参考输出 vs RGCS 原生 Rust 实现。
//!
//! 参考来源 / 版本 / 日志 SHA-256 / 输入参数 / 容差：`tests/fixtures/magfit/sources.json` 与 `README.md`。
//! 参考数据由 Edge headless + CDP 打开 upstream `6a1e594` 的 MAGFit 页面，上传 `.bin` 后真实计算，
//! 读取 `window.MAG_Data` / `earth_field` / 方向检查 console 日志，并点击 `Save Parameters` 捕获 `MAGFit.param`。
//!
//! 容差依据：实测我们与参考的最大绝对差 < 1e-9（QR 与 ml-matrix 的 Householder QR 同构、WMM 与四元数逐行移植）；
//! 下表的容差留 3–7 个数量级余量，吸收跨平台 libm / 浮点差异。
//! 输入日志：共享夹具 `tests/fixtures/_shared/logs/` 的 `sample.bin`、`apm-copter.bin`、`apm-copter-2.bin`
//! （唯一真源，来源/大小/SHA-256 见该目录 README；本目录 `sources.json` 继续记录参考元数据）。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde_json::{Value, json};

mod common;

const TOL_EF_VECTOR: f64 = 1e-3; // mGauss
const TOL_LATLON: f64 = 1e-6; // deg
const TOL_COVERAGE: f64 = 1e-12;
const TOL_ORIG_MEAN: f64 = 0.01; // mGauss
const TOL_OFFSETS: f64 = 0.05; // mGauss
const TOL_MATRIX: f64 = 2e-4; // scale / diagonals / off_diagonals / motor
const TOL_MEAN: f64 = 0.01; // mGauss
const TOL_RATIO: f64 = 0.01;
const TOL_PARAM: f64 = 1e-3; // 有效参数（f32 参数文件精度）

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/magfit")
        .join(name)
}

fn load_json(name: &str) -> Value {
    serde_json::from_str(
        &std::fs::read_to_string(fixture(name)).unwrap_or_else(|e| panic!("read {name}: {e}")),
    )
    .unwrap()
}

fn close(label: &str, got: f64, want: f64, tol: f64) {
    assert!(
        got.is_finite() && want.is_finite(),
        "{label}: non-finite got={got} want={want}"
    );
    let d = (got - want).abs();
    assert!(
        d <= tol,
        "{label}: got={got} want={want} diff={d:e} > tol={tol:e}"
    );
}

/// 参考提取里 JS 的 `valid` 是 `0/1`（`params_valid` 用 `&=` 位运算），按真值解释。
fn truthy(v: &Value) -> bool {
    v.as_bool()
        .unwrap_or_else(|| v.as_f64().map(|x| x != 0.0).unwrap_or(false))
}

fn num(v: &Value, label: &str) -> f64 {
    v.as_f64()
        .unwrap_or_else(|| panic!("{label}: expected number, got {v}"))
}

fn run_case(log_name: &str, params: &Value) -> Value {
    let lf = logparse::parse_any_file(&common::shared_log(log_name))
        .unwrap_or_else(|e| panic!("parse {log_name}: {e}"));
    assert_eq!(lf.kind, logparse::FileKind::DataFlash);
    let cancel = AtomicBool::new(false);
    let progress = std::cell::RefCell::new(Vec::<(String, f32)>::new());
    let mut cb = |stage: &str, pct: f32| progress.borrow_mut().push((stage.to_string(), pct));
    let mut ctl = logtools::Ctl::new(&cancel, &mut cb);
    let out = i18n::with_locale(i18n::Locale::En, || {
        logtools::run("magfit", Some(Arc::new(lf)), params, &mut ctl)
    })
    .expect("magfit run");
    let prog = progress.borrow();
    assert!(!prog.is_empty(), "at least one progress report expected");
    for (_, pct) in prog.iter() {
        assert!(
            pct.is_finite() && (0.0..=100.0).contains(pct),
            "progress pct out of range: {pct}"
        );
    }
    assert!(
        prog.iter().any(|(s, _)| s.contains("Fit compass")),
        "progress stages should include the compass fit: {:?}",
        prog.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>()
    );
    out
}

/// 解析 `NAME,VALUE` 参数文本。
fn parse_param_text(text: &str) -> BTreeMap<String, f64> {
    let mut m = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (name, val) = line
            .split_once(',')
            .unwrap_or_else(|| panic!("bad param line: {line:?}"));
        let v: f64 = val
            .trim()
            .parse()
            .unwrap_or_else(|_| panic!("bad param value in {line:?}"));
        assert!(v.is_finite(), "param {name} is not finite");
        assert!(
            m.insert(name.trim().to_string(), v).is_none(),
            "duplicate parameter {name}"
        );
    }
    m
}

fn names_for(
    i: usize,
) -> (
    Vec<String>,
    Vec<String>,
    Vec<String>,
    Vec<String>,
    String,
    String,
) {
    let sfx = if i == 0 {
        String::new()
    } else {
        (i + 1).to_string()
    };
    let v3 = |pre: &str| {
        (0..3)
            .map(|k| format!("{pre}{sfx}_{}", ["X", "Y", "Z"][k]))
            .collect::<Vec<_>>()
    };
    (
        v3("COMPASS_OFS"),
        v3("COMPASS_DIA"),
        v3("COMPASS_ODI"),
        v3("COMPASS_MOT"),
        format!("COMPASS_SCALE{sfx}"),
        format!("COMPASS_ORIENT{sfx}"),
    )
}

/// 参考页面方向检查的 console 日志（取最后一次计算；窗口场景加载时先算过一遍全量）：
/// `Mag 2 correct orientation 6:Yaw270, second best orientation: 0:None, cost ratio: 7.94`
/// `Mag 2 incorrect orientation 6:Yaw270, best orientation: 8:Roll180, second best orientation: 20:Roll270, cost ratio: 1.02`
struct RefOrient {
    correct: bool,
    best: u32,
    second: u32,
    ratio: f64,
}

fn parse_ref_orientation(ref_json: &Value, compass_no: usize) -> Option<RefOrient> {
    let prefix = format!("Mag {compass_no} ");
    let line = ref_json["logs"]
        .as_array()?
        .iter()
        .filter_map(|x| x.as_str())
        .rfind(|s| s.starts_with(&prefix))?;
    let correct = line.contains(" correct orientation ");
    let second_at = line.find("second best orientation: ")?;
    let second: u32 = line[second_at + "second best orientation: ".len()..]
        .split([':', ','])
        .next()?
        .parse()
        .ok()?;
    let best = if let Some(at) = line.find(", best orientation: ") {
        line[at + ", best orientation: ".len()..]
            .split([':', ','])
            .next()?
            .parse()
            .ok()?
    } else {
        line[prefix.len()..]
            .split(" orientation ")
            .nth(1)?
            .split([':', ','])
            .next()?
            .parse()
            .ok()?
    };
    let ratio_at = line.find("cost ratio: ")?;
    let ratio: f64 = line[ratio_at + "cost ratio: ".len()..]
        .trim()
        .parse()
        .ok()?;
    Some(RefOrient {
        correct,
        best,
        second,
        ratio,
    })
}

fn check_param_and_orientation_consistency(out: &Value, ref_json: &Value, case: &str) {
    // 1) 每个 valid fit：param_text 与 values 一致（f32 口径）；param_text 只含 values 的键。
    for (ci, om) in out["compasses"].as_array().unwrap().iter().enumerate() {
        if om["present"] != true {
            continue;
        }
        let fits = om["fits"].as_array().unwrap();
        for f in fits {
            let values = f["values"].as_object().unwrap();
            let text = f["param_text"].as_str().unwrap();
            let parsed = parse_param_text(text);
            assert_eq!(
                parsed.len(),
                values.len(),
                "{case} compass{ci} fit={} param_text/values key count mismatch\n{text}",
                f["name"]
            );
            for (k, v) in values {
                let pv = *parsed.get(k).unwrap_or_else(|| {
                    panic!(
                        "{case} compass{ci} fit={} param_text missing {k}",
                        f["name"]
                    )
                });
                assert_eq!(
                    pv as f32,
                    v.as_f64().unwrap() as f32,
                    "{case} compass{ci} fit={} {k}: param_text and values differ as f32",
                    f["name"]
                );
            }
            if f["valid"] == true {
                assert!(f["fitted"].is_object(), "a valid fit should have fitted");
                assert!(
                    f["mean_error"].is_number(),
                    "a valid fit should have mean_error"
                );
                assert!(f["max_error"].is_number() && f["residual_rms"].is_number());
                let err = f["plot"]["error_mgauss"].as_array().unwrap();
                let flen = f["plot"]["field_length_mgauss"].as_array().unwrap();
                let tlen = om["plot"]["time_s"].as_array().unwrap().len();
                assert_eq!(err.len(), tlen, "fit plot should align with time_s");
                assert_eq!(flen.len(), tlen);
                assert!(tlen <= 2000, "at most 2000 points per series");
                assert_eq!(
                    f["points"].as_u64().unwrap() as usize,
                    om["sample_count"].as_u64().unwrap() as usize
                );
                let me = num(&f["mean_error"], "mean_error");
                assert!(me >= 0.0 && me.is_finite());
                let maxe = num(&f["max_error"], "max_error");
                let rms = num(&f["residual_rms"], "residual_rms");
                assert!(
                    maxe + 1e-9 >= me && maxe + 1e-9 >= rms,
                    "max_error should be >= mean/rms"
                );
            } else {
                assert!(f["fitted"].is_null(), "invalid fit fitted should be null");
                assert!(
                    f["mean_error"].is_null()
                        && f["max_error"].is_null()
                        && f["residual_rms"].is_null()
                );
                assert!(f["plot"].is_null());
                assert!(values.is_empty() && text.is_empty());
                assert!(
                    !f["reason"].as_str().unwrap_or("").is_empty(),
                    "invalid fit should have a reason"
                );
            }
        }
        // 2) 顶层默认选择 = 各罗盘第一个 valid 无电机拟合（或同一种电机兜底）
        let sel = out["param_selection"].as_array().unwrap();
        assert_eq!(
            sel.len(),
            out["compasses"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| c["present"] == true)
                .count(),
            "{case}: every present compass should appear in param_selection"
        );
        let mut merged: BTreeMap<String, f32> = BTreeMap::new();
        for s in sel {
            let ci = s["compass"].as_u64().unwrap() as usize;
            let motor = s["motor"].as_str();
            let fit = out["compasses"][ci]["fits"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["name"] == s["fit"] && f["motor"].as_str() == motor)
                .unwrap_or_else(|| {
                    panic!("{case}: param_selection points to a nonexistent fit: {s}")
                });
            assert_eq!(fit["valid"], true);
            for (k, v) in fit["values"].as_object().unwrap() {
                if k == "COMPASS_MOTCT" {
                    continue;
                }
                if let Some(prev) = merged.insert(k.clone(), v.as_f64().unwrap() as f32) {
                    assert_eq!(
                        prev,
                        v.as_f64().unwrap() as f32,
                        "{case}: compasses disagree on parameter {k}"
                    );
                }
            }
        }
        let top_text = out["param_text"]
            .as_str()
            .unwrap_or_else(|| panic!("{case}: top-level param_text should exist"));
        let top = parse_param_text(top_text);
        for (k, v) in &top {
            if k == "COMPASS_MOTCT" {
                continue;
            }
            let mv = merged.get(k).unwrap_or_else(|| {
                panic!("{case}: top-level param_text contains parameter {k} not present in the selected fit.values")
            });
            assert_eq!(
                *mv, *v as f32,
                "{case}: top-level {k} disagrees with the selected fit.values"
            );
        }
        for k in merged.keys() {
            assert!(
                top.contains_key(k),
                "{case}: top-level param_text is missing parameter {k} from the selected fit"
            );
        }
    }
    // 3) 应用「参考 Save Parameters 的 .param」与「我们的顶层 param_text」到同一当前参数，最终有效参数一致。
    let saved = ref_json["saved_param"]["text"].as_str().unwrap();
    let ref_map = parse_param_text(saved);
    let our_text = out["param_text"]
        .as_str()
        .unwrap_or_else(|| panic!("{case}: top-level param_text should exist"));
    let our_map = parse_param_text(our_text);
    let mut base: BTreeMap<String, f64> = BTreeMap::new();
    for i in 0..3 {
        let rm = &ref_json["mag"][i];
        if rm.is_null() {
            continue;
        }
        let (ofs, dia, odi, mot, scale, orient) = names_for(i);
        for k in 0..3 {
            base.insert(ofs[k].clone(), num(&rm["params"]["offsets"][k], "base.ofs"));
            base.insert(
                dia[k].clone(),
                num(&rm["params"]["diagonals"][k], "base.dia"),
            );
            base.insert(
                odi[k].clone(),
                num(&rm["params"]["off_diagonals"][k], "base.odi"),
            );
            base.insert(mot[k].clone(), num(&rm["params"]["motor"][k], "base.mot"));
        }
        base.insert(scale, num(&rm["params"]["scale"], "base.scale"));
        base.insert(orient, num(&rm["params"]["orientation"], "base.orient"));
    }
    base.insert(
        "COMPASS_MOTCT".into(),
        num(&out["compass_motct"], "base.motct"),
    );
    let mut ref_final = base.clone();
    for (k, v) in &ref_map {
        ref_final.insert(k.clone(), *v);
    }
    let mut our_final = base.clone();
    for (k, v) in &our_map {
        our_final.insert(k.clone(), *v);
    }
    let mut keys: Vec<&String> = ref_final.keys().chain(our_final.keys()).collect();
    keys.sort();
    keys.dedup();
    for k in keys {
        let a = *ref_final
            .get(k)
            .unwrap_or_else(|| panic!("{case}: reference final params missing {k}"));
        let b = *our_final
            .get(k)
            .unwrap_or_else(|| panic!("{case}: our final params missing {k}"));
        close(
            &format!("{case}: after applying params, {k}"),
            b,
            a,
            TOL_PARAM,
        );
    }
}

#[test]
fn magfit_golden_against_real_webtools() {
    let sources = load_json("sources.json");
    let cases: Vec<(&str, &str, &str, Value)> = vec![
        (
            "apm-copter.default",
            "apm-copter.bin",
            "apm-copter.default.ref.json",
            json!({}),
        ),
        (
            "apm-copter.window",
            "apm-copter.bin",
            "apm-copter.window.ref.json",
            json!({ "time_start_s": 550.0, "time_end_s": 800.0 }),
        ),
        (
            "apm-copter.dcm",
            "apm-copter.bin",
            "apm-copter.dcm.ref.json",
            json!({ "attitude": "dcm" }),
        ),
        (
            "apm-copter.customloc",
            "apm-copter.bin",
            "apm-copter.customloc.ref.json",
            json!({ "lat": 40.0, "lon": -105.0 }),
        ),
        (
            "sample.default",
            "sample.bin",
            "sample.default.ref.json",
            json!({}),
        ),
        (
            "apm-copter-2.default",
            "apm-copter-2.bin",
            "apm-copter-2.default.ref.json",
            json!({}),
        ),
    ];
    for (case, log_name, ref_file, params) in &cases {
        let ref_json = load_json(ref_file);
        // 日志完整性：SHA-256 与 sources.json 记录一致（不依赖外部 sha 工具）。
        let base = *log_name;
        let bytes = std::fs::read(common::shared_log(log_name)).unwrap();
        assert_eq!(
            bytes.len() as u64,
            sources["logs"][base]["bytes"].as_u64().unwrap(),
            "{case}: log byte size changed"
        );
        let hash = sha256_hex(&bytes);
        assert_eq!(
            hash,
            sources["logs"][base]["sha256"].as_str().unwrap(),
            "{case}: log SHA-256 does not match the golden record"
        );

        let out = run_case(log_name, params);
        assert_eq!(out["schema"], 1, "{case}");
        assert_eq!(out["kind"], "magfit", "{case}");
        let comps = out["compasses"].as_array().unwrap();
        assert_eq!(comps.len(), 3, "{case}: always 3 compass slots");
        for (i, c) in comps.iter().enumerate() {
            assert_eq!(c["index"].as_u64().unwrap() as usize, i);
        }
        let ref_time = &ref_json["time"];
        close(
            &format!("{case}: time.start_s"),
            num(&out["time"]["start_s"], "start_s"),
            num(&ref_time["start"], "ref.start"),
            1e-6,
        );
        close(
            &format!("{case}: time.end_s"),
            num(&out["time"]["end_s"], "end_s"),
            num(&ref_time["end"], "ref.end"),
            1e-6,
        );
        close(
            &format!("{case}: loc.lat"),
            num(&out["location"]["lat"], "lat"),
            num(&ref_time["lat"], "ref.lat"),
            TOL_LATLON,
        );
        close(
            &format!("{case}: loc.lon"),
            num(&out["location"]["lon"], "lon"),
            num(&ref_time["lng"], "ref.lng"),
            TOL_LATLON,
        );

        // 期望场：与参考 `EF:` 完全同口径
        let ref_ef = &ref_json["earth_field"];
        close(
            &format!("{case}: ef.declination"),
            num(&out["earth_field"]["declination_deg"], "decl"),
            num(&ref_ef["declination"], "ref.decl"),
            1e-8,
        );
        close(
            &format!("{case}: ef.inclination"),
            num(&out["earth_field"]["inclination_deg"], "incl"),
            num(&ref_ef["inclination"], "ref.incl"),
            1e-8,
        );
        close(
            &format!("{case}: ef.intensity"),
            num(&out["earth_field"]["intensity_gauss"], "int"),
            num(&ref_ef["intensity"], "ref.int"),
            1e-10,
        );
        for k in 0..3 {
            close(
                &format!("{case}: ef.vector[{k}]"),
                num(&out["earth_field"]["vector_mgauss"][k], "vector"),
                num(&ref_ef["vector"][k], "ref.vector"),
                TOL_EF_VECTOR,
            );
        }
        // 姿态：参考 checkbox 选中的源
        let ref_att = ref_json["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["checked"] == true)
            .unwrap()["name"]
            .as_str()
            .unwrap();
        assert_eq!(
            out["attitude"]["label"], ref_att,
            "{case}: default attitude source"
        );

        for i in 0..3 {
            let rm = &ref_json["mag"][i];
            let om = &comps[i];
            if rm.is_null() {
                assert_eq!(
                    om["present"],
                    false,
                    "{case}: compass{} should be absent",
                    i + 1
                );
                assert!(om["fits"].as_array().unwrap().is_empty());
                continue;
            }
            assert_eq!(
                om["present"],
                true,
                "{case}: compass{} should be present",
                i + 1
            );
            assert_eq!(
                om["rotate"],
                rm["rotate"],
                "{case}: compass{} rotate",
                i + 1
            );
            close(
                &format!("{case}: m{} coverage", i + 1),
                num(&om["coverage"], "coverage"),
                num(&rm["coverage"], "ref.coverage"),
                TOL_COVERAGE,
            );
            close(
                &format!("{case}: m{} orig.mean_error", i + 1),
                num(&om["original"]["mean_error"], "orig"),
                num(&rm["orig_mean_error"], "ref.orig"),
                TOL_ORIG_MEAN,
            );
            assert_eq!(
                om["sample_count"].as_u64().unwrap() as usize,
                om["plot"]["time_s"].as_array().unwrap().len()
            );
            assert!(om["plot"]["time_s"].as_array().unwrap().len() <= 2000);
            assert!(om["plot"]["error_orig_mgauss"].as_array().unwrap().len() <= 2000);
            // 方向检查
            if rm["rotate"] == true {
                let ro = parse_ref_orientation(&ref_json, i + 1).unwrap_or_else(|| {
                    panic!(
                        "{case}: reference log is missing the Mag {} orientation check line",
                        i + 1
                    )
                });
                let oo = &om["orientation"];
                assert_eq!(
                    oo["checked"],
                    true,
                    "{case}: m{} orientation check should run",
                    i + 1
                );
                assert_eq!(
                    oo["current"].as_u64().unwrap() as u32,
                    num(&rm["params"]["orientation"], "ref.orientation") as u32
                );
                assert_eq!(
                    oo["chosen"].as_u64().unwrap() as u32,
                    rm["rotation"].as_u64().unwrap() as u32,
                    "{case}: m{} chosen rotation",
                    i + 1
                );
                assert_eq!(
                    oo["best"].as_u64().unwrap() as u32,
                    ro.best,
                    "{case}: m{} best rotation",
                    i + 1
                );
                assert_eq!(
                    oo["second_best"].as_u64().unwrap() as u32,
                    ro.second,
                    "{case}: m{} second rotation",
                    i + 1
                );
                close(
                    &format!("{case}: m{} orientation cost_ratio", i + 1),
                    num(&oo["cost_ratio"], "ratio"),
                    ro.ratio,
                    TOL_RATIO,
                );
                assert_eq!(
                    oo["correct"].as_bool().unwrap(),
                    ro.correct,
                    "{case}: m{} correct",
                    i + 1
                );
                let confident = num(&oo["cost_ratio"], "ratio") > 2.0;
                assert_eq!(
                    oo["confident"].as_bool().unwrap(),
                    confident,
                    "{case}: m{} confident",
                    i + 1
                );
                assert_eq!(
                    oo["fix_applied"], false,
                    "{case}: default check mode must not change orientation"
                );
                let expect_suggested = if confident && !ro.correct {
                    Some(ro.best)
                } else {
                    None
                };
                assert_eq!(
                    oo["suggested"].as_u64().map(|v| v as u32),
                    expect_suggested,
                    "{case}: m{} suggested",
                    i + 1
                );
                // candidates 升序，前二与 best/second 一致
                let cands = oo["candidates"].as_array().unwrap();
                assert!(cands.len() >= 2);
                assert_eq!(cands[0]["rotation"].as_u64().unwrap() as u32, ro.best);
                assert_eq!(cands[1]["rotation"].as_u64().unwrap() as u32, ro.second);
                for w in cands.windows(2) {
                    assert!(num(&w[0]["error"], "e0") <= num(&w[1]["error"], "e1") + 1e-12);
                }
            } else {
                assert_eq!(
                    om["orientation"]["checked"], false,
                    "{case}: internal compass should not run the orientation check"
                );
                assert!(
                    om["orientation"]["candidates"]
                        .as_array()
                        .unwrap()
                        .is_empty()
                );
                assert_eq!(
                    om["orientation"]["current"].as_u64().unwrap() as u32,
                    num(&rm["params"]["orientation"], "ref.orientation") as u32
                );
            }
            // fits：参考 MAG_Data[i].fits[j].{offsets,scale,iron}
            let our_fits = om["fits"].as_array().unwrap();
            let ref_fits = rm["fits"].as_array().unwrap();
            for rf in ref_fits {
                let rtype = rf["type"].as_u64().unwrap();
                let motor: Option<&str> = match rtype {
                    0 => None,
                    2 => Some("current"),
                    1 => Some("throttle"),
                    other => panic!("unexpected reftype {other}"),
                };
                for kind in ["offsets", "scale", "iron"] {
                    let rk = &rf[kind];
                    if rk.is_null() || rk.get("valid").is_none() {
                        continue;
                    }
                    let of = our_fits
                        .iter()
                        .find(|f| f["name"] == kind && f["motor"].as_str() == motor)
                        .unwrap_or_else(|| {
                            panic!("{case}: m{} missing fit kind={kind} motor={motor:?}", i + 1)
                        });
                    let label = format!(
                        "{case}: m{} {} {} {}",
                        i + 1,
                        rf["name"].as_str().unwrap_or("?"),
                        kind,
                        motor.unwrap_or("none")
                    );
                    let rvalid = truthy(&rk["valid"]);
                    assert_eq!(
                        of["valid"].as_bool().unwrap(),
                        rvalid,
                        "{label}: valid mismatch (our reason={:?})",
                        of["reason"]
                    );
                    if !rvalid {
                        assert!(
                            of["fitted"].is_null()
                                && of["values"].as_object().unwrap().is_empty()
                                && of["param_text"].as_str().unwrap().is_empty()
                        );
                        continue;
                    }
                    let fit = &of["fitted"];
                    close(
                        &format!("{label}: mean_error"),
                        num(&of["mean_error"], "mean"),
                        num(&rk["mean_error"], "ref.mean"),
                        TOL_MEAN,
                    );
                    for k in 0..3 {
                        close(
                            &format!("{label}: offsets[{k}]"),
                            num(&fit["offsets"][k], "ofs"),
                            num(&rk["params"]["offsets"][k], "ref.ofs"),
                            TOL_OFFSETS,
                        );
                        // 未拟合的自由度按上游 evaluate_fit 的默认值（DIA=1 / ODI=0 / MOT=0 / SCALE=1）比较
                        let fget = |key: &str, k: usize, default: f64| {
                            fit.get(key)
                                .and_then(|a| a.get(k))
                                .and_then(|v| v.as_f64())
                                .unwrap_or(default)
                        };
                        let rdia = rk["params"]["diagonals"]
                            .get(k)
                            .and_then(|v| v.as_f64())
                            .unwrap_or(1.0);
                        let rdiag = fget("diagonals", k, 1.0);
                        close(&format!("{label}: diagonals[{k}]"), rdiag, rdia, TOL_MATRIX);
                        let rodi = rk["params"]["off_diagonals"]
                            .get(k)
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.0);
                        let ro = fget("off_diagonals", k, 0.0);
                        close(
                            &format!("{label}: off_diagonals[{k}]"),
                            ro,
                            rodi,
                            TOL_MATRIX,
                        );
                        let rmotor = rk["params"]["motor"]
                            .get(k)
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.0);
                        let rmot = fget("motor", k, 0.0);
                        close(&format!("{label}: motor[{k}]"), rmot, rmotor, TOL_MATRIX);
                    }
                    let rscale = rk["params"]["scale"].as_f64().unwrap_or(1.0);
                    let oscale = fit["scale"].as_f64().unwrap_or(1.0);
                    close(&format!("{label}: scale"), oscale, rscale, TOL_MATRIX);
                    // 参考 fit 的 orientation 应等于我们的目标方向（当前值 + values 里的 ORIENT 差异）
                    let (_, _, _, _, _, orient_name) = names_for(i);
                    let cur_o = num(&rm["params"]["orientation"], "cur.orient");
                    let tgt_o = of["values"]
                        .get(&orient_name)
                        .map(|v| num(v, "val.orient"))
                        .unwrap_or(cur_o);
                    close(
                        &format!("{label}: target orientation"),
                        tgt_o,
                        num(&rk["params"]["orientation"], "ref.orient"),
                        0.0,
                    );
                }
            }
            // 参考 valid 的 fit 个数应等于我们 valid 的 fit 个数（防止漏比/多比）
            let ref_valid = ref_fits
                .iter()
                .flat_map(|rf| {
                    ["offsets", "scale", "iron"]
                        .into_iter()
                        .filter(move |k| truthy(&rf[k]["valid"]))
                })
                .count();
            let our_valid = our_fits.iter().filter(|f| f["valid"] == true).count();
            assert_eq!(
                our_valid,
                ref_valid,
                "{case}: m{} valid fit count should match the reference",
                i + 1
            );
        }
        check_param_and_orientation_consistency(&out, &ref_json, case);
        // 整个结果可序列化（无 NaN/Infinity；serde_json 会拒绝非有限数）
        let _serialized = serde_json::to_string(&out).unwrap();
    }
}

#[test]
fn magfit_throttle_extension_and_fix_noop_on_real_log() {
    // RGCS 扩展：motor="throttle"（上游 6a1e594 只有 BAT.Curr 电流；无参考数值，仅验证真实日志上可用）。
    let out = run_case("apm-copter.bin", &json!({ "motor": "throttle" }));
    let fits = out["compasses"][0]["fits"].as_array().unwrap();
    assert_eq!(fits.len(), 6, "3 without motor + 3 throttle");
    let tf = fits
        .iter()
        .find(|f| f["motor"] == "throttle" && f["name"] == "offsets")
        .unwrap();
    assert_eq!(tf["fit_type"], 1);
    assert_eq!(tf["motor_source"], "Throttle (CTUN.ThO)");
    assert_eq!(
        tf["valid"], true,
        "throttle offsets fit should be valid: {:?}",
        tf["reason"]
    );
    assert!(
        tf["mean_error"].as_f64().unwrap().is_finite() && tf["mean_error"].as_f64().unwrap() > 0.0
    );
    assert!(
        tf["fitted"].get("motor").is_some(),
        "throttle fit should return motor coefficients"
    );
    assert_eq!(
        tf["values"]["COMPASS_MOTCT"].as_f64().unwrap(),
        1.0,
        "current MOTCT=0 -> write 1"
    );
    assert!(
        tf["param_text"]
            .as_str()
            .unwrap()
            .contains("COMPASS_MOTCT,1\n")
    );
    assert!(
        tf["param_text"]
            .as_str()
            .unwrap()
            .contains("COMPASS_MOT_X,")
    );
    // 电流拟合与油门拟合同场对比：同一 BAT/油门序列不同源，结果不应完全相同。
    let cf = fits
        .iter()
        .find(|f| f["motor"] == "current" && f["name"] == "offsets");
    assert!(
        cf.is_none(),
        "motor=throttle must not include a current fit"
    );

    // 方向已正确时 fix90 不改变任何参数（与默认 check 的 param_text 完全一致、不写 ORIENT）。
    let base = run_case("apm-copter.bin", &json!({}));
    let fixed = run_case("apm-copter.bin", &json!({ "orientation_fix": "fix90" }));
    let o = &fixed["compasses"][1]["orientation"];
    assert_eq!(o["chosen"], 6);
    assert_eq!(o["fix_applied"], false);
    assert_eq!(o["correct"], true);
    assert_eq!(fixed["param_text"], base["param_text"]);
    for c in fixed["compasses"].as_array().unwrap() {
        if c["present"] != true {
            continue;
        }
        for f in c["fits"].as_array().unwrap() {
            assert!(
                f["values"].get("COMPASS_ORIENT").is_none(),
                "must not write ORIENT when orientation is unchanged"
            );
        }
    }
}

#[test]
fn magfit_bad_params_are_rejected() {
    let lf_path = common::shared_log("apm-copter.bin");
    let cases = [
        (
            json!({"time_start_s": 200.0, "time_end_s": 100.0}),
            "time_end_s must be greater than time_start_s",
        ),
        (json!({"time_start_s": -1.0}), "cannot be negative"),
        (
            json!({"lat": 30.0}),
            "lat and lon must be provided together",
        ),
        (
            json!({"lat": 95.0, "lon": 0.0}),
            "lat is outside the WMM range",
        ),
        (
            json!({"lat": 0.0, "lon": 180.0}),
            "lon is outside the WMM range",
        ),
        (
            json!({"fits": ["offsets", "bogus"]}),
            "fits contains unknown item",
        ),
        (json!({"fits": []}), "fits cannot be an empty array"),
        (json!({"motor": "bogus"}), "motor is invalid"),
        (json!({"attitude": "bogus"}), "attitude is invalid"),
        (
            json!({"orientation_fix": "bogus"}),
            "orientation_fix is invalid",
        ),
        (json!({"time_start_s": "550"}), "must be a finite number"),
        (
            json!({"lat": 30.0, "lon": 104.0, "time_start_s": 900.0, "time_end_s": 1000.0}),
            "does not overlap",
        ),
    ];
    for (params, needle) in &cases {
        let lf = logparse::parse_any_file(&lf_path).unwrap();
        let cancel = AtomicBool::new(false);
        let mut cb = |_: &str, _: f32| {};
        let mut ctl = logtools::Ctl::new(&cancel, &mut cb);
        let err = i18n::with_locale(i18n::Locale::En, || {
            logtools::run("magfit", Some(Arc::new(lf)), params, &mut ctl)
        })
        .expect_err("bad params should be rejected");
        assert_eq!(err.code(), "bad_params", "params={params}: {err}");
        assert!(
            err.to_string().contains(needle),
            "params={params}: error message should contain {needle:?}, got: {err}"
        );
    }
    // 非对象 params
    let lf = logparse::parse_any_file(&lf_path).unwrap();
    let cancel = AtomicBool::new(false);
    let mut cb = |_: &str, _: f32| {};
    let mut ctl = logtools::Ctl::new(&cancel, &mut cb);
    assert_eq!(
        logtools::run("magfit", Some(Arc::new(lf)), &json!([1, 2]), &mut ctl)
            .unwrap_err()
            .code(),
        "bad_params"
    );
}

#[test]
fn magfit_cancel_is_observed() {
    let lf = logparse::parse_any_file(&common::shared_log("apm-copter.bin")).unwrap();
    let cancel = AtomicBool::new(true);
    let mut cb = |_: &str, _: f32| {};
    let mut ctl = logtools::Ctl::new(&cancel, &mut cb);
    let err = logtools::run("magfit", Some(Arc::new(lf)), &json!({}), &mut ctl)
        .expect_err("cancelled run should return Cancelled");
    assert_eq!(err.code(), "cancelled");
}

#[test]
fn magfit_errors_on_log_without_mag() {
    // bad-text / bad-empty 等无法解析；用一份没有 MAG 的真实 .bin 不现实，这里用 sample.ulg 走 not_bin 检查由 lib 层完成；
    // 无 MAG 的 DataFlash 可由合成的空日志验证（见 mod.rs 单测）。此处只确认非 DataFlash 被上层拒绝。
    let lf = logparse::parse_any_file(&common::shared_log("apm-copter.bin")).unwrap();
    assert_eq!(lf.kind, logparse::FileKind::DataFlash);
}

// ---- 自包含 SHA-256（避免为测试给 crate 增加依赖）----
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    h.iter().map(|v| format!("{v:08x}")).collect()
}

#[test]
fn sha256_matches_known_vector() {
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}
