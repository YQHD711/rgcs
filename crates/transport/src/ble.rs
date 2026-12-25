//! BLE（低功耗蓝牙）传输。
//!
//! 为什么需要它：市面上越来越多的数传模块是 BLE 而不是经典蓝牙 SPP。
//! 经典 SPP 模块（HC-05/06、大部分 915 MHz 电台的蓝牙版）在 Windows 上
//! 配对后会变成一个 COM 口，用 `serial:` 就能连；**BLE 不会**——它没有
//! 串口，只能走 GATT 特征值读写。所以这一层不是"锦上添花"，是两类设备
//! 的分界线。
//!
//! 透传服务只认两种（按优先级）：
//!
//! | 服务 | 写特征 | 通知特征 | 常见设备 |
//! |---|---|---|---|
//! | `6E400001-B5A3-F393-E0A9-E50E24DCCA9E`（NUS） | `...0002` | `...0003` | Nordic / ESP32 透传、Holybro、部分飞控模组 |
//! | `0000FFE0-...`（HM-10 私有） | `0000FFE1-...` | 同一个 `FFE1` | HM-10 / CC2541 / AT-09 |
//!
//! 两者都不匹配时退化成"扫一遍特征值找一对可写 + 可通知的"——这就是
//! 多数透传模组的共同形状，比直接报错有用。找到的那一对会打到日志里，
//! 连不上时能一眼看出模组用的是哪套 UUID。
//!
//! 端点写法：`btle:<设备名或地址>`，名字按「忽略大小写完全相同」匹配，
//! 匹配不到再按「包含」匹配（模块广播名常带后缀，比如 `Holybro-1234`）。

use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use btleplug::api::{
    Central as _, CharPropFlags, Manager as _, Peripheral as _, ScanFilter, WriteType,
};
use btleplug::platform::{Manager, Peripheral};
use futures::task::AtomicWaker;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::{Duplex, TransportError};

/// 广播扫描的默认时长。BLE 广播间隔通常 100 ms ~ 1 s，
/// 3 秒足够扫到正在广播的模块，又不至于让"连接"按钮像卡住。
const SCAN_SECS: f32 = 3.0;

fn uuid(s: &str) -> Uuid {
    Uuid::parse_str(s).expect("built-in BLE UUID constant is wrong")
}

fn nus_service() -> Uuid {
    uuid("6e400001-b5a3-f393-e0a9-e50e24dcca9e")
}
fn nus_rx() -> Uuid {
    uuid("6e400002-b5a3-f393-e0a9-e50e24dcca9e")
}
fn nus_tx() -> Uuid {
    uuid("6e400003-b5a3-f393-e0a9-e50e24dcca9e")
}
fn hm10_service() -> Uuid {
    uuid("0000ffe0-0000-1000-8000-00805f9b34fb")
}
fn hm10_char() -> Uuid {
    uuid("0000ffe1-0000-1000-8000-00805f9b34fb")
}
/// Microchip BM70/BM71/RN4870 / ISSC 透传服务（T10、不少国产 BLE 数传都用它）。
fn mchp_service() -> Uuid {
    uuid("49535343-fe7d-4ae5-8fa9-9fafd205e455")
}
/// 透传 TX：模块 → 主机，走 Notify（收方向）。
fn mchp_tx() -> Uuid {
    uuid("49535343-1e4d-4bd9-ba61-23c647249616")
}
/// 透传 RX：主机 → 模块，走 Write/WriteWithoutResponse（发方向）。
/// 关键：同服务里 `...6daa...` / `...aca3...` 是 READ|WRITE 的配置特征，
/// 写给它们不会透传到 UART —— 必须选这个 `...8841...`，否则"连着却拉不到参数"。
fn mchp_rx() -> Uuid {
    uuid("49535343-8841-43f4-a8d4-ecbe34729bb3")
}

/// 扫描到的一台 BLE 设备（给 UI 的设备列表用）。
#[derive(Debug, Clone)]
pub struct BleDevice {
    pub name: String,
    pub addr: String,
    pub rssi: i16,
}

