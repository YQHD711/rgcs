//! 自动连接候选规划（纯函数，无 I/O）。
//!
//! 顺序（D-026）：用户候选（`settings.auto_connect`，按填写顺序）→ 上次成功端点（`last_ok`）
//! → 内置默认枚举（`transport::auto_groups`）。
//!
//! `preferred` / `fallback` 只决定**展示顺序**（以及同速时的先后）：gcsd 探测时把两段合并为
//! 一次全候选并发（D-027），首个有效帧命中即取消其余。`preferred` = 用户明确点名 / 上次成功的端点
//! （`link.status.candidates` 里排前面）；`fallback` = 默认枚举（排后面）。
//! 同一个物理端点在整份计划里只出现一次：串口按端口名（不看波特率）去重，同一端口的多个波特率
//! 合进同一组串行尝试（Windows 串口独占，并发打开第二个必然失败）。

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use transport::Endpoint;

/// 一份可执行的自动探测计划。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct AutoPlan {
    /// 第一段：用户候选 + 上次成功端点（按优先级，每项独立成组）。
    pub preferred: Vec<Vec<Endpoint>>,
    /// 第二段：内置默认枚举（`transport::auto_groups` 的组，去掉已在前段点名的物理端点）。
    pub fallback: Vec<Vec<Endpoint>>,
    /// 用户候选里解析不了 / 写成 `auto` 的条目（仅用于告警日志）。
    pub invalid_custom: Vec<String>,
}

impl AutoPlan {
    pub(crate) fn total_groups(&self) -> usize {
        self.preferred.len() + self.fallback.len()
    }

    /// 扁平化候选展示（每个候选组一个字符串；多波特率组用 `→` 连接）。
    /// 长度恒等于 `total_groups()`；`link.status.candidates` 与 `probe_total` 用同一口径。
    pub(crate) fn candidates(&self) -> Vec<String> {
        self.preferred
            .iter()
            .chain(self.fallback.iter())
            .map(|g| {
                g.iter()
                    .map(|e| e.to_string())
                    .collect::<Vec<_>>()
                    .join(" → ")
            })
            .collect()
    }
}

/// 「同一个物理端点」的键：串口按端口名（大小写不敏感，不看波特率），网络按地址，BLE 按名字。
pub(crate) fn endpoint_key(ep: &Endpoint) -> String {
    match ep {
        Endpoint::Tcp(a) => format!("tcp:{a}"),
        Endpoint::UdpIn(a) => format!("udpin:{a}"),
        Endpoint::UdpOut(a) => format!("udpout:{a}"),
        Endpoint::Serial { port, .. } => format!("serial:{}", port.to_ascii_lowercase()),
        Endpoint::Ble(name) => format!("btle:{}", name.to_ascii_lowercase()),
        Endpoint::File(p) => format!("file:{}", p.display()),
        Endpoint::Auto => "auto".to_string(),
    }
}

