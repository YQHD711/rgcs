//! .tlog 体检：cargo run -p logparse --example tlog_report -- <file.tlog>

use std::path::Path;

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("Usage: tlog_report <file.tlog>");
        std::process::exit(2);
    };
    let p = Path::new(&path);
    let t0 = std::time::Instant::now();
    let t = match logparse::tlog::parse_file(p) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("Parse failed: {e}");
            std::process::exit(1);
        }
    };
    let dt = t0.elapsed();

    println!("=== {path} ===");
    println!(
        "File size: {} KB ({} bytes)",
        std::fs::metadata(p).map(|m| m.len() / 1024).unwrap_or(0),
        std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
    );
    println!("Parse time: {:.2} ms", dt.as_secs_f64() * 1e3);
    println!("Records: {}", t.entries.len());
    println!(
        "Trailing bytes: {} (power-loss truncation is normal)",
        t.trailing_bytes
    );

    let counts = t.counts();
    println!("Message types: {}", counts.len());
    for (name, n) in counts.iter().take(12) {
        println!("  {name:<20} {n} records");
    }

    // 时间范围（Unix 微秒 → 相对秒）
    if let (Some(first), Some(last)) = (t.entries.first(), t.entries.last()) {
        let span = (last.time_us.saturating_sub(first.time_us)) as f64 / 1e6;
        println!("Time span: {:.2} s", span);
    }

    // 抽一条 ATTITUDE 看字段
    if let Some(e) = t.entries.iter().find(|e| e.name == "ATTITUDE") {
        println!(
            "ATTITUDE fields: {:?}",
            e.fields.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>()
        );
        if let Some(roll) = e.fields.iter().find(|(k, _)| k == "roll") {
            println!("  first roll = {} (radians, raw unit)", roll.1);
        }
    }
}
