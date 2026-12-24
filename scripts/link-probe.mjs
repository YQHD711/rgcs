// 统一连接管理 + 自动探测的 SITL 探针（真实 ArduCopter SITL，不是假数据）。
//
// 覆盖（与用户确认的口径 / proto/frames.md link.*）：
//   1. auto 探测命中真实 SITL：source=auto、endpoint 展开为具体 TCP 端点、candidates 按计划给出、
//      probe_done/probe_total 与 candidates.len() 同口径、last_ok/recent 落到 link-state.json；
//   2. 已连接链路掉线：按 link_retry_s 进入 disconnected（retry_attempt>=1、retry_in_s 倒计时、
//      retry_interval_s 为配置值、error 有原因）；SITL 同端口重新启动后自动重连成功、attempt 复位；
//   3. 重试等待期间 link.disconnect（连接面板「停止」）：立刻回 idle，对端恢复也不自动重连；
//   4. auto 探测失败（link_retry_s: 1）：先 disconnected（source=auto、candidates[0] 是失败端点、
//      error 为「自动连接没找到飞控」），此时 link.disconnect 能停止并回 idle，之后不再重试。
//
// 找不到 SITL 时打印提示并以退出码 3 结束（probe-check 记 SKIP，不假绿不假红）。
// 用法：node scripts/link-probe.mjs
import { spawn } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import net from 'node:net';
import { sitlMissingHint, startSitl } from './lib/sitl.mjs';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const GCSD = process.platform === 'win32' ? join(root, 'target/debug/gcsd.exe') : join(root, 'target/debug/gcsd');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const results = [];
function check(name, ok, detail = '') {
  results.push({ name, ok: !!ok, detail });
  console.log(`  ${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  — ' + detail : ''}`);
}

function freePort() {
  return new Promise((resolve, reject) => {
    const s = net.createServer();
    s.once('error', reject);
    s.listen(0, '127.0.0.1', () => {
      const p = s.address().port;
      s.close(() => resolve(p));
    });
  });
}
async function healthOk(port) {
  try {
    const r = await fetch(`http://127.0.0.1:${port}/healthz`);
    return r.ok;
  } catch {
    return false;
  }
}

class WsWatcher {
  constructor(ws) {
    this.ws = ws;
    this.latest = null;
    this.statuses = [];
    this.waiters = [];
    ws.addEventListener('message', (ev) => {
      if (typeof ev.data !== 'string') return;
      let m;
      try {
        m = JSON.parse(ev.data);
      } catch {
        return;
      }
      if (m.type !== 'link.status') return;
      this.latest = m;
      this.statuses.push(m);
      for (const w of [...this.waiters]) {
        if (w.pred(m)) {
          clearTimeout(w.timer);
          this.waiters = this.waiters.filter((x) => x !== w);
          w.resolve(m);
        }
      }
    });
  }
  send(obj) {
    this.ws.send(JSON.stringify(obj));
  }
  wait(pred, ms, label = '') {
    return new Promise((resolve) => {
      const w = {
        pred,
        resolve,
        timer: setTimeout(() => {
          this.waiters = this.waiters.filter((x) => x !== w);
          resolve(null);
        }, ms)
      };
      this.waiters.push(w);
      void label;
    });
  }
}

async function connectWs(port) {
  const ws = new WebSocket(`ws://127.0.0.1:${port}/ws`);
  await new Promise((resolve, reject) => {
    ws.addEventListener('open', resolve, { once: true });
    ws.addEventListener('error', () => reject(new Error('WS 连接失败')), { once: true });
  });
  return new WsWatcher(ws);
}

