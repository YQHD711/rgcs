//! Brief 的形状、预算与**跨固件覆盖**守门。
//!
//! 三条断言各自钉住一类真实事故：
//! * 体积超了 -> 模型读到被截断的摘要（比没有更糟）
//! * 时间轴有洞 -> 模型把「没记录」误读成「这段正常」
//! * 字段静默丢失 -> 换了固件之后某个通道永远空，而没人发现

use std::path::{Path, PathBuf};
use telemetry::fields::{FIELDS, def_by_name};

const AP: &str = "data/logs/apm-copter.bin";
const PX4: &str = "data/logs/px4-log11.ulg";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn brief_of(rel: &str) -> Option<(logparse::Brief, String)> {
    let p = root().join(rel);
    if !p.exists() {
        return None;
    }
    let lf = logparse::parse_any_file(&p).ok()?;
    let b = logparse::brief(&lf, logparse::Budget::default());
    let json = serde_json::to_string(&b.to_json()).ok()?;
    Some((b, json))
}

#[test]
fn every_log_stays_within_budget() {
    let mut checked = 0;
    for rel in [
        AP,
        PX4,
        "data/logs/sample.bin",
        "data/logs/2026-08-03 14-05-28.bin",
        "data/logs/2026-10-05 13-01-31.bin",
    ] {
        let Some((b, json)) = brief_of(rel) else {
            continue;
        };
        assert!(
            json.len() <= 12_000,
            "{rel}: brief is {} bytes, over the 12 KB budget ({} windows, {} fields)",
            json.len(),
            b.windows.len(),
            b.fields.len()
        );
        checked += 1;
    }
    // 样本日志不进仓库（体积大 + 含真实 GPS 轨迹），所以 CI 上这里一定是 0 个。
    // 这时**跳过而不是失败**：本地有样本时这条守门照常生效，CI 只负责"代码能编译能过测试"。
    if checked == 0 {
        eprintln!("skipping: no sample logs under data/logs (real flight logs are not committed)");
    }
}

#[test]
fn windows_tile_the_whole_timeline() {
    for rel in [AP, PX4] {
        let Some((b, _)) = brief_of(rel) else {
            continue;
        };
        if b.windows.is_empty() {
            continue;
        }
        let first = b.windows[0].t0;
        let last = b.windows[b.windows.len() - 1].t1;
        assert!(
            first.abs() < 1.0,
            "{rel}: first window does not start at 0 ({first})"
        );
        assert!(
            (last - b.file.dur_s).abs() < 1.0,
            "{rel}: last window ends at {last}, log duration {}",
            b.file.dur_s
        );
        for w in b.windows.windows(2) {
            assert!(
                (w[0].t1 - w[1].t0).abs() < 0.2,
                "{rel}: gap between windows {} -> {}",
                w[0].t1,
                w[1].t0
            );
        }
    }
}

#[test]
fn mapping_targets_exist_in_the_dictionary() {
    for fs in logparse::mapping::MAPPINGS {
        assert!(
            def_by_name(fs.target).is_some(),
            "mapping target {} is not in the field dictionary -- was it renamed?",
            fs.target
        );
        assert!(
            !fs.ap.is_empty() || !fs.px4.is_empty(),
            "{}: both sides are empty arrays, which is no mapping at all; it should be in NOT_IN_LOG",
            fs.target
        );
    }
}

/// 字典里每个可聚合字段都必须有归属：要么有映射，要么在 NOT_IN_LOG。
///
/// 这条是防「新加字段忘了映射」的：加字段时字典会编译失败（FieldDef 多两个字段），
/// 补完语义之后如果忘了写源，这条测试会红。
#[test]
fn every_windowable_field_has_a_source_or_a_reason() {
    for f in FIELDS {
        if !f.stat.windowable() {
            continue;
        }
        let mapped = logparse::mapping::MAPPINGS
            .iter()
            .any(|m| m.target == f.name);
        let excused = logparse::mapping::NOT_IN_LOG.contains(&f.name);
        assert!(
            mapped || excused,
            "field {} is neither windowable nor has a log source, and is not listed in NOT_IN_LOG",
            f.name
        );
    }
}

/// 两种固件下同一字段的统计语义必须一致 —— 语义只来自字典，
/// 不允许某个固件的分支偷偷换成别的统计量。
#[test]
fn semantics_do_not_depend_on_firmware() {
    let Some((ap, _)) = brief_of(AP) else {
        return;
    };
    let Some((px4, _)) = brief_of(PX4) else {
        return;
    };
    for a in &ap.fields {
        if let Some(p) = px4.fields.iter().find(|p| p.key == a.key) {
            assert_eq!(
                a.stat, p.stat,
                "{}: the two firmwares use different statistics",
                a.key
            );
            assert_eq!(
                a.unit, p.unit,
                "{}: the display units differ between the two firmwares",
                a.key
            );
        }
    }
}

/// 单位事故的回归钉。这两条都是实测踩出来的：
/// * PX4 的 thrust_body[2] 向下为负，不取反会报 -64%
/// * PX4 的 gps alt 是毫米，当米用会报 436453 m
#[test]
fn px4_units_are_not_1000x_or_negative() {
    let Some((b, _)) = brief_of(PX4) else {
        return;
    };
    if let Some(t) = b.fields.iter().find(|f| f.key == "throttle") {
        assert!(
            (0.0..=120.0).contains(&t.value),
            "throttle = {} %, outside 0..120 -- most likely the NED sign was not handled",
            t.value
        );
    }
    if let Some(g) = b.fields.iter().find(|f| f.key == "gps_alt") {
        assert!(
            g.value.abs() < 20_000.0,
            "gps_alt = {} m, large enough to look like millimeters -> not divided by 1000",
            g.value
        );
    }
}

/// ArduPilot 侧必须有振动通道（PX4 那份日志没有 vibration 消息）。
#[test]
fn ardupilot_exposes_vibration_px4_does_not() {
    let Some((ap, _)) = brief_of(AP) else {
        return;
    };
    for k in ["vibe_x", "vibe_y", "vibe_z"] {
        let f = ap
            .fields
            .iter()
            .find(|f| f.key == k)
            .unwrap_or_else(|| panic!("AP log is missing {k}"));
        assert_eq!(f.stat, telemetry::fields::Stat::Rms, "{k} must be RMS");
        assert!(f.value > 0.0, "{k} = {}, RMS cannot be 0", f.value);
    }
    if let Some((px4, _)) = brief_of(PX4) {
        assert!(
            px4.absent.contains(&"vibe_z"),
            "PX4 has no vibration message; it must appear in absent rather than being given 0"
        );
    }
}
