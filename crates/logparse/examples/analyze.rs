//! 飞行概要体检工具：三种格式各喂一遍，打印「打开日志后第一眼要看的那些数」。
//!
//! 用法：cargo run -p logparse --example analyze -- <file> [more files ...]
//!
//! 为什么单做一个 example 而不是只靠测试：测试只能断言"我知道要断言的"，
//! 而真机日志里的坑往往在**没人想到要断言的字段**上（模式号不认识、GPS 全程
//! 没定位、高度来源缺失……）。这个工具的输出就是验收时要人眼扫一遍的东西。

use std::path::Path;

use logparse::{FileKind, parse_any_file};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: analyze <file> [more files ...]");
        std::process::exit(2);
    }
    // --peek=MSG：顺手打印某个消息的前几条，排查"为什么这一项是 0"用
    let peek_msg = args
        .iter()
        .position(|a| a.starts_with("--peek="))
        .map(|i| args[i].trim_start_matches("--peek=").to_string());
    for path in args.iter().filter(|a| !a.starts_with("--peek=")) {
        one(Path::new(path), peek_msg.as_deref());
        println!();
    }
}

/// --peek 打印：某个消息的前几条全部字段（排查"为什么哪一项是 0"用）。
fn peek(log: &logparse::LogFile, msg: &str, n: usize) {
    let Some(f) = log.format_by_name(msg) else {
        println!("  peek {msg}: no such message in the log");
        return;
    };
    let tid = f.type_id;
    println!("  peek {msg}: format {:?}", f.columns);
    for m in log.messages.iter().filter(|m| m.type_id == tid).take(n) {
        let row: Vec<String> = log
            .fields_of(m)
            .iter()
            .map(|(k, v)| match v {
                logparse::FieldValue::F64(x) => format!("{k}={x:.3}"),
                logparse::FieldValue::I64(x) => format!("{k}={x}"),
                logparse::FieldValue::Bytes(b) => format!("{k}=<{}b>", b.len()),
            })
            .collect();
        println!("    t={:.2}s {}", m.time_us as f64 / 1e6, row.join(" "));
    }
}

fn one(path: &Path, peek_msg: Option<&str>) {
    println!("=== {} ===", path.display());
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let t0 = std::time::Instant::now();
    let log = match parse_any_file(path) {
        Ok(l) => l,
        Err(e) => {
            println!("parse failed: {e}");
            return;
        }
    };
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    let a = logparse::analyze(&log);

    println!(
        "format {:?} / firmware {} / version {:?}",
        match log.kind {
            FileKind::DataFlash => "DataFlash",
            FileKind::Ulog => "ULog",
            FileKind::Tlog => "tlog",
        },
        a.autopilot,
        a.firmware
    );
    println!(
        "size {:.2} MB / parse {:.1} ms / records {} / message types {} / params {} / duration {:.1} s",
        size as f64 / 1_048_576.0,
        ms,
        a.records,
        a.messages,
        a.params,
        a.duration_s
    );
    println!(
        "flight: armed {:.1} s / max altitude {:.1} m / max ground speed {:.1} m/s / distance {:.0} m",
        a.flight.airborne_s, a.flight.max_alt_m, a.flight.max_speed_ms, a.flight.distance_m
    );
    let modes: Vec<String> = a
        .flight
        .modes
        .iter()
        .map(|m| format!("{:.1}s {}", m.t_s, m.name))
        .collect();
    println!(
        "modes: {}",
        if modes.is_empty() {
            "(none)".into()
        } else {
            modes.join(" -> ")
        }
    );

    println!("events: {}, first 8:", a.events.len());
    for e in a.events.iter().take(8) {
        println!("  [{:>5}] {:.1}s {}", e.level, e.t_s, e.text);
    }
    println!("checks: {}:", a.checks.len());
    for c in &a.checks {
        println!("  [{:>5}] {}: {}", c.level, c.name, c.detail);
    }
    for n in &a.notes {
        println!("  note: {n}");
    }
    if let Some(msg) = peek_msg {
        peek(&log, msg, 5);
    }
    // 解析统计：真机日志"不完美"是常态，这里必须能一眼看到
    let s = &log.stats;
    if log.has_problems() {
        println!(
            "parse stats: resync {} bytes / unknown type {} / truncated {} / malformed FMT {} / length mismatch {}",
            s.resync_bytes, s.unknown_type, s.truncated, s.malformed_fmt, s.length_mismatch
        );
    }
}
