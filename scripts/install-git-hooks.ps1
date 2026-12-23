# 启用仓库自带的 Git 钩子（.githooks/commit-msg）。
# 用法：pwsh -File scripts/install-git-hooks.ps1
$root = Split-Path -Parent $PSScriptRoot
git -C $root config core.hooksPath .githooks
if ($LASTEXITCODE -ne 0) {
  Write-Error "无法设置 core.hooksPath（是否在 git 仓库内？）"
  exit 1
}
Write-Host "已启用 .githooks：提交时会校验 Conventional Commits 与 Signed-off-by（git commit -s）。"
