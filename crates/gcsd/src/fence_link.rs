//! 围栏协议的 MAVLink 适配层：`mission::fence` 的纯结构 ↔ ardupilotmega 方言。
//!
//! 注意：围栏用 `FENCE_POINT`（#160）的兼容协议，字段是 f32 度（不像 Rally 是 degE7）。

use mav_core::MavMessage;
use mav_core::mavlink::dialects::all as apm;

use mission::fence::{FenceMsg, FencePoint, FenceTx};

pub fn tx_to_mavlink(tx: &FenceTx, sysid: u8, compid: u8) -> Option<MavMessage> {
    match tx {
        FenceTx::SetTotal(_) => None,
        FenceTx::Fetch { idx } => {
            Some(MavMessage::FENCE_FETCH_POINT(apm::FENCE_FETCH_POINT_DATA {
                target_system: sysid,
                target_component: compid,
                idx: *idx,
            }))
        }
        FenceTx::Point { idx, count, point } => {
            Some(MavMessage::FENCE_POINT(apm::FENCE_POINT_DATA {
                lat: point.lat,
                lng: point.lng,
                target_system: sysid,
                target_component: compid,
                idx: *idx,
                count: *count,
            }))
        }
    }
}

pub fn from_mavlink(msg: &MavMessage) -> Option<FenceMsg> {
    match msg {
        MavMessage::FENCE_POINT(d) => Some(FenceMsg::Point {
            idx: d.idx,
            count: d.count,
            point: FencePoint {
                lat: d.lat,
                lng: d.lng,
            },
        }),
        MavMessage::STATUSTEXT(d) => {
            let text = d
                .text
                .to_str()
                .unwrap_or("")
                .trim_end_matches('\0')
                .to_string();
            let low = text.to_ascii_lowercase();
            if low.contains("fence") {
                Some(FenceMsg::Text(text))
            } else {
                None
            }
        }
        _ => None,
    }
}

pub const FENCE_TOTAL_PARAM: &str = "FENCE_TOTAL";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn point_roundtrips() {
        let tx = FenceTx::Point {
            idx: 3,
            count: 6,
            point: FencePoint {
                lat: 47.3978,
                lng: 8.5456,
            },
        };
        let Some(MavMessage::FENCE_POINT(d)) = tx_to_mavlink(&tx, 1, 0) else {
            panic!("must encode as FENCE_POINT");
        };
        assert_eq!((d.idx, d.count, d.target_system), (3, 6, 1));
        let back = from_mavlink(&MavMessage::FENCE_POINT(d)).unwrap();
        assert_eq!(
            back,
            FenceMsg::Point {
                idx: 3,
                count: 6,
                point: FencePoint {
                    lat: 47.3978,
                    lng: 8.5456
                }
            }
        );
    }

    #[test]
    fn fetch_encodes_idx() {
        let Some(MavMessage::FENCE_FETCH_POINT(d)) =
            tx_to_mavlink(&FenceTx::Fetch { idx: 0 }, 1, 1)
        else {
            panic!();
        };
        assert_eq!((d.idx, d.target_component), (0, 1));
    }

    #[test]
    fn statustext_only_matches_fence_errors() {
        let mk = |t: &str| {
            MavMessage::STATUSTEXT(apm::STATUSTEXT_DATA {
                severity: apm::MavSeverity::MAV_SEVERITY_WARNING,
                text: t.into(),
            })
        };
        assert!(matches!(
            from_mavlink(&mk("Invalid fence point, bad count (6 vs 5)")),
            Some(FenceMsg::Text(_))
        ));
        assert!(from_mavlink(&mk("Bad rally point ID")).is_none());
    }
}
