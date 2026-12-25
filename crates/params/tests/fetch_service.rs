//! T1-002 状态机测试：**不起网络、不需要 MAVLink**。
//!
//! 用 [`ManualClock`] 手动推进时间，验证：
//! - `request_all` 只发一条 `PARAM_REQUEST_LIST`（不是逐条 READ）；
//! - 收齐后进度归位、`export_all` 可对比；
//! - 列表阶段超时后按**缺失项**补发 `PARAM_REQUEST_READ`；
//! - 并发窗口不超过配置上限；
//! - 重传次数用尽后主动收工，不会对不存在的参数死循环；
//! - `param_type` 与 f32 展示精度按 pdef increment 收敛。

use std::sync::Arc;

use params::{
    FetchConfig, IncomingParam, ManualClock, ParamIndex, ParamRequest, ParamService, ParamStage,
    ParamType, parse_pdef_str,
};

const SAMPLE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<paramfile>
  <vehicles>
    <parameters name="ArduCopter">
      <param humanName="Throttle filter cutoff" name="ArduCopter:PILOT_THR_FILT" documentation="x" user="Advanced">
        <field name="Units">Hz</field>
        <field name="Range">0 10</field>
        <field name="Increment">0.5</field>
      </param>
      <param humanName="RTL cone slope" name="ArduCopter:RTL_CONE_SLOPE" documentation="y" user="Standard">
        <field name="Range">0 10.0</field>
        <field name="Increment">0.1</field>
        <values>
          <value code="0">Disabled</value>
          <value code="1">Shallow (45deg)</value>
        </values>
      </param>
      <param humanName="Format version" name="ArduCopter:FORMAT_VERSION" documentation="z" user="Advanced"></param>
    </parameters>
  </vehicles>
</paramfile>
"#;

fn index() -> Arc<ParamIndex> {
    Arc::new(parse_pdef_str(SAMPLE).expect("sample pdef parse failed"))
}

fn service() -> (ParamService, ManualClock) {
    let clock = ManualClock::new();
    let svc = ParamService::with_clock(index(), Box::new(clock.clone()));
    (svc, clock)
}

fn value(name: &str, v: f32, index: u16, count: u16) -> IncomingParam {
    IncomingParam {
        name: name.to_string(),
        value: v,
        param_type: ParamType::Real32,
        index,
        count,
    }
}

#[test]
fn request_all_emits_single_param_request_list() {
    let (mut svc, _clock) = service();
    let out = svc.request_all();
    assert_eq!(
        out,
        vec![ParamRequest::RequestList {
            start_index: 0,
            end_index: u16::MAX
        }],
        "a full fetch must be a single PARAM_REQUEST_LIST, not individual READ requests"
    );
    assert_eq!(svc.stage(), ParamStage::Listing);
    // 飞控还没上报 count 时，期望条数退回 pdef 条数
    assert_eq!(svc.progress(), (0, 3));
}

#[test]
fn completes_when_all_values_received() {
    let (mut svc, _clock) = service();
    svc.request_all();
    svc.on_param_value(value("PILOT_THR_FILT", 5.5, 0, 3));
    assert_eq!(svc.progress(), (1, 3));
    svc.on_param_value(value("RTL_CONE_SLOPE", 1.0, 1, 3));
    svc.on_param_value(value("FORMAT_VERSION", 120.0, 2, 3));

    assert_eq!(svc.progress(), (3, 3));
    assert_eq!(svc.stage(), ParamStage::Done);
    assert!(svc.is_complete());

    // export_all 按名字排序，供对比验收
    let all = svc.export_all();
    let names: Vec<&str> = all.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        vec!["FORMAT_VERSION", "PILOT_THR_FILT", "RTL_CONE_SLOPE"]
    );
    assert_eq!(all[1].1, 5.5);
}

