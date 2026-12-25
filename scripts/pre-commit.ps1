# 提交前的完整门禁。**一次跑完 CI 会跑的每一项**。
#
# 为什么需要：我在同一个坑里踩了三次——
#   1. mav-core 的 let_and_return（clippy -D warnings，本地没加 flag）
#   2. perf_guard 的 unused import（clippy 失败但 git commit 照样执行）
#   3. cargo fmt / pnpm format:check（CI 红了两平台）
#
# 三次的共同点：**本地门禁比 CI 少做了一步**。所以把它写成一个脚本，
# 提交前跑这一条命令，就没有'本地绿 CI 红'的空间了。
#
# 注意：cargo / pnpm 把进度写到 stderr，PowerShell 会当成 ErrorRecord。
# 所以每次调用都临时放宽策略；但不能只看退出码——命令不存在（例如本机 PATH 里
# 没有 cargo）时 PowerShell 不会更新 $LASTEXITCODE，它会保留旧值，于是"命令找不到"
# 会被误判成 ok。下面 Step 同时检查退出码与 CommandNotFoundException。
#
# 用法：powershell -File scripts/pre-commit.ps1

$root = Split-Path -Parent $PSScriptRoot
$fail = @()

function Step([string]$name, [string]$workdir, [scriptblock]$run, [int]$tail = 3) {
  Write-Host "[$name]" -NoNewline
  $prev = $ErrorActionPreference
  $ErrorActionPreference = 'Continue'
  Push-Location $workdir
  # 清空本步的 ErrorRecord，用来识别"命令找不到"（native 命令不存在会写入一条
  # CommandNotFoundException，而 $LASTEXITCODE 此时不变）。
  $Error.Clear()
  $global:LASTEXITCODE = 0
  & $run 2>&1 | Select-Object -Last $tail | ForEach-Object { $_.ToString() }
  $code = $LASTEXITCODE
  $commandMissing = [bool]($Error | Where-Object { $_.FullyQualifiedErrorId -eq 'CommandNotFoundException' })
  Pop-Location
  $ErrorActionPreference = $prev
  if ($code -eq 0 -and -not $commandMissing) {
    Write-Host '  ok' -ForegroundColor Green
  } else {
    $why = if ($commandMissing) { '命令不存在' } else { "exit $code" }
    Write-Host "  FAILED ($why)" -ForegroundColor Red
    $script:fail += $name
  }
}

Step '1/9 cargo fmt --check' $root { cargo fmt --all -- --check } 2
# 必须带 -D warnings：CI 的 RUSTFLAGS 会把 warning 升成 error
Step '2/9 cargo clippy -D warnings' $root { cargo clippy --workspace --all-targets -- -D warnings } 2
Step '3/9 cargo test' $root { cargo test --workspace } 3

$web = Join-Path $root 'web'
# 前端单测：解码器与校准协议这两个文件是「字节/文本 → 界面判定」的唯一入口，
# 以前只有 Rust 侧有测试，前端 1.3 万行一个用例都没有。纯 node --test，秒级。
Step '4/9 pnpm test（前端单测）' $web { pnpm test } 3
Step '5/9 pnpm format:check' $web { pnpm format:check } 2
Step '6/9 pnpm lint' $web { pnpm lint } 2
Step '7/9 pnpm check + build' $web { pnpm check; if ($LASTEXITCODE -eq 0) { pnpm build } } 2
# DSL 定义与 pdef 的一致性：**JSON 合法、类型对得上界面、build 也过**，
# 但可能把 enum 写在只有 Range 的参数上 —— 只有真跑起来看到「该参数没有枚举定义」
# 才会发现。所以放进静态门禁。
Step '8/9 check-dsl-types' $root { node scripts/check-dsl-types.mjs } 3
# 契约文档声称的帧类型 vs 代码里实际处理的字符串。
# 上一轮核的是数字（容量/超时），这一轮核帧名——两者都是"文档说了但代码没有"的重灾区。
#
# 后面三项是本轮补的**跨语言/跨文档**门禁，都是"编译不报错、界面上看不出来"的那类：
#   * check-cmd-numbers   前端 sendCommand 的编号 vs 后端白名单（拍照 200/203 那次事故）
#   * check-panel-aliases 别名链终点必须是真实面板（def-motor-test → motortest → actuators）
#   * check-doc-counts    文档里的面板数/预设数 vs 源码真值（已漂移过 24/32/35/39/40 五版）
Step '9/9 契约与文案检查' $root {
  node scripts/check-proto-types.mjs
  if ($LASTEXITCODE -eq 0) { node scripts/check-frame-fields.mjs }
  if ($LASTEXITCODE -eq 0) { node scripts/check-i18n.mjs }
  if ($LASTEXITCODE -eq 0) { node scripts/check-ui-i18n.mjs }
  if ($LASTEXITCODE -eq 0) { node scripts/check-rust-i18n.mjs }
  if ($LASTEXITCODE -eq 0) { node scripts/check-cmd-numbers.mjs }
  if ($LASTEXITCODE -eq 0) { node scripts/check-panel-aliases.mjs }
  if ($LASTEXITCODE -eq 0) { node scripts/check-panel-boundaries.mjs }
  if ($LASTEXITCODE -eq 0) { node scripts/check-doc-counts.mjs }
  if ($LASTEXITCODE -eq 0) { node scripts/check-arch-boundaries.mjs }
} 6

Write-Host ''
if ($fail.Count -eq 0) {
  Write-Host 'RESULT: 全部通过，可以提交' -ForegroundColor Green
  exit 0
}
Write-Host ('RESULT: 失败 - ' + ($fail -join ', ')) -ForegroundColor Red
exit 1
