//! 日志视图查询（log.series / log.measure / log.track / log.params 的纯算法）。
//!
//! 这里只吃 [`LogFile`]，返回类型化结果；不依赖 server、axum、`LogState` 或任何
//! JSON 帧形状。日志目录/QGC/打开/删除策略与帧组帧留在 `server::log_ws`。
//!
//! 从 `server::log_ws` 下沉（行为逐字保持）：
//!
//! - `series_window` → [`series`]：窗口裁剪（两端各多带一个点，接边）+ 每桶 min/max 抽稀；
//! - `measure_samples` → [`measure_samples`] / [`measure`]：区间内有限样本统计；
//! - `track` → [`track`]：三种日志格式的位置来源与缩放、等间隔抽稀、末点保留；
//! - `params` → [`params`]：参数历史相对日志起点的秒换算与提示文案。
//!
//! 回归钉子见 `docs/PITFALLS.md`：抽稀同一桶内必须按**时间**顺序输出 min/max，
//! 否则前端按时间二分查找会失效、连线会折返（[`downsample_keeps_time_order`]）。

use crate::{FileKind, LogFile};

/// `log.series` 的 max_points 下限（与既有线上行为一致：小于 64 按 64 处理）。
pub const SERIES_MIN_POINTS: usize = 64;
/// `log.series` 的 max_points 上限：避免一次返回几十万点把单帧撑爆。
pub const SERIES_MAX_POINTS: usize = 40_000;
/// `log.track` 的 max_points 下限。
pub const TRACK_MIN_POINTS: usize = 64;
/// `log.track` 的 max_points 上限。
pub const TRACK_MAX_POINTS: usize = 20_000;

/// 取曲线/统计失败的原因；server 负责把它映射成 `log.error` 帧。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ViewError {
    /// 日志里没有这条消息（与旧的 `log.error.message` 同文）。
    #[error("{}", i18n::tr!("be.fw_log.view.no_message", "msg" => .0))]
    NoMessage(String),
}

/// `log.series` 的查询参数。
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesRequest<'a> {
    /// 消息名（大小写按 logparse 的既有口径）。
    pub msg: &'a str,
    /// 要取的字段名列表；不存在的字段会被跳过（与旧行为一致）。
    pub fields: &'a [String],
    /// 窗口内点数预算；进入算法后 clamp 到 [`SERIES_MIN_POINTS`, `SERIES_MAX_POINTS`]。
    pub max_points: usize,
    /// 绝对时间窗口（微秒，含端点）。`None` 或非递增区间按整段处理。
    pub window: Option<(u64, u64)>,
}

/// 一条字段曲线。`points` 是 `(time_us, value)`，保持时间升序。
#[derive(Debug, Clone, PartialEq)]
pub struct Series {
    pub field: String,
    pub points: Vec<(u64, f64)>,
}

/// [`series`] 的结果：各字段曲线 + 是否抽稀 + 窗口内原始点数（抽稀前）。
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesData {
    pub series: Vec<Series>,
    pub downsampled: bool,
    pub total: usize,
}

/// 区间内有限样本的统计量（与旧 `log.measure.data.rows[].stats` 一一对应）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stats {
    pub count: u64,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    pub first: f64,
    pub last: f64,
}

/// 日志航迹。空结果时 [`Track::note`] 带用户提示；有数据时为 `None`。
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    /// `[lat_deg, lon_deg, alt, t_seconds]`（与旧 `log.track.points` 同形）。
    pub points: Vec<[f64; 4]>,
    /// 窗口内有效定位点数（抽稀前）。
    pub total: usize,
    pub downsampled: bool,
    /// 空结果说明；非空结果为 `None`（旧帧此时不带 `note` 字段）。
    pub note: Option<String>,
}

/// 一个参数的取值历史。`points` 为 `(相对日志起点的秒, value)`。
#[derive(Debug, Clone, PartialEq)]
pub struct ParamSeries {
    pub name: String,
    pub changed: bool,
    pub points: Vec<(f64, f64)>,
}

/// [`params`] 的结果（与旧 `log.params.data` 字段一一对应）。
#[derive(Debug, Clone, PartialEq)]
pub struct ParamsView {
    pub params: Vec<ParamSeries>,
    pub total: usize,
    pub changed: usize,
    /// 无参数记录/ULog 初始快照的说明；其他情况为空串。
    pub note: String,
}

