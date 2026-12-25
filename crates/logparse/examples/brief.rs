//! 打印一份日志的 Brief（给模型的摘要），并报告它的体积。
//!
//! 用法：cargo run -p logparse --example brief -- <file> [--compact]

use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("Usage: brief <file> [--compact]");
        std::process::exit(2);
    }
    let compact = args.iter().any(|a| a == "--compact");
    for path in args.iter().filter(|a| !a.starts_with("--")) {
        let lf = match logparse::parse_any_file(Path::new(path)) {
            Ok(l) => l,
            Err(e) => {
                println!("{path}: parse failed: {e}");
                continue;
            }
        };
        let b = logparse::brief(&lf, logparse::Budget::default());
        let v = b.to_json();
        let s = if compact {
            serde_json::to_string(&v).unwrap_or_default()
        } else {
            serde_json::to_string_pretty(&v).unwrap_or_default()
        };
        println!("=== {path} ===");
        println!(
            "JSON bytes {} / about {} tokens (estimated at 3.5 bytes/token)",
            s.len(),
            s.len() / 4
        );
        println!("{s}");
    }
}
