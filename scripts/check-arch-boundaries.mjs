#!/usr/bin/env node
// 架构边界门禁（docs/ARCHITECTURE.md §1/§2 的可执行版本）。
// 检查三件事：
//   1) crate 依赖方向：领域 crate 不得依赖 server/gcsd/axum/tower-http；server 不得依赖 gcsd；
//      gcsd 不得依赖 axum/tower-http，且对 server 必须 default-features = false。
//   2) edition / domain feature 预算：core 不带任何 domain-*；standard 只带三域；extended 全开。
//   3) 模块体量预算：server/src/lib.rs 只做 HTTP/路由装配，WS 消息分发在 ws/ 子模块；
//      单个 ws 子模块与两个入口 lib.rs 不得超过预算（防止再次长成 1800 行巨型函数）。
//
// 用法：node scripts/check-arch-boundaries.mjs
// 依赖：Node 内建模块 + cargo metadata（--no-deps --locked --offline，不编译、不联网）。
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const DOMAIN = ["mav-core", "transport", "telemetry", "params", "mission", "logparse", "logtools", "firmware", "tuning", "recorder", "media", "agent"];
const FORBIDDEN_FOR_DOMAIN = new Set(["server", "gcsd", "axum", "tower-http"]);
const violations = [];
const notes = [];
const fail = (msg) => violations.push(msg);

// ---------- 1) crate 依赖方向 ----------
let pkgs;
try {
  pkgs = JSON.parse(
    execFileSync("cargo", ["metadata", "--no-deps", "--format-version", "1", "--locked", "--offline"], {
      cwd: root,
      encoding: "utf8",
      maxBuffer: 64 * 1024 * 1024,
    }),
  ).packages;
} catch (err) {
  console.error("check-arch-boundaries: cargo metadata 失败：" + err.message);
  process.exit(2);
}
const byName = new Map(pkgs.map((p) => [p.name, p]));
const depNames = (pkg, kinds = [null, "dev", "build"]) =>
  (pkg.dependencies ?? []).filter((d) => kinds.includes(d.kind ?? null)).map((d) => d.name);

for (const name of DOMAIN) {
  const pkg = byName.get(name);
  if (!pkg) { fail(`领域 crate 缺失：${name}`); continue; }
  for (const dep of depNames(pkg)) {
    if (FORBIDDEN_FOR_DOMAIN.has(dep)) fail(`依赖方向倒置：领域 crate ${name} 依赖了 ${dep}`);
  }
}
if (depNames(byName.get("server")).includes("gcsd")) fail("依赖方向倒置：server 不得依赖 gcsd");
for (const dep of depNames(byName.get("gcsd"))) {
  if (dep === "axum" || dep === "tower-http") fail(`依赖方向倒置：gcsd 不得直接依赖 ${dep}（HTTP 只在 server）`);
}
const serverDepOfGcsd = (byName.get("gcsd")?.dependencies ?? []).find((d) => d.name === "server");
if (!serverDepOfGcsd) fail("gcsd 应依赖 server（当前缺失）");
else if (serverDepOfGcsd.uses_default_features !== false) {
  fail("gcsd 对 server 的依赖必须 default-features = false（否则 core/standard 会被 server 默认 extended 带入可选域）");
}

// ---------- 2) edition / domain feature 预算 ----------
function featureClosure(pkg, start) {
  const feats = pkg?.features ?? {};
  const seen = new Set();
  const stack = [start];
  while (stack.length) {
    const f = stack.pop();
    if (seen.has(f)) continue;
    seen.add(f);
    for (const entry of feats[f] ?? []) {
      if (entry.startsWith("dep:")) { seen.add(entry); continue; }
      if (entry.startsWith("?")) continue;
      if (entry.includes("/") || entry.includes(":")) continue; // 跨 crate 的 feature 由被依赖 crate 自己保证预算
      stack.push(entry);
    }
  }
  return [...seen].sort();
}
const has = (arr, x) => arr.includes(x);
const domainIn = (closure) => closure.filter((f) => f.startsWith("domain-") || f.startsWith("dep:"));

