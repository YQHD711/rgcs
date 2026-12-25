//! 基准（criterion）—— 与 `tests/perf_guard.rs` 分工明确：
//!
//! * `perf_guard`：**CI 里的退化护栏**，阈值放到 5–10 倍，只拦数量级退化
//!   （runner 噪声大，卡紧会天天误报，最后没人看）。
//! * 这里：**本地的可追踪数字**，给出中位数/置信区间与历史对比曲线，
//!   用来回答「这次改动让帧编码快了还是慢了 5%」。不进 CI。
//!
//! 跑法：
//!
//! ```text
//! cargo bench -p server                 # 全部
//! cargo bench -p server -- frame_encode # 只跑一个
//! ```
//!
//! 结果落在 `target/criterion/`（HTML 报告与历史 JSON）。

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use server::protocol::{encode_telemetry, entries_from_mask};
use telemetry::Aggregator;

/// 60 字段的全量帧编码：这是 20–50 Hz 热路径上唯一不可省的分配。
fn frame_encode(c: &mut Criterion) {
    let mut t = Aggregator::new();
    for id in 1..=60u16 {
        t.set(id, id as f32 * 0.1);
    }
    let mask = t.take_dirty();
    let mut entries = Vec::with_capacity(64);

    c.bench_function("frame_encode/60_fields", |b| {
        b.iter(|| {
            entries.clear();
            entries_from_mask(mask, |id| t.value(id), &mut entries);
            black_box(encode_telemetry(1, 12.34, &entries))
        });
    });
}

/// dirty 位图扫描：每次推送都要做，字段数变化时必须仍是 O(置位数)。
fn dirty_mask(c: &mut Criterion) {
    let mut t = Aggregator::new();
    for id in 1..=60u16 {
        t.set(id, 0.5);
    }
    c.bench_function("aggregator/dirty_mask_scan", |b| {
        b.iter(|| {
            t.mark_all_dirty();
            black_box(t.take_dirty())
        });
    });
}

/// 参数搜索：5855 条 pdef 索引上的模糊匹配（界面每敲一个字母跑一次）。
///
/// 找不到 `data/apm.pdef.xml` 就跳过——基准不该因为缺数据文件而失败。
fn param_search(c: &mut Criterion) {
    let Ok(idx) = params::load_pdef_file(std::path::Path::new("../../data/apm.pdef.xml")) else {
        eprintln!(
            "Skipping param_search: data/apm.pdef.xml not found (cwd should be crates/server)"
        );
        return;
    };
    let mut g = c.benchmark_group("params");
    for q in ["rll", "ATC_RAT", "batt"] {
        g.bench_function(format!("search/{q}"), |b| {
            b.iter(|| black_box(idx.search(black_box(q), 50)));
        });
    }
    g.finish();
}

criterion_group!(benches, frame_encode, dirty_mask, param_search);
criterion_main!(benches);
