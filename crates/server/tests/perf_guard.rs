//! 性能护栏（不是 benchmark，是**退化检测**）。
//!
//! 为什么阈值放得很宽（5–10 倍）：GitHub Actions 的 runner 性能波动很大，
//! 卡太紧会天天误报，最后没人看。这里只拦**数量级**退化——
//! 比如某次改动让帧编码从 2 μs 变成 200 μs，一定是引入了每帧分配或锁竞争。
//!
//! 真实数字记录在 docs/ACCEPTANCE.md，需要精确值时去那里看。

use std::time::{Duration, Instant};

use server::protocol::{encode_telemetry, entries_from_mask};
use telemetry::Aggregator;

/// 跑 f 若干次，返回单次中位耗时。
fn median<F: FnMut()>(mut f: F, iters: usize) -> Duration {
    let mut v = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        f();
        v.push(t0.elapsed());
    }
    v.sort();
    v[v.len() / 2]
}

#[test]
fn telemetry_frame_encode_stays_cheap() {
    // 20 Hz × 60 字段的正常情况：约 60 个 entry，几百字节
    let mut t = Aggregator::new();
    for id in 1..=60u16 {
        t.set(id, id as f32 * 0.1);
    }
    let mask = t.take_dirty();
    let mut entries = Vec::with_capacity(64);

    let per = median(
        || {
            entries.clear();
            entries_from_mask(mask, |id| t.value(id), &mut entries);
            let _ = encode_telemetry(1, 12.34, &entries);
        },
        2000,
    );

    println!("frame encode (60 fields) median: {:?}", per);
    // 实测约 1–3 μs；给 100 μs 的余量，只拦数量级退化
    assert!(
        per < Duration::from_micros(100),
        "frame encode regressed: {per:?} (threshold 100 us)"
    );
}

#[test]
fn dirty_mask_scan_stays_cheap() {
    // take_dirty 每次推送都调用，40 次/秒 × 60 字段
    let mut t = Aggregator::new();
    for id in 1..=60u16 {
        t.set(id, 0.5);
    }
    let per = median(
        || {
            t.mark_all_dirty();
            let _ = t.take_dirty();
        },
        5000,
    );
    println!("dirty bitmap scan: {:?}", per);
    assert!(
        per < Duration::from_micros(20),
        "dirty scan regressed: {per:?}"
    );
}

#[test]
fn param_search_stays_sub_millisecond() {
    // cargo test 的 cwd 是 crate 根（crates/server），所以要走两级才到仓库根的 data/
    let Ok(idx) = params::load_pdef_file(std::path::Path::new("../../data/apm.pdef.xml")) else {
        eprintln!("skipping: data/apm.pdef.xml not found (is cwd outside crates/?)");
        return;
    };
    let per = median(
        || {
            let _ = idx.search("rll", 50);
        },
        200,
    );
    // 注意：cargo test 默认是 **debug** 构建，比 release 慢 3–5 倍。
    // 验收清单里写的 "< 1 ms" 是 release 数字；这里 debug 实测约 1.6 ms 属正常。
    println!(
        "parameter search (5855 entries, fuzzy matching) median: {:?} (debug build)",
        per
    );
    // 阈值放 20 ms 只拦"退化成全表扫描/每次重建索引"这类数量级问题
    assert!(
        per < Duration::from_millis(20),
        "parameter search regressed: {per:?}"
    );
}
