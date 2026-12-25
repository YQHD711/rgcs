/// `params.coverage` 的端到端接线：帧真的从 WS 出去，不只是「函数能编出这个形状」。
///
/// 为什么要在这一层再测一遍：`params_ws::coverage_frame` 的单测只钉住帧的**字段**，
/// 钉不住它有没有被挂进 `params.list` 的推送序列。接线漏了的话前端警告条永远不出现，
/// 而且**不报错** —— 正是本仓库反复踩的那类「看起来正常其实没做事」。
use super::*;
use std::sync::Arc;
use tokio::net::TcpListener;

/// 三条 pdef 元数据：两条旧名 + 一条飞控上不存在的旧名（`WPNAV_SPEED`）。
/// 飞控侧只报「两条旧名 + 一条 pdef 里没有的新名」，于是覆盖率 = 2/3。
const PDEF: &str = r#"<?xml version="1.0"?>
<paramfile>
  <vehicles>
<parameters name="ArduCopter">
  <param humanName="Old XY P" name="ArduCopter:PSC_POSXY_P" documentation="d" user="Standard"><field name="Range">0 5</field></param>
  <param humanName="Old Z P" name="ArduCopter:PSC_POSZ_P" documentation="d" user="Standard"><field name="Range">0 5</field></param>
  <param humanName="Old WPNAV speed" name="ArduCopter:WPNAV_SPEED" documentation="d" user="Standard"><field name="Units">cm/s</field></param>
</parameters>
  </vehicles>
</paramfile>"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn params_list_ends_with_coverage_frame() {
    let idx = params::parse_pdef_str(PDEF).expect("synthetic pdef parse failed");
    let handle = params::ParamsHandle::new(Arc::new(idx));
    // 飞控视角的三个参数：两个在 pdef 里有、一个没有
    for (i, name) in ["PSC_POSXY_P", "PSC_POSZ_P", "PSC_NE_POS_P"]
        .iter()
        .enumerate()
    {
        handle.publish(params::IncomingParam {
            name: (*name).to_string(),
            value: i as f32,
            param_type: params::ParamType::Real32,
            index: i as u16,
            count: 3,
        });
    }

    let hub = Hub::new(512);
    let http = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("HTTP bind failed");
    let addr = http.local_addr().expect("has an address");
    let h2 = hub.clone();
    tokio::spawn(async move {
        let cfg = server::ServerConfig {
            listen: addr,
            token: None,
            tiles: None,
            web_dir: None,
            push_hz: 20.0,
            params: Some(handle),
            log_dir: None,
            data_dir: None,
            shutdown: None,
            #[cfg(feature = "domain-firmware")]
            firmware: None,
            // 测试只关心 WS/参数，这两项留空（agent 会让 serve 尝试启动 MCP）
            #[cfg(feature = "domain-ai")]
            agent: None,
            settings_path: None,
        };
        let _ = server::serve_on(cfg, h2, http).await;
    });

    let mut ws = super::guided_ws_tests::WsClient::connect(addr.port()).await;
    ws.send_text(r#"{"type":"params.list"}"#).await;
    let frame = ws
        .recv_until("\"params.coverage\"", Duration::from_secs(3))
        .await
        .expect("no params.coverage frame received after params.list");
    // 具体数字都要对上：宽度错了前端会算出一个假百分比
    for needle in [
        "\"fw_count\":3",
        "\"matched\":2",
        "\"missing_meta\":1",
        "\"pdef_total\":3",
        "\"pdef_stale\":1",
        "\"PSC_NE_POS_P\"",
        "\"WPNAV_SPEED\"",
    ] {
        assert!(
            frame.contains(needle),
            "coverage frame is missing {needle}: {frame}"
        );
    }

    // 还要证明它是**周期性**的：参数是分批到达的，只在 params.list 收尾时算一次的话，
    // 数字会永远停在「参数还没拉全」的那一刻。订阅期间 1 Hz 应当再推一条。
    //
    // 注意：紧接着的那一条可能**立刻**就到 —— WS 循环里 `tokio interval` 的首个 tick
    // 是立即就绪的，客户端订阅完它就会补发一轮（`params.progress` 一直也是这样，
    // 多一条无害）。所以这里要等的是「与上一条间隔 ≥400 ms 的那一条」。
    let mut last = std::time::Instant::now();
    let mut periodic = false;
    for _ in 0..4 {
        ws.recv_until("\"params.coverage\"", Duration::from_secs(3))
            .await
            .expect("no periodic params.coverage during the subscription (the UI numbers would freeze at old values)");
        if last.elapsed() >= Duration::from_millis(400) {
            periodic = true;
            break;
        }
        last = std::time::Instant::now();
    }
    assert!(
        periodic,
        "several coverage frames arrived back-to-back: the 1 Hz periodic push is not wired up"
    );
}

// ---- 链路护栏（PITFALLS F26）：三种死法里只有「正常返回」原本有出口 ----

#[tokio::test]
async fn stalled_link_is_broken_by_guard() {
    let hub = std::sync::Arc::new(Hub::new(64));
    // 一个永不返回、也从不收帧的 pump：模拟「循环卡在某个 await 上」
    let never = std::future::pending::<anyhow::Result<PumpExit>>();
    let r = guard_pump_for(never, &hub, Duration::from_millis(300)).await;
    let e = r.expect_err("zero frames must be judged as stalled");
    assert!(
        format!("{e:#}").contains("pump"),
        "the error message should mention a stalled pump, got: {e:#}"
    );
}

#[tokio::test]
async fn pump_panic_does_not_kill_supervisor() {
    let hub = std::sync::Arc::new(Hub::new(64));
    // 以前这个 panic 会顺着 await 上抛，杀掉整个 supervisor 任务：
    // 串口被 drop、界面永远停在 connected，重连循环也没了。
    let boom = async { panic!("simulated panic inside the pump") };
    let r = guard_pump_for(boom, &hub, Duration::from_millis(300)).await;
    let e = r.expect_err("a panic must become an ordinary link failure");
    assert!(
        format!("{e:#}").contains("panic"),
        "the error message should carry the panic reason"
    );
}

#[tokio::test]
async fn normal_pump_exit_passes_through() {
    let hub = std::sync::Arc::new(Hub::new(64));
    let r = guard_pump_for(
        async { Ok(PumpExit::Disconnect) },
        &hub,
        Duration::from_millis(300),
    )
    .await;
    assert!(
        matches!(r, Ok(PumpExit::Disconnect)),
        "a normal exit should pass through unchanged"
    );
}

#[tokio::test]
async fn active_link_is_not_treated_as_stalled() {
    let hub = std::sync::Arc::new(Hub::new(64));
    // 每 50 ms 进一帧的链路不该被误判成停摆
    let h = hub.clone();
    let counter = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(50)).await;
            h.rx_frames
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    });
    let never = std::future::pending::<anyhow::Result<PumpExit>>();
    let r = tokio::time::timeout(
        Duration::from_millis(1200),
        guard_pump_for(never, &hub, Duration::from_millis(300)),
    )
    .await;
    counter.abort();
    assert!(
        r.is_err(),
        "the counter keeps rising, so the guard must not declare a stall"
    );
}