/// 取曲线。**按视口取数**：给定时间窗口就只返回这一段，窗口内点数不超过
/// max_points 时原样返回（一个点都不抽）。**在 spawn_blocking 里调用**。
///
/// 为什么要窗口：抽稀一旦做成"打开文件时一次性做掉"，放大后就再也拿不回原始采样——
/// 用户看到的是"点越放越稀、变成阶梯"（这个坑踩过，见 proto/log.md 的说明）。
pub fn series(lf: &LogFile, req: &SeriesRequest<'_>) -> Result<SeriesData, ViewError> {
    if lf.count_of(req.msg) == 0 {
        return Err(ViewError::NoMessage(req.msg.to_string()));
    }
    let max_points = req.max_points.clamp(SERIES_MIN_POINTS, SERIES_MAX_POINTS);
    let mut out = Vec::new();
    let mut downsampled = false;
    // total 是**窗口内**的原始点数（抽稀前）：界面据此判断"还能不能再放大"
    let mut total: usize = 0;
    for field in req.fields {
        let raw = lf.series(req.msg, field);
        if raw.is_empty() {
            // 字段名可能大小写不一致，logparse 已做大小写不敏感；到这里就是真没有
            continue;
        }
        // 1) 先裁窗口（只拷贝这一段，不整段复制）
        let sliced = slice_window(&raw, req.window);
        let n = sliced.len();
        total = total.max(n);
        // 2) 窗口内点数不超过预算就不抽稀 —— **这就是"放大后看到原始采样"**
        let points = if n <= max_points {
            sliced
        } else {
            downsampled = true;
            downsample(&sliced, max_points)
        };
        out.push(Series {
            field: field.clone(),
            points,
        });
    }
    Ok(SeriesData {
        series: out,
        downsampled,
        total,
    })
}

/// 区间 [start, end] 内有限样本的统计；没有有限样本返回 None。
///
/// count/min/max/mean/first/last 的口径与旧 `server::log_ws::measure_samples` 逐字一致
/// （均值按出现顺序增量计算；NaN/Inf 不参与，也不阻断相邻有效值）。
pub fn measure_samples(raw: &[(u64, f64)], start: u64, end: u64) -> Option<Stats> {
    let mut samples = raw
        .iter()
        .filter(|(t, v)| (start..=end).contains(t) && v.is_finite());
    let (_, first) = *samples.next()?;
    let (mut min, mut max, mut mean, mut last) = (first, first, first, first);
    let mut count = 1_u64;
    for &(_, value) in samples {
        count += 1;
        min = min.min(value);
        max = max.max(value);
        mean += (value - mean) / count as f64;
        last = value;
    }
    Some(Stats {
        count,
        min,
        max,
        mean,
        first,
        last,
    })
}

/// 取某消息某字段在区间 [start, end] 内的统计；字段不存在或无有限样本返回 None。
pub fn measure(lf: &LogFile, msg: &str, field: &str, start: u64, end: u64) -> Option<Stats> {
    measure_samples(&lf.series(msg, field), start, end)
}

/// 裁出时间窗口内的点。
///
/// 两端各多带一个点：否则窗口起点落在两个采样之间时，曲线的第一段会缺一截
/// （放大后"左边那条线短一截"看起来就像渲染 bug）。
fn slice_window(raw: &[(u64, f64)], window: Option<(u64, u64)>) -> Vec<(u64, f64)> {
    match window {
        Some((t0, t1)) if t1 > t0 => {
            let start = lower_bound(raw, t0);
            let end = lower_bound(raw, t1);
            // 窗口整个落在数据之前/之后：返回空，不要"多带一个点"带出一个孤零零的端点
            if start >= raw.len() || (end == 0 && start == 0 && raw[0].0 > t1) {
                return Vec::new();
            }
            let a = start.saturating_sub(1);
            let b = (end + 1).min(raw.len());
            if b > a {
                raw[a..b].to_vec()
            } else {
                Vec::new()
            }
        }
        _ => raw.to_vec(),
    }
}