const serverPkg = byName.get("server");
const gcsdPkg = byName.get("gcsd");
for (const [label, pkg, expectCoreClean, standard, extended] of [
  ["server", serverPkg, true, ["domain-firmware", "domain-tuning", "domain-logtools"], ["domain-ai", "domain-recorder"]],
  ["gcsd", gcsdPkg, true, ["domain-firmware", "domain-tuning", "domain-logtools"], ["domain-ai", "domain-recorder", "domain-ros"]],
]) {
  if (!pkg) { fail(`缺少 crate：${label}`); continue; }
  const core = featureClosure(pkg, "edition-core");
  if (expectCoreClean && domainIn(core).length > 0) fail(`${label} edition-core 不得启用 domain/可选依赖：${domainIn(core).join(", ")}`);
  const std = featureClosure(pkg, "edition-standard");
  if (!has(std, "edition-core")) fail(`${label} edition-standard 应包含 edition-core`);
  for (const f of standard) if (!has(std, f)) fail(`${label} edition-standard 应包含 ${f}（实际：${std.join(", ")}）`);
  for (const f of ["domain-ai", "domain-recorder", "domain-ros"]) if (has(std, f)) fail(`${label} edition-standard 不应包含 ${f}`);
  const ext = featureClosure(pkg, "edition-extended");
  if (!has(ext, "edition-standard")) fail(`${label} edition-extended 应继承 edition-standard`);
  for (const f of extended) if (!has(ext, f)) fail(`${label} edition-extended 应包含 ${f}（实际：${ext.join(", ")}）`);
}
// server 的每个 optional 依赖都必须被某个 domain-* feature 显式门控（避免“声明了可裁剪，其实总被编进来”）。
for (const d of (serverPkg?.dependencies ?? []).filter((x) => x.optional)) {
  const referenced = Object.entries(serverPkg.features ?? {}).some(([k, v]) => k.startsWith("domain-") && v.some((e) => e === `dep:${d.name}`));
  if (!referenced) fail(`server 的可选依赖 ${d.name} 没有 domain-* feature 引用（应加 dep:${d.name} 门控）`);
}

// ---------- 3) 源码边界 + 模块体量预算 ----------
function walk(dir, out = []) {
  if (!existsSync(dir)) return out;
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) walk(p, out);
    else if (e.name.endsWith(".rs")) out.push(p);
  }
  return out;
}
const rel = (p) => path.relative(root, p).replaceAll("\\", "/");
const stripLineComment = (line) => line.replace(/\/\/.*$/, "");

for (const name of DOMAIN) {
  for (const file of walk(path.join(root, "crates", name, "src"))) {
    const lines = readFileSync(file, "utf8").split(/\r?\n/);
    lines.forEach((line, i) => {
      const code = stripLineComment(line);
      if (/\b(server|gcsd)::/.test(code)) fail(`源码越过 crate 边界：${rel(file)}:${i + 1} 引用了 server/gcsd（领域 crate 只能依赖领域 crate）`);
      if (/\b(axum|tower_http)::/.test(code)) fail(`源码越过 crate 边界：${rel(file)}:${i + 1} 引用了 axum/tower_http（HTTP 适配只属于 server）`);
    });
  }
}
for (const file of walk(path.join(root, "crates", "gcsd", "src"))) {
  const lines = readFileSync(file, "utf8").split(/\r?\n/);
  lines.forEach((line, i) => {
    if (/\b(axum|tower_http)::/.test(stripLineComment(line))) {
      fail(`源码越过 crate 边界：${rel(file)}:${i + 1} 引用了 axum/tower_http（gcsd 是装配层，HTTP 只在 server）`);
    }
  });
}

// 模块预算：只对“已知热点”设上限（ratchet）。新文件若超限请按 docs/ARCHITECTURE.md 的边界拆分，而不是调高数字。
const BUDGETS = [
  ["crates/server/src/lib.rs", 1700],
  ["crates/gcsd/src/lib.rs", 3400],
];
for (const [file, max] of BUDGETS) {
  const p = path.join(root, file);
  if (!existsSync(p)) { fail(`预算清单里的文件不存在：${file}`); continue; }
  const n = readFileSync(p, "utf8").split(/\r?\n/).length;
  notes.push(`${file}: ${n}/${max} 行`);
  if (n > max) fail(`模块体量超预算：${file} 现有 ${n} 行 > 上限 ${max}；请按职责拆分为深模块，不要内联回一个巨型函数`);
}
const wsDir = path.join(root, "crates", "server", "src", "ws");
for (const required of ["mod.rs", "session.rs", "dispatch.rs"]) {
  if (!existsSync(path.join(wsDir, required))) fail(`缺少 WebSocket 模块 crates/server/src/ws/${required}（client_loop 不应回到 server/src/lib.rs）`);
}
for (const file of walk(wsDir)) {
  const n = readFileSync(file, "utf8").split(/\r?\n/).length;
  notes.push(`${rel(file)}: ${n}/900 行`);
  if (n > 900) fail(`WS 子模块超预算：${rel(file)} 现有 ${n} 行 > 900；请按消息域继续拆分`);
}
const serverLib = readFileSync(path.join(root, "crates", "server", "src", "lib.rs"), "utf8");
for (const literal of ["params.meta-update", "log.analyze", "mission.stats", "command.send", "guided.goto"]) {
  if (serverLib.includes(String.fromCharCode(34) + literal + String.fromCharCode(34))) {
    fail(`server/src/lib.rs 仍内联 WS 消息 ${literal} 的分发；请在 crates/server/src/ws/ 下按消息域处理`);
  }
}

if (violations.length > 0) {
  console.error(`\n[arch-boundaries] 发现 ${violations.length} 个问题：`);
  for (const v of violations) console.error("  - " + v);
  process.exit(1);
}
console.log(`[arch-boundaries] OK（${DOMAIN.length} 个领域 crate 无越界依赖；edition 门控与模块预算通过）`);
for (const n of notes) console.log("  " + n);
