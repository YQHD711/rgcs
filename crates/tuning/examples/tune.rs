//! Run diagnostics on a real log and print the JSON the MCP tool would return.
//!
//! Usage: cargo run -p tuning --example tune -- <log> [--fw=ap|px4] [--params]

use std::path::Path;
use tuning::{Firmware, LogSlices, analyze};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let fw = if args.iter().any(|a| a == "--fw=px4") {
        Firmware::Px4
    } else {
        Firmware::ArduPilot
    };
    let Some(path) = args.iter().find(|a| !a.starts_with("--")) else {
        eprintln!("Usage: tune <log> [--fw=ap|px4]");
        std::process::exit(2);
    };
    let lf = match logparse::parse_any_file(Path::new(path)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Failed to parse log: {e}");
            std::process::exit(1);
        }
    };

    // Parameters: use the PARM/ULog parameter snapshot from the log (the same
    // snapshot the ground station pulls from the flight controller).
    let params: Vec<(String, f64)> = lf.params.clone();

    // Attitude loop: setpoint angle vs actual angle. Resolve the roll entry via
    // the mapping table so the DataFlash-degrees / PX4-quaternion difference is
    // not repeated here.
    let roll_src = logparse::mapping::MAPPINGS
        .iter()
        .find(|m| m.target == "roll")
        .expect("mapping table must contain roll");
    let att_pv =
        logparse::mapping::series_of(&lf, logparse::mapping::sources_for(&lf, roll_src)[0]);
    let att_sp = logparse::mapping::roll_setpoint_rad(&lf);

    // Rate loop
    let (rate_sp, rate_pv) = match fw {
        Firmware::ArduPilot => (lf.series("RATE", "RDes"), lf.series("RATE", "R")),
        Firmware::Px4 => (
            lf.series("vehicle_rates_setpoint", "roll"),
            lf.series("vehicle_angular_velocity", "xyz[0]"),
        ),
    };

    let shift = att_sp.first().map(|p| p.0).unwrap_or(0);
    let to_s = |v: Vec<(u64, f64)>| -> Vec<(f64, f64)> {
        v.into_iter()
            .map(|(t, x)| (t.saturating_sub(shift) as f64 / 1e6, x))
            .collect()
    };

    let logs = LogSlices {
        att_sp: to_s(att_sp),
        att_pv: to_s(att_pv),
        rate_sp: to_s(rate_sp),
        rate_pv: to_s(rate_pv),
        axis: "roll",
    };
    let (f, r) = (logs.att_sp.len(), logs.att_pv.len());
    let rep = analyze(fw, &params, Some(&logs));
    println!("// input: {path}  attitude sp/pv = {f}/{r}");
    println!("{}", serde_json::to_string_pretty(&rep.to_json()).unwrap());
}
