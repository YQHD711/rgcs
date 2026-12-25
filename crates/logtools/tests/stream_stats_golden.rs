//! StreamStats 黄金回归：对真实 ArduPilot WebTools（commit 6a1e594）在 Edge 中实际运行页面得到的
//! `log.stats()`、composition 饼图、`total_rate` 与 `data_rates` 逐项容差断言。
//!
//! 参考元数据（上游版本、日志 SHA-256、参数、容差、cases）见
//! `tests/fixtures/stream_stats/golden.json`；原始参考输出为同目录 `reference_*.json`。
//! 输入日志：共享夹具 `tests/fixtures/_shared/logs/sample.bin`（3.9 MB）与 `apm-copter.bin`（3.6 MB），
//! 均源自 data/logs；唯一真源，来源/大小/SHA-256 见该目录 README。
//! 参考的 5 个场景（bits/messages × window 10/1/2 s）在 fixtures 中都有真实页面输出。
//!
//! 说明：WebTools StreamStats 没有时间窗/最小频率过滤/抽稀，这些是 RGCS 扩展，在模块内单测
//! （合成 DataFlash 日志）覆盖；本文件只对真实页面输出做黄金对标。

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use logtools::{Ctl, stream_stats};
use serde_json::Value;

mod common;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/stream_stats")
}

fn load_json(path: &PathBuf) -> Value {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()))
}

fn run_case(log: &logparse::LogFile, params: &Value) -> Value {
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    stream_stats::run(log, params, &mut ctl).expect("stream_stats::run must succeed")
}

fn as_f64(v: &Value) -> f64 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}"))
}

fn close(actual: f64, expected: f64, abs: f64, rel: f64) -> bool {
    let d = (actual - expected).abs();
    d <= abs + rel * expected.abs()
}

fn assert_close(actual: f64, expected: f64, abs: f64, rel: f64, what: &str) {
    assert!(
        close(actual, expected, abs, rel),
        "{what}: actual={actual} expected={expected} diff={} (tol abs={abs} rel={rel})",
        (actual - expected).abs()
    );
}

