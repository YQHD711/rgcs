//! 串口直通 / DShot（BLHeli 4way）直通命令通道（proto/passthrough.md）。
//!
//! 真正的协议实现与状态在 `gcsd`：串口直通走 MAVLink `SERIAL_CONTROL`，
//! DShot/BLHeli 直通走 MAVLink 链路原始串口字节（ArduPilot AP_BLHeli 替代协议），
//! PX4 链路电调直通走 `SERIAL_CONTROL` ESC 通道（PX4 侧为 BLHeli bootloader 帧）。
//! 这里只定义 server → gcsd 的命令类型与发送端。

use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub enum PassthroughCmd {
    /// 打开 SERIAL_CONTROL 串口直通目标（device 为 MAVLink SERIAL_CONTROL_DEV 值）
    SerialOpen {
        device: u16,
        baud: u32,
        timeout: u16,
        exclusive: bool,
    },
    SerialClose,
    /// 原始字节（不追加换行、不做文本编码）
    SerialSend {
        data: Vec<u8>,
    },
    /// 清空待发队列与计数器，保持会话打开
    SerialClear,
    SerialGet,
    /// 进入 BLHeli 4way 原始直通模式（暂停该链路的 MAVLink 出站）
    BlheliOpen,
    /// 发送 InterfaceExit 后退出原始直通模式
    BlheliClose,
    /// 发送一条 4way 请求并等待匹配的回复（同一时刻只有一条在途）
    BlheliRequest {
        id: u64,
        cmd: u8,
        address: u16,
        payload: Vec<u8>,
        timeout_ms: u64,
    },
    BlheliGet,
    /// PX4 链路电调直通：经 MAVLink `SERIAL_CONTROL` ESC 通道（设备 20..27，19200）
    /// 把 4way 请求翻译为 BLHeli bootloader 帧（proto/passthrough.md §2.8）。
    Px4EscOpen {
        channel: u8,
    },
    Px4EscClose,
    Px4EscRequest {
        id: u64,
        cmd: u8,
        address: u16,
        payload: Vec<u8>,
        timeout_ms: u64,
    },
    Px4EscGet,
}

pub type PassthroughTx = mpsc::Sender<PassthroughCmd>;

/// 解码十六进制字符串（允许 ASCII 空白分隔）；非法字符或奇数长度返回错误。
pub fn decode_hex(s: &str) -> Result<Vec<u8>, (&'static str, String)> {
    let cleaned: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if cleaned.len() % 2 != 0 {
        return Err((
            "bad_request",
            i18n::tr!("be.srv_http.passthrough.hex_odd_length"),
        ));
    }
    let val = |c: u8| -> Result<u8, (&'static str, String)> {
        match c {
            b'0'..=b'9' => Ok(c - b'0'),
            b'a'..=b'f' => Ok(c - b'a' + 10),
            b'A'..=b'F' => Ok(c - b'A' + 10),
            _ => Err((
                "bad_request",
                i18n::tr!(
                    "be.srv_http.passthrough.hex_invalid_char",
                    "char" => c as char
                ),
            )),
        }
    };
    let mut out = Vec::with_capacity(cleaned.len() / 2);
    for pair in cleaned.chunks(2) {
        out.push((val(pair[0])? << 4) | val(pair[1])?);
    }
    Ok(out)
}
#[cfg(test)]
mod tests {
    use super::decode_hex;

    #[test]
    fn decode_hex_accepts_plain_and_spaced_uppercase() {
        assert_eq!(decode_hex("0031fe").unwrap(), vec![0x00, 0x31, 0xFE]);
        assert_eq!(decode_hex("0A ff").unwrap(), vec![0x0A, 0xFF]);
        assert_eq!(decode_hex("").unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn decode_hex_rejects_odd_or_invalid() {
        assert!(decode_hex("abc").is_err());
        assert!(decode_hex("zz").is_err());
    }
}
