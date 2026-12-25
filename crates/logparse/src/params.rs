//! 日志里的参数变化历史（Log Viewer 的「参数」页签，GAP 4.1）。
//!
//! ## 三种格式各自的来源
//!
//! | 格式 | 来源 | 有没有时间 |
//! |---|---|---|
//! | DataFlash `.bin` | `PARM` 记录（开机全量 + 运行中改参时再记） | 有（TimeUS） |
//! | `.tlog` | `PARAM_VALUE` 消息（地面站连上时全量读一遍，之后随改随发） | 有（墙钟） |
//! | ULog `.ulg` | `P` 记录（只有初始快照，没有时间） | 无 → 记 t=0 |
//!
//! ## 为什么要在这里去重
//!
//! tlog 里 `PARAM_VALUE` 在连接后会把**全部参数**重发一遍，同一参数同一值
//! 可能出现几十上百次。不去重直接摊到界面上，每个参数看起来都"变"了几十次，
//! 真正被改过的那两个反而被淹掉。所以相邻同值只留第一条；值不同才记新样本。

use std::collections::BTreeMap;

use crate::{FileKind, LogFile, ParamSample};

/// 一个参数的取值历史（按文件顺序；相邻同值已去掉）。
#[derive(Debug, Clone, PartialEq)]
pub struct ParamHistory {
    pub name: String,
    /// `(time_us, value)`；ULog 的初始快照 `time_us = 0`
    pub points: Vec<(u64, f64)>,
}

impl ParamHistory {
    /// 飞行中是否变化过（样本多于一条，且值确实不同——去重后必然不同）
    pub fn changed(&self) -> bool {
        self.points.len() > 1
    }

    /// 飞行中被改过时，变化发生在哪个时间点（除第一条外所有样本的时间）
    pub fn change_times(&self) -> impl Iterator<Item = u64> + '_ {
        self.points.iter().skip(1).map(|p| p.0)
    }
}

/// 把 `LogFile::param_history` 归并成「参数名 → 取值历史」，按参数名升序。
pub fn history(lf: &LogFile) -> Vec<ParamHistory> {
    let mut map: BTreeMap<String, Vec<(u64, f64)>> = BTreeMap::new();
    for s in &lf.param_history {
        push_sample(&mut map, s);
    }
    // ULog 的 `P` 记录只有初始参数表（没有时间戳）：给一条 t=0 的样本，
    // 而不是让页签空白 —— 「初始值是多少」本身就是用户要对照的信息。
    if lf.param_history.is_empty() && lf.kind == FileKind::Ulog {
        for (name, value) in &lf.params {
            map.entry(name.clone()).or_default().push((0, *value));
        }
    }
    map.into_iter()
        .map(|(name, points)| ParamHistory { name, points })
        .collect()
}