#[test]
fn display_value_uses_pdef_increment_and_type_is_kept() {
    let (mut svc, _clock) = service();
    svc.request_all();
    svc.on_param_value(IncomingParam {
        name: "PILOT_THR_FILT".into(),
        value: 1.4999999, // f32 噪声
        param_type: ParamType::Real32,
        index: 0,
        count: 3,
    });
    assert_eq!(svc.display_value("PILOT_THR_FILT").as_deref(), Some("1.5"));
    assert_eq!(svc.param_types["PILOT_THR_FILT"], ParamType::Real32);
    // 枚举参数可以翻译成标签
    svc.on_param_value(value("RTL_CONE_SLOPE", 1.0, 1, 3));
    assert_eq!(svc.enum_label("RTL_CONE_SLOPE"), Some("Shallow (45deg)"));
    assert_eq!(svc.display_value("RTL_CONE_SLOPE").as_deref(), Some("1.0"));
}

#[test]
fn index_ffff_from_single_read_does_not_pollute_progress() {
    let (mut svc, _clock) = service();
    svc.request_all();
    // 实测：ArduPilot 对 PARAM_REQUEST_READ 的应答里 param_index = 0xFFFF（即 -1）
    svc.on_param_value(IncomingParam {
        name: "FORMAT_VERSION".into(),
        value: 120.0,
        param_type: ParamType::I16,
        index: u16::MAX,
        count: 5,
    });
    // 名字记下来了，但序号不应计入"已收"——否则进度和缺失判定都会算错
    assert_eq!(svc.values.get("FORMAT_VERSION"), Some(&120.0));
    assert_eq!(svc.progress(), (0, 5));
    assert_eq!(svc.missing_indices(), vec![0, 1, 2, 3, 4]);
}

#[test]
fn unknown_param_name_is_still_stored() {
    let (mut svc, _clock) = service();
    svc.request_all();
    // 飞控上有、pdef 里没有的参数（例如 Lua 脚本自定义参数）
    svc.on_param_value(value("LUA_MY_PARAM", 42.0, 0, 2));
    assert_eq!(svc.values.get("LUA_MY_PARAM"), Some(&42.0));
    // 没有元数据时退回 f32 最短表示
    assert_eq!(svc.display_value("LUA_MY_PARAM").as_deref(), Some("42"));
    assert!(svc.meta.get("LUA_MY_PARAM").is_none());
}

#[test]
fn timeout_triggers_request_read_for_missing_indices() {
    let (mut svc, clock) = service();
    svc.request_all();
    // 只收到序号 0
    svc.on_param_value(value("PILOT_THR_FILT", 5.0, 0, 3));
    assert_eq!(svc.progress(), (1, 3));

    // 列表阶段未超时：不发任何请求
    clock.set(2_999);
    assert!(svc.poll().is_empty());

    // 超过 3000 ms：对缺失的序号 1、2 各发一条 PARAM_REQUEST_READ
    clock.set(3_001);
    let out = svc.poll();
    assert_eq!(svc.stage(), ParamStage::Retrying);
    assert_eq!(out.len(), 2);
    // 序号 1、2 从未收到过，因此不知道名字（name 传空串）——
    // ArduPilot 在 index >= 0 时按序号查找、忽略 name，这正是我们要的路径。
    assert_eq!(
        out,
        vec![
            ParamRequest::RequestRead {
                name: String::new(),
                index: 1
            },
            ParamRequest::RequestRead {
                name: String::new(),
                index: 2
            },
        ]
    );
    // 已在途的不会被重复发
    assert!(svc.poll().is_empty());
    assert_eq!(svc.missing_indices(), vec![1, 2]);
}

#[test]
fn retry_respects_inflight_window() {
    let (mut svc, clock) = service();
    svc.set_config(FetchConfig {
        timeout_ms: 1000,
        max_inflight: 8, // 规格下限
        max_retry_rounds: 5,
    });
    svc.request_all();
    // 声明 40 条、一条没收到
    svc.on_param_value(value("PILOT_THR_FILT", 1.0, 0, 40));
    assert!(
        svc.poll().is_empty(),
        "must not issue extra requests during the listing stage"
    );

    clock.set(1_001);
    let out = svc.poll();
    assert_eq!(
        out.len(),
        8,
        "the concurrency window must equal max_inflight"
    );
    assert!(
        svc.poll().is_empty(),
        "8 in-flight requests have not expired; the window is full"
    );
}

