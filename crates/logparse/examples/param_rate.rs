//! 分析 tlog 里 PARAM_VALUE 的到达节奏。
//!
//! **为什么需要**：PLAN 阶段 1 的验收条款是"全量 ~2800 参数首次加载 < 200 ms"。
//! 我们实测 1351 条要 808 ms（约 0.6 ms/条），看起来不达标。
//! 但要看清楚这个时间到底花在哪：
//!   * 如果是**飞控自己节流**（PARAM_VALUE 之间固定间隔），那是协议/飞控侧的下限，
//!     换任何地面站都一样快不了；
//!   * 如果是**我们处理慢**（解析、喂服务），那才是我们要修的。
//!
//! 判据：看 PARAM_VALUE 之间的时间间隔分布。
//! 若间隔高度集中在某个值附近 → 飞控节流；若间隔很小但总量大 → 我们处理慢。
//!
//! 用法：cargo run -p logparse --example param_rate -- <file.tlog>

use std::path::Path;

use logparse::tlog;

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: param_rate <file.tlog>");
        std::process::exit(2);
    };

    let t = match tlog::parse_file(Path::new(&path)) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("parse failed: {e}");
            std::process::exit(1);
        }
    };

    let stamps: Vec<u64> = t
        .entries
        .iter()
        .filter(|e| e.name == "PARAM_VALUE")
        .map(|e| e.time_us)
        .collect();

    if stamps.len() < 2 {
        eprintln!("too few PARAM_VALUE entries: {}", stamps.len());
        process_exit(1);
    }

    let mut gaps_us: Vec<u64> = stamps.windows(2).map(|w| w[1] - w[0]).collect();
    gaps_us.sort_unstable();
    let n = gaps_us.len();
    let total_ms = (stamps[stamps.len() - 1] - stamps[0]) as f64 / 1000.0;

    let pct = |p: f64| gaps_us[((n as f64 - 1.0) * p) as usize];
    let mean = gaps_us.iter().sum::<u64>() as f64 / n as f64;

    println!("=== PARAM_VALUE arrival pacing ===");
    println!("count:       {}", stamps.len());
    println!("span:        {total_ms:.1} ms");
    println!("mean gap:    {:.0} µs", mean);
    println!("median gap:  {} µs", pct(0.5));
    println!("p10 / p90:  {} / {} µs", pct(0.1), pct(0.9));
    println!("min / max:   {} / {} µs", gaps_us[0], gaps_us[n - 1]);
    // 判据要看**长尾**，不能只看 p10~p90：
    // 第一次写用 (p90-p10)/mean 判"稳定"，结果被 p90 掩盖了 100 ms 的大停顿，
    // 得出"飞控节流"的错误结论。改用 max/median 看停顿。
    let stall_ratio = gaps_us[n - 1] as f64 / (pct(0.5).max(1)) as f64;
    println!("max/median: {stall_ratio:.1}x");
    // 理想速度（按中位间隔）跑完全表需要多久
    let ideal_ms = (pct(0.5) as f64 * n as f64) / 1000.0;
    println!("ideal at median gap: {ideal_ms:.1} ms (actual {total_ms:.1} ms)");
    // 定位最大的几次停顿：位置 + 该时刻前后有哪些消息
    let mut idx: Vec<usize> = (0..n).collect();
    idx.sort_by_key(|&i| std::cmp::Reverse(gaps_us[i]));
    println!("--- top 5 gaps ---");
    for &i in idx.iter().take(5) {
        let at_ms = (stamps[i + 1] - stamps[0]) as f64 / 1000.0;
        // 这个间隔窗口里还有哪些消息（说明飞控/链路在忙什么）
        let lo = stamps[i];
        let hi = stamps[i + 1];
        let mut others: Vec<(&str, usize)> = Vec::new();
        for e in &t.entries {
            if e.time_us > lo && e.time_us < hi && e.name != "PARAM_VALUE" {
                match others.iter_mut().find(|(nm, _)| *nm == e.name.as_str()) {
                    Some((_, c)) => *c += 1,
                    None => others.push((e.name.as_str(), 1)),
                }
            }
        }
        others.sort_by_key(|(_, c)| std::cmp::Reverse(*c));
        let summary: Vec<String> = others
            .iter()
            .take(4)
            .map(|(nm, c)| format!("{nm}x{c}"))
            .collect();
        println!(
            "  #{:<5} at {:>7.1} ms  gap {:>7.1} ms  other messages: {}",
            i + 1,
            at_ms,
            gaps_us[i] as f64 / 1000.0,
            if summary.is_empty() {
                "(none)".to_string()
            } else {
                summary.join(" ")
            }
        );
    }
    println!("---");
    if stall_ratio > 20.0 {
        println!(
            "RESULT: stalls of {:.0} ms (max {:.1} ms) -- not a steady FC send rate, worth investigating",
            gaps_us[n - 1] as f64 / 1000.0,
            gaps_us[n - 1] as f64 / 1000.0
        );
    } else {
        println!("RESULT: pacing is stable, no long stalls");
    }
    process_exit(0);
}

fn process_exit(code: i32) -> ! {
    std::process::exit(code)
}