/// 组装自动探测计划。纯函数：不读设置、不枚举端口、不做 I/O（默认枚举由调用方传入）。
pub(crate) fn build_plan(
    custom: &[String],
    last_ok: Option<&Endpoint>,
    defaults: Vec<Vec<Endpoint>>,
) -> AutoPlan {
    let mut plan = AutoPlan::default();
    let mut preferred_idx: HashMap<String, usize> = HashMap::new();

    for raw in custom {
        let s = raw.trim();
        if s.is_empty() {
            continue;
        }
        match s.parse::<Endpoint>() {
            Ok(Endpoint::Auto) => plan.invalid_custom.push(raw.clone()),
            Ok(ep) => {
                let key = endpoint_key(&ep);
                match preferred_idx.entry(key) {
                    Entry::Occupied(e) => {
                        let i = *e.get();
                        // 同一串口的另一个波特率：并入已有组，按填写顺序串行尝试；
                        // 其它重复（同 TCP 地址等）直接忽略。
                        if matches!(ep, Endpoint::Serial { .. })
                            && matches!(plan.preferred[i].first(), Some(Endpoint::Serial { .. }))
                            && !plan.preferred[i].contains(&ep)
                        {
                            plan.preferred[i].push(ep);
                        }
                    }
                    Entry::Vacant(e) => {
                        let i = plan.preferred.len();
                        e.insert(i);
                        plan.preferred.push(vec![ep]);
                    }
                }
            }
            Err(_) => plan.invalid_custom.push(raw.clone()),
        }
    }

    if let Some(last) = last_ok {
        if !matches!(last, Endpoint::Auto) {
            let key = endpoint_key(last);
            if let Entry::Occupied(e) = preferred_idx.entry(key.clone()) {
                let i = *e.get();
                // 同一串口：用户候选里已有这个口时，把上次成功的波特率也并进同组串行尝试。
                // 否则 `last_ok` 的波特率会被静默忽略（候选只含用户写的那个波特率）。
                if matches!(last, Endpoint::Serial { .. })
                    && matches!(plan.preferred[i].first(), Some(Endpoint::Serial { .. }))
                    && !plan.preferred[i].contains(last)
                {
                    plan.preferred[i].push(last.clone());
                }
            } else if let Some(group) = defaults
                .iter()
                .find(|g| g.iter().any(|e| endpoint_key(e) == key))
            {
                // 上次成功端口本来就在默认枚举里：沿用默认组的波特率顺序（115200 在前）。
                // 旧 `last-link.txt` 可能是过期波特率（实测 `serial:COM14:57600`，真机在 115200）；
                // 若把 last_ok 排前面会先白等 1.2 s 并 DTR 复位一次真机，所以默认顺序优先；
                // last_ok 若不在默认组里（非标准波特率）才插到组首。
                let mut g = group.clone();
                if !g.contains(last) {
                    g.insert(0, last.clone());
                }
                let i = plan.preferred.len();
                preferred_idx.insert(key, i);
                plan.preferred.push(g);
            } else {
                let i = plan.preferred.len();
                preferred_idx.insert(key, i);
                plan.preferred.push(vec![last.clone()]);
            }
        }
    }

    // 自动枚举里与前段同物理端点的组不另起一组（同一个口不能并发打开，要串行）。
    // 但**串口要把默认波特率补进前段那一组**：前段可能只点名了一个波特率（典型：旧
    // `last-link.txt` 里的 `serial:COM14:57600`，而真机在 115200）。如果整组丢掉，正确
    // 波特率就永远不会被尝试——实测桌面安装版因此每轮都在 57600 上失败、一直连不上真机。
    for group in defaults {
        let shares_preferred = group
            .iter()
            .any(|e| preferred_idx.contains_key(&endpoint_key(e)));
        if !shares_preferred {
            if !group.is_empty() {
                plan.fallback.push(group);
            }
            continue;
        }
        for ep in group {
            let key = endpoint_key(&ep);
            if let Some(&i) = preferred_idx.get(&key)
                && matches!(ep, Endpoint::Serial { .. })
                && matches!(plan.preferred[i].first(), Some(Endpoint::Serial { .. }))
                && !plan.preferred[i].contains(&ep)
            {
                plan.preferred[i].push(ep);
            }
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(s: &str) -> Endpoint {
        s.parse().expect("endpoint")
    }
    fn custom(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn custom_keeps_order_and_last_ok_comes_after_custom() {
        let defaults = vec![vec![ep("tcp:127.0.0.1:5760")]];
        let plan = build_plan(
            &custom(&["serial:COM7:115200", "tcp:192.168.1.10:5760"]),
            Some(&ep("serial:COM14:115200")),
            defaults,
        );
        assert_eq!(
            plan.preferred,
            vec![
                vec![ep("serial:COM7:115200")],
                vec![ep("tcp:192.168.1.10:5760")],
                vec![ep("serial:COM14:115200")],
            ]
        );
        // 默认枚举里未被点名的端口留作 fallback
        assert_eq!(plan.fallback, vec![vec![ep("tcp:127.0.0.1:5760")]]);
        assert_eq!(plan.total_groups(), 4);
        assert_eq!(plan.candidates().len(), 4);
    }

    #[test]
    fn same_serial_port_bauds_merge_into_one_serial_group() {
        let plan = build_plan(
            &custom(&[
                "serial:COM14:115200",
                "serial:com14:57600",
                "serial:COM14:115200",
            ]),
            None,
            Vec::new(),
        );
        assert_eq!(
            plan.preferred,
            vec![vec![ep("serial:COM14:115200"), ep("serial:com14:57600")]],
            "baud rates on the same serial port must share one serial group, deduplicated without retrying the same baud"
        );
        assert_eq!(
            plan.candidates(),
            vec!["serial:COM14:115200 → serial:com14:57600"]
        );
    }

    #[test]
    fn last_ok_duplicate_of_custom_is_not_added_again() {
        let plan = build_plan(
            &custom(&["tcp:127.0.0.1:5760"]),
            Some(&ep("tcp:127.0.0.1:5760")),
            Vec::new(),
        );
        assert_eq!(plan.preferred.len(), 1);
    }

    #[test]
    fn preferred_serial_group_absorbs_default_bauds_instead_of_losing_them() {
        let defaults = vec![
            vec![ep("tcp:127.0.0.1:5760")],
            vec![ep("serial:COM14:115200"), ep("serial:COM14:57600")],
            vec![ep("serial:COM7:115200"), ep("serial:COM7:57600")],
            vec![ep("udpin:0.0.0.0:14550")],
        ];
        let plan = build_plan(&custom(&["serial:COM14:57600"]), None, defaults);
        assert_eq!(plan.preferred.len(), 1);
        assert_eq!(
            plan.preferred[0],
            vec![ep("serial:COM14:57600"), ep("serial:COM14:115200")],
            "the same serial port must not start a concurrent group; the default 115200 must join the same serial group instead of being dropped"
        );
        assert_eq!(
            plan.fallback,
            vec![
                vec![ep("tcp:127.0.0.1:5760")],
                vec![ep("serial:COM7:115200"), ep("serial:COM7:57600")],
                vec![ep("udpin:0.0.0.0:14550")],
            ],
            "other groups are kept as-is"
        );
    }

    #[test]
    fn stale_last_ok_baud_does_not_hide_default_baud() {
        // 真实故障：桌面数据目录旧 last-link.txt=serial:COM14:57600，而飞控在 115200。
        // 修复前 preferred=[COM14:57600]，默认 COM14 组被整组丢掉 → 永远连不上。
        let defaults = vec![
            vec![ep("serial:COM14:115200"), ep("serial:COM14:57600")],
            vec![ep("tcp:127.0.0.1:5760")],
        ];
        let plan = build_plan(&[], Some(&ep("serial:COM14:57600")), defaults);
        assert_eq!(
            plan.preferred,
            vec![vec![ep("serial:COM14:115200"), ep("serial:COM14:57600")]],
            "default baud order takes priority (115200 first); a stale last_ok 57600 stays in the group without hiding 115200"
        );
        assert_eq!(plan.fallback, vec![vec![ep("tcp:127.0.0.1:5760")]]);
        assert_eq!(plan.total_groups(), 2);
        assert_eq!(
            plan.candidates()[0],
            "serial:COM14:115200 → serial:COM14:57600"
        );
    }

    #[test]
    fn last_ok_baud_outside_defaults_still_goes_first() {
        let defaults = vec![vec![ep("serial:COM14:115200"), ep("serial:COM14:57600")]];
        let plan = build_plan(&[], Some(&ep("serial:COM14:921600")), defaults);
        assert_eq!(
            plan.preferred,
            vec![vec![
                ep("serial:COM14:921600"),
                ep("serial:COM14:115200"),
                ep("serial:COM14:57600")
            ]],
            "a non-default last successful baud goes first, followed by the other defaults in order"
        );
        assert!(plan.fallback.is_empty());
    }

    #[test]
    fn last_ok_serial_baud_merges_into_custom_same_port_group() {
        let plan = build_plan(
            &custom(&["serial:COM14:57600"]),
            Some(&ep("serial:COM14:115200")),
            Vec::new(),
        );
        assert_eq!(
            plan.preferred,
            vec![vec![ep("serial:COM14:57600"), ep("serial:COM14:115200")]]
        );
    }

    #[test]
    fn invalid_and_auto_custom_entries_are_reported_not_fatal() {
        let plan = build_plan(
            &custom(&["auto", "not-an-endpoint", "tcp:127.0.0.1:5760"]),
            None,
            vec![vec![ep("tcp:127.0.0.1:5760")]],
        );
        assert_eq!(
            plan.invalid_custom,
            vec!["auto".to_string(), "not-an-endpoint".to_string()]
        );
        assert_eq!(plan.preferred, vec![vec![ep("tcp:127.0.0.1:5760")]]);
        assert!(
            plan.fallback.is_empty(),
            "an endpoint with the same name in the default list is covered by the preferred section"
        );
    }

    #[test]
    fn default_only_plan_is_all_fallback() {
        let defaults = vec![
            vec![ep("tcp:127.0.0.1:5760")],
            vec![ep("udpin:0.0.0.0:14550")],
        ];
        let plan = build_plan(&[], None, defaults.clone());
        assert!(plan.preferred.is_empty());
        assert_eq!(plan.fallback, defaults);
        assert_eq!(plan.total_groups(), 2);
    }

    #[test]
    fn endpoint_key_ignores_baud_and_port_case() {
        assert_eq!(
            endpoint_key(&ep("serial:COM14:115200")),
            endpoint_key(&ep("serial:com14:57600"))
        );
        assert_ne!(
            endpoint_key(&ep("serial:COM14:115200")),
            endpoint_key(&ep("serial:COM15:115200"))
        );
        assert_ne!(
            endpoint_key(&ep("tcp:127.0.0.1:5760")),
            endpoint_key(&ep("udpin:0.0.0.0:5760"))
        );
        assert_ne!(
            endpoint_key(&ep("serial:COM14:115200")),
            endpoint_key(&ep("tcp:127.0.0.1:5760"))
        );
    }
}
