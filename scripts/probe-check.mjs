// 探针自检：确认**每个探针本身**都还活着。
//
// 为什么需要：round 49 发现 ui-smoke 加进 regression 后**从未运行成功**过
// （我在参数化端口时把 `const BASE` 那行吃掉了），整整 15 轮没人发现。
// 原因是那期间只跑 `--only` 子集和专项脚本，完整回归没跑过。
//
// ## 合成源已删除
//
// 以前这里用 `gcsd --synth` 起后端：不需要飞控，链路照样「connected」。
// 合成源造的不是飞控真值，用它跑通的探针只能证明「界面在假数据下不崩」。
// 现在分两类：
//
//   · **不需要遥测**的探针（鉴权 / 坏日志 / 固件刷写）：后端照常起，
//     链路指向一个必然连不上的端点。它们验的是 HTTP/WS 契约，与飞控无关。
//   · **需要遥测**的探针（UI 全景 / Foxglove）：脚本自己拉一个专用 SITL 实例
//     （`--instance` 错开端口，不撞你手边的开发实例）。
//
// ## 找不到 SITL 时
//
// 记 **SKIP**，整轮以退出码 3 结束 —— 既不是 0（通过）也不是 1（失败）。
// 不假绿，也不假红。
//
// 用法：node scripts/probe-check.mjs [--only name]

import { spawn, spawnSync } from 'node:child_process';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { sitlMissingHint, startSitl } from './lib/sitl.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, '..');
const GCSD = join(root, 'target/debug/gcsd.exe');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** 必然连不上的链路端点：让「不需要遥测」的探针确定性地处于未连接状态。 */
const DEAD_SOURCE = 'tcp:127.0.0.1:1';

async function healthOk(port) {
  const r = spawnSync(
    process.execPath,
    ['-e', `fetch('http://127.0.0.1:${port}/healthz').then(r=>process.exit(r.ok?0:1)).catch(()=>process.exit(1))`],
    { timeout: 2000 }
  );
  return r.status === 0;
}

/** 起一个 gcsd，等它健康，返回 kill() */
async function withGcsd(port, args, fn) {
  const p = spawn(GCSD, [...args, '--listen', `127.0.0.1:${port}`, '--web', join(root, 'web/dist')], {
    stdio: 'ignore'
  });
  // 等健康检查通过（最多 6 秒）
  for (let i = 0; i < 60; i++) {
    if (await healthOk(port)) break;
    await sleep(100);
  }
  try {
    return await fn();
  } finally {
    try {
      p.kill();
    } catch {
      /* 已退出 */
    }
    await sleep(600);
  }
}

/** 等链路真的通了（读 WS 的 stats.rx_msgs）。没通就返回 false，别让探针对着空链路跑。 */
function waitLink(port, timeoutMs = 20000) {
  return new Promise((resolve) => {
    const ws = new WebSocket(`ws://127.0.0.1:${port}/ws`);
    const t0 = Date.now();
    const finish = (ok) => {
      clearTimeout(timer);
      try {
        ws.close();
      } catch {
        /* 已关 */
      }
      resolve(ok);
    };
    const timer = setTimeout(() => finish(false), timeoutMs);
    ws.addEventListener('message', (ev) => {
      if (typeof ev.data !== 'string') return;
      try {
        const m = JSON.parse(ev.data);
        if (m.type === 'stats' && Number(m.rx_msgs) > 0) finish(true);
      } catch {
        /* 非 JSON 控制帧 */
      }
    });
    ws.addEventListener('error', () => {
      if (Date.now() - t0 > timeoutMs) finish(false);
    });
  });
}

function run(script, args, timeout = 120000) {
  const r = spawnSync(process.execPath, [join(here, script), ...args], {
    encoding: 'utf8',
    timeout,
    cwd: root
  });
  const out = (r.stdout ?? '') + (r.stderr ?? '');
  const tail = out.trim().split('\n').slice(-2).join(' | ');
  return { ok: r.status === 0, tail, code: r.status };
}

const only = process.argv.includes('--only') ? process.argv[process.argv.indexOf('--only') + 1] : null;
const results = [];
/** state: 'pass' | 'fail' | 'skip' */
const push = (name, state, detail) => {
  results.push({ name, state, detail });
  console.log(`  ${name.padEnd(18)} ${state.toUpperCase().padEnd(4)}  ${detail}`);
};

console.log('=== 探针自检 ===');

// 1. 传输层：自己起临时 gcsd 并投喂 UDP 帧，不依赖飞控
if (!only || only === 'transport') {
  const r = run('transport-e2e.mjs', []);
  push('transport-e2e', r.ok ? 'pass' : 'fail', r.tail);
}

// 2. 坏日志：验的是日志解析容错，与链路无关
if (!only || only === 'corrupt') {
  await withGcsd(18120, ['--source', DEAD_SOURCE, '--log-dir', 'data/logs'], async () => {
    const r = run('corrupt-log-probe.mjs', ['ws://127.0.0.1:18120/ws']);
    push('corrupt-log', r.ok ? 'pass' : 'fail', r.tail);
  });
}

