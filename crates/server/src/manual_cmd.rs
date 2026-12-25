//! 手动控制（`MANUAL_CONTROL`）的入口与校验。
//!
//! 与 `command_cmd` 分开处理，理由见 `Hub::set_manual` 的注释。
//!
//! 这里的关键是**范围校验**：`MANUAL_CONTROL` 的字段是 ±1000 / 0..1000，
//! 传错了会变成"满舵"，比不发危险。

/// 一帧手动输入。数值范围见 [`validate`]。
#[derive(Debug, Clone, Copy)]
pub struct ManualInput {
    /// 俯仰 -1000..1000（正 = 抬头）
    pub x: f32,
    /// 横滚 -1000..1000（正 = 右滚）
    pub y: f32,
    /// 油门 0..1000
    pub z: f32,
    /// 偏航 -1000..1000（正 = 右转）
    pub r: f32,
}

///
/// 校验并归一化。
///
/// **油门单独限制到 0..1000**：ArduPilot 的 `MANUAL_CONTROL.z` 是 0..1000，
/// 负值在有些版本里会被解释成"反向"，行为不一致。宁可拒掉。
///
/// 另外三个轴允许 -1000..1000，超出就拒——不 clamp，因为 clamp 会让用户
/// 以为自己推到了底其实没有。
pub fn validate(v: &serde_json::Value) -> Result<ManualInput, String> {
    let get = |k: &str| -> Result<f32, String> {
        let x = v
            .get(k)
            .and_then(|x| x.as_f64())
            .ok_or_else(|| i18n::tr!("be.srv_http.manual.missing_axis", "axis" => k))?
            as f32;
        if !x.is_finite() {
            return Err(i18n::tr!(
                "be.srv_http.manual.axis_not_finite",
                "axis" => k
            ));
        }
        Ok(x)
    };
    let x = get("x")?;
    let y = get("y")?;
    let z = get("z")?;
    let r = get("r")?;
    for (name, val) in [("x", x), ("y", y), ("r", r)] {
        if !(-1000.0..=1000.0).contains(&val) {
            return Err(i18n::tr!(
                "be.srv_http.manual.axis_out_of_range",
                "axis" => name,
                "value" => val
            ));
        }
    }
    if !(0.0..=1000.0).contains(&z) {
        return Err(i18n::tr!(
            "be.srv_http.manual.throttle_out_of_range",
            "value" => z
        ));
    }
    Ok(ManualInput { x, y, z, r })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_neutral() {
        let m = validate(&json!({"x":0,"y":0,"z":0,"r":0})).unwrap();
        assert_eq!(m.x, 0.0);
    }

    #[test]
    fn rejects_out_of_range() {
        assert!(validate(&json!({"x":1001,"y":0,"z":0,"r":0})).is_err());
        assert!(validate(&json!({"x":0,"y":0,"z":-1,"r":0})).is_err());
        assert!(validate(&json!({"x":0,"y":0,"z":1001,"r":0})).is_err());
    }

    #[test]
    fn rejects_missing_field() {
        assert!(validate(&json!({"x":0,"y":0,"z":0})).is_err());
    }
}
