# 贡献指南（RGCS）

谢谢愿意花时间。这个项目连的是真飞控、能写参数、能刷固件，所以对“证据”的要求比一般项目高一点——
下面这些不是流程洁癖，每一条都对应过真实事故。

## 0. 动手之前

| 先读 | 为什么 |
|---|---|
| [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) | 环境、架构、目录、构建/打包/调试手段 |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | 模块责任、共享状态所有权、危险操作契约、发布验证矩阵 |
| [docs/PITFALLS.md](docs/PITFALLS.md) | 踩过的坑，每条都有现象与根因；很多“新 bug”在这里 |
| [docs/ACCEPTANCE.md](docs/ACCEPTANCE.md) | 哪些结论有实测数字，哪些明确标着“没验证” |
| [docs/DECISIONS.md](docs/DECISIONS.md) | 已有架构决策（ADR）；想推翻先提新 ADR |
| [proto/](proto/) | 前后端契约；改字段必须三方同步（见 DEVELOPMENT §5） |

## 1. 提交流程

```bash
git checkout -b fix/right-click-menu-position   # 分支名：type/短横线描述
pwsh -File scripts/install-git-hooks.ps1         # 首次：启用 commit-msg 自动校验（写 core.hooksPath）
# ...改...
cargo fmt --all
pwsh -File scripts/pre-commit.ps1                 # 与 CI 对齐的完整门禁
git add -p && git commit -s                       # -s 生成 DCO Signed-off-by
git push origin HEAD                              # 开 PR；维护者也允许直接推 main（同样过全部门禁）
```

### 提交信息（Conventional Commits）

格式：**`type(scope): 描述`**。

- `type` 取 `feat` / `fix` / `docs` / `test` / `chore` / `refactor` / `perf` / `build` / `ci` / `style` / `revert` / `bench`；
- `scope` 可选，用英文模块名（`server` / `gcsd` / `tuning` / `logtools` / `web` / `map` / `desktop`…），小写、可用 `/`、`-`、`_`；
- 描述**中文优先、允许英文**（按模块/PR 保持一致即可）。英文 subject 宜 ≤ 72 列；总长度上限 100 字符（CI 强制）；
- 破坏性变更在 type/scope 后加 `!`（如 `refactor(server)!: …`），并在正文写明迁移方式；
- 正文写**为什么**、约束与取舍，不写“修改了 xx 文件”；可引用 Issue/ADR/实测数据；
- 一个逻辑变更一个提交；开发中的 `fixup!` / `squash!` 只在本地钩子放行，push 前必须 squash；
- `Merge …` 提交与 `Revert "…"` 由 Git/GitHub 生成，不套用本格式（revert 建议用 `revert(scope): …` 自行撰写更清晰）。

示例：

```text
feat(tuning): 为 ARX-OE 候选增加四折验证门控

为什么：单次拟合的模型在长日志上会过拟合，闭环外环 P 连续搜索因此可能给出
不能泛化的结果。四折按时间切分，仅当各折中位数都通过阈值才接受候选。

Refs: docs/ARCHITECTURE.md §4
Signed-off-by: Your Name <you@example.com>
```

`scripts/check-commit-msg.mjs` 是唯一实现：本地 `.githooks/commit-msg` 与 CI `commit-policy` job 都调用它。
可用 `node scripts/check-commit-msg.mjs --rev <sha>` 或 `--range <base..head>` 手动检查。

### DCO：每个新提交都要 `Signed-off-by`

`git commit -s` 会自动加一行：

```text
Signed-off-by: Your Name <you@example.com>
```

它表示**你有权提交这段代码，并同意它按本仓库的 GPL-3.0-or-later 分发**。这不是形式——没有它，
维护者就无法在将来做双许可（GPL + 商业授权），项目的可持续性会被稀释。

口径（2026-12-23 起）：