async fn adapter() -> Result<btleplug::platform::Adapter, TransportError> {
    let manager = Manager::new().await.map_err(|e| {
        TransportError::Ble(i18n::tr!("be.fw_log.ble.adapter_unavailable", "e" => e))
    })?;
    let adapters = manager.adapters().await.map_err(|e| {
        TransportError::Ble(i18n::tr!(
            "be.fw_log.ble.enumerate_adapters_failed",
            "e" => e
        ))
    })?;
    adapters
        .into_iter()
        .next()
        .ok_or_else(|| TransportError::Ble(i18n::tr!("be.fw_log.ble.no_adapter")))
}

/// 扫一遍附近的 BLE 设备（不连接）。
pub async fn scan(secs: f32) -> Result<Vec<BleDevice>, TransportError> {
    let ad = adapter().await?;
    ad.start_scan(ScanFilter::default())
        .await
        .map_err(|e| TransportError::Ble(i18n::tr!("be.fw_log.ble.scan_start_failed", "e" => e)))?;
    // 0 或负数 = 用默认时长（调用方没指定）
    let secs = if secs > 0.0 { secs } else { SCAN_SECS };
    tokio::time::sleep(Duration::from_secs_f32(secs.clamp(0.5, 20.0))).await;
    let found = ad.peripherals().await.map_err(|e| {
        TransportError::Ble(i18n::tr!("be.fw_log.ble.scan_results_failed", "e" => e))
    })?;
    let mut out = Vec::new();
    for p in found {
        if let Ok(Some(props)) = p.properties().await {
            let name = props
                .local_name
                .clone()
                .unwrap_or_else(|| i18n::tr!("be.fw_log.ble.unnamed"));
            out.push(BleDevice {
                name,
                addr: props.address.to_string(),
                rssi: props.rssi.unwrap_or(-127),
            });
        }
    }
    // 信号强的排前面：现场通常只有一台是飞控，最强的那台几乎总是它
    out.sort_by_key(|d| std::cmp::Reverse(d.rssi));
    ad.stop_scan().await.ok();
    Ok(out)
}

/// 从设备暴露的特征里挑出透传用的「写特征 + 通知特征」。
///
/// 顺序很关键：专用协议（NUS / HM-10 / Microchip 透传）优先，最后才退化成
/// 「任意可写 + 任意可通知」。BM70 必须排在退化之前 —— 它的服务里同时有多个
/// READ|WRITE 特征，退化会选中配置通道 `...6daa...`，数据到不了 UART 飞控。
fn select_transport_chars(
    chars: &[btleplug::api::Characteristic],
) -> Result<(btleplug::api::Characteristic, btleplug::api::Characteristic), ()> {
    // 1) NUS（Nordic UART Service，ESP32 透传与多数飞控蓝牙模组用它）
    let has_nus = chars.iter().any(|c| c.service_uuid == nus_service());
    let mut wr = chars.iter().find(|c| c.uuid == nus_rx()).cloned();
    let mut nt = chars.iter().find(|c| c.uuid == nus_tx()).cloned();
    if let (Some(w), Some(n)) = (wr.as_ref(), nt.as_ref()) {
        if has_nus {
            info!("Device provides the NUS passthrough service");
        }
        return Ok((w.clone(), n.clone()));
    }
    // 2) HM-10
    if let Some(c) = chars
        .iter()
        .find(|c| c.uuid == hm10_char() || c.service_uuid == hm10_service())
    {
        return Ok((c.clone(), c.clone()));
    }
    // 3) Microchip BM70/BM71/RN4870（T10 等国产 BLE 数传常用）。
    //    写必须是透传 RX ...8841...，收是透传 TX ...1e4d...（Notify）。
    //    ...6daa... / ...aca3... 虽也是 READ|WRITE，但属配置通道，写进去不会透传。
    if chars.iter().any(|c| c.service_uuid == mchp_service()) {
        info!("Device provides the Microchip passthrough service (BM70/RN4870 class)");
        let mchp_wr = chars.iter().find(|c| c.uuid == mchp_rx()).cloned();
        let mchp_nt = chars.iter().find(|c| c.uuid == mchp_tx()).cloned();
        if let (Some(w), Some(n)) = (mchp_wr, mchp_nt) {
            return Ok((w, n));
        }
    }
    // 4) 退化成"一对可写 + 可通知"
    if wr.is_none() {
        wr = chars
            .iter()
            .find(|c| {
                c.properties
                    .intersects(CharPropFlags::WRITE | CharPropFlags::WRITE_WITHOUT_RESPONSE)
            })
            .cloned();
    }
    if nt.is_none() {
        nt = chars
            .iter()
            .find(|c| {
                c.properties
                    .intersects(CharPropFlags::NOTIFY | CharPropFlags::INDICATE)
            })
            .cloned();
    }
    match (wr, nt) {
        (Some(w), Some(n)) => Ok((w, n)),
        _ => Err(()),
    }
}

