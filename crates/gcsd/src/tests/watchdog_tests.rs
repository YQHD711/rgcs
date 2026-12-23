use super::link_stale;

#[test]
fn wired_link_still_uses_heartbeat_age() {
    assert!(!link_stale(0.3, 9.0, false, true));
    assert!(link_stale(5.1, 0.3, false, true));
}

#[test]
fn ble_link_is_alive_while_any_valid_frame_arrives() {
    // 心跳丢了 6 秒但 ATTITUDE 还在到：BLE 不能据此断链重连。
    assert!(!link_stale(6.0, 0.2, true, true));
    // 连任意报文都没了 5 秒以上：该断。
    assert!(link_stale(f32::INFINITY, 5.2, true, true));
    // 建链宽限期内从未收到任何报文不算失效；过了宽限期才判。
    assert!(!link_stale(f32::INFINITY, f32::INFINITY, true, false));
    assert!(link_stale(f32::INFINITY, f32::INFINITY, true, true));
}
