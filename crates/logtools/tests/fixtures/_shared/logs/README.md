# `_shared/logs`：logtools 测试日志的唯一真源

本目录保存 `crates/logtools` 集成测试共用的真实 ArduPilot DataFlash 日志。
各工具自己的黄金参考（`golden*.json`、`README.md`、`sources.json`、参考曲线等）仍留在
`tests/fixtures/<tool>/`，但**二进制日志只在这里保留一份**。

测试代码通过 `crates/logtools/tests/common/mod.rs` 的 `shared_logs_dir()` / `shared_log(name)`
读取本目录；helper 用 `env!("CARGO_MANIFEST_DIR")` 解析路径，因此从任意工作目录运行
`cargo test -p logtools` 都能离线找到夹具，不依赖仓库的 `data/logs`。

## 文件清单（来源 / 大小 / SHA-256 / 共用工具）

| 文件 | 大小 (B) | SHA-256 | 原始来源 | 共用工具（测试目标） |
| --- | ---: | --- | --- | --- |
| `sample.bin` | 3,887,104 | `d85c4165ae42c5ad060342d15cab79b48e92a7d8095af5771fce8f408dbf903f` | `data/logs/sample.bin`（Plane，本机唯一含 ARSP 实例数据的真实日志） | `airspeed_fit_golden`、`filter_tool_golden`、`hardware_report_golden`、`kinematic_tool_golden`、`magfit_golden`、`pid_review_golden`、`stream_stats_golden`、`log_finder_golden` |
| `apm-copter.bin` | 3,627,277 | `8f60efb4daf249c650d1eb9d90eca5319184a53bb1e4f91ef81c6eba52ca6ae4` | `data/logs/apm-copter.bin`（Copter 真实飞行日志） | `analytic_tune_golden`、`geofence_generator_golden`、`hardware_report_golden`、`kinematic_tool_golden`、`magfit_golden`、`pid_review_golden`、`rotation_check_golden`、`stream_stats_golden`、`log_finder_golden` |
| `apm-copter-2.bin` | 5,623,933 | `41fb23ba00925ff80b144e04d1d0c67afd289316ffb0a434a77d8f833bc65e0f` | `data/logs/apm-copter-2.bin`（Copter 真实飞行日志，与上一条同机后续架次） | `magfit_golden`、`log_finder_golden` |
| `notes.txt`（10 B，LF 检出） | 10 | `b496f4f50d08e020cd3886cae10b41cd3cf55196a25e1cd809ff463ddba9a66c` | 原 `tests/fixtures/log_finder/logs/notes.txt`（内容 `not a log\n`） | `log_finder_golden`（`other_files` / 非 `.bin` 行为与“不是目录”错误用例） |

说明：
- 三个 `.bin` 的 SHA-256 与各工具 golden 元数据里记录的值一致（例如 `magfit/sources.json`、
  `stream_stats/golden.json`、`hardware_report/golden_*.json`、`pid_review/golden_*.json` 的字节数、
  `rotation_check/golden.json` 的 `log_reference`）。
- `notes.txt` 是文本文件；若其它平台按 `.gitattributes` 检出为 CRLF，则字节数与 SHA-256 会随之变化。
  相关测试只动态读取它的 `metadata().len()`，不写死字节数；上表对应本仓库 LF 检出的内容。

## 去重前的工作树副本（已删除）

以下旧路径均已不存在；每个文件只把其中一份移入本目录，其余副本删除：