// 3. 鉴权：验的是 token 闸门，与链路无关
if (!only || only === 'auth') {
  // 绑非回环必须给 token（后端安全闸门），所以这里用 0.0.0.0 + --token
  const p = spawn(
    GCSD,
    [
      '--source', DEAD_SOURCE,
      '--listen', '0.0.0.0:18121',
      '--token', 'SELFTEST',
      '--web', join(root, 'web/dist')
    ],
    { stdio: 'ignore' }
  );
  for (let i = 0; i < 60; i++) {
    if (await healthOk(18121)) break;
    await sleep(100);
  }
  try {
    const r = run('auth-probe.mjs', ['ws://127.0.0.1:18121/ws', 'SELFTEST']);
    push('auth-probe', r.ok ? 'pass' : 'fail', r.tail);
  } finally {
    try {
      p.kill();
    } catch {
      /* 已退出 */
    }
    await sleep(600);
  }
}

// ---- 以下两项需要真实遥测：各自拉一个专用 SITL 实例 ----
//
// **为什么要一探针一实例**：SITL 在它唯一的客户端断开后会**退出**（实测：日志打
// `Closed connection on SERIAL0` 后进程结束）。上一个探针的 gcsd 一关，SITL 就没了，
// 下一个探针必然连不上。所以不能共用一个实例，也不能靠"关掉再连"复用端口。
/**
 * 跑一个需要遥测的探针：拉 SITL → 起 gcsd → 等链路 → 跑脚本 → 全部收掉。
 * @returns {Promise<{state: 'pass'|'fail'|'skip', detail: string}>}
 */
async function withTelemetry(name, opt, fn) {
  const sitl = await startSitl({ instance: opt.instance });
  if (sitl === null) {
    console.log(`  （${name}：${sitlMissingHint()}）`);
    return { state: 'skip', detail: '需要 SITL 遥测' };
  }
  try {
    return await withGcsd(opt.port, ['--source', `tcp:127.0.0.1:${sitl.port}`, ...(opt.extra ?? [])], async () => {
      const linked = await waitLink(opt.port);
      if (!linked) return { state: 'fail', detail: '20 s 内链路没通（rx_msgs 恒 0）' };
      return await fn();
    });
  } finally {
    sitl.kill();
    await sleep(400);
  }
}

// 4. UI 全景：每种面板类型渲染一次，必须有真遥测才看得到内容
if (!only || only === 'ui') {
  const r = await withTelemetry('ui-smoke', { instance: 10, port: 18122 }, async () => {
    const p = run('ui-smoke.mjs', ['--', 'http://127.0.0.1:18122'], 180000);
    return { state: p.ok ? 'pass' : 'fail', detail: p.tail };
  });
  push('ui-smoke', r.state, r.detail);
}

// 5. Foxglove：判据要求收到 messageData，没有遥测必然失败
if (!only || only === 'foxglove') {
  const r = await withTelemetry(
    'foxglove-probe',
    { instance: 11, port: 18123, extra: ['--foxglove-listen', '127.0.0.1:18124'] },
    async () => {
      const p = run('foxglove-probe.mjs', ['ws://127.0.0.1:18124']);
      return { state: p.ok ? 'pass' : 'fail', detail: p.tail };
    }
  );
  push('foxglove-probe', r.state, r.detail);
}

// 6. 固件刷写：验的是 REST + WS 的「失败也要有终态」（proto/firmware.md §2），
//    刷写目标是一个**不存在的串口**，与飞控无关
if (!only || only === 'firmware') {
  const r = run('firmware-probe.mjs', ['18125'], 180000);
  push('firmware-probe', r.ok ? 'pass' : 'fail', r.tail);
}

// 7. 统一连接管理 + 自动探测（真实 ArduCopter SITL）：auto 命中 / 掉线重连 / 停止 / 失败停止。
//    脚本自己拉起专用 SITL 实例（instance 14），不共用 withTelemetry 的实例。
if (!only || only === 'link') {
  const r = run('link-probe.mjs', [], 240000);
  push('link-lifecycle', r.code === 3 ? 'skip' : r.ok ? 'pass' : 'fail', r.tail);
}
const failed = results.filter((r) => r.state === 'fail');
const skipped = results.filter((r) => r.state === 'skip');
const passed = results.filter((r) => r.state === 'pass');
console.log('---');
console.log(`${passed.length}/${results.length} 通过` + (skipped.length > 0 ? `，${skipped.length} 项跳过` : ''));
if (skipped.length > 0) console.log(`跳过：${skipped.map((r) => r.name).join(', ')}`);

if (failed.length > 0) {
  console.log(`RESULT: FAIL（${failed.map((r) => r.name).join(',')}）`);
  process.exit(1);
}
if (skipped.length > 0) {
  // 3 = 有探针因缺 SITL 没跑。既不是通过也不是失败，CI 应把它当「需要 SITL」。
  console.log('RESULT: SKIP（有探针因缺少 SITL 未运行）');
  process.exit(3);
}
console.log('RESULT: ALL PASS');
process.exit(0);
