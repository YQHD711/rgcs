#!/bin/sh
# 启用仓库自带的 Git 钩子（.githooks/commit-msg）。
# 用法：sh scripts/install-git-hooks.sh
set -e
root="$(cd "$(dirname "$0")/.." && pwd)"
git -C "$root" config core.hooksPath .githooks
echo "已启用 .githooks：提交时会校验 Conventional Commits 与 Signed-off-by（git commit -s）。"
