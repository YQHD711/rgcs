//! 往返延迟探针：一条 `GET_SYNC` 往返到底要多久（走**阻塞**串口）。
//!
//! ```text
//! cargo run -p firmware --example bl_bench -- COM9 [次数]
//! ```
//!
//! 与 `bench2` 对照：那个走 tokio-serial。
//! 实测（Windows / Pixhawk 6C BL）：本探针 ~1.0 ms，bench2 ~30.3 ms。

use std::time::{Duration, Instant};

use firmware::{Bootloader, port};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let port_name = args.next().unwrap_or_else(|| {
        eprintln!("usage: bl_bench <PORT> [count]");
        std::process::exit(2);
    });
    let n: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(50);

    let io = port::open(&port_name, 115200)?;
    let mut bl = Bootloader::new(io);
    bl.sync(20)?;
    println!("handshake ok, starting {n} GET_SYNC round trips (blocking serial)");

    let t0 = Instant::now();
    let mut worst = Duration::ZERO;
    for i in 0..n {
        let a = Instant::now();
        bl.cmd(0x21, &[], 0, "GET_SYNC", Duration::from_millis(500))?;
        let d = a.elapsed();
        if d > worst {
            worst = d;
        }
        if i % 10 == 0 {
            println!("  #{i}: {:.2} ms", d.as_secs_f64() * 1000.0);
        }
    }
    println!(
        "mean {:.2} ms/trip, worst {:.1} ms ({} trips, {:.1} ms total)",
        t0.elapsed().as_secs_f64() * 1000.0 / n as f64,
        worst.as_secs_f64() * 1000.0,
        n,
        t0.elapsed().as_secs_f64() * 1000.0
    );
    Ok(())
}
