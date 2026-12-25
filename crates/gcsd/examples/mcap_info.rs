//! `mcap_info` —— 读一份 MCAP 归档，打印结构、通道、时间跨度与样本。
//!
//! 替代 `scripts/mcap-info.py`。那个脚本要 `pip install mcap`，而这台机器上
//! **同一个能力已经在 Rust 里**（`crates/gcsd/src/replay.rs` 用 `mcap::MessageStream`
//! 回放，写侧是 `recorder` 的 foxglove SDK）。为读一眼文件多装一条 Python 依赖，
//! 是纯粹的重复。
//!
//! 用法（等价于 `mcap info` + `mcap cat | head`）：
//!
//! ```text
//! cargo run -p gcsd --example mcap_info -- data/sitl-8s.mcap
//! cargo run -p gcsd --example mcap_info -- data/sitl-8s.mcap --n 2 --json
//! ```
//!
//! `--json` 的输出可以直接在 CI 里断言（字段名与旧 Python 版本一致，便于替换）。

use std::collections::BTreeMap;
use std::fmt::Write as _;

use anyhow::{Context, Result};

#[derive(Default)]
struct Chan {
    count: u64,
    first_ns: Option<u64>,
    last_ns: Option<u64>,
    encoding: String,
    schema_name: String,
    schema_encoding: String,
}

fn main() -> Result<()> {
    let mut path: Option<String> = None;
    let mut n_samples = 5usize;
    let mut json = false;

    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => json = true,
            "--n" => {
                let v = it.next().context("--n is missing a value")?;
                n_samples = v.parse().context("--n must be an integer")?;
            }
            "-h" | "--help" => {
                println!("usage: mcap_info <file.mcap> [--n 5] [--json]");
                return Ok(());
            }
            other => path = Some(other.to_string()),
        }
    }
    let path = path.context("usage: mcap_info <file.mcap> [--n 5] [--json]")?;

    let bytes = std::fs::read(&path).with_context(|| format!("cannot open {path}"))?;
    let stream = mcap::MessageStream::new(&bytes).with_context(|| {
        format!("{path} is not a valid MCAP file (possibly incomplete / missing footer)")
    })?;

    let mut chans: BTreeMap<String, Chan> = BTreeMap::new();
    let mut samples: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut total = 0u64;
    let mut t_min: Option<u64> = None;
    let mut t_max: Option<u64> = None;

    for msg in stream {
        let msg = msg.context("failed to read an MCAP message")?;
        let topic = msg.channel.topic.clone();
        total += 1;
        let e = chans.entry(topic.clone()).or_default();
        e.count += 1;
        e.encoding = msg.channel.message_encoding.clone();
        if let Some(sc) = msg.channel.schema.as_ref() {
            e.schema_name = sc.name.clone();
            e.schema_encoding = sc.encoding.clone();
        }
        e.first_ns = Some(
            e.first_ns
                .map_or(msg.log_time, |v: u64| v.min(msg.log_time)),
        );
        e.last_ns = Some(e.last_ns.map_or(msg.log_time, |v: u64| v.max(msg.log_time)));
        t_min = Some(t_min.map_or(msg.log_time, |v| v.min(msg.log_time)));
        t_max = Some(t_max.map_or(msg.log_time, |v| v.max(msg.log_time)));

        let bucket = samples.entry(topic).or_default();
        if bucket.len() < n_samples {
            // 只做预览：JSON 能解就原样给，不能解就退回十六进制长度提示。
            let text = match std::str::from_utf8(&msg.data) {
                Ok(s) if s.len() <= 512 => s.to_string(),
                Ok(s) => format!("{:.120}... ({} bytes)", s, s.len()),
                Err(_) => format!("<{} bytes of binary>", msg.data.len()),
            };
            bucket.push(text);
        }
    }

    if json {
        let mut out = String::from("{\n");
        let _ = writeln!(out, "  \"path\": \"{}\",", path.replace('\\', "\\\\"));
        let _ = writeln!(out, "  \"message_count\": {total},");
        let _ = writeln!(
            out,
            "  \"duration_s\": {},",
            match (t_min, t_max) {
                (Some(a), Some(b)) => format!("{:.3}", (b - a) as f64 / 1e9),
                _ => "null".to_string(),
            }
        );
        let _ = writeln!(out, "  \"channels\": {{");
        let names: Vec<&String> = chans.keys().collect();
        for (i, name) in names.iter().enumerate() {
            let c = &chans[*name];
            let comma = if i + 1 == names.len() { "" } else { "," };
            let _ = writeln!(
                out,
                "    \"{}\": {{\"count\": {}, \"encoding\": \"{}\", \"schema\": \"{}\", \"schema_encoding\": \"{}\"}}{comma}",
                name.replace('"', ""),
                c.count,
                c.encoding,
                c.schema_name,
                c.schema_encoding
            );
        }
        let _ = writeln!(out, "  }},");
        let _ = writeln!(out, "  \"samples\": {{");
        let names: Vec<&String> = samples.keys().collect();
        for (i, name) in names.iter().enumerate() {
            let comma = if i + 1 == names.len() { "" } else { "," };
            let _ = writeln!(out, "    \"{}\": [", name.replace('"', ""));
            let items = &samples[*name];
            for (j, s) in items.iter().enumerate() {
                let sep = if j + 1 == items.len() { "" } else { "," };
                let _ = writeln!(out, "      {}{sep}", json_string(s));
            }
            let _ = writeln!(out, "    ]{comma}");
        }
        let _ = writeln!(out, "  }}");
        let _ = writeln!(out, "}}");
        println!("{out}");
        return Ok(());
    }

    println!("file      : {path}");
    println!("messages  : {total}");
    if let (Some(a), Some(b)) = (t_min, t_max) {
        println!("time span : {:.3} s", (b - a) as f64 / 1e9);
    }
    println!("channels  : {}", chans.len());
    for (name, c) in &chans {
        println!(
            "  {name:<24} {:>7} msgs  {:.3} s  encoding={} schema={}",
            c.count,
            match (c.first_ns, c.last_ns) {
                (Some(a), Some(b)) => (b - a) as f64 / 1e9,
                _ => 0.0,
            },
            c.encoding,
            c.schema_name
        );
        if let Some(items) = samples.get(name) {
            for s in items {
                println!("      · {s}");
            }
        }
    }
    Ok(())
}

/// JSON 字符串转义：只处理会出现的那几类字符，够用于样本预览。
fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
