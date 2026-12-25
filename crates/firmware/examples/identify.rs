//! 只读识别：在**不擦除、不写入**的前提下问 bootloader 它是谁。
//!
//! ```text
//! cargo run -p firmware --example identify -- COM9 [115200]
//! ```
//!
//! 做的事只有 `GET_SYNC` + `GET_DEVICE(1..4)`（+ 可选 `GET_VERSION` / `GET_CRC`），
//! 都是只读命令，**不会碰 flash**。

use std::time::Duration;

use firmware::{Bootloader, port};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let port_name = args.next().unwrap_or_else(|| {
        eprintln!("Usage: identify <PORT> [BAUD] [--read-flash]");
        std::process::exit(2);
    });
    let baud: u32 = args.next().and_then(|s| s.parse().ok()).unwrap_or(115200);
    let read_flash = std::env::args().any(|a| a == "--read-flash");

    println!("Opening {port_name} @ {baud}");
    let io = port::open(&port_name, baud)?;
    let mut bl = Bootloader::new(io);

    println!("GET_SYNC (up to 20 attempts)...");
    if let Err(e) = bl.sync(20) {
        println!("  No bootloader response: {e}");
        println!(
            "  Note: the device may be running firmware normally (the bootloader only exists briefly at reset / while BOOT is held),"
        );
        println!("        or this serial port is not a flight controller at all.");
        return Ok(());
    }
    println!("  Sync succeeded: device is in the bootloader");

    let info = bl.identify()?;
    println!("---- bootloader self-report ----");
    println!("  bl_rev      : {}", info.bl_rev);
    println!("  board_id    : {}", info.board_id);
    println!("  board_rev   : {}", info.board_rev);
    println!(
        "  flash_size  : {} bytes ({:.1} KB)",
        info.flash_size,
        info.flash_size as f64 / 1024.0
    );
    if let Some(v) = bl.version_string() {
        println!("  BL version string: {v:?}");
    }

    // READ_MULTI 默认不发：PX4 的 bootloader 没有实现它，
    // 实测发过去设备会复位、USB 重新枚举。
    if read_flash {
        println!("---- Probing flash header (explicitly enabled) ----");
        match bl.read_multi(252) {
            Ok(head) => {
                if head.iter().all(|b| *b == 0xFF) {
                    println!(
                        "  Header is all 0xFF: flash is erased, cannot determine the original board"
                    );
                } else {
                    let txt: String = head
                        .iter()
                        .map(|b| {
                            if (0x20..0x7f).contains(b) {
                                *b as char
                            } else {
                                '.'
                            }
                        })
                        .collect();
                    println!("  Header ASCII: {txt}");
                }
            }
            Err(e) => println!("  Read failed ({e})"),
        }
    }

    let blank = firmware::crc::flash_crc(&[], info.flash_size);
    println!("---- Current flash fingerprint (read-only) ----");
    println!("  Blank chip CRC : 0x{blank:08x}");
    match bl.read_crc(Duration::from_secs(30)) {
        Ok(c) if c == blank => println!("  Device CRC     : 0x{c:08x} -> **flash is blank**"),
        Ok(c) => println!("  Device CRC     : 0x{c:08x} -> already contains firmware"),
        Err(e) => println!("  CRC read failed: {e}"),
    }
    println!("---- All of the above is read-only; flash was not modified ----");
    Ok(())
}