const sitl = await startSitl({ instance: 14, timeoutMs: 40000 });
if (sitl === null) {
  console.log(`SKIP: ${sitlMissingHint()}`);
  process.exit(3);
}
if (!existsSync(GCSD)) {
  console.log(`FAIL: 找不到 gcsd（${GCSD}）——先 cargo build -p gcsd`);
  sitl.kill();
  process.exit(1);
}
const sitlEp = `tcp:127.0.0.1:${sitl.port}`;
const data = mkdtempSync(join(tmpdir(), 'rgcs-link-probe-'));
const settingsPath = join(data, 'settings.json');
const writeSettings = (obj) => writeFileSync(settingsPath, JSON.stringify(obj));
const gport = await freePort();
let child = null;
let w = null;
let sitl2 = null;
const logs = [];
function startGcsd() {
  child = spawn(
    GCSD,
    [
      '--listen', `127.0.0.1:${gport}`,
      '--source', 'auto',
      // 全并发探测下，本机插着的真飞控（COM14 约 20ms 命中）会抢在 SITL（首帧约 1s）之前；
      // 探针用 --no-serial 跳过串口枚举，只保留 TCP/UDP 候选，保证测的是 SITL。
      '--no-serial',
      '--data-dir', data,
      '--log-dir', join(data, 'logs'),
      '--web', join(root, 'web/dist'),
      '--no-params'
    ],
    { stdio: ['ignore', 'pipe', 'pipe'] }
  );
  child.stdout.on('data', (d) => logs.push(d.toString()));
  child.stderr.on('data', (d) => logs.push(d.toString()));
}
async function stopGcsd() {
  if (child === null) return;
  try {
    await fetch(`http://127.0.0.1:${gport}/shutdown`, { method: 'POST' });
  } catch {
    /* 已退出 */
  }
  await sleep(400);
  try {
    child.kill();
  } catch {
    /* 已退出 */
  }
}

