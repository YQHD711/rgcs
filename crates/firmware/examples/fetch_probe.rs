//! 下载探针：在同一条网络上对比「单连接」与「分片并发」。
//!
//! ```text
//! cargo run -p firmware --release --example fetch_probe -- <url>            # 分片并发（默认）
//! cargo run -p firmware --release --example fetch_probe -- <url> --single   # 单连接
//! cargo run -p firmware --release --example fetch_probe -- <url> --no-cache # 忽略缓存
//! cargo run -p firmware --release --example manifest_probe -- manifest.json.gz
//! ```
//!
//! 这是**可复现**的那一半：`docs/ACCEPTANCE` 里的网络加速结论必须能靠它重跑。
//! （另一半是真机刷写，见 proto/firmware.md §6 的「没有验证」清单。）

use std::time::Instant;

use firmware::source::{DlCfg, Downloader, Mirror, MirrorKind};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let url = args.first().cloned().unwrap_or_else(|| {
        eprintln!("Usage: fetch_probe <url> [--single] [--no-cache] [--chunk-kb N] [--conc N]");
        std::process::exit(2);
    });
    let single = args.iter().any(|a| a == "--single");
    let no_cache = args.iter().any(|a| a == "--no-cache");
    // **默认不覆盖 DlCfg 的默认值**：探针的默认值一旦和产品默认值不一致，
    // 测出来的就不是产品行为（本项目 PITFALLS 里的老问题）。
    let chunk_kb = arg_num(&args, "--chunk-kb");
    let conc = arg_num(&args, "--conc");

    let dir = std::env::temp_dir().join("rgcs-firmware-probe");
    if no_cache {
        let _ = std::fs::remove_dir_all(&dir);
    }
    let mut cfg = DlCfg {
        mirrors: Vec::<Mirror>::new(),
        timeout: std::time::Duration::from_secs(60),
        max_bytes: 64 * 1024 * 1024,
        ..DlCfg::default()
    };
    if single {
        cfg.concurrency = 1;
        cfg.chunk = 64 * 1024 * 1024;
    } else {
        if let Some(c) = conc {
            cfg.concurrency = c as usize;
        }
        if let Some(k) = chunk_kb {
            cfg.chunk = k * 1024;
        }
    }
    // Downloader::new 会吃掉 cfg，先记下实际生效的参数（打印用）
    let effective_conc = cfg.concurrency;
    let effective_chunk = cfg.chunk;
    let dl = Downloader::new(dir, cfg);
    let mut last_emit = Instant::now();
    let mut progress = |done: u64, total: u64| {
        if last_emit.elapsed() < std::time::Duration::from_millis(500) {
            return;
        }
        last_emit = Instant::now();
        let pct = done.saturating_mul(100).checked_div(total).unwrap_or(0);
        eprint!("\r{pct:3}%  {:>10} / {}", done, total);
    };
    let t0 = Instant::now();
    let got = dl.fetch(&url, &mut progress, &|| false)?;
    let el = t0.elapsed().as_secs_f64();
    eprintln!();
    println!(
        "{{\"mode\":\"{}\",\"bytes\":{},\"elapsed_s\":{:.2},\"kbps\":{:.1},\"from_cache\":{},\"source\":\"{}\",\"path\":\"{}\"}}",
        // 按**实际生效的配置**标注，不是按参数：4 MB 分片下 1.4 MB 的文件走的是单连接
        if effective_conc == 1 || effective_chunk >= 4 * 1024 * 1024 {
            "plain"
        } else {
            "ranged"
        },
        got.bytes,
        el,
        got.bytes as f64 / 1024.0 / el.max(0.001),
        got.from_cache,
        got.source,
        got.path.display()
    );
    Ok(())
}

fn arg_num(args: &[String], key: &str) -> Option<u64> {
    let i = args.iter().position(|a| a == key)?;
    args.get(i + 1)?.parse().ok()
}

#[allow(dead_code)]
fn _mirror_example() -> Mirror {
    // 留一个可编译的镜像示例：配置 `data/firmware.json` 时就是这个形状
    Mirror {
        id: "self-hosted mirror".into(),
        kind: MirrorKind::Prefix,
        value: "https://gcs.example.cn/ardupilot/".into(),
    }
}