| 真源文件 | 去重前分布（7 / 7 / 2 份） | 删除份数 | 删除字节数 |
| --- | --- | ---: | ---: |
| `sample.bin` | `airspeed_fit/logs/sample.bin`、`hardware_report/logs/sample.bin`、`magfit/logs/sample.bin`、`pid_review/logs/sample.bin`、`stream_stats/logs/sample.bin`、`log_finder/logs/sample.bin`、`filter_tool/sample.bin` | 6 | 23,322,624 |
| `apm-copter.bin` | `geofence_generator/logs/apm-copter.bin`、`hardware_report/logs/apm-copter.bin`、`magfit/logs/apm-copter.bin`、`pid_review/logs/apm-copter.bin`、`stream_stats/logs/apm-copter.bin`、`log_finder/logs/apm-copter.bin`、`rotation_check/apm-copter.bin` | 6 | 21,763,662 |
| `apm-copter-2.bin` | `magfit/logs/apm-copter-2.bin`、`log_finder/logs/apm-copter-2.bin` | 1 | 5,623,933 |
| `notes.txt` | `log_finder/logs/notes.txt`（移入共享目录，未删除） | 0 | 0 |

合计从工作树删除 **50,710,219 B（约 48.36 MiB）**；旧的空 `*/logs` 目录一并移除。
其它 fixture 文件（各工具 golden、README、参考 JSON、PX4 `.ulg`、合成日志、`filter_review_window.bin` 等）未改动。

## 为什么采用单一真源

- **Git 对象库 ≠ 工作树。** Git 按内容哈希存 blob，相同内容的多个路径在 `.git` 里只占一个对象；
  但检出/工作树仍按路径各落一份完整文件。去重前 7 份同一日志在工作树里就是 7 倍物理字节，
  `git clone`/checkout 后的磁盘占用和打包分发体积并不会因对象库去重而减少。
- **维护一致性。** 同一日志若有多份副本，替换/校验时需要同步修改 N 处，容易漂移；黄金测试
  依赖的 SHA-256、字节数、参数末值必须针对同一份字节。单一真源让所有工具天然读到同一内容。
- **职责清晰。** 工具目录只保留该工具独有的黄金数据；多个工具共用的真实日志集中在 `_shared/logs`。
  单工具专用夹具（如 `px4_review/logs/*.ulg`、`filter_review/filter_review_window.bin`、
  `analytic_tune/synthetic_sysid*.bin`）不属于共享日志，仍留在各自目录。

## 新增 / 修改共享日志的规则

1. **只有多个工具共用的真实日志才放这里。** 单工具专用或合成日志留在 `tests/fixtures/<tool>/`，
   不要为了“集中”把未共用文件搬进来。
2. **禁止在工具目录再放副本。** 测试一律通过 `common::shared_log("<文件名>")`（或 `shared_logs_dir()`）
   引用，禁止写绝对路径或重新引入 `tests/fixtures/<tool>/logs/` 副本。
3. **入库前记录元数据。** 新增/替换文件时在本 README 增补：文件名、字节数、SHA-256、原始来源
   （如 `data/logs/...`）以及哪些测试目标使用；原始日志不得改写。
4. **同步所有依赖该字节的元数据与断言。** 至少检查 `magfit/sources.json`、`stream_stats/golden.json`、
   `hardware_report/golden_*.json`（`input.bytes`）、`pid_review/golden_*.json`（`log.size_bytes`）、
   `rotation_check/golden.json`（`log_reference`），以及任何硬编码参数/统计期望；随后运行所有受影响目标。
5. **保持本目录内容最小。** 除共享日志、`notes.txt` 与本 README 外不要放临时文件/草稿/额外说明文件。
   LogFinder 会把扫描目录内所有非 `.bin` 文件列入 `other_files`；原 `log_finder/logs` 只有 3 个 `.bin` +
   `notes.txt`，而本目录多出 `README.md`，因此 `log_finder_golden.rs` 在系统临时目录用硬链接（失败则复制）
   搭一个只含原文件集的扫描视图（`scan_root()`），以保证 `directory` / `rel_path` / `other_files` 断言语义不变。
   若将来扩充本目录，需同时核对 LogFinder 夹具的预期与实际目录内容。
6. **不要把大日志塞进这里。** 仅按既有需要流传的真实日志入库；>8 MB 或仅用于本地校验的大日志仍放
   `data/logs` 并在测试中按存在性跳过。