- 新提交（PR 内全部提交、以及推送到 `main` 的提交）必须有 `Signed-off-by`；
- 存量历史不追溯、不改写：截止 2026-12-23，`main` 上 450 条历史提交里只有 72 条带签名，它们保持原样；
- CI `commit-policy` 在 PR（`base..head`）与 `main` push（`before..after`）都检查；本地钩子提前拦截；
- Dependabot 无法生成签名：按 actor 豁免；merge 提交不要求；
- 合并 PR 优先用 **Rebase and merge**（保留每个提交的签名与粒度）；用 Squash 时请在合并说明中保留 `Signed-off-by`。

## 2. 代码要求

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
pnpm -C web check && pnpm -C web test && pnpm -C web lint && pnpm -C web format:check
```

契约检查（改字段 / 面板 / 文案时必跑，CI 也跑同一组）：

```bash
node scripts/check-dsl-types.mjs
node scripts/check-proto-types.mjs
node scripts/check-frame-fields.mjs
node scripts/check-i18n.mjs
node scripts/check-cmd-numbers.mjs
node scripts/check-panel-aliases.mjs
node scripts/check-panel-boundaries.mjs
node scripts/check-doc-counts.mjs
node scripts/check-arch-boundaries.mjs   # 依赖方向 / edition 预算 / 模块体量（D-021）
```

其它约定：

- 架构边界与状态所有权见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。新增 `tokio::spawn` 必须回答：谁拥有句柄、如何取消、失败如何可观察；
- 大改动先写 / 更新 ADR（[docs/DECISIONS.md](docs/DECISIONS.md)），再改代码；
- 新增测试夹具：真实飞行日志放 `crates/logtools/tests/fixtures/_shared/logs/` 的单一真源，不要复制多份；
- 新业务规则优先放领域 crate，`server` 只做 HTTP/WS 接入适配，`gcsd` 负责组装（见 ARCHITECTURE §1）。

## 3. PR 里请带上证据

- **现象**：怎么复现（点哪里、连什么链路、SITL 还是真机）。
- **根因**：一句话说清为什么错。看不出来就写“不确定”，别编。
- **验证**：命令与输出、截图、日志片段；涉及 UI 的给改前/改后。
- **影响面**：会不会动到上传/刷写/参数写入这类危险路径；动了就说明如何回滚。

> 涉及飞控写操作的改动（参数写入、任务上传、固件刷写、执行器测试），请**在 SITL 或拆桨的
> 台架上**验证并写明。合成数据源已删除，没有“假数据上跑通”这条退路。

PR 模板见 [.github/PULL_REQUEST_TEMPLATE.md](.github/PULL_REQUEST_TEMPLATE.md)；Issue 模板在 `.github/ISSUE_TEMPLATE/`。

## 4. 不要提交这些

- 真实飞控日志（`.bin` / `.tlog` / `.mcap`）、串口转储、含 GPS 坐标的现场数据（测试夹具目录里的除外）；
- 任何密钥 / token / 私有地图源 key（`data/providers.yaml` 只放公开瓦片源）；
- `web/dist`、`target/`、`desktop/binaries/`、`data/exports/`、`work/`、`.tmp/` 等产物与本地草稿（已在 `.gitignore`）；
- 单次提交里混入无关的格式化或重构（格式漂移单独一个 `style:` 提交）。

## 5. 评审与发布

- 评审关注：架构边界是否被越过、危险操作契约（ARCHITECTURE §3）、状态所有权与取消路径、测试是否覆盖“会出错的那条路”、文档/契约是否同步；
- 合并前必须全部门禁绿；涉及安全边界或发布配置的改动需 CODEOWNERS 对应 owner 批准；
- 发布：版本号唯一来源是根 `Cargo.toml` 的 `[workspace.package].version`；更新 `CHANGELOG.md` 与 README 发布说明，打 `vX.Y.Z` tag 由 `.github/workflows/release.yml` 产出三档产物；
- 依赖更新由 `.github/dependabot.yml` 每周分组提出；合并前同样要求 CI 绿（Dependabot PR 免 DCO 签名）。

## 6. 许可证

提交即表示同意以 GPL-3.0-or-later 分发你的贡献（见 [LICENSE](LICENSE)）。
如果你所在的组织需要 CLA 或双许可安排，请先通过 [SECURITY.md](SECURITY.md) 里的联系方式沟通。