try {
  // ---- 阶段 1：auto 探测命中真实 SITL ----
  writeSettings({ auto_connect: [sitlEp], link_retry_s: 1.0 });
  startGcsd();
  let ready = false;
  for (let i = 0; i < 150; i++) {
    if (await healthOk(gport)) { ready = true; break; }
    await sleep(100);
  }
  check('gcsd 启动就绪', ready);
  if (ready) {
    w = await connectWs(gport);
    let connected = await w.wait(
      (m) => m.phase === 'connected' && m.endpoint === sitlEp && m.source === 'auto',
      15000
    );
    check('auto 探测命中 SITL：connected + endpoint 展开 + source=auto', !!connected, connected ? `endpoint=${connected.endpoint}` : '15s 内未连上');
    if (connected) {
      check('connected 时 retry_attempt=0 / retry_in_s=null', connected.retry_attempt === 0 && connected.retry_in_s === null, `attempt=${connected.retry_attempt} retry_in=${connected.retry_in_s}`);
      check('retry_interval_s 反映设置值 1.0', connected.retry_interval_s === 1.0, String(connected.retry_interval_s));
      check('candidates[0] 是用户候选（SITL 端点）', connected.candidates[0] === sitlEp, JSON.stringify(connected.candidates.slice(0, 2)));
      check('last_ok == SITL 端点', connected.last_ok === sitlEp, connected.last_ok);
      check('recent 首位是 SITL 端点', Array.isArray(connected.recent) && connected.recent[0] === sitlEp, JSON.stringify(connected.recent));
      const probeConsistent = w.statuses.every((m) => m.probe_total === null || m.probe_total === m.candidates.length);
      check('probe_total 与 candidates.len() 同口径', probeConsistent, `candidates=${connected.candidates.length}`);
      const state = JSON.parse(readFileSync(join(data, 'link-state.json'), 'utf8'));
      check('link-state.json 落盘 last_ok/recent', state.last_ok === sitlEp && state.recent[0] === sitlEp, JSON.stringify(state));
      const hb = await w.wait((m) => m.phase === 'connected' && m.vehicle === true, 6000);
      check('真实 SITL 心跳到达（vehicle=true）', !!hb, hb ? `hb_age_s=${hb.hb_age_s}` : '6s 内未收到心跳');
    }

    // ---- 阶段 2：掉线 → disconnected（按 1s 间隔重试）→ SITL 恢复 → 自动重连成功 ----
    sitl.kill();
    const disc1 = await w.wait(
      (m) => m.phase === 'disconnected' && m.retry_attempt >= 1 && typeof m.retry_in_s === 'number',
      15000
    );
    check('SITL 掉线 → disconnected（retry_attempt>=1、retry_in_s 倒计时）', !!disc1,
      disc1 ? `attempt=${disc1.retry_attempt} retry_in_s=${disc1.retry_in_s.toFixed(2)} error=${String(disc1.error).slice(0, 24)}` : '15s 内未进入 disconnected');
    check('掉线后 error 有原因 / interval=1.0', !!disc1 && disc1.error !== '' && disc1.retry_interval_s === 1.0,
      disc1 ? `error=${String(disc1.error).slice(0, 40)}` : '');
    sitl2 = await startSitl({ instance: 14, timeoutMs: 40000 });
    check('SITL 同端口重启', sitl2 !== null);
    if (sitl2) {
      const connected2 = await w.wait(
        (m) => m.phase === 'connected' && m.endpoint === sitlEp && m.retry_attempt === 0 && m.error === '',
        20000
      );
      check('掉线后自动重连成功：connected + retry_attempt 复位 + error 清空', !!connected2,
        connected2 ? `endpoint=${connected2.endpoint}` : '20s 内未重连');

      // ---- 阶段 3：再次掉线 → 等待重试中 link.disconnect → idle，不再自动重连 ----
      sitl2.kill();
      const disc2 = await w.wait((m) => m.phase === 'disconnected' && m.retry_attempt >= 1, 15000);
      check('第二次掉线 → disconnected', !!disc2, disc2 ? `attempt=${disc2.retry_attempt}` : '');
      w.send({ type: 'link.disconnect' });
      const idle = await w.wait((m) => m.phase === 'idle' && m.source === '', 4000);
      check('disconnected 阶段 link.disconnect → idle（停止重试）', !!idle,
        idle ? `retry_attempt=${idle.retry_attempt} retry_in_s=${idle.retry_in_s}` : '4s 内未回 idle');
      check('停止后 retry_attempt=0、retry_in_s=null', !!idle && idle.retry_attempt === 0 && idle.retry_in_s === null,
        idle ? `endpoint='${idle.endpoint}'` : '');
      // 对端已不在；再等 2.5s 确认没有任何 connecting/disconnected 新帧（不会偷偷重试）
      const before = w.statuses.length;
      await sleep(2500);
      const newer = w.statuses.slice(before).filter((m) => m.phase !== 'idle');
      check('停止后 2.5s 内没有偷偷重试（无 connecting/disconnected 新帧）', newer.length === 0,
        newer.length ? `newer=${newer.map((m) => `${m.phase}@${m.retry_attempt}`).join(',')}` : `latest=${w.latest?.phase}`);
    }

    // ---- 阶段 4：auto 探测失败 + retry=1 → disconnected → link.disconnect 停止 ----
    // 用自定义候选指向一个已关闭的 TCP 端口；fallback 仍会枚举默认端点（本机串口/TCP/UDP），所以给足超时。
    const deadPort = await freePort();
    const deadEp = `tcp:127.0.0.1:${deadPort}`;
    writeSettings({ auto_connect: [deadEp], link_retry_s: 1.0 });
    const sawAutoConnecting = w.wait(
      (m) => m.phase === 'connecting' && m.source === 'auto' && m.candidates?.[0] === deadEp,
      5000
    );
    w.send({ type: 'link.connect', source: 'auto' });
    const connectingAuto = await sawAutoConnecting;
    check('运行期 auto：connecting(source=auto、candidates[0]=失败端点、retry_attempt=0)',
      !!connectingAuto && connectingAuto.retry_attempt === 0 && connectingAuto.retry_in_s === null,
      connectingAuto ? `candidates=${connectingAuto.candidates.length} probe=${connectingAuto.probe_done}/${connectingAuto.probe_total}` : '5s 内未观察到 connecting');
    const autoFail = await w.wait(
      (m) => m.phase === 'disconnected' && m.source === 'auto' && m.retry_attempt >= 1 && m.candidates?.[0] === deadEp,
      25000
    );
    // 探测耗时 >1s 时 1Hz link.status 应出现 probe_done/probe_total（与 candidates.len() 同口径）
    const probingFrames = w.statuses.filter((m) => m.source === 'auto' && m.phase === 'connecting' && m.probe_total !== null);
    check(
      'auto 探测进度帧（probe_done/probe_total 与 candidates.len() 一致）',
      probingFrames.length > 0 && probingFrames.every((m) => m.probe_total === m.candidates.length && m.probe_done <= m.probe_total),
      probingFrames.length ? `frames=${probingFrames.length} last=${probingFrames.at(-1).probe_done}/${probingFrames.at(-1).probe_total}` : '未捕获到带进度的帧'
    );
    check('auto 探测失败 → disconnected（source=auto、candidates[0]=失败端点、attempt>=1）', !!autoFail,
      autoFail ? `attempt=${autoFail.retry_attempt} candidates=${autoFail.candidates?.length} error=${String(autoFail.error).slice(0, 22)}` : '25s 内未进入 disconnected');
    check('auto 失败带稳定错误码 link.autoprobe_failed + groups 参数 + 英文回退',
      !!autoFail && autoFail.error_code === 'link.autoprobe_failed' && autoFail.error_params?.groups === autoFail.candidates?.length && String(autoFail.error).includes('Auto-connect found no vehicle'),
      autoFail ? `code=${autoFail.error_code} groups=${autoFail.error_params?.groups} error=${String(autoFail.error).slice(0, 48)}` : '');
    if (autoFail) {
      w.send({ type: 'link.disconnect' });
      const stopped = await w.wait((m) => m.phase === 'idle' && m.source === '', 3000);
      check('auto 探测失败重试中 link.disconnect → idle（即连接面板「停止」）', !!stopped,
        stopped ? `retry_attempt=${stopped.retry_attempt} candidates=${stopped.candidates?.length}` : '3s 内未回 idle');
      check('停止后 retry_attempt=0 / retry_in_s=null', !!stopped && stopped.retry_attempt === 0 && stopped.retry_in_s === null);
      const before = w.statuses.length;
      await sleep(2200);
      const newer = w.statuses.slice(before).filter((m) => m.phase !== 'idle');
      check('停止自动连接后 2.2s 内没有新探测/重试', newer.length === 0,
        newer.length ? newer.map((m) => m.phase).join(',') : `latest=${w.latest?.phase}`);
    }
  }
} catch (e) {
  check('探针执行未抛异常', false, String(e && e.stack ? e.stack.split('\n')[0] : e));
} finally {
  try {
    w?.ws.close();
  } catch {
    /* ignore */
  }
  await stopGcsd();
  try {
    sitl.kill();
  } catch {
    /* ignore */
  }
  try {
    sitl2?.kill();
  } catch {
    /* ignore */
  }
  await sleep(300);
  try {
    rmSync(data, { recursive: true, force: true });
  } catch {
    /* ignore */
  }
}

const failed = results.filter((r) => !r.ok);
console.log(`---`);
console.log(`${results.length - failed.length}/${results.length} 通过` + `（SITL tcp:127.0.0.1:${sitl.port}）`);
if (failed.length > 0) {
  console.log(`RESULT: FAIL（${failed.map((r) => r.name).join('; ')}）`);
  if (logs.length) console.log('gcsd 日志尾部：\n' + logs.join('').split('\n').slice(-25).join('\n'));
  process.exit(1);
}
console.log('RESULT: LINK PROBE ALL PASS');
process.exit(0);