#[test]
fn golden_against_real_webtools_streamstats() {
    let dir = fixture_dir();
    let golden = load_json(&dir.join("golden.json"));
    let tol = &golden["tolerances"];
    let time_abs = as_f64(&tol["series_time_s_abs"]);
    let rate_abs = as_f64(&tol["series_rate_abs"]);
    let rate_rel = as_f64(&tol["series_rate_rel"]);
    let derived_rel = as_f64(&tol["derived_relative"]);

    let mut logs: HashMap<String, logparse::LogFile> = HashMap::new();
    let mut refs: HashMap<String, Value> = HashMap::new();
    let cases = golden["cases"]
        .as_array()
        .expect("golden.cases must be an array");
    assert!(cases.len() >= 10, "at least 2 logs x 5 scenarios");

    for case in cases {
        let name = case["name"].as_str().unwrap();
        let log_name = case["log"].as_str().unwrap();
        let ref_file = case["reference_file"].as_str().unwrap();
        let ref_case = case["reference_case"].as_str().unwrap();
        let params = &case["params"];

        let log = logs.entry(log_name.to_string()).or_insert_with(|| {
            let p = common::shared_log(log_name);
            logparse::parse_file(&p)
                .unwrap_or_else(|e| panic!("failed to parse {}: {e}", p.display()))
        });
        let reference = refs
            .entry(ref_file.to_string())
            .or_insert_with(|| load_json(&dir.join(ref_file)));
        let rc = &reference["cases"][ref_case];
        assert!(
            rc.is_object(),
            "{name}: reference scenario {ref_case} does not exist"
        );

        let ours = run_case(log, params);
        if let Ok(dump) = std::env::var("STREAM_STATS_DUMP") {
            let _ = fs::write(
                format!("{dump}/{name}.json"),
                serde_json::to_string(&ours).unwrap(),
            );
        }
        assert_eq!(ours["schema"], 1, "{name}: schema");
        assert_eq!(ours["kind"], "stream_stats", "{name}: kind");

        // ---- params 回显 ----
        let window_s = as_f64(&params["window_s"]);
        assert_close(
            as_f64(&ours["params"]["window_s"]),
            window_s,
            0.0,
            0.0,
            &format!("{name}: params.window_s"),
        );
        assert_eq!(
            ours["params"]["unit"], params["unit"],
            "{name}: params.unit"
        );
        assert_eq!(
            ours["params"]["include_series"], true,
            "{name}: include_series defaults to true"
        );

        // ---- rows 与 WebTools stats() ----
        let stats = rc["stats"].as_object().expect("stats object");
        let comp_labels = rc["comp"]["labels"].as_array().expect("comp.labels");
        // 上游 stats 的键序 == composition 标签序（已由参考采集验证：Object.keys(stats) === labels）
        let expected_names: Vec<&str> = comp_labels.iter().map(|v| v.as_str().unwrap()).collect();
        let rows = ours["rows"].as_array().expect("rows array");
        assert_eq!(
            rows.len(),
            expected_names.len(),
            "{name}: rows count (including zero-record FMT definitions) should equal upstream stats key count"
        );
        let mut sum_count: u64 = 0;
        let mut sum_bytes: u64 = 0;
        let mut fmt_count: u64 = 0;
        for (i, row) in rows.iter().enumerate() {
            let rname = row["name"].as_str().unwrap();
            assert_eq!(
                rname, expected_names[i],
                "{name}: rows[{i}] name/order should match upstream stats"
            );
            let rs = stats
                .get(rname)
                .unwrap_or_else(|| panic!("{name}: reference stats missing {rname}"));
            let r_count = rs["count"].as_u64().unwrap();
            let r_msg_size = rs["msg_size"].as_u64().unwrap();
            let r_size = rs["size"].as_u64().unwrap();
            assert_eq!(
                row["count"].as_u64().unwrap(),
                r_count,
                "{name}: {rname}.count"
            );
            assert_eq!(
                row["msg_size"].as_u64().unwrap(),
                r_msg_size,
                "{name}: {rname}.msg_size"
            );
            assert_eq!(
                row["total_bytes"].as_u64().unwrap(),
                r_size,
                "{name}: {rname}.total_bytes (=size)"
            );
            assert_eq!(
                row["total_bits"].as_u64().unwrap(),
                r_size * 8,
                "{name}: {rname}.total_bits"
            );
            assert_eq!(
                r_msg_size * r_count,
                r_size,
                "{name}: reference size should equal msg_size*count"
            );
            sum_count += r_count;
            sum_bytes += r_size;
            if rname == "FMT" {
                fmt_count = r_count;
                assert_eq!(row["is_fmt"], true, "{name}: FMT.is_fmt");
                assert_eq!(row["has_time"], false, "{name}: FMT.has_time");
            }
        }

        // ---- summary 与参考统计的一致性 ----
        let summary = &ours["summary"];
        assert_eq!(
            summary["total_messages"].as_u64().unwrap(),
            sum_count,
            "{name}: summary.total_messages"
        );
        assert_eq!(
            summary["total_bytes"].as_u64().unwrap(),
            sum_bytes,
            "{name}: summary.total_bytes"
        );
        let ref_data_records = sum_count - fmt_count;
        assert_eq!(
            summary["data_records"].as_u64().unwrap(),
            ref_data_records,
            "{name}: parsed data record count should equal the sum of upstream non-FMT counts"
        );
        assert_eq!(
            summary["records_in_window"].as_u64().unwrap(),
            ref_data_records,
            "{name}: in-window record count without a time window"
        );
        assert_eq!(
            summary["fmt_records"].as_u64().unwrap(),
            fmt_count,
            "{name}: fmt_records"
        );
        assert_eq!(summary["windowed"], false, "{name}: windowed");
        assert_eq!(
            summary["excluded_by_min_hz"].as_u64().unwrap(),
            0,
            "{name}: excluded_by_min_hz"
        );
        let duration = as_f64(&summary["duration_s"]);
        assert!(
            duration > 0.0 && duration.is_finite(),
            "{name}: duration_s={duration}"
        );
        let ds = as_f64(&summary["data_start_s"]);
        let de = as_f64(&summary["data_end_s"]);
        assert_close(
            duration,
            de - ds,
            1e-9,
            0.0,
            &format!("{name}: duration == data_end - data_start"),
        );
        assert_close(
            as_f64(&summary["window_start_s"]),
            ds,
            0.0,
            0.0,
            &format!("{name}: window_start"),
        );
        assert_close(
            as_f64(&summary["window_end_s"]),
            de,
            0.0,
            0.0,
            &format!("{name}: window_end"),
        );

        // ---- rows 派生字段（RGCS 扩展）：用 summary 复核 ----
        let mut sum_bytes_pct = 0.0;
        let mut sum_count_pct = 0.0;
        for row in rows {
            let rname = row["name"].as_str().unwrap();
            let count = row["count"].as_u64().unwrap() as f64;
            let bytes = row["total_bytes"].as_u64().unwrap() as f64;
            assert_close(
                as_f64(&row["hz"]),
                count / duration,
                1e-9,
                derived_rel,
                &format!("{name}: {rname}.hz"),
            );
            assert_close(
                as_f64(&row["bytes_per_s"]),
                bytes / duration,
                1e-9,
                derived_rel,
                &format!("{name}: {rname}.bytes_per_s"),
            );
            assert_close(
                as_f64(&row["bits_per_s"]),
                bytes * 8.0 / duration,
                1e-9,
                derived_rel,
                &format!("{name}: {rname}.bits_per_s"),
            );
            let exp_bpct = if sum_bytes > 0 {
                bytes / sum_bytes as f64 * 100.0
            } else {
                0.0
            };
            let exp_cpct = if sum_count > 0 {
                count / sum_count as f64 * 100.0
            } else {
                0.0
            };
            assert_close(
                as_f64(&row["share_bytes_pct"]),
                exp_bpct,
                1e-9,
                derived_rel,
                &format!("{name}: {rname}.share_bytes_pct"),
            );
            assert_close(
                as_f64(&row["share_count_pct"]),
                exp_cpct,
                1e-9,
                derived_rel,
                &format!("{name}: {rname}.share_count_pct"),
            );
            sum_bytes_pct += as_f64(&row["share_bytes_pct"]);
            sum_count_pct += as_f64(&row["share_count_pct"]);
        }
        assert_close(
            sum_bytes_pct,
            100.0,
            1e-6,
            0.0,
            &format!("{name}: share_bytes_pct total"),
        );
        assert_close(
            sum_count_pct,
            100.0,
            1e-6,
            0.0,
            &format!("{name}: share_count_pct total"),
        );

        // ---- composition vs WebTools 饼图 ----
        let unit = params["unit"].as_str().unwrap();
        assert_eq!(
            ours["composition"]["unit"], unit,
            "{name}: composition.unit"
        );
        let comp_values = rc["comp"]["values"].as_array().expect("comp.values");
        let ref_comp_sum: f64 = comp_values.iter().map(as_f64).sum();
        let items = ours["composition"]["items"]
            .as_array()
            .expect("composition.items");
        assert_eq!(
            items.len(),
            comp_labels.len(),
            "{name}: composition items count"
        );
        let declared_total = ours["composition"]["total"].as_u64().unwrap();
        let mut sum_comp = 0u64;
        for (i, item) in items.iter().enumerate() {
            assert_eq!(
                item["name"].as_str().unwrap(),
                expected_names[i],
                "{name}: composition[{i}].name"
            );
            let exp = as_f64(&comp_values[i]);
            let got = item["value"].as_u64().unwrap() as f64;
            assert_close(
                got,
                exp,
                0.0,
                0.0,
                &format!("{name}: composition[{i}] {}.value", expected_names[i]),
            );
            sum_comp += item["value"].as_u64().unwrap();
            let exp_pct = if ref_comp_sum > 0.0 {
                exp / ref_comp_sum * 100.0
            } else {
                0.0
            };
            assert_close(
                as_f64(&item["pct"]),
                exp_pct,
                1e-9,
                derived_rel,
                &format!("{name}: composition[{i}].pct"),
            );
        }
        assert_eq!(
            declared_total, sum_comp,
            "{name}: composition.total should equal the sum of items"
        );
        // 上游饼图 sum(values) = 总 bits 或总 count
        assert!(
            (sum_comp as f64 - ref_comp_sum).abs() < 0.5,
            "{name}: composition total should match upstream"
        );

        // ---- rate 时间序列 vs WebTools Plotly 数据 ----
        let rate = &ours["rate"];
        assert_eq!(
            rate["window_s"].as_f64().unwrap(),
            window_s,
            "{name}: rate.window_s"
        );
        assert_eq!(rate["unit"], unit, "{name}: rate.unit");
        assert_eq!(
            rate["max_points"].as_u64().unwrap(),
            2000,
            "{name}: rate.max_points"
        );
        let ref_total_x = rc["total"]["x"].as_array().expect("total.x");
        let ref_total_y = rc["total"]["y"].as_array().expect("total.y");
        let total = &rate["total"];
        assert!(total.is_object(), "{name}: rate.total should be an object");
        assert_eq!(total["name"], "Total", "{name}: rate.total.name");
        assert_eq!(
            total["decimated"], false,
            "{name}: reference log has < 2000 bins and must not be decimated"
        );
        assert_eq!(
            total["raw_bins"].as_u64().unwrap() as usize,
            ref_total_x.len(),
            "{name}: total.raw_bins"
        );
        let tx = total["time"].as_array().unwrap();
        let ty = total["values"].as_array().unwrap();
        assert_eq!(tx.len(), ref_total_x.len(), "{name}: total.time length");
        assert_eq!(ty.len(), ref_total_y.len(), "{name}: total.values length");
        for i in 0..tx.len() {
            assert_close(
                as_f64(&tx[i]),
                as_f64(&ref_total_x[i]),
                time_abs,
                0.0,
                &format!("{name}: total.time[{i}]"),
            );
            assert_close(
                as_f64(&ty[i]),
                as_f64(&ref_total_y[i]),
                rate_abs,
                rate_rel,
                &format!("{name}: total.values[{i}]"),
            );
        }
        // total 的加权和应覆盖所有 rate_eligible 行的总量（bits）或总量条数（messages）
        let weighted: f64 = ty.iter().map(as_f64).sum::<f64>() * window_s;
        let expected_weighted: f64 = rows
            .iter()
            .filter(|r| r["rate_eligible"].as_bool().unwrap())
            .map(|r| {
                if unit == "bits" {
                    r["total_bits"].as_u64().unwrap() as f64
                } else {
                    r["count"].as_u64().unwrap() as f64
                }
            })
            .sum();
        assert_close(
            weighted,
            expected_weighted,
            1e-3,
            1e-9,
            &format!("{name}: total bin weighted sum == rate_eligible message total"),
        );

        let ref_rates = rc["rates"].as_array().expect("rates array");
        let msgs = rate["messages"].as_array().expect("rate.messages");
        assert_eq!(msgs.len(), ref_rates.len(), "{name}: rate.messages count");
        assert_eq!(
            summary["rate_message_count"].as_u64().unwrap() as usize,
            msgs.len(),
            "{name}: summary.rate_message_count"
        );
        for (i, trace) in msgs.iter().enumerate() {
            let rt = &ref_rates[i];
            let tname = rt["name"].as_str().unwrap();
            assert_eq!(
                trace["name"].as_str().unwrap(),
                tname,
                "{name}: rate.messages[{i}].name/order"
            );
            assert_eq!(
                trace["decimated"], false,
                "{name}: {tname} should not be decimated"
            );
            let rx = rt["x"].as_array().unwrap();
            let ry = rt["y"].as_array().unwrap();
            let ox = trace["time"].as_array().unwrap();
            let oy = trace["values"].as_array().unwrap();
            assert_eq!(
                trace["raw_bins"].as_u64().unwrap() as usize,
                rx.len(),
                "{name}: {tname}.raw_bins"
            );
            assert_eq!(ox.len(), rx.len(), "{name}: {tname}.time length");
            assert_eq!(oy.len(), ry.len(), "{name}: {tname}.values length");
            for k in 0..ox.len() {
                assert_close(
                    as_f64(&ox[k]),
                    as_f64(&rx[k]),
                    time_abs,
                    0.0,
                    &format!("{name}: {tname}.time[{k}]"),
                );
                assert_close(
                    as_f64(&oy[k]),
                    as_f64(&ry[k]),
                    rate_abs,
                    rate_rel,
                    &format!("{name}: {tname}.values[{k}]"),
                );
            }
        }
        // 无 TimeUS 的消息不应出现在 rate.messages 中；有 TimeUS 且 count>0 的应全部出现
        let expected_rate_names: Vec<&str> = rows
            .iter()
            .filter(|r| r["rate_eligible"].as_bool().unwrap() && r["count"].as_u64().unwrap() > 0)
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        let got_rate_names: Vec<&str> = msgs.iter().map(|m| m["name"].as_str().unwrap()).collect();
        assert_eq!(
            got_rate_names, expected_rate_names,
            "{name}: rate.messages should equal rate_eligible rows with count>0"
        );
        let warnings = ours["warnings"].as_array().expect("warnings array");
        for w in warnings {
            assert!(w.is_string(), "{name}: warning must be a string");
        }
        println!(
            "golden case {name}: {} rows, {} rate traces, total {} bins OK",
            rows.len(),
            msgs.len(),
            tx.len()
        );
    }
}

#[test]
fn golden_logs_hashes_match_metadata() {
    // 输入日志 SHA-256 与 golden 元数据一致，确保参考对的是同一份输入。
    let dir = fixture_dir();
    let golden = load_json(&dir.join("golden.json"));
    for log in golden["logs"].as_array().unwrap() {
        let name = log["name"].as_str().unwrap();
        let path = common::shared_log(name);
        let bytes = fs::read(&path).unwrap();
        assert_eq!(
            bytes.len() as u64,
            log["bytes"].as_u64().unwrap(),
            "{name}: byte count"
        );
        let digest = sha256_hex(&bytes);
        assert_eq!(digest, log["sha256"].as_str().unwrap(), "{name}: SHA-256");
    }
}

/// 测试用最小 SHA-256（避免引入 dev-dependency；只用于校验夹具 hash）。
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}
