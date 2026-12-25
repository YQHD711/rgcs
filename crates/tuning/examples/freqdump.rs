//! 频响调试：打印 T 的幅相与相干性表。
//!
//! 用法：cargo run -p tuning --example freqdump -- <log> [--fw=ap|px4] [--maxhz=2]

use std::path::Path;
use tuning::{Firmware, freq};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let fw = if args.iter().any(|a| a == "--fw=px4") {
        Firmware::Px4
    } else {
        Firmware::ArduPilot
    };
    let maxhz: f64 = args
        .iter()
        .find(|a| a.starts_with("--maxhz="))
        .and_then(|a| a.trim_start_matches("--maxhz=").parse().ok())
        .unwrap_or(2.0);
    let Some(path) = args.iter().find(|a| !a.starts_with("--")) else {
        eprintln!("Usage: freqdump <log> [--fw=px4] [--maxhz=2]");
        std::process::exit(2);
    };
    let lf = logparse::parse_any_file(Path::new(path)).expect("failed to parse log");

    let sig = args
        .iter()
        .find(|a| a.starts_with("--sig="))
        .map(|a| a.trim_start_matches("--sig=").to_string())
        .unwrap_or_else(|| "att".into());
    // clippy::type_complexity：这个元组只是本文件里的临时形状，没必要为它起名字
    #[allow(clippy::type_complexity)]
    let (sp, pv): (Vec<(u64, f64)>, Vec<(u64, f64)>) = if sig == "rate" {
        match fw {
            Firmware::ArduPilot => (lf.series("RATE", "RDes"), lf.series("RATE", "R")),
            Firmware::Px4 => (
                lf.series("vehicle_rates_setpoint", "roll"),
                lf.series("vehicle_angular_velocity", "xyz[0]"),
            ),
        }
    } else {
        let roll = logparse::mapping::MAPPINGS
            .iter()
            .find(|m| m.target == "roll")
            .unwrap();
        let pv = logparse::mapping::series_of(&lf, logparse::mapping::sources_for(&lf, roll)[0]);
        let sp: Vec<(u64, f64)> = match fw {
            Firmware::ArduPilot => lf.series("ATT", "DesRoll"),
            Firmware::Px4 => lf.series("vehicle_attitude_setpoint", "roll_body"),
        };
        (sp, pv)
    };
    let shift = sp.first().map(|p| p.0).unwrap_or(0);
    let to_s = |v: Vec<(u64, f64)>| -> Vec<(f64, f64)> {
        v.into_iter()
            .map(|(t, x)| (t.saturating_sub(shift) as f64 / 1e6, x))
            .collect()
    };
    let (sp, pv) = (to_s(sp), to_s(pv));
    let fr = freq::estimate_auto(&sp, &pv, 1024).expect("frequency response estimation failed");
    println!(
        "// {path}  fs={:.1} Hz  nperseg={}  segs={}",
        fr.fs, fr.nperseg, fr.segs
    );
    println!("{:>8} {:>8} {:>9} {:>6}", "f(Hz)", "|T|", "phase", "coh");
    for k in 1..fr.freqs.len() {
        if fr.freqs[k] > maxhz {
            break;
        }
        let (lr, li) = fr.open_loop(k).unwrap_or((f64::NAN, f64::NAN));
        let lm = (lr * lr + li * li).sqrt();
        let lp = li.atan2(lr).to_degrees();
        println!(
            "{:>8.4} {:>8.3} {:>9.1} {:>6.2}   |L|={:.3} argL={:.1}",
            fr.freqs[k],
            fr.mag(k),
            fr.phase_deg(k),
            fr.coh[k],
            lm,
            lp
        );
    }
}
