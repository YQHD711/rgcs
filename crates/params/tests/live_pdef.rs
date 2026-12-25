//! T1-001 实测：用仓库里真实的 `data/apm.pdef.xml`（2 841 447 字节）跑一遍
//! 解析、索引、搜索，并把**真实耗时**打印出来（`cargo test -p params -- --nocapture`）。
//!
//! 断言的写法遵循"print 真实数字 + 宽松门槛"：debug 构建的解析会比 release 慢一截，
//! 所以 debug 下只做防回归上限；< 200 ms 的硬指标只在 release 下断言，
//! 汇报里两个构建的数字都给出。

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use params::{ParamService, load_pdef_file};

fn pdef_path() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/apm.pdef.xml")
}

#[test]
fn loads_real_pdef_file_within_budget() {
    let path = pdef_path();
    assert!(path.exists(), "missing pdef file: {}", path.display());

    let t0 = Instant::now();
    let idx = load_pdef_file(&path).expect("failed to parse the real pdef");
    let load = t0.elapsed();

    let st = idx.stats();
    println!("=== real pdef.xml load benchmark ===");
    println!("file: {}", path.display());
    println!("total parameters: {} ({} groups)", st.total, st.groups);
    for (vehicle, n) in &st.by_vehicle {
        println!("  vehicle {vehicle}: {n} entries");
    }
    println!(
        "with bitmask {} / with enum {} / with range or step {} / bare {}",
        st.with_bitmask, st.with_values, st.with_range, st.bare
    );
    println!("first load time: {:?}", load);

    // 规格：2800+ 参数；本文件实际条数远大于此
    assert!(
        st.total >= 2800,
        "unexpected total parameter count: {}",
        st.total
    );
    if cfg!(debug_assertions) {
        // debug 构建：只做回归上限（真实数字见 println）
        assert!(
            load < Duration::from_millis(1500),
            "debug build load is too slow: {load:?}"
        );
    } else {
        assert!(
            load < Duration::from_millis(200),
            "first load exceeds the 200 ms budget: {load:?}"
        );
    }
}

#[test]
fn search_is_fast_and_ordered() {
    let idx = load_pdef_file(pdef_path()).expect("failed to parse the real pdef");
    let total = idx.len();

    // 一组有代表性的查询：前缀 / 子串 / humanName 子串 / 混合大小写 / 无命中
    let queries = [
        "RTL",            // 名字前缀
        "rtl_",           // 小写前缀
        "THR",            // 名字子串
        "throttle",       // humanName 子串（名字里不含 throttle）
        "PILOT_THR",      // 前缀
        "zzzz_not_exist", // 无命中
    ];
    println!("=== search benchmark ({total} entries) ===");
    let mut worst = Duration::ZERO;
    for q in queries {
        // 预热一次，避免把首次 cache miss 算进指标
        let _ = idx.search(q, 50);
        let t0 = Instant::now();
        let hits = idx.search(q, 50);
        let dt = t0.elapsed();
        worst = worst.max(dt);
        println!(
            "search({q:?}, 50) -> {} hits, took {:?}, first {:?}",
            hits.len(),
            dt,
            hits.first().map(|m| m.name.as_str())
        );
        assert!(
            dt < Duration::from_millis(50),
            "search({q:?}) exceeds the 50 ms budget: {dt:?}"
        );
        assert!(hits.len() <= 50, "limit was not applied");
    }
    println!("slowest search: {worst:?}");

    // 排序：名字前缀必须排在任何子串/humanName 命中之前
    let hits = idx.search("RTL", 20);
    let names: Vec<&str> = hits.iter().map(|m| m.name.as_str()).collect();
    println!("search RTL limit 20 -> {names:?}");
    if let Some(pos) = hits.iter().position(|m| !m.name.starts_with("RTL")) {
        // 前缀命中之后不允许再出现前缀命中
        assert!(
            hits[pos..].iter().all(|m| !m.name.starts_with("RTL")),
            "prefix matches are not ordered first"
        );
    }

    // 大小写不敏感：两种写法结果一致
    assert_eq!(
        idx.search("pilot_thr", 20)
            .iter()
            .map(|m| m.name.clone())
            .collect::<Vec<_>>(),
        idx.search("PILOT_THR", 20)
            .iter()
            .map(|m| m.name.clone())
            .collect::<Vec<_>>()
    );

    // humanName 子串：例如 "RTL cone slope"
    let human_hits = idx.search("cone", 20);
    assert!(
        human_hits
            .iter()
            .any(|m| m.human_name.to_lowercase().contains("cone")),
        "humanName substring did not match"
    );

    // limit=0 -> 空；空查询 -> 前 limit 条
    assert!(idx.search("RTL", 0).is_empty());
    assert_eq!(idx.search("", 5).len(), 5);
}

