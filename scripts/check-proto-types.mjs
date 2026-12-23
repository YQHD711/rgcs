// 核对契约文档里声称的 WS 帧类型，与代码里实际处理的字符串是否一致。
//
// 上一轮核的是"数字声称"（容量/超时），这一轮核"帧类型声称"：
// proto/*.md 里每个 `"type": "xxx"` 都应该是代码里真的会发的。
//
// 检查两个方向：
//   文档有、代码没有  -> 文档写了个不存在的帧（会误导做前端的人）
//   代码有、文档没有  -> 暗桩（前端不知道它会来）

import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';

const protoDir = process.argv[2] || 'proto';
// `ws/` 子目录放的是 `/ws` 控制面拆分后的模块（client_loop）；必须一并扫描，
// 否则帧类型/错误码字符串会从 codeText 中消失。
const codeDirs = [
  'crates/gcsd/src',
  'crates/gcsd/src/link',
  'crates/server/src',
  'crates/server/src/ws'
];
const ignore = new Set([
  // 这些是上游/输入帧，不是我们的输出；'video' 是视频文档里布局 JSON 的面板 type，
  // 不是 WS 帧类型（视频控制帧是 video.configure/video.get/video.state）。
  'params.list', 'params.search', 'params.set', 'raw.subscribed', 'video',
  // proto/analysis.md / proto/agent.md 的工具 id 表（不是 WS 帧）：logtools 的 14 个 tool id
  'magfit', 'filter_review', 'pid_review', 'filter_tool', 'hardware_report', 'log_finder',
  'stream_stats', 'rotation_check', 'scurve_tool', 'kinematic_tool', 'airspeed_fit',
  'geofence_generator', 'thrust_expo', 'analytic_tune', 'px4_review',
  // 错误码表（`| `code` | 含义 |`）也不是帧类型；错误码在脚本第 4 步单独核对
  'unsupported', 'no_log', 'not_bin', 'not_ulog', 'bad_params', 'parse_error', 'cancelled', 'internal',
  'disconnected', 'bad_request',
  // proto/mission.md 地形跟随的 mode 取值，不是 WS 帧类型
  'terrain_frame'
]);

// ---- 1) 从文档抽 type ----
const docTypes = new Map();  // type -> [file:line]
for (const f of readdirSync(protoDir).filter((x) => x.endsWith('.md'))) {
  const text = readFileSync(join(protoDir, f), 'utf8').split('\n');
  text.forEach((line, i) => {
    // 两种写法都算数：
    //   代码块里的  `{ "type": "cmd.ack" }`
    //   表格/正文里的 `` `link.switching` ``（反引号包裹的帧名）
    const push = (t) => {
      if (ignore.has(t)) return;
      // MCP 工具名 analysis.<id>（proto/agent.md）不是 WS 帧类型
      if (/^analysis\./.test(t)) return;
      if (!docTypes.has(t)) docTypes.set(t, []);
      docTypes.get(t).push(f + ':' + (i + 1));
    };
    let m;
    const reJson = /"type"\s*:\s*"([a-z][a-z0-9._]+)"/g;
    while ((m = reJson.exec(line)) !== null) push(m[1]);
    // 表格里单独一列帧名的写法：| `xxx.yyy` | ... |
    const reTable = /^\s*\|\s*`([a-z][a-z0-9]+(?:[._][a-z0-9_]+)+)`/g;
    while ((m = reTable.exec(line)) !== null) push(m[1]);
  });
}

// ---- 2) 从代码抽字符串 ----
const codeText = codeDirs
  .flatMap((d) => {
    try { return readdirSync(d).filter((x) => x.endsWith('.rs')).map((x) => join(d, x)); }
    catch { return []; }
  })
  .map((p) => readFileSync(p, 'utf8'))
  .join('\n');

