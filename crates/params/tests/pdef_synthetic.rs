//! T1-001 结构覆盖测试：用一段最小的手写 pdef.xml 覆盖五种情况
//! （位掩码 / 枚举 / 范围+步进 / 无元数据 / 机型前缀剥离），不依赖 2.8 MB 的真实文件，
//! 也不依赖文件系统。

use params::{ParamRange, UserLevel, parse_pdef_str};

const SAMPLE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<paramfile>
  <vehicles>
    <parameters name="ArduCopter">
      <param humanName="Eeprom format version number" name="ArduCopter:FORMAT_VERSION" documentation="This value is incremented when changes are made to the eeprom format" user="Advanced">
</param>
      <param humanName="Throttle filter cutoff" name="ArduCopter:PILOT_THR_FILT" documentation="Throttle filter cutoff (Hz) - 0 to disable" user="Advanced">
        <field name="Units">Hz</field>
        <field name="Range">0 10</field>
        <field name="Increment">0.5</field>
      </param>
      <param humanName="Throttle stick behavior" name="ArduCopter:PILOT_THR_BHV" documentation="Bitmask containing various throttle stick options. TX with sprung throttle can set it to &quot;1&quot;." user="Standard">
        <bitmask>
          <bit code="0">Feedback from mid stick</bit>
          <bit code="1">High throttle cancels landing</bit>
          <bit code="2">Disarm on land detection</bit>
        </bitmask>
        <field name="Bitmask">0:Feedback from mid stick,1:High throttle cancels landing</field>
      </param>
      <param humanName="RTL cone slope" name="ArduCopter:RTL_CONE_SLOPE" documentation="Defines a cone above home which determines maximum climb" user="Standard">
        <field name="Range">0 10.0</field>
        <field name="Increment">0.1</field>
        <values>
          <value code="0">Disabled</value>
          <value code="1">Shallow (45deg)</value>
          <value code="3">Steep (72deg)</value>
        </values>
      </param>
    </parameters>
  </vehicles>
  <libraries>
    <parameters name="ATC_">
      <param humanName="Roll axis rate controller P gain" name="ATC_ANG_RLL_P" documentation="Roll axis rate controller P gain" user="Standard">
        <field name="Range">0 0.5</field>
        <field name="Increment">0.005</field>
      </param>
    </parameters>
  </libraries>
</paramfile>
"#;

#[test]
fn strips_vehicle_prefix_and_keeps_vehicle_field() {
    let idx = parse_pdef_str(SAMPLE).expect("parse should succeed");
    // 飞控 PARAM_VALUE 里没有 "ArduCopter:" 前缀，索引必须用剥掉后的名字
    let m = idx
        .get("PILOT_THR_FILT")
        .expect("should be found by its bare name");
    assert_eq!(m.vehicle.as_deref(), Some("ArduCopter"));
    assert_eq!(m.group, "ArduCopter");
    // 带前缀的原名不应存在
    assert!(idx.get("ArduCopter:PILOT_THR_FILT").is_none());
}

#[test]
fn bitmask_param() {
    let idx = parse_pdef_str(SAMPLE).unwrap();
    let m = idx.get("PILOT_THR_BHV").unwrap();
    assert_eq!(
        m.bitmask,
        vec![
            (0u8, "Feedback from mid stick".to_string()),
            (1u8, "High throttle cancels landing".to_string()),
            (2u8, "Disarm on land detection".to_string()),
        ]
    );
    // 0b101 -> bit0 + bit2
    assert_eq!(
        m.describe_bitmask(0b101),
        "0:Feedback from mid stick, 2:Disarm on land detection"
    );
    assert_eq!(m.describe_bitmask(0), "");
    // documentation 属性里的 &quot; 必须反转义
    assert!(
        m.documentation.contains("\"1\""),
        "actual: {}",
        m.documentation
    );
}

#[test]
fn enum_values_param() {
    let idx = parse_pdef_str(SAMPLE).unwrap();
    let m = idx.get("RTL_CONE_SLOPE").unwrap();
    assert_eq!(
        m.values,
        vec![
            (0.0, "Disabled".to_string()),
            (1.0, "Shallow (45deg)".to_string()),
            (3.0, "Steep (72deg)".to_string()),
        ]
    );
    // 枚举与范围可以共存
    assert_eq!(
        m.range,
        Some(ParamRange {
            min: 0.0,
            max: 10.0
        })
    );
    assert_eq!(m.increment, Some(0.1));
}

#[test]
fn range_and_increment_param() {
    let idx = parse_pdef_str(SAMPLE).unwrap();
    let m = idx.get("PILOT_THR_FILT").unwrap();
    assert_eq!(m.units.as_deref(), Some("Hz"));
    assert_eq!(
        m.range,
        Some(ParamRange {
            min: 0.0,
            max: 10.0
        })
    );
    assert!(m.range.unwrap().contains(10.0));
    assert!(!m.range.unwrap().contains(10.5));
    assert_eq!(m.increment, Some(0.5));
    assert_eq!(m.user_level, UserLevel::Advanced);
}

#[test]
fn param_without_any_metadata() {
    let idx = parse_pdef_str(SAMPLE).unwrap();
    // FORMAT_VERSION 在 pdef 里只有属性、没有任何 <field>/<bitmask>/<values>
    let m = idx.get("FORMAT_VERSION").unwrap();
    assert_eq!(m.human_name, "Eeprom format version number");
    assert!(m.units.is_none());
    assert!(m.range.is_none());
    assert!(m.increment.is_none());
    assert!(m.bitmask.is_empty());
    assert!(m.values.is_empty());
    assert!(m.is_bare());
    assert_eq!(m.user_level, UserLevel::Advanced);
}

#[test]
fn library_param_has_no_vehicle() {
    let idx = parse_pdef_str(SAMPLE).unwrap();
    // <libraries> 段的参数是所有机型共用的，不应被误标成某个机型
    let m = idx.get("ATC_ANG_RLL_P").unwrap();
    assert_eq!(m.vehicle, None);
    assert_eq!(m.group, "ATC_");
    assert_eq!(m.increment, Some(0.005));
}

#[test]
fn empty_input_is_an_error_not_a_panic() {
    let err = parse_pdef_str("<paramfile><vehicles></vehicles></paramfile>").unwrap_err();
    assert!(
        err.to_string()
            .contains(&i18n::tr!("be.fw_log.pdef.no_params"))
    );
}