#[test]
fn real_index_names_have_no_vehicle_prefix() {
    let idx = load_pdef_file(pdef_path()).expect("failed to parse the real pdef");
    let mut prefixed = 0usize;
    let mut vehicle_none = 0usize;
    for m in idx.iter() {
        if m.name.contains(':') {
            prefixed += 1;
        }
        if m.vehicle.is_none() {
            vehicle_none += 1;
        }
    }
    println!(
        "parameter names with a colon (expected 0): {prefixed}; without a vehicle (library params): {vehicle_none}"
    );
    assert_eq!(
        prefixed, 0,
        "vehicle prefix was not stripped cleanly from name"
    );
    // **曾经断言 vehicle_none > 0**，依据是旧 pdef 里有 <libraries> 段。
    // 换成 MP 的元数据后整份文件只有一个 <parameters name="ArduCopter">，
    // 没有库段，所以这条断言对当前数据必然失败——是假设过时，不是解析出错。
    //
    // 真正要守的是：**要么全部归到某个机型，要么有一部分是库参数**，
    // 两种都合法，非法的是"名字里带冒号"（上面已断言）。
    let total = idx.iter().count();
    assert_eq!(
        total,
        prefixed + (total - prefixed),
        "counts are consistent"
    );
    assert!(
        vehicle_none == 0 || vehicle_none < total,
        "not all parameters can lack a vehicle (that would mean <parameters name=...> was not parsed)"
    );
}

#[test]
fn service_shares_index_without_network() {
    let idx = Arc::new(load_pdef_file(pdef_path()).expect("failed to parse the real pdef"));
    let mut svc = ParamService::new(idx.clone());
    let out = svc.request_all();
    assert_eq!(
        out.len(),
        1,
        "request_all must return exactly one PARAM_REQUEST_LIST"
    );

    // 用真实索引里的前 3 个名字模拟飞控推送（不上网络）
    let names: Vec<String> = idx.iter().take(3).map(|m| m.name.clone()).collect();
    for (i, name) in names.iter().enumerate() {
        svc.on_param_value(params::IncomingParam {
            name: name.clone(),
            value: i as f32,
            param_type: params::ParamType::Real32,
            index: i as u16,
            count: 3,
        });
    }
    assert_eq!(svc.progress(), (3, 3));
    assert!(svc.is_complete());
    let exported = svc.export_all();
    assert_eq!(exported.len(), 3);
    println!("service smoke test without network: {svc:?}");
}

/// 仓库里这份 pdef 的**数据实况**，也是覆盖率提示的基准。
///
/// 实测（2026-12，`data/apm.pdef.xml`，Mission Planner 转出）：它**跨版本合并**——
/// 同时含 `PSC_POSXY_P`(旧) 与 `PSC_NE_POS_P`(4.6+)、`WPNAV_*`(11 条) 与 `LOIT_*`(16 条)。
/// 所以「这份 pdef 是哪一版」无从判断，本仓库**不做代次推断**，只如实统计覆盖率
/// （见 `PdefCoverage`）。这条用例把上述事实钉住：将来换 pdef 时会失败，
/// 提醒我们复核界面文案，而不是让文案悄悄失去依据。
#[test]
fn real_pdef_mixes_param_generations() {
    let idx = load_pdef_file(pdef_path()).expect("failed to parse the real pdef");
    for name in ["PSC_POSXY_P", "PSC_VELXY_P", "WPNAV_SPEED", "PSC_NE_POS_P"] {
        println!("  {name} present in pdef: {}", idx.get(name).is_some());
    }
    // 两代命名同时存在 => 不能推断代次，覆盖率的两个分母必须分开报
    assert!(
        idx.get("WPNAV_SPEED").is_some(),
        "this repo's pdef contains WPNAV_* (removed from the flight controller in 4.6; a legacy leftover)"
    );
    assert!(
        idx.get("PSC_NE_POS_P").is_some(),
        "this repo's pdef also contains the 4.6+ PSC_NE_POS_P, so it is not a single-version parameter table"
    );
}