const codeTypes = new Set();
{
  // **不能只匹配带点号的**：`hello` / `status` / `ping` / `pong` 都是无点号的 type，
  // 第一版正则要求 `xxx.yyy`，把它们全判成"代码里找不到"，报了 8 处假错误。
  // 现在允许小写字母数字加下划线/点，稍后再剔除明显不是帧的（文件名等）。
  const re = /"([a-z][a-z0-9]*(?:[._][a-z0-9_]+)*)"/g;
  let m;
  while ((m = re.exec(codeText)) !== null) codeTypes.add(m[1]);
}

// ---- 3) 比对 ----
const missingInCode = [...docTypes.keys()].filter((t) => !codeTypes.has(t));
const ignoreInDoc = new Set([
  // foxglove.md 里 "type": "number" 是 JSON Schema 的字段类型，不是 WS 帧类型
  'number', 'string', 'boolean', 'object', 'array',
  // 字段名与文件名，反引号包裹但不是帧类型
  'mavlink_version', 'frames.md', 'params.md', 'mission.md',
  // 前端唯一关心、但后端不直接发的：快照/心跳这类走别的路径
  'app.hello', 'app.snapshot'
]);
const realMissing = missingInCode.filter((t) => !ignoreInDoc.has(t));

console.log('文档里声称的帧类型：' + docTypes.size + ' 种');
console.log('代码里出现的字符串：' + codeTypes.size + ' 个');
console.log('');
if (realMissing.length === 0) {
  console.log('OK: 文档声称的每个帧类型，代码里都有对应字符串');
} else {
  console.log('文档声称了但代码里找不到：');
  for (const t of realMissing) console.log('  ' + t.padEnd(24) + docTypes.get(t).join(', '));
  process.exitCode = 1;
}

// 反向：代码里有 type 字段的帧但文档没写
const codeOnly = [...codeTypes]
  .filter((t) => /^[a-z]+\.[a-z]/.test(t))
  .filter((t) => !docTypes.has(t) && !ignore.has(t));
const known = new Set(['index.html', 'mission.ack', 'mission.error', 'raw.error', 'log.error', 'command.error', 'params.error',
  'mission.progress', 'params.progress', 'log.progress', 'raw.dropped', 'params.ack', 'command.ack']);
const unknown = codeOnly.filter((t) => !known.has(t));
if (unknown.length > 0) {
  console.log('');
  console.log('代码里出现但文档没写的（需人工确认是否该补文档）：');
  for (const t of unknown.slice(0, 12)) console.log('  ' + t);
}
// ---- 4) 错误码：文档里的 `"code": "xxx"` 是否真的会发 ----
//
// 这是帧类型检查的延伸。上一轮查出 raw.error 是幽灵帧，
// 那这个影子帧里引用的 code 自然也是假的。要单独核一遍。
const docCodes = new Map();
for (const f of readdirSync(protoDir).filter((x) => x.endsWith('.md'))) {
  const text = readFileSync(join(protoDir, f), 'utf8').split('\n');
  text.forEach((line, i) => {
    // 只取形如 `"code": "snake_case"` 的（错误码通常是下划线命名）
    const re = /"code"\s*:\s*"([a-z][a-z0-9_]+)"/g;
    let m;
    while ((m = re.exec(line)) !== null) {
      const c = m[1];
      if (!docCodes.has(c)) docCodes.set(c, []);
      docCodes.get(c).push(f + ':' + (i + 1));
    }
  });
}

const missingCodes = [...docCodes.keys()].filter((c) => !codeText.includes('"' + c + '"'));
console.log('');
console.log('文档里引用的错误码：' + docCodes.size + ' 个');
if (missingCodes.length === 0) {
  console.log('OK: 每个错误码代码里都有对应字符串');
} else {
  console.log('文档引用了但代码里找不到的错误码：');
  for (const c of missingCodes) console.log('  ' + c.padEnd(24) + docCodes.get(c).join(', '));
  process.exitCode = 1;
}