/// 按写特征声明的属性选 WriteType。
/// 只声明 WRITE（request）而没有 WRITE_WITHOUT_RESPONSE 时，必须用 WithResponse，
/// 否则部分模组（含某些 BM70 配置）会静默丢弃写入 —— 遥测照收、请求发不出去。
fn write_type_for(c: &btleplug::api::Characteristic) -> WriteType {
    if c.properties.contains(CharPropFlags::WRITE) {
        WriteType::WithResponse
    } else {
        WriteType::WithoutResponse
    }
}

/// 按名字/地址找设备并连接。
pub async fn open(target: &str) -> Result<Box<dyn Duplex>, TransportError> {
    let ad = adapter().await?;
    info!(target, "Scanning for BLE devices");
    ad.start_scan(ScanFilter::default())
        .await
        .map_err(|e| TransportError::Ble(i18n::tr!("be.fw_log.ble.scan_start_failed", "e" => e)))?;

    let want = target.trim().to_ascii_lowercase();
    let mut picked: Option<Peripheral> = None;
    // 扫描窗口比 scan() 长：连接是用户明确点的，值得多等一会儿
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let list = ad.peripherals().await.map_err(|e| {
            TransportError::Ble(i18n::tr!("be.fw_log.ble.scan_results_failed", "e" => e))
        })?;
        // 先找完全同名的，找不到再找包含的 —— 同一轮里都扫一遍，
        // 免得"包含"先命中了一个不该选的设备。
        let mut loose: Option<Peripheral> = None;
        for p in list {
            let Ok(Some(props)) = p.properties().await else {
                continue;
            };
            let name = props
                .local_name
                .clone()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let addr = props.address.to_string().to_ascii_lowercase();
            if name == want || addr == want {
                picked = Some(p);
                break;
            }
            if loose.is_none() && !name.is_empty() && name.contains(&want) {
                loose = Some(p);
            }
        }
        if picked.is_none() {
            picked = loose;
        }
        if picked.is_some() {
            break;
        }
    }
    ad.stop_scan().await.ok();
    let p = picked.ok_or_else(|| {
        TransportError::Ble(i18n::tr!(
            "be.fw_log.ble.device_not_found",
            "target" => target
        ))
    })?;

    if !p.is_connected().await.unwrap_or(false) {
        p.connect().await.map_err(|e| {
            TransportError::Ble(i18n::tr!("be.fw_log.ble.connect_failed", "e" => e))
        })?;
    }
    p.discover_services().await.map_err(|e| {
        TransportError::Ble(i18n::tr!("be.fw_log.ble.discover_services_failed", "e" => e))
    })?;

    let chars: Vec<_> = p.characteristics().into_iter().collect();
    let name_of = |c: &btleplug::api::Characteristic| c.uuid.to_string();
    // 连不上/写得出去却没应答时，先靠这份清单判断模组到底把数据出口放在哪个特征上。
    for c in &chars {
        info!(
            service = %c.service_uuid,
            char = %c.uuid,
            props = ?c.properties,
            "BLE characteristics"
        );
    }

    let (wr, nt) = match select_transport_chars(&chars) {
        Ok(pair) => pair,
        Err(()) => {
            let list: Vec<String> = chars.iter().map(name_of).collect();
            let chars = if list.is_empty() {
                i18n::tr!("be.fw_log.ble.none")
            } else {
                list.join(", ")
            };
            return Err(TransportError::Ble(i18n::tr!(
                "be.fw_log.ble.no_transport_chars",
                "chars" => chars
            )));
        }
    };
    info!(write = %wr.uuid, notify = %nt.uuid, "BLE passthrough channel located");
    let write_type = write_type_for(&wr);
    info!(
        write_props = ?wr.properties,
        ?write_type,
        "BLE write characteristic properties and write type"
    );

    p.subscribe(&nt)
        .await
        .map_err(|e| TransportError::Ble(i18n::tr!("be.fw_log.ble.subscribe_failed", "e" => e)))?;
    let mut notes = p.notifications().await.map_err(|e| {
        TransportError::Ble(i18n::tr!("be.fw_log.ble.notifications_failed", "e" => e))
    })?;

    // 通知 → 通道 → AsyncRead
    let (rx_tx, rx_rx) = mpsc::channel::<Vec<u8>>(64);
    tokio::spawn(async move {
        use futures::StreamExt as _;
        while let Some(n) = notes.next().await {
            if n.uuid == nt.uuid && !n.value.is_empty() && rx_tx.send(n.value).await.is_err() {
                break;
            }
        }
        debug!("BLE notification stream ended");
    });

    // AsyncWrite → 通道 → 写特征值。
    //
    // 一帧 MAVLink 作为一个完整消息入队，由写任务内部按 CHUNK 连续分片写出。
    // 不能让 poll_write 分片后逐片 try_send：一旦中途队列满，就会发出半帧，
    // 飞控 CRC 校验失败直接丢弃 —— 表现为"连着但参数/版本请求永远无应答"。
    let (tx_tx, mut tx_rx) = mpsc::channel::<Vec<u8>>(32);
    let write_waker = Arc::new(AtomicWaker::new());
    let waker_for_task = write_waker.clone();
    let wper = p.clone();
    tokio::spawn(async move {
        while let Some(buf) = tx_rx.recv().await {
            // 取走一条就唤醒可能在等容量的写侧（正确背压的关键）。
            waker_for_task.wake();
            // 整帧一次写入，不主动按 20 字节切片。
            // MAVLink 是字节流，BLE 链路层会按协商 MTU 正确分包；
            // 人为切片反而会让 ISSC/BM70 这类模组把每片当成独立包，破坏字节流。
            if let Err(e) = wper.write(&wr, &buf, write_type).await {
                // 写失败基本都是链路没了：往下层报一次就够了，
                // 上层（gcsd 的链路循环）会按"链路断开"重连。
                warn!(error = %e, "BLE write failed; closing channel");
                wper.disconnect().await.ok();
                return;
            }
            debug!(bytes = buf.len(), "BLE wrote one frame");
        }
        wper.disconnect().await.ok();
    });

    Ok(Box::new(BleStream {
        rx: rx_rx,
        pending: VecDeque::new(),
        tx: tx_tx,
        write_waker,
    }))
}

