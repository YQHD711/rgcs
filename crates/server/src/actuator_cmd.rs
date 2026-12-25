//! 执行器测试（`MAV_CMD_ACTUATOR_TEST`, 310）。
//!
//! ## 为什么不走 `command.send`
//!
//! 滑块是 **10 Hz 的持续流**，而命令队列的设计是「一次一条 + 等 `COMMAND_ACK` + 5 秒超时」
//! （proto/command.md §4 规则 4）。把 100 ms 一帧的测试值塞进队列，
//! 后一帧会被前一帧堵住，表现就是「拖了没反应、松手还在转」。
//!
//! QGC 的做法也是独立的 `sendMavCommandWithHandler` + 100 ms 看门狗
//! （`src/Vehicle/Actuators/ActuatorTesting.cc`），区别只是它是进程内直发，
//! 我们这里多一条 WS 通道。
//!
//! ## 参数
//!
//!   param1  value      归一化值或 PWM（QGC 停止时发 `NAN`）
//!   param2  timeout_s  超时秒数（停止时 0）
//!   param5  1000 + 输出功能号（例如 ArduPilot 的 Motor1=33 → 1033）
//!
//! 功能号是**固件里输出通道的功能值**（我们面板里读到的 `SERVOn_FUNCTION` /
//! `PWM_x_FUNCn`），不是通道号 —— 传通道号飞控不会动。

/// 一帧执行器测试。
#[derive(Debug, Clone, Copy)]
pub struct ActuatorTest {
    /// param5 = 1000 + 输出功能号
    pub function: f32,
    /// param1：归一化值或 PWM；停止时是 `NaN`
    pub value: f32,
    /// param2：超时秒数；停止时为 0
    pub timeout_s: f32,
}

/// 解析并校验 `actuator.test` 帧。
pub fn parse(v: &serde_json::Value) -> Result<ActuatorTest, String> {
    let function = v
        .get("function")
        .and_then(|x| x.as_f64())
        .ok_or(i18n::tr!("be.srv_ws.actuator_cmd.missing_function"))? as f32;
    if !(1000.0..=1200.0).contains(&function) {
        return Err(i18n::tr!(
            "be.srv_ws.actuator_cmd.function_range",
            "function" => function
        ));
    }
    // 停止：QGC 发 NAN + 超时 0
    if v.get("stop").and_then(|x| x.as_bool()) == Some(true) {
        return Ok(ActuatorTest {
            function,
            value: f32::NAN,
            timeout_s: 0.0,
        });
    }
    let value = v
        .get("value")
        .and_then(|x| x.as_f64())
        .ok_or(i18n::tr!("be.srv_ws.actuator_cmd.missing_value"))? as f32;
    if !value.is_finite() || !(-2000.0..=2000.0).contains(&value) {
        return Err(i18n::tr!("be.srv_ws.actuator_cmd.value_range", "value" => value));
    }
    let timeout_s = v.get("timeout").and_then(|x| x.as_f64()).unwrap_or(1.0) as f32;
    if !(0.1..=5.0).contains(&timeout_s) {
        return Err(i18n::tr!("be.srv_ws.actuator_cmd.timeout_range", "timeout_s" => timeout_s));
    }
    Ok(ActuatorTest {
        function,
        value,
        timeout_s,
    })
}

#[cfg(test)]
mod tests {
    use super::parse;
    use serde_json::json;

    #[test]
    fn accepts_normal_frame() {
        let t = parse(&json!({"function": 1033, "value": 1500, "timeout": 1.0})).unwrap();
        assert_eq!(t.function, 1033.0);
        assert_eq!(t.value, 1500.0);
        assert_eq!(t.timeout_s, 1.0);
    }

    #[test]
    fn stop_frame_is_nan() {
        let t = parse(&json!({"function": 1033, "stop": true})).unwrap();
        assert!(t.value.is_nan(), "stop must be NaN (the QGC convention)");
        assert_eq!(t.timeout_s, 0.0);
    }

    #[test]
    fn rejects_bad_function_and_value() {
        // 传通道号（33）而不是 1000+功能号，是最容易犯的错
        assert!(parse(&json!({"function": 33, "value": 1500})).is_err());
        assert!(parse(&json!({"function": 1033, "value": 99999})).is_err());
        assert!(parse(&json!({"function": 1033, "value": 1500, "timeout": 30})).is_err());
    }
}
