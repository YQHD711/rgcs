//! 对照实验：**不用** transport 的 `NoEof` 包装，直接量 tokio-serial 的往返。
//!
//! 背景：同一台设备、同一条命令，pyserial(阻塞) 是 0.99 ms/往返，
//! 而走 transport::serial::open(带 NoEof) 是 30.25 ms/往返 —— 差 30 倍。
//! 这个例子把变量拆开：到底是 tokio-serial 慢，还是我们那层包装慢。

use std::time::{Duration, Instant};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut args = std::env::args().skip(1);
    let port = args.next().expect("need PORT");
    let n: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(40);

    let builder = tokio_serial::new(&port, 115200).timeout(Duration::from_millis(500));
    let mut s = tokio_serial::SerialStream::open(&builder)?;
    // 先握手一次
    s.write_all(b"\x21\x20").await?;
    let mut b = [0u8; 2];
    s.read_exact(&mut b).await?;
    println!("handshake done ({:02x} {:02x})", b[0], b[1]);

    let t0 = Instant::now();
    let mut worst = Duration::ZERO;
    for i in 0..n {
        let a = Instant::now();
        s.write_all(b"\x21\x20").await?;
        s.flush().await?;
        let mut buf = [0u8; 2];
        s.read_exact(&mut buf).await?;
        let d = a.elapsed();
        if d > worst {
            worst = d;
        }
        if i % 10 == 0 {
            println!("  #{i}: {:.2} ms", d.as_secs_f64() * 1000.0);
        }
    }
    println!(
        "raw tokio-serial average {:.2} ms, worst {:.1} ms",
        t0.elapsed().as_secs_f64() * 1000.0 / n as f64,
        worst.as_secs_f64() * 1000.0
    );
    Ok(())
}