#[test]
fn retries_are_bounded_and_stop_cleanly() {
    let (mut svc, clock) = service();
    svc.set_config(FetchConfig {
        timeout_ms: 1000,
        max_inflight: 8,
        max_retry_rounds: 2,
    });
    svc.request_all();
    svc.on_param_value(value("PILOT_THR_FILT", 1.0, 0, 3)); // 缺 1、2

    clock.set(1_001);
    assert_eq!(svc.poll().len(), 2, "first retry round");
    clock.set(2_100); // 超过 1001+1000，在途超时
    assert_eq!(svc.poll().len(), 2, "second retry round");
    clock.set(3_200);
    assert!(
        svc.poll().is_empty(),
        "no more requests after retry rounds are exhausted"
    );
    assert_eq!(
        svc.stage(),
        ParamStage::Done,
        "nothing in flight and nothing to send -> done"
    );
}

#[test]
fn arriving_value_clears_inflight_and_resets_stall() {
    let (mut svc, clock) = service();
    svc.set_config(FetchConfig {
        timeout_ms: 1000,
        max_inflight: 8,
        max_retry_rounds: 3,
    });
    svc.request_all();
    svc.on_param_value(value("PILOT_THR_FILT", 1.0, 0, 3));
    clock.set(1_001);
    assert_eq!(svc.poll().len(), 2);
    // 补拉成功一条
    svc.on_param_value(value("RTL_CONE_SLOPE", 1.0, 1, 3));
    clock.set(1_100);
    // 只剩序号 2 缺失，窗口里也只有它在途，因此这一轮不应再发重复请求
    assert!(svc.poll().is_empty());
    assert_eq!(svc.missing_indices(), vec![2]);
}

#[test]
fn declared_count_can_grow_and_progress_follows_it() {
    let (mut svc, _clock) = service();
    svc.request_all();
    svc.on_param_value(value("PILOT_THR_FILT", 1.0, 0, 2));
    assert_eq!(svc.progress(), (1, 2));
    // 后到的消息把 count 抬高（飞控分片推送时可能出现）
    svc.on_param_value(value("RTL_CONE_SLOPE", 1.0, 1, 5));
    assert_eq!(svc.progress(), (2, 5));
    assert_eq!(svc.stage(), ParamStage::Listing);
}

#[test]
fn paced_request_probes_index_zero_instead_of_flooding_the_list() {
    let (mut svc, clock) = service();
    svc.set_config(FetchConfig {
        max_inflight: 2,
        ..Default::default()
    });
    let out = svc.request_all_paced(500);
    assert_eq!(
        out,
        vec![ParamRequest::RequestRead {
            name: String::new(),
            index: 0
        }]
    );
    assert_eq!(svc.stage(), ParamStage::Listing);
    // 不等满 3 秒的列表超时：500ms 后转入窗口补发。
    assert!(svc.poll().is_empty());
    clock.advance(499);
    assert!(svc.poll().is_empty());
    // index 0 的应答带回 param_count=3。
    svc.on_param_value(value("PILOT_THR_FILT", 5.5, 0, 3));
    clock.advance(1);
    let out = svc.poll();
    assert_eq!(
        out.len(),
        2,
        "the window admits only max_inflight=2 requests; must not send all remaining at once"
    );
    assert!(
        out.iter()
            .all(|r| matches!(r, ParamRequest::RequestRead { .. }))
    );
    assert!(
        out.iter()
            .any(|r| matches!(r, ParamRequest::RequestRead { index: 1, .. }))
    );
    assert!(
        out.iter()
            .any(|r| matches!(r, ParamRequest::RequestRead { index: 2, .. }))
    );
    assert!(
        !out.iter()
            .any(|r| matches!(r, ParamRequest::RequestList { .. }))
    );
    svc.on_param_value(value("RTL_CONE_SLOPE", 1.0, 1, 3));
    svc.on_param_value(value("FORMAT_VERSION", 120.0, 2, 3));
    assert_eq!(svc.stage(), ParamStage::Done);
}
