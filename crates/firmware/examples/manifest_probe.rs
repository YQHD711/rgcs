//! 索引探针：解析 `manifest.json.gz`，打印条目数与几个可直接拿来试的 URL。
//!
//! `cargo run -p firmware --release --example manifest_probe -- manifest.json.gz`

use firmware::Manifest;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "manifest.json.gz".into());
    let t0 = std::time::Instant::now();
    let m = Manifest::from_path(std::path::Path::new(&path))?;
    println!(
        "{{ \"entries\": {}, \"parse_ms\": {}, \"vehicles\": {:?} }}",
        m.len(),
        t0.elapsed().as_millis(),
        m.vehicles()
    );
    // `--board <id>`：反查 bootloader 报出来的 board_id 是哪块板
    if let Some(id) = std::env::args()
        .position(|a| a == "--board")
        .and_then(|i| std::env::args().nth(i + 1))
        .and_then(|s| s.parse::<u32>().ok())
    {
        println!("---- board_id {id} ----");
        for e in m.by_board(id).iter().take(8) {
            println!(
                "  {} · {} · board_id {}{}",
                e.vehicletype,
                e.version,
                e.board_id,
                if e.latest { " · LATEST" } else { "" }
            );
            println!("    {}", e.url);
        }
        if m.by_board(id).is_empty() {
            println!(
                "  this board_id is not in the index (it may be a PX4 native board, see board_types.txt)"
            );
        }
        return Ok(());
    }

    // `--usb 3162:0053`：从 Windows 的 VID/PID 反查是哪块板（MP 的「按 USB 识别」就是这条）
    if let Some(spec) = std::env::args()
        .position(|a| a == "--usb")
        .and_then(|i| std::env::args().nth(i + 1))
    {
        let (vid, pid) = spec
            .split_once(':')
            .ok_or("--usb requires VID:PID, e.g. 3162:0053")?;
        let vid = u16::from_str_radix(vid.trim_start_matches("0x"), 16)?;
        let pid = u16::from_str_radix(pid.trim_start_matches("0x"), 16)?;
        println!("---- usb {vid:04x}:{pid:04x} ----");
        match m.by_usb_id(vid, pid) {
            Some(e) => {
                println!(
                    "  {} · {} · board_id {}",
                    e.vehicletype, e.version, e.board_id
                );
                println!("  {}", e.url);
            }
            None => println!(
                "  this VID:PID is not in the index (many bootloaders do not report a USBID)"
            ),
        }
        return Ok(());
    }

    for v in m.vehicles().iter().take(4) {
        let plats = m.platforms(v);
        println!("  {v}: {} boards (latest)", plats.len());
        if let Some(p) = plats.first()
            && let Some(e) = m.latest_for(v, p)
        {
            println!("    {} -> {}", e.label(), e.url);
        }
    }
    Ok(())
}