/// BLE 的双向流。读来自通知流，写走写特征值。
struct BleStream {
    rx: mpsc::Receiver<Vec<u8>>,
    pending: VecDeque<u8>,
    tx: mpsc::Sender<Vec<u8>>,
    write_waker: Arc<AtomicWaker>,
}

impl AsyncRead for BleStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        loop {
            if !self.pending.is_empty() {
                let n = buf.remaining().min(self.pending.len());
                for _ in 0..n {
                    if let Some(b) = self.pending.pop_front() {
                        buf.put_slice(&[b]);
                    }
                }
                return Poll::Ready(Ok(()));
            }
            match self.rx.poll_recv(cx) {
                Poll::Ready(Some(v)) => self.pending.extend(v),
                Poll::Ready(None) => return Poll::Ready(Ok(())), // EOF：链路结束
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl AsyncWrite for BleStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        // 整帧入队，分片交给写任务：避免半帧 + 半帧被 CRC 丢弃。
        // 队列满时注册 waker，消费端取走数据后会 wake 我们重试 —— 这是正确背压。
        // 旧实现直接返回 Pending 却不注册 waker，队列一旦满写任务就永久挂起。
        match self.tx.try_send(buf.to_vec()) {
            Ok(()) => Poll::Ready(Ok(buf.len())),
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.write_waker.register(cx.waker());
                // 注册后再试一次：避免"检查时满 → 注册 → 消费端刚好取走"的竞态导致漏唤醒。
                match self.tx.try_send(buf.to_vec()) {
                    Ok(()) => Poll::Ready(Ok(buf.len())),
                    Err(mpsc::error::TrySendError::Full(_)) => Poll::Pending,
                    Err(mpsc::error::TrySendError::Closed(_)) => Poll::Ready(Err(
                        std::io::Error::other(i18n::tr!("be.fw_log.ble.write_channel_closed")),
                    )),
                }
            }
            Err(mpsc::error::TrySendError::Closed(_)) => Poll::Ready(Err(std::io::Error::other(
                i18n::tr!("be.fw_log.ble.write_channel_closed"),
            ))),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use btleplug::api::{Characteristic, Descriptor};
    use std::collections::BTreeSet;

    fn ch(uuid: Uuid, service: Uuid, props: CharPropFlags) -> Characteristic {
        Characteristic {
            uuid,
            service_uuid: service,
            properties: props,
            descriptors: BTreeSet::<Descriptor>::new(),
        }
    }

    /// 真实 T10（Microchip BM70）的 GATT：服务里有多个 READ|WRITE，
    /// 只有 ...8841... 是透传 RX；退化选第一个可写特征会选中 ...6daa...（配置通道），
    /// 数据到不了 UART —— 这正是"连着却拉不到参数"的根因，用测试钉死。
    #[test]
    fn bm70_picks_transport_rx_not_config_char() {
        let svc = mchp_service();
        let chars = vec![
            // 配置特征（READ|WRITE），排在透传 RX 之前
            ch(
                uuid("49535343-6daa-4d02-abf6-19569aca69fe"),
                svc,
                CharPropFlags::READ | CharPropFlags::WRITE,
            ),
            ch(
                uuid("49535343-aca3-481c-91ec-d85e28a60318"),
                svc,
                CharPropFlags::READ | CharPropFlags::WRITE,
            ),
            // 真正的透传 RX（主机→模块）与 TX（模块→主机，Notify）
            ch(
                mchp_rx(),
                svc,
                CharPropFlags::WRITE_WITHOUT_RESPONSE | CharPropFlags::WRITE,
            ),
            ch(mchp_tx(), svc, CharPropFlags::NOTIFY),
        ];
        let (wr, nt) =
            select_transport_chars(&chars).expect("should select passthrough characteristics");
        assert_eq!(
            wr.uuid,
            mchp_rx(),
            "write must select the passthrough RX, not a config characteristic"
        );
        assert_eq!(
            nt.uuid,
            mchp_tx(),
            "notify must select the passthrough TX (Notify)"
        );
    }

    #[test]
    fn bm70_write_type_follows_char_props() {
        let svc = mchp_service();
        let rx = ch(
            mchp_rx(),
            svc,
            CharPropFlags::WRITE_WITHOUT_RESPONSE | CharPropFlags::WRITE,
        );
        assert!(matches!(write_type_for(&rx), WriteType::WithResponse));
        // 只声明 without-response 的特征必须退回 WithoutResponse
        let wo = ch(mchp_rx(), svc, CharPropFlags::WRITE_WITHOUT_RESPONSE);
        assert!(matches!(write_type_for(&wo), WriteType::WithoutResponse));
    }

    #[test]
    fn nus_and_hm10_still_selected() {
        let nus = vec![
            ch(
                nus_rx(),
                nus_service(),
                CharPropFlags::WRITE_WITHOUT_RESPONSE,
            ),
            ch(nus_tx(), nus_service(), CharPropFlags::NOTIFY),
        ];
        let (wr, nt) = select_transport_chars(&nus).unwrap();
        assert_eq!(wr.uuid, nus_rx());
        assert_eq!(nt.uuid, nus_tx());

        let hm10 = vec![ch(
            hm10_char(),
            hm10_service(),
            CharPropFlags::WRITE | CharPropFlags::NOTIFY,
        )];
        let (wr, nt) = select_transport_chars(&hm10).unwrap();
        assert_eq!(wr.uuid, hm10_char());
        assert_eq!(nt.uuid, hm10_char());
    }

    #[test]
    fn no_transport_char_returns_err() {
        let only_read = vec![ch(
            uuid("00002a00-0000-1000-8000-00805f9b34fb"),
            uuid("00001800-0000-1000-8000-00805f9b34fb"),
            CharPropFlags::READ,
        )];
        assert!(select_transport_chars(&only_read).is_err());
    }
}
