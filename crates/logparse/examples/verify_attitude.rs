//! T0-017：姿态对照验收 —— 把**地面站收到的**与**飞控内部记录的**按时间对齐比较。
//!
//! REVIEW 1.2 原条款"姿态差异 < 0.5°"不可判定：跟谁比？怎么对齐？
//! 这里给出可判定的做法：
//!
//!   *.tlog  （地面站视角，ATTITUDE，弧度，time_boot_ms）
//!   *.BIN   （飞控内部，ATT，度，TimeUS/1000）
//!
//! 两边都有 `time_boot_ms`（都是从飞控开机算起），按它对齐取最近邻，
//! 比较 roll/pitch/yaw，输出最大/平均差异（度）。
//!
//! 判据：**差值 < 0.5°** 通过。注意这是"我们收到的 == 飞控记录的"，
//! 不等于"与 Mission Planner 一致"——后者需要 MP 的日志。
//!
//! 用法：cargo run -p logparse --example verify_attitude -- a.tlog b.BIN

use std::path::Path;

use logparse::tlog;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("Usage: verify_attitude <file.tlog> <file.BIN>");
        std::process::exit(2);
    }
    let (tlog_path, bin_path) = (&args[1], &args[2]);

    // ---- 地面站这边：tlog 里的 ATTITUDE（弧度 -> 度）----
    let tl = match tlog::parse_file(Path::new(tlog_path)) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("tlog parse failed: {e}");
            std::process::exit(1);
        }
    };
    let mut ours: Vec<(u64, [f64; 3])> = Vec::new();
    for e in tl.entries.iter().filter(|e| e.name == "ATTITUDE") {
        let get = |k: &str| -> Option<f64> {
            e.fields
                .iter()
                .find(|(n, _)| n == k)
                .and_then(|(_, v)| v.parse().ok())
        };
        let (Some(roll), Some(pitch), Some(yaw), Some(ms)) =
            (get("roll"), get("pitch"), get("yaw"), get("time_boot_ms"))
        else {
            continue;
        };
        let r = |x: f64| x.to_degrees();
        ours.push((ms as u64, [r(roll), r(pitch), r(yaw)]));
    }

    // ---- 飞控这边：BIN 里的 ATT ----
    let lf = match logparse::parse_file(Path::new(bin_path)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("BIN parse failed: {e}");
            std::process::exit(1);
        }
    };
    let mut fc: Vec<(u64, [f64; 3])> = Vec::new();
    for m in &lf.messages {
        let Some(fmt) = lf.format_of(m) else { continue };
        if fmt.name != "ATT" {
            continue;
        }
        let val = |name: &str| -> Option<f64> {
            match lf.field(m, name)? {
                logparse::FieldValue::F64(v) => Some(v),
                logparse::FieldValue::I64(v) => Some(v as f64),
                logparse::FieldValue::Bytes(_) => None,
            }
        };
        let (Some(us), Some(roll), Some(pitch), Some(yaw)) =
            (val("TimeUS"), val("Roll"), val("Pitch"), val("Yaw"))
        else {
            continue;
        };
        fc.push((us as u64 / 1000, [roll, pitch, yaw]));
    }

    if ours.is_empty() || fc.is_empty() {
        eprintln!(
            "Not enough samples: {} tlog ATTITUDE, {} BIN ATT",
            ours.len(),
            fc.len()
        );
        process_exit(1);
    }

    // ---- 按 time_boot_ms 取最近邻（飞控的日志频率与收到的不同，不能按索引配）----
    fc.sort_by_key(|x| x.0);
    let mut diffs: Vec<[f64; 3]> = Vec::new();
    let mut worst_ms = 0u64;
    for (ms, a) in &ours {
        // 二分找最近的
        let idx = fc.partition_point(|x| x.0 < *ms);
        let cand = [idx.saturating_sub(1), idx.min(fc.len() - 1)];
        let mut best = None;
        for c in cand {
            let dt = fc[c].0.abs_diff(*ms);
            if best.is_none_or(|(bd, _): (u64, usize)| dt < bd) {
                best = Some((dt, c));
            }
        }
        let Some((dt, c)) = best else { continue };
        if dt > 200 {
            continue; // 时间对不上（>200ms）就不比
        }
        worst_ms = worst_ms.max(dt);
        let b = fc[c].1;
        // yaw 要按**最小角差**比：DataFlash 的 ATT.Yaw 是 0..360（或 -180..180，
        // 随固件版本变），MAVLink 的 ATTITUDE.yaw 是 -π..π。直接相减会得到一个
        // 恒定的 360 偏差——那不是姿态差异，是两边的角度约定不同。
        let angdiff = |x: f64, y: f64| -> f64 {
            let d = (x - y).rem_euclid(360.0);
            if d > 180.0 { 360.0 - d } else { d }
        };
        diffs.push([
            (a[0] - b[0]).abs(),
            (a[1] - b[1]).abs(),
            angdiff(a[2], b[2]),
        ]);
    }

    if diffs.is_empty() {
        eprintln!("No alignable samples (time windows do not overlap?)");
        process_exit(1);
    }

    let n = diffs.len();
    let max = diffs.iter().fold([0f64; 3], |mut acc, d| {
        for i in 0..3 {
            acc[i] = acc[i].max(d[i]);
        }
        acc
    });
    let avg = diffs.iter().fold([0f64; 3], |mut acc, d| {
        for i in 0..3 {
            acc[i] += d[i];
        }
        acc
    });
    let avg = [avg[0] / n as f64, avg[1] / n as f64, avg[2] / n as f64];

    println!("=== Attitude comparison (T0-017) ===");
    println!("tlog ATTITUDE: {} records", ours.len());
    println!("BIN  ATT:      {} records", fc.len());
    println!("Aligned samples: {n} (max time offset {worst_ms} ms)");
    println!(
        "Max difference: roll {:.3}°  pitch {:.3}°  yaw {:.3}°",
        max[0], max[1], max[2]
    );
    println!(
        "Average difference: roll {:.3}°  pitch {:.3}°  yaw {:.3}°",
        avg[0], avg[1], avg[2]
    );
    let ok = max[0] < 0.5 && max[1] < 0.5 && max[2] < 0.5;
    println!("---");
    println!(
        "{}",
        if ok {
            "RESULT: PASS (< 0.5°)"
        } else {
            "RESULT: FAIL"
        }
    );
    process_exit(if ok { 0 } else { 1 });
}

fn process_exit(code: i32) -> ! {
    std::process::exit(code)
}
