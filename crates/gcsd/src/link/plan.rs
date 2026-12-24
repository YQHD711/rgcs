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
            if let Entry::Vacant(e) = preferred_idx.entry(key) {
                let i = plan.preferred.len();
                e.insert(i);
                plan.preferred.push(vec![last.clone()]);
            }
        }
    }

    // 自动枚举里被前段点名的端口整组去掉（不然同一个口会被试两遍）。
    for group in defaults {
        if group
            .iter()
            .any(|e| preferred_idx.contains_key(&endpoint_key(e)))
        {
            continue;
        }
        if !group.is_empty() {
            plan.fallback.push(group);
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
            "同一串口必须同组串行，去重且不重复追同一波特率"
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
    fn fallback_groups_containing_preferred_ports_are_removed_entirely() {
        let defaults = vec![
            vec![ep("tcp:127.0.0.1:5760")],
            vec![ep("serial:COM14:115200"), ep("serial:COM14:57600")],
            vec![ep("serial:COM7:115200"), ep("serial:COM7:57600")],
            vec![ep("udpin:0.0.0.0:14550")],
        ];
        let plan = build_plan(&custom(&["serial:COM14:57600"]), None, defaults);
        assert_eq!(plan.preferred.len(), 1);
        assert_eq!(
            plan.fallback,
            vec![
                vec![ep("tcp:127.0.0.1:5760")],
                vec![ep("serial:COM7:115200"), ep("serial:COM7:57600")],
                vec![ep("udpin:0.0.0.0:14550")],
            ],
            "点名的 COM14 组整组去掉，其它组原样保留"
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
        assert!(plan.fallback.is_empty(), "默认枚举里的同名端点被前段覆盖");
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