fn push_sample(map: &mut BTreeMap<String, Vec<(u64, f64)>>, s: &ParamSample) {
    // NaN / ±inf 不是有效读数：直接丢弃，不建条目也不参与去重比较
    // （NaN 与自身不相等，若留在历史里会让相邻去重失效）。
    if !s.value.is_finite() {
        return;
    }
    let pts = map.entry(s.name.clone()).or_default();
    // 有限值的相邻相等去重；0.0 == -0.0 按相等处理。
    if pts.last().is_some_and(|(_, last)| *last == s.value) {
        return;
    }
    pts.push((s.time_us, s.value));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(t: u64, name: &str, v: f64) -> ParamSample {
        ParamSample {
            time_us: t,
            name: name.to_string(),
            value: v,
        }
    }

    #[test]
    fn groups_by_name_and_keeps_file_order() {
        let mut lf = LogFile::with_kind(FileKind::DataFlash);
        lf.param_history = vec![
            sample(10, "B", 2.0),
            sample(20, "A", 1.0),
            sample(30, "B", 3.0),
            sample(40, "A", 1.5),
        ];
        let h = history(&lf);
        assert_eq!(
            h.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(),
            ["A", "B"]
        );
        assert_eq!(h[0].points, vec![(20, 1.0), (40, 1.5)]);
        assert_eq!(h[1].points, vec![(10, 2.0), (30, 3.0)]);
        assert!(h[0].changed() && h[1].changed());
        assert_eq!(h[0].change_times().collect::<Vec<_>>(), vec![40]);
    }

    /// tlog 的 PARAM_VALUE 会重发同值：相邻同值只留第一条，不能算成"变化"。
    #[test]
    fn duplicate_repeats_collapse_to_one_sample() {
        let mut lf = LogFile::with_kind(FileKind::Tlog);
        lf.param_history = vec![
            sample(100, "ARMING_CHECK", 1.0),
            sample(200, "ARMING_CHECK", 1.0),
            sample(300, "ARMING_CHECK", 0.0),
            sample(400, "ARMING_CHECK", 0.0),
        ];
        let h = history(&lf);
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].points, vec![(100, 1.0), (300, 0.0)]);
        assert_eq!(h[0].change_times().collect::<Vec<_>>(), vec![300]);
    }

    /// 没变过的参数只有一条样本，`changed()` 为假。
    #[test]
    fn static_param_is_not_changed() {
        let mut lf = LogFile::with_kind(FileKind::DataFlash);
        lf.param_history = vec![sample(5, "FRAME", 1.0), sample(9, "FRAME", 1.0)];
        let h = history(&lf);
        assert_eq!(h[0].points.len(), 1);
        assert!(!h[0].changed());
    }

    /// ULog 没有变化历史时退回到初始参数快照（t=0），页面不空白。
    #[test]
    fn ulog_falls_back_to_initial_snapshot() {
        let mut lf = LogFile::with_kind(FileKind::Ulog);
        lf.params = vec![("BAT1_CAP".into(), 5000.0), ("BAT1_N_CELLS".into(), 4.0)];
        let h = history(&lf);
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].points, vec![(0, 5000.0)]);
        assert!(!h[0].changed());
    }

    /// 空日志不报错，返回空表。
    #[test]
    fn empty_log_yields_no_history() {
        let lf = LogFile::with_kind(FileKind::Tlog);
        assert!(history(&lf).is_empty());
    }

    #[test]
    fn adjacent_non_finite_samples_are_dropped() {
        let mut lf = LogFile::with_kind(FileKind::Tlog);
        lf.param_history = vec![
            sample(10, "PITCH", f64::NAN),
            sample(20, "PITCH", f64::NAN),
            sample(30, "ROLL", f64::INFINITY),
            sample(40, "ROLL", f64::NEG_INFINITY),
        ];
        let h = history(&lf);
        assert!(
            h.is_empty(),
            "non-finite samples must not produce any entries: {h:?}"
        );
    }

    #[test]
    fn nan_between_finite_values_is_ignored_without_breaking_dedup() {
        let mut lf = LogFile::with_kind(FileKind::Tlog);
        lf.param_history = vec![
            sample(10, "P", 1.0),
            sample(20, "P", f64::NAN),
            sample(30, "P", 1.0),
            sample(40, "P", 2.0),
            sample(50, "P", f64::NAN),
            sample(60, "P", 2.0),
        ];
        let h = history(&lf);
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].name, "P");
        assert_eq!(h[0].points, vec![(10, 1.0), (40, 2.0)]);
        assert!(h[0].changed());
        assert_eq!(h[0].change_times().collect::<Vec<_>>(), vec![40]);
    }

    #[test]
    fn finite_dedup_treats_signed_zero_as_equal() {
        let mut lf = LogFile::with_kind(FileKind::Tlog);
        lf.param_history = vec![
            sample(10, "P", 0.0),
            sample(20, "P", -0.0),
            sample(30, "P", f64::NAN),
            sample(40, "P", -0.0),
        ];
        let h = history(&lf);
        assert_eq!(h.len(), 1);
        assert_eq!(
            h[0].points.len(),
            1,
            "adjacent equal values (including +-0) keep only the first point"
        );
        assert!(!h[0].changed());
    }
}
