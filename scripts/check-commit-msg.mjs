#!/usr/bin/env node
// 提交信息门禁：Conventional Commits + DCO Signed-off-by。
// 规则与例外见 CONTRIBUTING.md §1。
//
// 用法：
//   node scripts/check-commit-msg.mjs <commit-msg-file>   # .githooks/commit-msg 调用（允许 fixup!/squash!）
//   node scripts/check-commit-msg.mjs --rev <sha>          # 检查单个提交
//   node scripts/check-commit-msg.mjs --range <base..head> # 检查区间内全部提交（CI 用，不允许 fixup）
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";

const TYPES = [
  "feat", "fix", "docs", "test", "chore", "refactor",
  "perf", "build", "ci", "style", "revert", "bench",
];
const SUBJECT_RE = new RegExp(
  `^(${TYPES.join("|")})(\\(([a-z0-9][a-z0-9/_,.-]*)\\))?(!)?: (\\S.*)$`,
);
const SIGNOFF_RE = /^Signed-off-by: [^<>]+ <[^<>\s]+@[^<>\s]+>$/m;
const MAX_SUBJECT = 100; // 历史最长 98；英文约 72 列、中文约 50 字即应说明白
const FIXUP_RE = /^(fixup|squash|amend)! /;

function cleanMessage(raw) {
  // git commit -v 会在剪刀线后附 diff；以 # 开头的行是注释。
  const lines = raw.replace(/\r\n?/g, "\n").split("\n");
  const out = [];
  for (const line of lines) {
    if (line.startsWith("# ------------------------ >8 ------------------------")) break;
    if (line.startsWith("#")) continue;
    out.push(line);
  }
  return out.join("\n").trim();
}

export function validate(message, { source = "", allowFixup = false } = {}) {
  const errors = [];
  const msg = cleanMessage(message);
  const lines = msg.split("\n");
  const subject = (lines.find((l) => l.trim() !== "") ?? "").trim();
  if (!subject) return [`${source}: 提交信息为空`];
  // merge 提交由 Git/GitHub 生成，不要求 Conventional/DCO 格式。
  if (/^Merge /.test(subject)) return [];
  // 开发中的 fixup/squash 提交只在本地钩子里放行，CI 的 --range/--rev 仍会拒绝。
  if (allowFixup && FIXUP_RE.test(subject)) return [];

  const m = SUBJECT_RE.exec(subject);
  if (!m) {
    errors.push(
      `${source}: 主题不符合 "type(scope): 描述"（type 取 ${TYPES.join("/")}；scope 可选、英文小写；破坏性变更用 !）\n    实际: ${subject}`,
    );
  } else {
    const desc = m[5];
    if (desc.trim().length === 0) errors.push(`${source}: 描述为空`);
    if (desc !== desc.trim()) errors.push(`${source}: 描述首尾不能有空格`);
  }
  if (subject.length > MAX_SUBJECT) {
    errors.push(`${source}: 主题 ${subject.length} 字符，超过 ${MAX_SUBJECT}（当前: ${subject}）`);
  }
  if (!SIGNOFF_RE.test(msg)) {
    errors.push(
      `${source}: 缺少 "Signed-off-by: 姓名 <邮箱>"（DCO）——请用 git commit -s，或 git commit --amend -s 补上`
    );
  }
  return errors;
}

function git(args) {
  return execFileSync("git", args, { encoding: "utf8" });
}

function main() {
  const args = process.argv.slice(2);
  if (args.length === 0 || args[0] === "--help" || args[0] === "-h") {
    process.stdout.write("用法: check-commit-msg.mjs <file> | --rev <sha> | --range <base..head>\n");
    process.exit(args.length === 0 ? 1 : 0);
  }
  let errors = [];
  let checked = 0;
  if (args[0] === "--rev") {
    const sha = args[1];
    if (!sha) { process.stderr.write("--rev 需要提交哈希\n"); process.exit(2); }
    errors = validate(git(["show", "-s", "--format=%B", sha]), { source: sha.slice(0, 8) });
    checked = 1;
  } else if (args[0] === "--range") {
    const range = args[1];
    if (!range) { process.stderr.write("--range 需要 base..head\n"); process.exit(2); }
    const shas = git(["rev-list", "--reverse", range]).split("\n").filter(Boolean);
    for (const sha of shas) {
      errors.push(...validate(git(["show", "-s", "--format=%B", sha]), { source: sha.slice(0, 8) }));
      checked += 1;
    }
  } else {
    const file = args[0];
    errors = validate(readFileSync(file, "utf8"), { source: "commit-msg", allowFixup: true });
    checked = 1;
  }
  if (errors.length > 0) {
    process.stderr.write(`\n[commit-msg] 发现 ${errors.length} 个问题（检查了 ${checked} 个提交）:\n`);
    for (const e of errors) process.stderr.write(`  - ${e}\n`);
    process.stderr.write("\n规范与示例见 CONTRIBUTING.md §1；本地钩子安装: pwsh scripts/install-git-hooks.ps1\n");
    process.exit(1);
  }
  process.stdout.write(`[commit-msg] OK（${checked} 个提交）\n`);
}

main();