/// 二分：第一个 t >= target 的下标。
fn lower_bound(raw: &[(u64, f64)], target: u64) -> usize {
    let (mut lo, mut hi) = (0usize, raw.len());
    while lo < hi {
        let mid = (lo + hi) / 2;
        if raw[mid].0 < target {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

/// 按桶取 min/max 抽稀。**输出必须仍然按时间升序**。
///
/// ## 这里曾经埋了一个"放大后曲线变成阶梯/空白"的 bug
///
/// 第一版把每桶的 min 和 max **按值的顺序** push 出去（先最小值、后最大值）。
/// 同一个桶里 max 的时刻可能早于 min，于是输出的时间戳在局部是倒序的：
///
/// * 前端按时间做二分查找（lowerBound）会直接失效——框选放大后窗口里"一个点都没有"；
/// * 按数组顺序连线会画出折返的锯齿/阶梯，看起来像抽稀把数据弄坏了。
///
/// 修法：同一桶内按**时间**顺序输出两个极值。桶之间本来就是时间递增的
/// （原始记录按文件顺序、即时间顺序），所以整体仍单调。
fn downsample(raw: &[(u64, f64)], max_points: usize) -> Vec<(u64, f64)> {
    let bucket = (raw.len() as f64 / (max_points as f64 / 2.0)).ceil() as usize;
    let mut out = Vec::with_capacity(max_points);
    for chunk in raw.chunks(bucket.max(1)) {
        let (mut lo, mut hi) = (chunk[0], chunk[0]);
        for &p in chunk {
            if p.1 < lo.1 {
                lo = p;
            }
            if p.1 > hi.1 {
                hi = p;
            }
        }
        if lo.0 == hi.0 {
            out.push(lo);
        } else if lo.0 < hi.0 {
            out.push(lo);
            out.push(hi);
        } else {
            out.push(hi);
            out.push(lo);
        }
    }
    out
}

/// 三种格式的位置来源（lat, lon, alt；alt 缺失时给 NaN 由调用方补）。
///
/// 三种格式的名字、单位、缩放都不一样（DataFlash 的 L 类型 / tlog 的 int32 / ULog 的
/// double 度）——让前端各写一份等于把三套坑搬到三处，所以统一在这里处理。
/// 一条时间序列：`(time_us, value)`。
type PointSeries = Vec<(u64, f64)>;

fn position_series(lf: &LogFile) -> (PointSeries, PointSeries, PointSeries) {
    match lf.kind {
        FileKind::Ulog => (
            lf.series("vehicle_global_position", "lat"),
            lf.series("vehicle_global_position", "lon"),
            lf.series("vehicle_global_position", "alt"),
        ),
        FileKind::Tlog => {
            let conv = |v: PointSeries| -> PointSeries {
                v.into_iter().map(|(t, x)| (t, x / 1e7)).collect()
            };
            (
                conv(lf.series("GLOBAL_POSITION_INT", "lat")),
                conv(lf.series("GLOBAL_POSITION_INT", "lon")),
                lf.series("GLOBAL_POSITION_INT", "relative_alt")
                    .into_iter()
                    .map(|(t, v)| (t, v / 1000.0))
                    .collect(),
            )
        }
        FileKind::DataFlash => (
            lf.series("GPS", "Lat"),
            lf.series("GPS", "Lng"),
            lf.series("GPS", "Alt"),
        ),
    }
}

/// 日志航迹：**抽稀到 max_points 的 [lat, lon, alt, t_s]**。
///
/// 抽稀用**等间隔取点**（不是 min/max）：航迹要的是形状，不是极值。
/// `window`：可选的绝对时间窗口（微秒）。给了就只返回这一段——日志面板框选放大后
/// 地图只显示那一段航迹（时间联动）。
pub fn track(lf: &LogFile, max_points: usize, window: Option<(u64, u64)>) -> Track {
    let (lat, lon, alt) = position_series(lf);
    let n = lat.len().min(lon.len());
    if n == 0 {
        return Track {
            points: Vec::new(),
            total: 0,
            downsampled: false,
            note: Some(i18n::tr!("be.fw_log.view.track_no_position_note")),
        };
    }
    // (0,0) 是"还没定位"的占位值，算进航迹会拉出一条横跨整个地球的线；
    // 给了窗口就同时按时间裁（时间联动用）
    let valid: Vec<usize> = (0..n)
        .filter(|&i| {
            let (la, lo) = (lat[i].1, lon[i].1);
            let t = lat[i].0;
            la.is_finite()
                && lo.is_finite()
                && (la.abs() > 1e-6 || lo.abs() > 1e-6)
                && window.is_none_or(|(t0, t1)| t >= t0 && t <= t1)
        })
        .collect();
    let total = valid.len();
    if total == 0 {
        return Track {
            points: Vec::new(),
            total: 0,
            downsampled: false,
            note: Some(i18n::tr!("be.fw_log.view.track_zero_only_note")),
        };
    }
    let max_points = max_points.clamp(TRACK_MIN_POINTS, TRACK_MAX_POINTS);
    let stride = total.div_ceil(max_points).max(1);
    let mut points: Vec<[f64; 4]> = Vec::with_capacity((total / stride) + 1);
    for (k, &i) in valid.iter().enumerate() {
        // 末尾那个点一定保留：航迹的最后位置是"飞机停在哪儿"，最难被抽掉
        if k % stride != 0 && k + 1 != total {
            continue;
        }
        let a = alt.get(i).map_or(f64::NAN, |p| p.1);
        points.push([lat[i].1, lon[i].1, a, lat[i].0 as f64 / 1e6]);
    }
    Track {
        points,
        total,
        downsampled: stride > 1,
        note: None,
    }
}

/// 日志里的参数变化历史（`log.params` 的数据部分）。
///
/// 输出按参数名升序（`logparse::params::history` 的既有口径）：`[{ name, changed,
/// points: [(t_s, value), ...] }]`。时间换算成**相对日志起点**的秒：tlog 的时间是墙钟
/// 微秒，直接给绝对秒是 1.7e9 这种对界面没意义的数；DataFlash 的开机时间也统一从 0 起。
/// 没有参数记录时 `params` 为空并在 `note` 里说明原因（不假装"参数是空的"）。
pub fn params(lf: &LogFile) -> ParamsView {
    let history = crate::params::history(lf);
    // 时间零点：日志起始时间；日志没有带时间的记录时退到最早的参数样本。
    let t0 = lf
        .time_range_us()
        .map(|(lo, _)| lo)
        .or_else(|| {
            history
                .iter()
                .flat_map(|h| h.points.iter().map(|p| p.0))
                .min()
        })
        .unwrap_or(0);
    let total = history.len();
    let mut changed = 0usize;
    let out: Vec<ParamSeries> = history
        .into_iter()
        .map(|h| {
            let is_changed = h.changed();
            if is_changed {
                changed += 1;
            }
            let points: Vec<(f64, f64)> = h
                .points
                .iter()
                .map(|(t, v)| (t.saturating_sub(t0) as f64 / 1e6, *v))
                .collect();
            ParamSeries {
                name: h.name,
                changed: is_changed,
                points,
            }
        })
        .collect();
    let note = if total == 0 {
        match lf.kind {
            FileKind::Ulog => i18n::tr!("be.fw_log.view.params_empty_ulog"),
            _ => i18n::tr!("be.fw_log.view.params_empty"),
        }
    } else if lf.kind == FileKind::Ulog {
        i18n::tr!("be.fw_log.view.params_ulog_initial_only")
    } else {
        String::new()
    };
    ParamsView {
        params: out,
        total,
        changed,
        note,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ParamSample;
    use crate::format::{FieldKind, FieldLayout, Format};

    /// 手工造一条格式定义（字段偏移从 0 开始；只用于合成日志，不依赖真实 FMT 解析）。
    fn fmt(type_id: u16, name: &str, fields: &[(&str, FieldKind)]) -> Format {
        let mut offset = 0u16;
        let mut layouts = Vec::with_capacity(fields.len());
        for (n, k) in fields {
            layouts.push(FieldLayout {
                name: (*n).to_string(),
                kind: *k,
                offset,
            });
            offset += k.size();
        }
        Format {
            type_id,
            length: offset,
            name: name.to_string(),
            format: String::new(),
            columns: fields.iter().map(|(n, _)| (*n).to_string()).collect(),
            fields: layouts,
            computed_length: offset,
            unsupported: None,
            time_field: None,
            time_scale: 1,
        }
    }

    /// 按字段类型把测试值编码成一条记录（小端，与 logparse::parse_value 同布局）。
    fn push_msg(lf: &mut LogFile, type_id: u16, kinds: &[FieldKind], time_us: u64, values: &[f64]) {
        let mut rec = Vec::new();
        for (kind, v) in kinds.iter().zip(values.iter()) {
            match kind {
                FieldKind::F64 => rec.extend_from_slice(&v.to_le_bytes()),
                FieldKind::F32 => rec.extend_from_slice(&(*v as f32).to_le_bytes()),
                FieldKind::I32 | FieldKind::LatLon1e7 => {
                    rec.extend_from_slice(&(*v as i32).to_le_bytes())
                }
                other => panic!("field type not supported by the test: {other:?}"),
            }
        }
        lf.push_record(type_id, time_us, &rec);
    }

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} should be approximately {b}");
    }

    /// 合成一份带两个 GPS 定位点的日志（DataFlash / tlog / ULog 三种来源各自的原生单位）。
    fn gps_log(kind: FileKind) -> LogFile {
        let mut lf = LogFile::with_kind(kind);
        match kind {
            FileKind::DataFlash => {
                let fields = [
                    ("Lat", FieldKind::LatLon1e7),
                    ("Lng", FieldKind::LatLon1e7),
                    ("Alt", FieldKind::F32),
                ];
                lf.upsert_format(fmt(1, "GPS", &fields));
                let kinds = [FieldKind::LatLon1e7, FieldKind::LatLon1e7, FieldKind::F32];
                push_msg(
                    &mut lf,
                    1,
                    &kinds,
                    1_000_000,
                    &[473_977_419.0, 85_455_939.0, 488.0],
                );
                push_msg(
                    &mut lf,
                    1,
                    &kinds,
                    2_000_000,
                    &[473_980_000.0, 85_460_000.0, 490.0],
                );
            }
            FileKind::Tlog => {
                // tlog 的字段是 wire 原始值（F64 承载）：lat/lon=deg*1e7，relative_alt=毫米。
                let fields = [
                    ("lat", FieldKind::F64),
                    ("lon", FieldKind::F64),
                    ("relative_alt", FieldKind::F64),
                ];
                lf.upsert_format(fmt(2, "GLOBAL_POSITION_INT", &fields));
                let kinds = [FieldKind::F64, FieldKind::F64, FieldKind::F64];
                push_msg(
                    &mut lf,
                    2,
                    &kinds,
                    1_000_000,
                    &[473_977_419.0, 85_455_939.0, 15_000.0],
                );
                push_msg(
                    &mut lf,
                    2,
                    &kinds,
                    2_000_000,
                    &[473_980_000.0, 85_460_000.0, 16_000.0],
                );
            }
            FileKind::Ulog => {
                // ULog 的 vehicle_global_position 直接是度/米。
                let fields = [
                    ("lat", FieldKind::F64),
                    ("lon", FieldKind::F64),
                    ("alt", FieldKind::F64),
                ];
                lf.upsert_format(fmt(3, "vehicle_global_position", &fields));
                let kinds = [FieldKind::F64, FieldKind::F64, FieldKind::F64];
                push_msg(
                    &mut lf,
                    3,
                    &kinds,
                    1_000_000,
                    &[47.397_741_9, 8.545_593_9, 488.0],
                );
                push_msg(&mut lf, 3, &kinds, 2_000_000, &[47.398, 8.546, 490.0]);
            }
        }
        lf
    }

    /// 合成一个只有 N 个定位点、时间递增的 ULog（用于抽稀/窗口/末点保留测试）。
    fn ulog_track(n: usize) -> LogFile {
        let mut lf = LogFile::with_kind(FileKind::Ulog);
        let fields = [
            ("lat", FieldKind::F64),
            ("lon", FieldKind::F64),
            ("alt", FieldKind::F64),
        ];
        lf.upsert_format(fmt(3, "vehicle_global_position", &fields));
        let kinds = [FieldKind::F64, FieldKind::F64, FieldKind::F64];
        for i in 0..n {
            let x = i as f64;
            push_msg(
                &mut lf,
                3,
                &kinds,
                1_000_000 + i as u64 * 1_000,
                &[47.0 + x * 1e-4, 8.0 + x * 1e-4, 100.0 + x],
            );
        }
        lf
    }

    fn param_sample(t: u64, name: &str, v: f64) -> ParamSample {
        ParamSample {
            time_us: t,
            name: name.to_string(),
            value: v,
        }
    }

    // ------------------------------------------------------------------
    // 从 server::log_ws 迁来的 4 个回归测试（覆盖保持）
    // ------------------------------------------------------------------

    /// 抽稀后的点必须按时间升序（前端靠这个做二分查找与连线）。
    #[test]
    fn downsample_keeps_time_order() {
        // 造一个"桶内最大值出现得比最小值早"的序列：这样第一版会输出倒序
        let mut raw: Vec<(u64, f64)> = Vec::new();
        for i in 0..1000u64 {
            // 每 10 个点里，第 1 个是最小、第 9 个是最大
            let v = if i % 10 == 1 {
                -1.0
            } else if i % 10 == 9 {
                1.0
            } else {
                0.0
            };
            raw.push((i * 1000, v));
        }
        let out = downsample(&raw, 100);
        assert!(
            out.len() <= 101,
            "point count must respect max_points: {}",
            out.len()
        );
        for w in out.windows(2) {
            assert!(
                w[0].0 <= w[1].0,
                "timestamps out of order: {:?} -> {:?}",
                w[0],
                w[1]
            );
        }
        // 极值必须保住（抽稀的意义就在这里）
        assert!(out.iter().any(|p| p.1 == -1.0));
        assert!(out.iter().any(|p| p.1 == 1.0));
    }

    /// 区间统计：含端点、跳过 NaN/Inf，空区间返回 None。
    #[test]
    fn measure_samples_excludes_padding_and_non_finite_values() {
        let raw = [
            (9, -50.),
            (10, 2.),
            (11, f64::NAN),
            (12, 4.),
            (12, 6.),
            (13, 100.),
        ];
        let result = measure_samples(&raw, 10, 12).expect("3 finite samples in range");
        assert_eq!(result.count, 3);
        close(result.min, 2.);
        close(result.max, 6.);
        close(result.mean, 4.);
        close(result.first, 2.);
        close(result.last, 6.);
        assert!(measure_samples(&raw, 11, 11).is_none());
        assert!(measure_samples(&raw, 30, 40).is_none());
    }

    /// 窗口裁剪：只留区间内的点，两端各多带一个（接边），且不给窗口就整段返回。
    #[test]
    fn slice_window_keeps_endpoints_for_continuity() {
        let raw: Vec<(u64, f64)> = (0..10u64).map(|i| (i * 100, i as f64)).collect();
        let w = slice_window(&raw, Some((250, 450)));
        // 250..450 内的点是 300/400；两端各多带 200 与 500
        let ts: Vec<u64> = w.iter().map(|p| p.0).collect();
        assert_eq!(ts, vec![200, 300, 400, 500]);
        // 不给窗口：原样
        assert_eq!(slice_window(&raw, None).len(), raw.len());
        // 空窗口（区间外）：返回空，而不是 panic
        assert!(slice_window(&raw, Some((10_000, 20_000))).is_empty());
    }

    #[test]
    fn downsample_handles_single_sample_buckets() {
        let raw: Vec<(u64, f64)> = (0..10u64).map(|i| (i, i as f64)).collect();
        let out = downsample(&raw, 1000);
        assert_eq!(out.len(), raw.len());
        for w in out.windows(2) {
            assert!(w[0].0 < w[1].0);
        }
    }

    // ------------------------------------------------------------------
    // series / measure 边界
    // ------------------------------------------------------------------

    #[test]
    fn series_missing_message_is_no_message_error() {
        let lf = gps_log(FileKind::DataFlash);
        let err = series(
            &lf,
            &SeriesRequest {
                msg: "NOPE",
                fields: &[],
                max_points: 2000,
                window: None,
            },
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            i18n::tr!("be.fw_log.view.no_message", "msg" => "NOPE")
        );
    }

    /// 不存在的字段跳过而不是整条报错；窗口两端各带一点，total 是窗口内原始点数。
    #[test]
    fn series_skips_missing_fields_and_cuts_window_with_endpoints() {
        let lf = gps_log(FileKind::DataFlash);
        let fields = ["Lat".to_string(), "Nope".to_string(), "Alt".to_string()];
        let data = series(
            &lf,
            &SeriesRequest {
                msg: "GPS",
                fields: &fields,
                max_points: 2000,
                window: Some((1_000_000, 1_000_000)),
            },
        )
        .unwrap();
        // 窗口要求 t1 > t0；相等时按整段处理（旧 slice_window 的既有口径）
        let names: Vec<&str> = data.series.iter().map(|s| s.field.as_str()).collect();
        assert_eq!(names, vec!["Lat", "Alt"]);
        assert_eq!(data.total, 2);
        assert!(!data.downsampled);
        assert_eq!(data.series[0].points.len(), 2);
        close(data.series[0].points[0].1, 47.397_741_9);
        close(data.series[1].points[0].1, 488.0);
    }

    /// max_points 低于 64 按 64 处理；窗口内原始点数记在 total；抽稀后仍按时间升序。
    #[test]
    fn series_clamps_max_points_and_downsample_keeps_total() {
        let mut lf = LogFile::with_kind(FileKind::DataFlash);
        lf.upsert_format(fmt(1, "ATT", &[("Roll", FieldKind::F32)]));
        for i in 0..200u64 {
            let v = if i % 10 == 1 {
                -1.0
            } else if i % 10 == 9 {
                1.0
            } else {
                0.0
            };
            push_msg(&mut lf, 1, &[FieldKind::F32], i * 1000, &[v]);
        }
        let fields = ["Roll".to_string()];
        // max_points=1 → clamp 到 64：约 2 点/桶，不应超过 64 点。
        let data = series(
            &lf,
            &SeriesRequest {
                msg: "ATT",
                fields: &fields,
                max_points: 1,
                window: None,
            },
        )
        .unwrap();
        assert!(data.downsampled);
        assert_eq!(data.total, 200);
        let pts = &data.series[0].points;
        assert!(
            pts.len() <= 64,
            "after clamping, point count must be <= 64: {}",
            pts.len()
        );
        assert!(pts.windows(2).all(|w| w[0].0 <= w[1].0));
        // 预算足够时不抽稀、原样返回全部点。
        let full = series(
            &lf,
            &SeriesRequest {
                msg: "ATT",
                fields: &fields,
                max_points: 2000,
                window: None,
            },
        )
        .unwrap();
        assert!(!full.downsampled);
        assert_eq!(full.series[0].points.len(), 200);
        // 窗口 50..149ms 内是索引 50..=149；按 slice_window 的接边口径两端各多带一个，
        // total 记的是裁剪后的原始点数（含接边点，抽稀前）——与旧实现一致为 101。
        let win = series(
            &lf,
            &SeriesRequest {
                msg: "ATT",
                fields: &fields,
                max_points: 2000,
                window: Some((50_000, 149_000)),
            },
        )
        .unwrap();
        assert_eq!(win.total, 101);
        assert_eq!(win.series[0].points.len(), 101);
    }

    #[test]
    fn measure_reads_log_series_with_inclusive_bounds() {
        let lf = gps_log(FileKind::DataFlash);
        let s = measure(&lf, "GPS", "Alt", 1_000_000, 2_000_000).expect("two position fixes");
        assert_eq!(s.count, 2);
        close(s.min, 488.0);
        close(s.max, 490.0);
        close(s.mean, 489.0);
        close(s.first, 488.0);
        close(s.last, 490.0);
        // 只取第二个点；窗口外/未知字段返回 None。
        let one = measure(&lf, "GPS", "Alt", 2_000_000, 2_000_000).expect("includes the endpoint");
        assert_eq!(one.count, 1);
        close(one.first, 490.0);
        assert!(measure(&lf, "GPS", "Alt", 5_000_000, 6_000_000).is_none());
        assert!(measure(&lf, "GPS", "Nope", 0, u64::MAX).is_none());
        assert!(measure(&lf, "NOPE", "Alt", 0, u64::MAX).is_none());
    }

    // ------------------------------------------------------------------
    // track
    // ------------------------------------------------------------------

    #[test]
    fn track_dataflash_reads_gps_lat_lng_alt() {
        let t = track(&gps_log(FileKind::DataFlash), 2000, None);
        assert_eq!(t.total, 2);
        assert_eq!(t.points.len(), 2);
        assert!(!t.downsampled);
        assert!(t.note.is_none());
        close(t.points[0][0], 47.397_741_9);
        close(t.points[0][1], 8.545_593_9);
        close(t.points[0][2], 488.0);
        close(t.points[0][3], 1.0);
        close(t.points[1][3], 2.0);
    }

    #[test]
    fn track_tlog_scales_lat_lon_and_millimetre_alt() {
        let t = track(&gps_log(FileKind::Tlog), 2000, None);
        assert_eq!(t.total, 2);
        assert!(t.note.is_none());
        close(t.points[0][0], 47.397_741_9);
        close(t.points[0][1], 8.545_593_9);
        close(t.points[0][2], 15.0);
        close(t.points[0][3], 1.0);
        close(t.points[1][2], 16.0);
    }

    #[test]
    fn track_ulog_uses_vehicle_global_position_in_degrees() {
        let t = track(&gps_log(FileKind::Ulog), 2000, None);
        assert_eq!(t.total, 2);
        assert!(t.note.is_none());
        close(t.points[0][0], 47.397_741_9);
        close(t.points[0][1], 8.545_593_9);
        close(t.points[0][2], 488.0);
        close(t.points[1][0], 47.398);
        close(t.points[1][3], 2.0);
    }

    /// 没有定位数据（没有消息）与定位全是 (0,0) 是两种不同的提示；空结果不带 t0/t1。
    #[test]
    fn track_empty_and_zero_only_notes() {
        let empty = track(&LogFile::with_kind(FileKind::Ulog), 2000, None);
        assert_eq!(empty.total, 0);
        assert!(empty.points.is_empty());
        assert_eq!(
            empty.note.as_deref(),
            Some(i18n::tr!("be.fw_log.view.track_no_position_note").as_str())
        );

        let mut lf = LogFile::with_kind(FileKind::Ulog);
        let fields = [
            ("lat", FieldKind::F64),
            ("lon", FieldKind::F64),
            ("alt", FieldKind::F64),
        ];
        lf.upsert_format(fmt(3, "vehicle_global_position", &fields));
        let kinds = [FieldKind::F64, FieldKind::F64, FieldKind::F64];
        push_msg(&mut lf, 3, &kinds, 1_000_000, &[0.0, 0.0, 0.0]);
        push_msg(&mut lf, 3, &kinds, 2_000_000, &[f64::NAN, 8.0, 10.0]);
        let t = track(&lf, 2000, None);
        assert_eq!(t.total, 0);
        assert_eq!(
            t.note.as_deref(),
            Some(i18n::tr!("be.fw_log.view.track_zero_only_note").as_str())
        );
    }

    /// (0,0)/非有限定位不算进 total；给了窗口就同时按时间与 (0,0) 过滤。
    #[test]
    fn track_filters_zero_positions_and_window() {
        let mut lf = LogFile::with_kind(FileKind::Ulog);
        let fields = [
            ("lat", FieldKind::F64),
            ("lon", FieldKind::F64),
            ("alt", FieldKind::F64),
        ];
        lf.upsert_format(fmt(3, "vehicle_global_position", &fields));
        let kinds = [FieldKind::F64, FieldKind::F64, FieldKind::F64];
        push_msg(&mut lf, 3, &kinds, 1_000_000, &[0.0, 0.0, 0.0]);
        push_msg(&mut lf, 3, &kinds, 2_000_000, &[47.0, 8.0, 100.0]);
        push_msg(&mut lf, 3, &kinds, 3_000_000, &[47.1, 8.1, 110.0]);
        let all = track(&lf, 2000, None);
        assert_eq!(all.total, 2);
        assert_eq!(all.points.len(), 2);
        close(all.points[0][0], 47.0);
        close(all.points[1][0], 47.1);

        let win = track(&lf, 2000, Some((2_500_000, 3_500_000)));
        assert_eq!(win.total, 1);
        assert_eq!(win.points.len(), 1);
        close(win.points[0][0], 47.1);
        close(win.points[0][3], 3.0);
    }

    /// max_points=1 被 clamp 到 64：等间隔抽稀，**最后一个点必须保留**。
    #[test]
    fn track_clamps_max_points_and_keeps_last_point() {
        let lf = ulog_track(200);
        let t = track(&lf, 1, None);
        assert_eq!(t.total, 200);
        assert!(t.downsampled);
        // stride = ceil(200/64) = 4 → 索引 0,4,...,196 再加末点 199
        assert_eq!(t.points.len(), 51);
        close(t.points[0][0], 47.0);
        close(t.points.last().unwrap()[0], 47.0 + 199.0 * 1e-4);
        close(t.points.last().unwrap()[3], 1.199);
        for w in t.points.windows(2) {
            assert!(w[0][3] < w[1][3], "track timestamps must increase");
        }

        let win = track(&lf, 2000, Some((1_050_000, 1_099_000)));
        assert_eq!(win.total, 50);
        assert_eq!(win.points.len(), 50);
        assert!(!win.downsampled);
        close(win.points[0][0], 47.005);
        close(win.points[0][3], 1.05);
        close(win.points.last().unwrap()[0], 47.009_9);
        close(win.points.last().unwrap()[3], 1.099);
    }

    /// alt 序列缺失（或比 lat/lon 短）时对应点 altitude 为 NaN，而不是丢点/错位。
    #[test]
    fn track_missing_altitude_is_nan() {
        let mut lf = LogFile::with_kind(FileKind::DataFlash);
        lf.upsert_format(fmt(
            1,
            "GPS",
            &[("Lat", FieldKind::LatLon1e7), ("Lng", FieldKind::LatLon1e7)],
        ));
        push_msg(
            &mut lf,
            1,
            &[FieldKind::LatLon1e7, FieldKind::LatLon1e7],
            1_000_000,
            &[473_977_419.0, 85_455_939.0],
        );
        let t = track(&lf, 2000, None);
        assert_eq!(t.total, 1);
        assert_eq!(t.points.len(), 1);
        assert!(t.points[0][2].is_nan());
        close(t.points[0][3], 1.0);
    }

    // ------------------------------------------------------------------
    // params
    // ------------------------------------------------------------------

    #[test]
    fn params_converts_to_seconds_relative_to_log_start() {
        let mut lf = LogFile::with_kind(FileKind::DataFlash);
        // time_range_us 只看 messages；给一条 t=10s 的记录作为日志起点。
        lf.push_record(999, 10_000_000, &[]);
        lf.param_history = vec![
            param_sample(10_500_000, "B", 2.0),
            param_sample(10_200_000, "A", 1.0),
            param_sample(11_500_000, "B", 3.0),
            param_sample(11_200_000, "A", 1.5),
            param_sample(11_300_000, "C", 7.0),
        ];
        let v = params(&lf);
        assert_eq!(v.total, 3);
        assert_eq!(v.changed, 2);
        assert_eq!(v.note, "");
        let names: Vec<&str> = v.params.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["A", "B", "C"]);
        assert!(v.params[0].changed);
        close(v.params[0].points[0].0, 0.2);
        close(v.params[0].points[0].1, 1.0);
        close(v.params[0].points[1].0, 1.2);
        close(v.params[0].points[1].1, 1.5);
        assert!(v.params[1].changed);
        close(v.params[1].points[0].0, 0.5);
        close(v.params[1].points[1].0, 1.5);
        assert!(!v.params[2].changed);
        assert_eq!(v.params[2].points.len(), 1);
        close(v.params[2].points[0].0, 1.3);
    }

    /// 没有带时间的记录时退到最早的参数样本（保证第一条样本 t=0），不产生负时间。
    #[test]
    fn params_without_timed_messages_falls_back_to_earliest_sample() {
        let mut lf = LogFile::with_kind(FileKind::DataFlash);
        lf.param_history = vec![
            param_sample(1_000_000, "A", 1.0),
            param_sample(3_000_000, "A", 2.0),
        ];
        let v = params(&lf);
        assert_eq!(v.total, 1);
        assert_eq!(v.changed, 1);
        assert_eq!(v.note, "");
        close(v.params[0].points[0].0, 0.0);
        close(v.params[0].points[0].1, 1.0);
        close(v.params[0].points[1].0, 2.0);
        close(v.params[0].points[1].1, 2.0);
    }

    #[test]
    fn params_empty_notes_differ_for_ulog_and_others() {
        let df = params(&LogFile::with_kind(FileKind::DataFlash));
        assert_eq!(df.total, 0);
        assert_eq!(df.changed, 0);
        assert!(df.params.is_empty());
        assert_eq!(df.note, i18n::tr!("be.fw_log.view.params_empty"));

        let tlog = params(&LogFile::with_kind(FileKind::Tlog));
        assert_eq!(tlog.note, i18n::tr!("be.fw_log.view.params_empty"));

        let ulog = params(&LogFile::with_kind(FileKind::Ulog));
        assert_eq!(ulog.total, 0);
        assert_eq!(ulog.note, i18n::tr!("be.fw_log.view.params_empty_ulog"));
    }

    /// ULog 只有初始参数快照（P 记录）时：t=0，一条样本，changed=false，带固定提示。
    #[test]
    fn params_ulog_initial_snapshot_has_zero_time_and_note() {
        let mut lf = LogFile::with_kind(FileKind::Ulog);
        lf.params = vec![
            ("BAT1_CAP".to_string(), 5000.0),
            ("BAT1_N_CELLS".to_string(), 4.0),
        ];
        let v = params(&lf);
        assert_eq!(v.total, 2);
        assert_eq!(v.changed, 0);
        assert_eq!(v.note, i18n::tr!("be.fw_log.view.params_ulog_initial_only"));
        let by_name = |name: &str| {
            v.params
                .iter()
                .find(|p| p.name == name)
                .unwrap_or_else(|| panic!("missing parameter {name}"))
        };
        assert_eq!(by_name("BAT1_CAP").points, vec![(0.0, 5000.0)]);
        assert_eq!(by_name("BAT1_N_CELLS").points, vec![(0.0, 4.0)]);
        assert!(!by_name("BAT1_CAP").changed);
    }
}
