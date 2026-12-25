//! 日志分析通道（proto/log.md）：列文件、解析、取曲线。
//!
//! 两个安全/性能要点：
//!
//! 1. **路径必须是白名单内的相对路径**。这是整个后端唯一接受"用户给路径"的地方，
//!    所以 `resolve` 里先 canonicalize 再比前缀，绝对路径与 `..` 一律拒绝。
//! 2. **解析放阻塞线程**。4 MB 文件 40 ms，看起来不久，但放在 async 任务里会卡住
//!    整个 WebSocket（同一 runtime 线程上的遥测推送会停顿）。
//! 3. **QGC Logs 只读接入**（`log.qgc.*`）：目录自动识别（`RGCS_QGC_LOG_DIR` 优先，
//!    否则 `Documents/QGroundControl/Logs`），只列/只读 `.ulg`（PX4 ULog）与
//!    `.bin`（ArduPilot DataFlash）；不复制、不移动、不删除原文件；打开只接受
//!    纯文件名，路径越界一律拒绝。真实格式由 `parse_any_file` 按魔数判定。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

/// QGC Logs 目录的环境变量覆盖（便携安装 / 测试用）。
const QGC_DIR_ENV: &str = "RGCS_QGC_LOG_DIR";
/// `log.qgc.list` 一次最多返回多少条（按 mtime 降序截断）。
const QGC_LIST_LIMIT: usize = 500;
/// QGC Logs 只读接入接受的小写扩展名：PX4 `.ulg` 与 ArduPilot DataFlash `.bin`。
/// QGC 目录里的 `.px4` 固件、`.tlog` 等其它文件不列、也不允许打开。
const QGC_LOG_EXTS: [&str; 2] = ["ulg", "bin"];

/// 服务端缓存的日志状态。一次只开一个（用户是在分析，不是比对）。
pub struct LogState {
    dir: PathBuf,
    /// QGC Logs 只读目录（与可写的 `dir` 完全分离，永不参与删除/清理/导入）。
    qgc_dir: PathBuf,
    current: Mutex<Option<Loaded>>,
}

struct Loaded {
    /// 解析结果放 Arc：分析作业拿快照后释放锁，之后用户切换/关闭日志不会串数据。
    log: Arc<logparse::LogFile>,
    /// 打开时的文件名。删除时要用它判断「这个文件正被解析」，
    /// 所以存在这里而不是从 log 里反查（LogFile 不记路径）。
    name: String,
}

impl LogState {
    pub fn new(dir: PathBuf) -> Self {
        Self::with_qgc_dir(dir, resolve_qgc_dir())
    }

    /// 指定 QGC Logs 目录构造状态（单测直接注入临时目录，不依赖进程环境变量）。
    pub fn with_qgc_dir(dir: PathBuf, qgc_dir: PathBuf) -> Self {
        Self {
            dir,
            qgc_dir,
            current: Mutex::new(None),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// QGC Logs 只读目录；不存在时 `log.qgc.list` 返回 `available:false`。
    pub fn qgc_dir(&self) -> &Path {
        &self.qgc_dir
    }

    /// 当前日志的只读快照（名字 + 解析结果）；没有打开日志时 `None`。
    /// 分析作业只拿快照、不再持锁，避免数秒的分析阻塞日志列表/曲线命令。
    pub fn snapshot(&self) -> Option<(Arc<logparse::LogFile>, String)> {
        let guard = self.current.lock().ok()?;
        guard.as_ref().map(|l| (Arc::clone(&l.log), l.name.clone()))
    }
}

/// 解析 QGC Logs 目录：`RGCS_QGC_LOG_DIR` 优先；否则 Windows 用
/// `%USERPROFILE%\Documents\QGroundControl\Logs`，Unix 用
/// `$HOME/Documents/QGroundControl/Logs`。
///
/// 环境查询与平台标志做成参数：纯函数便于单测，不用改进程级 env（Rust 2024 的
/// `set_var` 是 unsafe，且并行测试里会互相污染）。
fn qgc_dir_from(env: &dyn Fn(&str) -> Option<std::ffi::OsString>, windows: bool) -> PathBuf {
    if let Some(v) = env(QGC_DIR_ENV).filter(|v| !v.is_empty()) {
        return PathBuf::from(v);
    }
    // 规范只要求 Windows 认 USERPROFILE、Unix 认 HOME；另一侧的环境变量仅作
    // 兜底（例如 Git Bash / 精简环境里缺一个时仍能自动找到目录）。
    let home = if windows {
        env("USERPROFILE")
            .filter(|v| !v.is_empty())
            .or_else(|| env("HOME").filter(|v| !v.is_empty()))
    } else {
        env("HOME")
            .filter(|v| !v.is_empty())
            .or_else(|| env("USERPROFILE").filter(|v| !v.is_empty()))
    };
    match home {
        Some(h) => PathBuf::from(h)
            .join("Documents")
            .join("QGroundControl")
            .join("Logs"),
        None => PathBuf::new(),
    }
}

/// 当前进程实际使用的 QGC Logs 目录（`LogState::new` 会自动调用）。
pub fn resolve_qgc_dir() -> PathBuf {
    qgc_dir_from(&|k| std::env::var_os(k), cfg!(windows))
}

/// 正在解析的文件名是否就是磁盘上的这个条目。
///
/// `open` 记录的是用户传入的相对路径（可能形如 `.\old.bin`、`sub/OLD.BIN` 或 `OLD.BIN`），
/// 磁盘条目名只是 `old.bin`。统一取最后一段文件名后按 ASCII 大小写不敏感比较，
/// 避免 Windows 上因写法/大小写不同把正在解析的文件误删。
fn same_open_file(open_rel: &str, disk_name: &str) -> bool {
    let base = open_rel.rsplit(['/', '\\']).next().unwrap_or(open_rel);
    !base.is_empty() && base.eq_ignore_ascii_case(disk_name)
}

/// 把用户给的相对路径解析成真实路径，并确认它在日志目录内。
fn resolve(dir: &Path, rel: &str) -> Result<PathBuf, String> {
    // 绝对路径直接拒（连 canonicalize 都不做，避免暴露"存在性"信息）
    if Path::new(rel).is_absolute() || rel.contains("..") {
        return Err("denied".into());
    }
    let base = dir.canonicalize().map_err(|_| "not_found".to_string())?;
    let target = base.join(rel);
    let canon = target.canonicalize().map_err(|_| "not_found".to_string())?;
    if !canon.starts_with(&base) {
        return Err("denied".into());
    }
    Ok(canon)
}

/// 从文件头（最多 16 字节）嗅探日志类型：不解析全文、不靠扩展名。
///
/// 规则与 `logparse::parse_any_bytes` 保持一致（列表徽标/固件分类用）：
/// * DataFlash：`0xA3 0x95` → `"dataflash"`；
/// * ULog：`ULog\x01\x12\x35`（`logparse::ulog::MAGIC`）→ `"ulog"`；
/// * tlog：第 9 字节（下标 8）为 `0xFD`/`0xFE` → `"tlog"`（与 parse_any_bytes 的 `len > 9` 一致）；
/// * MCAP：`\x89MCAP0\r\n` → `"mcap"`（录制回放文件，不是飞控日志）；
/// * 其它 / 读失败 → `"unknown"`。
pub fn sniff_kind(path: &Path) -> &'static str {
    let mut buf = [0u8; 16];
    let Ok(mut f) = std::fs::File::open(path) else {
        return "unknown";
    };
    let mut n = 0usize;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return "unknown",
        }
    }
    sniff_kind_bytes(&buf[..n])
}

/// `sniff_kind` 的纯字节版本（单测直接喂魔数表）。
fn sniff_kind_bytes(buf: &[u8]) -> &'static str {
    if buf.len() >= 2 && buf[0] == logparse::HEAD_BYTE1 && buf[1] == logparse::HEAD_BYTE2 {
        return "dataflash";
    }
    if buf.starts_with(logparse::ulog::MAGIC) {
        return "ulog";
    }
    if buf.len() > 9 && matches!(buf[8], 0xFD | 0xFE) {
        return "tlog";
    }
    if buf.starts_with(b"\x89MCAP0\r\n") {
        return "mcap";
    }
    "unknown"
}

/// 列出目录下的日志文件（不递归，只要一层）。
pub fn list_files(state: &LogState) -> Value {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(state.dir()) else {
        return json!({"type":"log.files","files":out});
    };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("");
        // 扩展名白名单：**必须与 import/delete 两处一致**。少了 ulg，
        // 现象是"下载完了但列表里没有"——因为下载产物就叫 remote-*.ulg。
        if !matches!(ext, "bin" | "ulg" | "tlog" | "mcap") {
            continue;
        }
        let Ok(md) = e.metadata() else { continue };
        let mtime = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        // kind 只读文件头 16 字节按魔数嗅探（不解析全文）；扩展名只作候选，徽标/固件分类以它为准。
        out.push(json!({"name":name,"size":md.len(),"mtime":mtime,"kind":sniff_kind(&p)}));
    }
    out.sort_by(|a, b| {
        b["mtime"]
            .as_u64()
            .unwrap_or(0)
            .cmp(&a["mtime"].as_u64().unwrap_or(0))
    });
    json!({"type":"log.files","files":out})
}

///
/// 删除一批日志文件。
///
/// **这是整个后端唯一会真的删用户文件的地方**，所以限制写死、不做成可配置：
///
///   1. 每个名字都走 `resolve`（与读取同一条路径校验：拒绝绝对路径与 `..`）
///   2. **只允许删除这四种扩展名**——即使目录里混进了别的东西也不会被误删
///   3. 必须是普通文件（不是目录、不是符号链接指向的外部文件）
///
/// 返回成功与失败两份清单。**部分失败不整体失败**：
/// 删 100 个成功 99 个时，把失败的那个名字与原因告诉用户，比返回一个 bool 有用得多。
///
/// 正在被解析的文件不允许删除：Windows 上会因为文件被占用而失败，
/// 但与其让用户看到一句莫名其妙的「拒绝访问」，不如直接说清原因。
pub fn delete_files(state: &LogState, names: &[String]) -> Value {
    const ALLOWED_EXT: [&str; 4] = ["bin", "ulg", "tlog", "mcap"];
    let mut removed: Vec<String> = Vec::new();
    let mut failed: Vec<Value> = Vec::new();

    // 正在打开的那个文件不能删
    let open_name = {
        let cur = state.current.lock().expect("current lock");
        cur.as_ref().map(|l| l.name.clone())
    };

    for name in names {
        let ext = Path::new(name)
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or("");
        if !ALLOWED_EXT.contains(&ext) {
            failed.push(json!({"name":name,"reason": i18n::tr!("be.srv_ws.log_ws.delete_ext_not_allowed", "ext" => ext)}));
            continue;
        }
        let path = match resolve(state.dir(), name) {
            Ok(p) => p,
            Err(code) => {
                failed.push(json!({"name":name,"reason": i18n::tr!("be.srv_ws.log_ws.path_not_in_log_dir_with_code", "code" => code)}));
                continue;
            }
        };
        // 必须是普通文件：目录删不掉也不该删
        match std::fs::symlink_metadata(&path) {
            Ok(md) if md.file_type().is_file() => {}
            Ok(_) => {
                failed.push(
                    json!({"name":name,"reason": i18n::tr!("be.srv_ws.common.not_regular_file")}),
                );
                continue;
            }
            Err(e) => {
                failed.push(json!({"name":name,"reason": i18n::tr!("be.srv_ws.log_ws.stat_failed", "e" => e)}));
                continue;
            }
        }
        if open_name
            .as_deref()
            .is_some_and(|open| same_open_file(open, name))
        {
            failed.push(json!({"name":name,"reason": i18n::tr!("be.srv_ws.log_ws.file_being_parsed_delete")}));
            continue;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => {
        tracing::info!(name, "deleted log file");
                removed.push(name.clone());
            }
            Err(e) => failed.push(json!({"name":name,"reason": i18n::tr!("be.srv_ws.common.delete_failed", "e" => e)})),
        }
    }

    json!({"type":"log.deleted","removed":removed,"failed":failed})
}

/// 删除 QGC Logs 目录里的一批日志原文件（`log.delete` 带 `source:"qgc"` 时调用）。
///
/// **这是唯一会改动 QGC 目录的入口，且只做删除**：打开/解析/列表本身从不修改原文件。
/// 限制写死、不做成可配置：
///   1. 只允许 **纯文件名**（不含 `/`、`\`、`..`、盘符/冒号、NUL）且为小写 `.ulg`/`.bin`；
///   2. canonicalize 后必须仍在 QGC Logs 目录内（越界/符号链接外指拒绝），且条目本身
///      必须是普通文件（符号链接、目录都拒绝，不能借链接删到别处）；
///   3. 当前打开的日志不允许删除（按规范化文件名比较；QGC 打开时 current.name 即文件名）
///      ——先关掉再删；
///   4. 与 `delete_files` 一样**部分失败不整体失败**，返回 `log.deleted` 同形状并带
///      `"source":"qgc"`；app 日志目录完全不受影响。
pub fn delete_qgc_files(state: &LogState, names: &[String]) -> Value {
    let mut removed: Vec<String> = Vec::new();
    let mut failed: Vec<Value> = Vec::new();

    // 正在打开的那个文件不能删（与 delete_files 同一条保护）。
    let open_name = {
        let cur = state.current.lock().expect("current lock");
        cur.as_ref().map(|l| l.name.clone())
    };

    for name in names {
        if name.is_empty() || name.trim() != name {
            failed.push(json!({"name":name,"reason": i18n::tr!("be.srv_ws.common.bad_filename")}));
            continue;
        }
        // 纯文件名白名单：任何分隔符、..、盘符/冒号、NUL 都视为越权尝试。
        if name == "."
            || name.contains('/')
            || name.contains('\\')
            || name.contains("..")
            || name.contains(':')
            || name.contains('\0')
        {
            failed.push(
                json!({"name":name,"reason": i18n::tr!("be.srv_ws.log_ws.qgc_plain_name_only")}),
            );
            continue;
        }
        let ext = Path::new(name)
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or("");
        if !QGC_LOG_EXTS.contains(&ext) {
            failed.push(json!({"name":name,"reason": i18n::tr!("be.srv_ws.log_ws.qgc_delete_ext_not_allowed", "ext" => ext)}));
            continue;
        }
        let dir = state.qgc_dir();
        // 先看目录项本身：符号链接 / 目录 / 不存在都在这里拒绝（不跟随链接）。
        match std::fs::symlink_metadata(dir.join(name)) {
            Ok(md) if md.file_type().is_file() => {}
            Ok(_) => {
                failed.push(
                    json!({"name":name,"reason": i18n::tr!("be.srv_ws.common.not_regular_file")}),
                );
                continue;
            }
            Err(_) => {
                failed.push(
                    json!({"name":name,"reason": i18n::tr!("be.srv_ws.log_ws.qgc_file_missing")}),
                );
                continue;
            }
        }
        // 与 log.open 同一条路径校验：canonicalize 后必须仍在 QGC 基目录之内。
        let path = match resolve(dir, name) {
            Ok(p) => p,
            Err(code) if code == "denied" => {
                failed.push(
                    json!({"name":name,"reason": i18n::tr!("be.srv_ws.log_ws.qgc_path_escape")}),
                );
                continue;
            }
            Err(_) => {
                failed.push(
                    json!({"name":name,"reason": i18n::tr!("be.srv_ws.log_ws.qgc_file_missing")}),
                );
                continue;
            }
        };
        if open_name
            .as_deref()
            .is_some_and(|open| same_open_file(open, name))
        {
            failed.push(json!({"name":name,"reason": i18n::tr!("be.srv_ws.log_ws.file_being_parsed_delete")}));
            continue;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => {
                tracing::info!(name, source = "qgc", "deleted QGroundControl/Logs log file");
                removed.push(name.clone());
            }
            Err(e) => failed.push(json!({"name":name,"reason": i18n::tr!("be.srv_ws.common.delete_failed", "e" => e)})),
        }
    }

    json!({"type":"log.deleted","source":"qgc","removed":removed,"failed":failed})
}

/// 按修改时间清理日志。`days` = 保留最近多少天；0 不是「删全部」，而是**非法**。
///
/// 安全性比手动删除更严：
///   * 只扫日志目录一层，扩展名仍限 `.bin/.ulg/.tlog/.mcap`
///   * mtime 读不到的（0）**不删**——不知道年龄就不动它
///   * 正在解析的文件不删（`delete_files` 会给出原因）
///   * `dry_run` 只列候选，不碰磁盘（前端确认弹层用它）
///
/// 自动清理只在 `log_retention_days > 0` 时启用，默认关闭。
pub fn clean_older_than(state: &LogState, days: u32, dry_run: bool) -> Value {
    if !(1..=3650).contains(&days) {
        return json!({"type":"log.error","code":"bad_request",
            "message": i18n::tr!("be.srv_ws.log_ws.cleanup_days_range")});
    }
    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(u64::from(days) * 86_400))
        .unwrap_or(UNIX_EPOCH);
    clean_before(state, cutoff, dry_run, days)
}

fn clean_before(state: &LogState, cutoff: SystemTime, dry_run: bool, days: u32) -> Value {
    let open_name = {
        let cur = state.current.lock().expect("current lock");
        cur.as_ref().map(|l| l.name.clone())
    };

    let mut candidates: Vec<Value> = Vec::new();
    let Ok(rd) = std::fs::read_dir(state.dir()) else {
        return json!({"type":"log.cleaned","days":days,"dry_run":dry_run,
            "candidates":[],"removed":[],"failed":[]});
    };

    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("");
        if !matches!(ext, "bin" | "ulg" | "tlog" | "mcap") {
            continue;
        }
        let Ok(md) = e.metadata() else { continue };
        if !md.file_type().is_file() {
            continue;
        }
        let Ok(modified) = md.modified() else {
            continue;
        };
        let mtime = modified
            .duration_since(UNIX_EPOCH)
            .ok()
            .map_or(0, |d| d.as_secs());
        if mtime == 0 {
            // 时间戳读不到：不知道年龄就不删。
            continue;
        }
        if modified > cutoff {
            continue;
        }
        if open_name
            .as_deref()
            .is_some_and(|open| same_open_file(open, &name))
        {
            // 正在解析的不能删；列出来让用户知道为什么它没被清掉。
            candidates.push(
                json!({"name":name,"size":md.len(),"mtime":mtime,"reason": i18n::tr!("be.srv_ws.log_ws.skip_being_parsed")}),
            );
            continue;
        }
        candidates.push(json!({"name":name,"size":md.len(),"mtime":mtime}));
    }

    candidates.sort_by(|a, b| {
        a["mtime"]
            .as_u64()
            .unwrap_or(0)
            .cmp(&b["mtime"].as_u64().unwrap_or(0))
    });

    if dry_run {
        return json!({"type":"log.cleaned","days":days,"dry_run":true,
            "candidates":candidates,"removed":[],"failed":[]});
    }

    let names: Vec<String> = candidates
        .iter()
        .filter(|c| c.get("reason").is_none())
        .filter_map(|c| c["name"].as_str().map(str::to_owned))
        .collect();
    let deleted = delete_files(state, &names);
    let removed: Vec<String> = deleted["removed"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let freed_bytes: u64 = candidates
        .iter()
        .filter(|c| {
            c["name"]
                .as_str()
                .is_some_and(|n| removed.iter().any(|r| r == n))
        })
        .filter_map(|c| c["size"].as_u64())
        .sum();

    json!({
        "type":"log.cleaned",
        "days":days,
        "dry_run":false,
        "candidates":candidates,
        "removed":removed,
        "failed":deleted["failed"].clone(),
        "freed_bytes":freed_bytes,
    })
}

/// QGC Logs 只读列表（`log.qgc.list`）。**在 spawn_blocking 里调用**（列目录 I/O）。
///
/// 候选仍是一层的 `.ulg` / `.bin` 普通文件（不递归、不跟随符号链接），但每条 entry
/// 带 `kind`：按文件内容魔数嗅探（`sniff_kind`，只读头 16 字节），扩展名不决定类型
/// ——`.bin` 里是 ULog 会得 `"ulog"`，`.ulg` 里是 DataFlash 会得 `"dataflash"`，
/// 认不出得 `"unknown"`。按 mtime（毫秒）降序、同 mtime 按文件名升序，最多 500 条。
/// 条目形状 `{name,size,mtime,kind}`。目录缺失/不可读只是 `available:false` 与空列表
/// ——不是错误，也绝不创建目录。
pub fn list_qgc(state: &LogState) -> Value {
    let dir = state.qgc_dir();
    let directory = dir.display().to_string();
    let mut rows: Vec<(u64, String, u64, &'static str)> = Vec::new();
    let mut available = false;
    if let Ok(rd) = std::fs::read_dir(dir) {
        available = true;
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            // 只认小写 `.ulg` / `.bin`（与 log.list 的白名单口径一致）；
            // `.px4` 固件、`.tlog`、`.txt`、目录等都不列。
            let ext = Path::new(&name)
                .extension()
                .and_then(|x| x.to_str())
                .unwrap_or("");
            if !QGC_LOG_EXTS.contains(&ext) {
                continue;
            }
            // DirEntry::metadata 不跟随符号链接：指向外部的链接不会被列出来。
            let Ok(md) = e.metadata() else { continue };
            if !md.file_type().is_file() {
                continue;
            }
            let mtime = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_millis().min(u128::from(u64::MAX)) as u64);
            let kind = sniff_kind(&e.path());
            rows.push((mtime, name, md.len(), kind));
        }
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    rows.truncate(QGC_LIST_LIMIT);
    let entries: Vec<Value> = rows
        .into_iter()
        .map(|(mtime, name, size, kind)| {
            json!({"name": name, "size": size, "mtime": mtime, "kind": kind})
        })
        .collect();
    json!({
        "type": "log.qgc.list",
        "available": available,
        "directory": directory,
        "entries": entries,
    })
}

/// QGC Logs 只读打开（`log.qgc.open`）。**在 spawn_blocking 里调用**。
///
/// 只接受纯文件名且扩展名为 `.ulg`（PX4）或 `.bin`（ArduPilot DataFlash）：拒绝
/// 任何路径分隔符、`..`、盘符/绝对路径与其它扩展名；随后 canonicalize 并确认仍位于
/// QGC Logs 目录内（符号链接越界也会被拦）。解析走 `parse_any_file` 按魔数识别：
/// `.ulg` 得 `kind:"ulog"/autopilot:"PX4"`，`.bin` 得 `kind:"dataflash"/autopilot:"ArduPilot"`。
/// 只读解析，不复制/不移动/不写入源文件；成功时与 `log.open` 回同一个 `log.opened`
/// 帧（额外带 `source:"qgc"`），并把 current 设为该日志快照（name 用文件名）。
pub fn open_qgc(state: &LogState, name: &str) -> Value {
    let bad =
        |code: &str, message: String| json!({"type":"log.error","code":code,"message":message});
    if name.is_empty() || name.trim() != name {
        return bad(
            "bad_request",
            i18n::tr!("be.srv_ws.log_ws.missing_log_filename"),
        );
    }
    // 纯文件名白名单：任何分隔符、..、盘符/冒号、NUL 都视为越权尝试。
    if name == "."
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.contains(':')
        || name.contains('\0')
    {
        return bad(
            "forbidden",
            i18n::tr!("be.srv_ws.log_ws.qgc_open_plain_name_only"),
        );
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("");
    if !QGC_LOG_EXTS.contains(&ext) {
        return bad(
            "bad_request",
            i18n::tr!(
                "be.srv_ws.log_ws.unsupported_qgc_ext",
                "name" => name
            ),
        );
    }
    let dir = state.qgc_dir();
    if !dir.is_dir() {
        return bad(
            "not_found",
            i18n::tr!(
                "be.srv_ws.log_ws.qgc_dir_missing",
                "dir" => dir.display()
            ),
        );
    }
    // 复用 log.open 同一条路径校验：canonicalize 后必须仍在基目录之内。
    let path = match resolve(dir, name) {
        Ok(p) => p,
        Err(code) if code == "denied" => {
            return bad(
                "forbidden",
                i18n::tr!("be.srv_ws.log_ws.qgc_open_path_escape"),
            );
        }
        Err(_) => {
            return bad(
                "not_found",
                i18n::tr!("be.srv_ws.log_ws.qgc_not_found", "name" => name),
            );
        }
    };
    match std::fs::metadata(&path) {
        Ok(md) if md.is_file() => {}
        Ok(_) => {
            return bad(
                "not_found",
                i18n::tr!("be.srv_ws.log_ws.qgc_not_regular_file", "name" => name),
            );
        }
        Err(_) => {
            return bad(
                "not_found",
                i18n::tr!("be.srv_ws.log_ws.qgc_not_found", "name" => name),
            );
        }
    }
    open_resolved(state, &path, name, Some("qgc"))
}

/// 解析并缓存。**在 spawn_blocking 里调用**。
///
/// 格式按**魔数**识别（logparse::parse_any_file），不看扩展名：
/// 用户会把 .bin 改名成 .ulg，下载到一半的文件扩展名也会撒谎。
pub fn open(state: &LogState, rel: &str) -> Value {
    let path = match resolve(state.dir(), rel) {
        Ok(p) => p,
        Err(code) => {
            return json!({"type":"log.error","code":code,"message": i18n::tr!("be.srv_ws.log_ws.path_not_in_log_dir")});
        }
    };
    open_resolved(state, &path, rel, None)
}

/// 解析真实路径并更新 current。`source` 只在 QGC 只读来源时写进 `log.opened`。
fn open_resolved(state: &LogState, path: &Path, current_name: &str, source: Option<&str>) -> Value {
    let t0 = std::time::Instant::now();
    let log = match logparse::parse_any_file(path) {
        Ok(l) => l,
        Err(e) => {
            return json!({"type":"log.error","code":"bad_format","message":friendly_parse_error(&e)});
        }
    };
    let parse_ms = t0.elapsed().as_millis() as u64;

    let mut messages: Vec<Value> = log
        .message_counts()
        .into_iter()
        .map(|(name, count)| {
            let fields: Vec<&str> = log
                .format_by_name(&name)
                .map(|f| f.columns.iter().map(String::as_str).collect())
                .unwrap_or_default();
            json!({"name":name,"count":count,"fields":fields})
        })
        .collect();
    // 条数多的排前面：用户最关心的总是高频消息
    messages.sort_by(|a, b| {
        b["count"]
            .as_u64()
            .unwrap_or(0)
            .cmp(&a["count"].as_u64().unwrap_or(0))
    });

    let mut out = json!({
        "type": "log.opened",
        "path": path.file_name().map(|x| x.to_string_lossy().to_string()).unwrap_or_default(),
        "kind": log.kind.as_str(),
        // tlog 的"谁写的"不在格式里，要从固件横幅认（见 logparse::analysis）
        "autopilot": logparse::analysis::autopilot_name(&log),
        "records": log.record_count(),
        "formats": log.formats.len(),
        "kinds": messages.len(),
        "params": log.params.len(),
        "duration_s": (log.duration_s() * 100.0).round() / 100.0,
        "parse_ms": parse_ms,
        "messages": messages,
        // 末尾截断是掉电，不是解析失败（PITFALLS A8）
        "truncated_tail": log.stats.first_desync_at.is_some(),
    });
    if let Some(src) = source {
        out["source"] = json!(src);
    }

    let mut guard = match state.current.lock() {
        Ok(g) => g,
        Err(_) => {
            return json!({"type":"log.error","code":"busy","message": i18n::tr!("be.srv_ws.log_ws.log_lock_poisoned")});
        }
    };
    *guard = Some(Loaded {
        log: Arc::new(log),
        name: current_name.to_string(),
    });
    out
}

/// 把解析器的错误翻成人能看懂的一句话。
///
/// 解析器的错误串是给开发者看的（带字节数、魔数），而用户看到的应该是
/// "这个文件是什么、我们能读什么"——否则他会以为日志功能坏了。
fn friendly_parse_error(e: &logparse::LogError) -> String {
    match e {
        logparse::LogError::NotAnyLog { scanned } => i18n::tr!(
            "be.srv_ws.log_ws.parse_unknown_file",
            "scanned" => scanned
        ),
        logparse::LogError::NotUlog { .. } => {
            i18n::tr!("be.srv_ws.log_ws.parse_not_ulog")
        }
        other => other.to_string(),
    }
}

/// 飞行概要。**在 spawn_blocking 里调用**（要遍历几万条记录）。
pub fn analysis(state: &LogState) -> Result<crate::frames::Frame, Value> {
    let guard = state.current.lock().expect("log lock");
    let Some(cur) = guard.as_ref() else {
        return Err(
            json!({"type":"log.error","code":"not_found","message": i18n::tr!("be.srv_ws.common.not_opened_log")}),
        );
    };
    Ok(crate::frames::Frame::log_analysis(&logparse::analyze(
        &cur.log,
    )))
}

/// 把外部文件写进日志目录（HTTP POST /logs/import）。
///
/// 这是整个后端**第二个**写文件的入口（第一个是删除），所以四条限制写死：
///   1. 名字只取最后一段（剥掉目录分隔符与 ..），扩展名白名单；
///   2. 大小上限 512 MB；
///   3. 先写 .part 再改名：中途失败不会在列表里留下一个"看起来完整"的半文件；
///   4. 只写不读：写完由前端自己发 log.list。
pub fn import_file(state: &LogState, name: &str, body: &[u8]) -> Result<Value, (u16, String)> {
    const ALLOWED_EXT: [&str; 4] = ["bin", "ulg", "tlog", "mcap"];
    const MAX_BYTES: usize = 512 * 1024 * 1024;

    if body.is_empty() {
        return Err((400, i18n::tr!("be.srv_ws.common.empty_body")));
    }
    if body.len() > MAX_BYTES {
        return Err((
            413,
            i18n::tr!("be.srv_ws.common.too_large", "size" => body.len()),
        ));
    }

    // 只取最后一段：/ 与 \ 都要剥（Windows 用户会用反斜杠），再挡 ..
    let base = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if base.is_empty() || base.contains("..") {
        return Err((400, i18n::tr!("be.srv_ws.common.bad_filename")));
    }
    let ext = std::path::Path::new(&base)
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !ALLOWED_EXT.contains(&ext.as_str()) {
        return Err((
            400,
            i18n::tr!("be.srv_ws.log_ws.import_unsupported_ext", "ext" => ext),
        ));
    }

    let dir = state.dir();
    let target = dir.join(&base);
    // 目录必须存在且是目录：日志目录被删掉时给一句人话，而不是 io 错误
    if !dir.is_dir() {
        return Err((
            500,
            i18n::tr!(
                "be.srv_ws.log_ws.log_dir_missing",
                "dir" => dir.display()
            ),
        ));
    }
    let part = dir.join(format!(".{base}.part"));
    std::fs::write(&part, body)
        .map_err(|e| (500, i18n::tr!("be.srv_ws.common.write_failed", "e" => e)))?;
    std::fs::rename(&part, &target).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        (500, i18n::tr!("be.srv_ws.log_ws.rename_failed", "e" => e))
    })?;
    // 写完后按内容魔数嗅探类型（扩展名只作落盘候选，不决定固件分类/徽标）。
    let kind = sniff_kind(&target);
    tracing::info!(name = %base, bytes = body.len(), kind, "imported log file");
    Ok(json!({"ok": true, "name": base, "size": body.len(), "kind": kind}))
}

/// 取曲线（`log.series`）。**按视口取数**：给定时间窗口就只返回这一段，窗口内点数
/// 不超过 max_points 时原样返回（一个点都不抽）。**在 spawn_blocking 里调用**。
///
/// 算法在 `logparse::view::series`；这里只做 LogState 快照、错误帧与 JSON 组帧。
/// 为什么要窗口：抽稀一旦做成"打开文件时一次性做掉"，放大后就再也拿不回原始采样——
/// 用户看到的是"点越放越稀、变成阶梯"（这个坑踩过，见 proto/log.md 的说明）。
pub fn series_window(
    state: &LogState,
    msg: &str,
    fields: &[String],
    max_points: usize,
    window: Option<(u64, u64)>,
) -> Value {
    let guard = state.current.lock().expect("log lock");
    let Some(cur) = guard.as_ref() else {
        return json!({"type":"log.error","code":"not_found","message": i18n::tr!("be.srv_ws.common.not_opened_log")});
    };
    let req = logparse::view::SeriesRequest {
        msg,
        fields,
        max_points,
        window,
    };
    match logparse::view::series(&cur.log, &req) {
        Ok(data) => {
            let series: Vec<Value> = data
                .series
                .iter()
                .map(|s| json!({"field": &s.field, "points": &s.points}))
                .collect();
            json!({"type":"log.series.data","msg":msg,"series":series,
                "downsampled":data.downsampled,"total":data.total,
                "t0":window.map(|w| w.0),"t1":window.map(|w| w.1)})
        }
        Err(e) => json!({"type":"log.error","code":"not_found","message":e.to_string()}),
    }
}

pub fn measure(state: &LogState, request: &Value) -> Value {
    let mut out = json!({"type":"log.measure.data","req_id":request["req_id"].as_u64(),"rows":[]});
    let (Some((log, name)), Some(start), Some(end), Some(fields)) = (
        state.snapshot(),
        request["t0"].as_u64(),
        request["t1"].as_u64(),
        request["fields"].as_array(),
    ) else {
        out["error"] = json!(i18n::tr!("be.srv_ws.log_ws.measure_incomplete"));
        return out;
    };
    if request["path"].as_str() != Some(name.as_str())
        || start >= end
        || !(1..=6).contains(&fields.len())
    {
        out["error"] = json!(i18n::tr!("be.srv_ws.log_ws.measure_range_invalid"));
        return out;
    }
    let mut rows = Vec::new();
    for field in fields {
        let (Some(msg), Some(key)) = (field["msg"].as_str(), field["field"].as_str()) else {
            out["error"] = json!(i18n::tr!("be.srv_ws.log_ws.measure_field_invalid"));
            return out;
        };
        // 区间统计的算法在 logparse::view；None 在帧里保持为 null（与旧输出一致）。
        let stats = match logparse::view::measure(&log, msg, key, start, end) {
            Some(s) => json!({"count":s.count,"min":s.min,"max":s.max,"mean":s.mean,
                "first":s.first,"last":s.last}),
            None => Value::Null,
        };
        rows.push(json!({"msg":msg,"field":key,"stats":stats}));
    }
    out["rows"] = json!(rows);
    out
}

/// 日志航迹（`log.track` 的应答）：**抽稀到 max_points 的 [{lat,lon,alt,t}]**。
///
/// 三种格式的位置来源/缩放、`(0,0)` 过滤、窗口与末点保留都在 `logparse::view::track`；
/// 这里只做 LogState 快照、空结果 note 的字段形状与窗口回显。
pub fn track(state: &LogState, max_points: usize, window: Option<(u64, u64)>) -> Value {
    let guard = state.current.lock().expect("log lock");
    let Some(cur) = guard.as_ref() else {
        return json!({"type":"log.error","code":"not_found","message": i18n::tr!("be.srv_ws.common.not_opened_log")});
    };
    let t = logparse::view::track(&cur.log, max_points, window);
    match t.note {
        // 空结果：与旧帧一致——只有 note，不带 t0/t1。
        Some(note) => json!({"type":"log.track","points":t.points,"total":t.total,
            "downsampled":t.downsampled,"note":note}),
        None => json!({"type":"log.track","points":t.points,"total":t.total,
            "downsampled":t.downsampled,
            // 回显窗口：前端据此判断这份航迹对应哪一段（窗口外的旧数据不能拿来画）
            "t0":window.map(|w| w.0),"t1":window.map(|w| w.1)}),
    }
}

/// 日志里的参数变化历史（`log.params` 的应答）。
///
/// 归并/去重/相对时间与提示文案在 `logparse::view::params`（它复用
/// `logparse::params::history`）；这里只做 LogState 快照与 JSON 组帧。
pub fn params(state: &LogState) -> Value {
    let guard = state.current.lock().expect("log lock");
    let Some(cur) = guard.as_ref() else {
        return json!({"type":"log.error","code":"not_found","message": i18n::tr!("be.srv_ws.common.not_opened_log")});
    };
    let view = logparse::view::params(&cur.log);
    let out: Vec<Value> = view
        .params
        .iter()
        .map(|p| json!({"name": &p.name, "changed": p.changed, "points": &p.points}))
        .collect();
    json!({"type":"log.params.data","params": out,"total": view.total,
        "changed": view.changed,"note": view.note})
}

pub fn close(state: &LogState) -> Value {
    *state.current.lock().expect("log lock") = None;
    json!({"type":"log.closed"})
}

#[cfg(test)]
mod tests {
    use super::{
        Loaded, LogState, clean_before, clean_older_than, close, delete_files, delete_qgc_files,
        import_file, list_files, list_qgc, measure, open_qgc, params, qgc_dir_from,
        resolve_qgc_dir, same_open_file, series_window, sniff_kind, track,
    };
    use std::sync::Arc;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("rgcs-{tag}-{}-{n}", std::process::id()))
    }

    #[test]
    fn clean_requires_a_positive_retention() {
        let dir = temp_dir("clean-zero");
        let state = LogState::new(dir);
        let out = clean_older_than(&state, 0, true);
        assert_eq!(out["type"], "log.error");
        assert_eq!(out["code"], "bad_request");
    }

    #[test]
    fn clean_dry_run_lists_candidates_without_deleting() {
        let dir = temp_dir("clean-dry");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("old.bin"), b"old").unwrap();
        std::fs::write(dir.join("old.ulg"), b"old").unwrap();
        std::fs::write(dir.join("keep.txt"), b"not a log").unwrap();

        let state = LogState::new(dir.clone());
        // cutoff 放到未来：当前所有文件都算「更早」，不用依赖 set_mtime。
        let cutoff = SystemTime::now() + Duration::from_secs(3600);
        let out = clean_before(&state, cutoff, true, 30);
        assert_eq!(out["dry_run"], true);
        let cand = out["candidates"].as_array().unwrap();
        assert_eq!(cand.len(), 2, "list only .bin/.ulg, not .txt");
        assert!(
            dir.join("old.bin").exists(),
            "dry_run must not delete files"
        );
        assert!(dir.join("old.ulg").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn clean_deletes_only_whitelisted_logs() {
        let dir = temp_dir("clean-real");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("old.bin"), b"old").unwrap();
        std::fs::write(dir.join("old.ulg"), b"old").unwrap();
        std::fs::write(dir.join("keep.txt"), b"not a log").unwrap();

        let state = LogState::new(dir.clone());
        let cutoff = SystemTime::now() + Duration::from_secs(3600);
        let out = clean_before(&state, cutoff, false, 30);
        assert_eq!(out["removed"].as_array().unwrap().len(), 2);
        assert!(!dir.join("old.bin").exists());
        assert!(!dir.join("old.ulg").exists());
        assert!(
            dir.join("keep.txt").exists(),
            "non-whitelisted extensions must never be deleted"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn same_open_file_matches_basename_case_insensitively() {
        assert!(same_open_file(".\\old.bin", "old.bin"));
        assert!(same_open_file("OLD.BIN", "old.bin"));
        assert!(same_open_file("sub/old.BIN", "old.bin"));
        assert!(same_open_file("sub\\old.bin", "old.bin"));
        assert!(!same_open_file("other.bin", "old.bin"));
        assert!(!same_open_file("", "old.bin"));
    }

    /// 正在解析的文件用规范化文件名比较：open 记录 `\.\old.bin` / `OLD.BIN` 时，
    /// 磁盘上的 old.bin 必须判为「正在被解析」：dry-run 列入候选并带 reason，真实清理不删除。
    #[test]
    fn clean_before_protects_open_file_with_normalized_name() {
        for recorded in [".\\old.bin", "OLD.BIN", "old.bin"] {
            let dir = temp_dir("clean-open");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("old.bin"), b"old").unwrap();
            let state = LogState::new(dir.clone());
            *state.current.lock().expect("current lock") = Some(Loaded {
                log: Arc::new(logparse::LogFile::default()),
                name: recorded.to_string(),
            });

            let cutoff = SystemTime::now() + Duration::from_secs(3600);
            // dry-run：列入候选，带「正在被解析」原因
            let out = clean_before(&state, cutoff, true, 30);
            let cand = out["candidates"].as_array().unwrap();
            assert_eq!(cand.len(), 1, "{recorded}: should be listed as a candidate");
            assert_eq!(cand[0]["name"], "old.bin");
            assert_eq!(
                cand[0]["reason"],
                i18n::tr!("be.srv_ws.log_ws.skip_being_parsed")
            );
            assert!(dir.join("old.bin").exists());

            // 真实清理：不得删除正在解析的文件
            let out = clean_before(&state, cutoff, false, 30);
            assert_eq!(
                out["removed"].as_array().unwrap().len(),
                0,
                "{recorded}: must not delete the file being parsed"
            );
            assert!(dir.join("old.bin").exists());
            let cand = out["candidates"].as_array().unwrap();
            assert_eq!(cand.len(), 1);
            assert_eq!(
                cand[0]["reason"],
                i18n::tr!("be.srv_ws.log_ws.skip_being_parsed")
            );

            // 手动删除同样拒绝并说明原因
            let del = delete_files(&state, &["old.bin".to_string()]);
            assert_eq!(del["removed"].as_array().unwrap().len(), 0);
            assert_eq!(
                del["failed"][0]["reason"],
                i18n::tr!("be.srv_ws.log_ws.file_being_parsed_delete")
            );
            assert!(dir.join("old.bin").exists());

            std::fs::remove_dir_all(&dir).ok();
        }
    }

    // -----------------------------------------------------------------------
    // QGC Logs 只读接入（log.qgc.list / log.qgc.open）
    // -----------------------------------------------------------------------

    /// 一条 ULog 记录：u16 LE 载荷长度 + u8 类型 + 载荷。
    fn ulog_rec(msg_type: u8, payload: &[u8]) -> Vec<u8> {
        let mut v = Vec::with_capacity(3 + payload.len());
        v.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        v.push(msg_type);
        v.extend_from_slice(payload);
        v
    }

    /// 最小合法 ULog：文件头 + B + F + I + A + 两条 vehicle_attitude 数据（t=1s, 2s）。
    /// 只用于测试解析成功路径，不依赖任何真实日志文件。
    fn minimal_ulog() -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(b"ULog\x01\x12\x35");
        v.push(1);
        v.extend_from_slice(&0u64.to_le_bytes());
        // B：compat(8) + incompat(8)，全 0 表示没有不认识的不兼容位。
        v.extend(ulog_rec(b'B', &[0u8; 16]));
        // F：timestamp(u64) + q[0..3](f32 * 4)，最小宽度 24 字节。
        v.extend(ulog_rec(
            b'F',
            b"vehicle_attitude:uint64_t timestamp;float[4] q;",
        ));
        // I：sys_name 字符串（char[N] 按字符串读，NX 长度不必严格）。
        let key = b"char[8] sys_name";
        let mut kv = vec![key.len() as u8];
        kv.extend_from_slice(key);
        kv.extend_from_slice(b"PX4QGC");
        v.extend(ulog_rec(b'I', &kv));
        // A：订阅 msg_id=0 的 vehicle_attitude。
        let mut add = vec![0u8];
        add.extend_from_slice(&0u16.to_le_bytes());
        add.extend_from_slice(b"vehicle_attitude");
        v.extend(ulog_rec(b'A', &add));
        // D：两条数据记录（时间戳 1s / 2s）。
        for (i, t) in [1_000_000u64, 2_000_000u64].into_iter().enumerate() {
            let mut d = 0u16.to_le_bytes().to_vec();
            d.extend_from_slice(&t.to_le_bytes());
            let q: [f32; 4] = if i == 0 {
                [1.0, 0.0, 0.0, 0.0]
            } else {
                [0.0, 1.0, 0.0, 0.0]
            };
            for x in q {
                d.extend_from_slice(&x.to_le_bytes());
            }
            v.extend(ulog_rec(b'D', &d));
        }
        v
    }

    fn write_mtime(path: &std::path::Path, bytes: &[u8], mtime_ms: u64) {
        std::fs::write(path, bytes).unwrap();
        let f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        f.set_modified(UNIX_EPOCH + Duration::from_millis(mtime_ms))
            .unwrap();
    }

    /// 拼一条 DataFlash FMT 记录（89 字节：3 字节头 + 86 字节载荷）。
    fn df_fmt_record(type_id: u8, length: u8, name: &str, format: &str, columns: &str) -> Vec<u8> {
        let mut v = vec![0xA3, 0x95, 0x80, type_id, length];
        let mut put = |s: &str, cap: usize| {
            let b = s.as_bytes();
            let n = b.len().min(cap);
            v.extend_from_slice(&b[..n]);
            v.extend(std::iter::repeat_n(0u8, cap - n));
        };
        put(name, 4);
        put(format, 16);
        put(columns, 64);
        assert_eq!(v.len(), 89, "an FMT record must be 89 bytes");
        v
    }

    /// 最小合法 ArduPilot DataFlash：自举 FMT + ATT 定义 + 两条 ATT（t=1.0s / 1.02s）。
    /// 布局与 logparse/tests/parse.rs 的 built_log 一致：ATT 36 字节（QffffffB）。
    /// 只用于测试 .bin 的解析成功路径，不依赖任何真实日志文件。
    fn minimal_dataflash() -> Vec<u8> {
        let mut v = Vec::new();
        v.extend(df_fmt_record(
            0x80,
            89,
            "FMT",
            "BBnNZ",
            "Type,Length,Name,Format,Columns",
        ));
        v.extend(df_fmt_record(
            0x20,
            36,
            "ATT",
            "QffffffB",
            "TimeUS,DesRoll,Roll,DesPitch,Pitch,DesYaw,Yaw,AEKF",
        ));
        for (t, roll) in [(1_000_000u64, 1.5f32), (1_020_000u64, -1.25f32)] {
            v.extend_from_slice(&[0xA3, 0x95, 0x20]);
            v.extend_from_slice(&t.to_le_bytes());
            for x in [0.0f32, roll, -2.0f32, 2.5f32, 0.0f32, 10.0f32] {
                v.extend_from_slice(&x.to_le_bytes());
            }
            v.push(1); // AEKF
        }
        v
    }

    #[test]
    fn qgc_list_missing_directory_is_unavailable_and_not_created() {
        let log_dir = temp_dir("qgc-missing-base");
        let qgc = temp_dir("qgc-missing-dir");
        let state = LogState::with_qgc_dir(log_dir, qgc.clone());
        let out = list_qgc(&state);
        assert_eq!(out["type"], "log.qgc.list");
        assert_eq!(out["available"], false);
        assert_eq!(out["directory"], qgc.display().to_string());
        assert!(out["entries"].as_array().unwrap().is_empty());
        assert!(
            !qgc.exists(),
            "read-only: must not create a missing directory"
        );
    }

    #[test]
    fn qgc_list_filters_to_ulg_and_bin_regular_files_and_sorts_by_mtime_then_name() {
        let log_dir = temp_dir("qgc-list-base");
        let qgc = temp_dir("qgc-list-dir");
        std::fs::create_dir_all(&qgc).unwrap();
        let ulog = minimal_ulog();
        let dataflash = minimal_dataflash();
        // mtime：ap-new.bin 与 c.ulg 同为新（5000），按名字 ap-new.bin < c.ulg；
        // ap-old.bin 4000；a.ulg / b.ulg 同 mtime 3000，按名字 a 在 b 前。
        write_mtime(&qgc.join("b.ulg"), &ulog, 1_700_000_003_000);
        write_mtime(&qgc.join("a.ulg"), &ulog, 1_700_000_003_000);
        write_mtime(&qgc.join("c.ulg"), &ulog, 1_700_000_005_000);
        write_mtime(&qgc.join("ap-old.bin"), &dataflash, 1_700_000_004_000);
        write_mtime(&qgc.join("ap-new.bin"), &dataflash, 1_700_000_005_000);
        // 不该出现的条目：其它扩展名（含 QGC 目录常见的 .px4 固件 / .tlog）、
        // 大写扩展名、以及名字以 .ulg/.bin 结尾的目录。
        write_mtime(&qgc.join("notes.txt"), b"not a log", 1_700_000_009_000);
        write_mtime(&qgc.join("link.tlog"), b"not a log", 1_700_000_009_000);
        write_mtime(&qgc.join("firmware.px4"), b"not a log", 1_700_000_009_000);
        write_mtime(&qgc.join("UPPER.ULG"), &ulog, 1_700_000_009_000);
        write_mtime(&qgc.join("UPPER.BIN"), &dataflash, 1_700_000_009_000);
        std::fs::create_dir_all(qgc.join("folder.ulg")).unwrap();
        std::fs::create_dir_all(qgc.join("folder.bin")).unwrap();

        let state = LogState::with_qgc_dir(log_dir, qgc.clone());
        let out = list_qgc(&state);
        assert_eq!(out["type"], "log.qgc.list");
        assert_eq!(out["available"], true);
        assert_eq!(out["directory"], qgc.display().to_string());
        let entries = out["entries"].as_array().unwrap();
        let names: Vec<&str> = entries
            .iter()
            .map(|e| e["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec!["ap-new.bin", "c.ulg", "ap-old.bin", "a.ulg", "b.ulg"]
        );
        // mtime 必须是毫秒（不是秒），size 是真实字节数。
        assert_eq!(entries[0]["mtime"], 1_700_000_005_000u64);
        assert_eq!(entries[0]["size"], dataflash.len() as u64);
        assert_eq!(entries[1]["mtime"], 1_700_000_005_000u64);
        assert_eq!(entries[1]["size"], ulog.len() as u64);
        assert_eq!(entries[2]["mtime"], 1_700_000_004_000u64);
        assert_eq!(entries[2]["size"], dataflash.len() as u64);
        assert_eq!(entries[3]["mtime"], 1_700_000_003_000u64);
        assert_eq!(entries[4]["mtime"], 1_700_000_003_000u64);
        // 条目形状为 name/size/mtime/kind；kind 由内容魔数嗅探（这几条扩展名与内容一致）。
        let kinds: Vec<&str> = entries
            .iter()
            .map(|e| e["kind"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            vec!["dataflash", "ulog", "dataflash", "ulog", "ulog"]
        );
        for e in entries {
            let obj = e.as_object().unwrap();
            assert_eq!(
                obj.len(),
                4,
                "entries should hold name/size/mtime/kind: {e}"
            );
            assert!(
                obj.contains_key("name")
                    && obj.contains_key("size")
                    && obj.contains_key("mtime")
                    && obj.contains_key("kind")
            );
        }
        assert!(
            entries
                .iter()
                .all(|e| !e["name"].as_str().unwrap().starts_with("folder."))
        );
        std::fs::remove_dir_all(&qgc).ok();
    }

    #[test]
    fn qgc_list_caps_at_500_entries_after_sorting() {
        let log_dir = temp_dir("qgc-cap-base");
        let qgc = temp_dir("qgc-cap-dir");
        std::fs::create_dir_all(&qgc).unwrap();
        let base = 1_700_000_000_000u64;
        for i in 0..505u64 {
            write_mtime(&qgc.join(format!("f{i:04}.ulg")), b"x", base + i);
        }
        let state = LogState::with_qgc_dir(log_dir, qgc.clone());
        let out = list_qgc(&state);
        let entries = out["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 500, "capped at 500");
        // mtime 降序：第一条是最新的 f0504，最后一条是 f0005。
        assert_eq!(entries[0]["name"], "f0504.ulg");
        assert_eq!(entries[0]["mtime"], base + 504);
        assert_eq!(entries[499]["name"], "f0005.ulg");
        std::fs::remove_dir_all(&qgc).ok();
    }

    #[test]
    fn qgc_open_rejects_traversal_and_non_qgc_log_names() {
        let log_dir = temp_dir("qgc-deny-base");
        let root = temp_dir("qgc-deny-root");
        let qgc = root.join("Logs");
        std::fs::create_dir_all(&qgc).unwrap();
        let sample = minimal_ulog();
        std::fs::write(qgc.join("flight.ulg"), &sample).unwrap();
        // 目录外的合法 ULog：任何越界写法都不能读到它。
        std::fs::write(root.join("secret.ulg"), &sample).unwrap();
        std::fs::write(qgc.join("notes.txt"), b"x").unwrap();
        let state = LogState::with_qgc_dir(log_dir, qgc.clone());

        for bad in [
            "../secret.ulg",
            "..\\secret.ulg",
            "sub/flight.ulg",
            "sub\\flight.ulg",
            "C:\\flight.ulg",
            "/etc/passwd.ulg",
            "a..b.ulg",
            ".",
            "..",
        ] {
            let out = open_qgc(&state, bad);
            assert_eq!(out["type"], "log.error", "{bad}: {out}");
            assert_eq!(out["code"], "forbidden", "{bad}: {out}");
            assert!(
                out["message"].as_str().is_some_and(|m| !m.is_empty()),
                "{bad}: must carry a reason"
            );
        }

        for bad in [
            "",
            " ",
            " flight.ulg",
            "flight.ulg ",
            "notes.txt",
            "flight.tlog",
            "firmware.px4",
            "flight.ulg.bak",
            "log.bin.tmp",
            ".ulg",
            ".bin",
        ] {
            let out = open_qgc(&state, bad);
            assert_eq!(out["type"], "log.error", "{bad}: {out}");
            assert_eq!(out["code"], "bad_request", "{bad}: {out}");
            assert!(out["message"].as_str().is_some_and(|m| !m.is_empty()));
        }

        assert!(
            state.snapshot().is_none(),
            "a rejected open must not set current"
        );
        assert!(
            root.join("secret.ulg").exists(),
            "read-only: must not move or delete an out-of-bounds target"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn qgc_open_missing_or_non_regular_or_missing_dir_is_not_found() {
        let log_dir = temp_dir("qgc-open-miss-base");
        let qgc = temp_dir("qgc-open-miss-dir");
        std::fs::create_dir_all(qgc.join("folder.ulg")).unwrap();
        std::fs::create_dir_all(qgc.join("folder.bin")).unwrap();
        let state = LogState::with_qgc_dir(log_dir.clone(), qgc.clone());
        for name in ["missing.ulg", "missing.bin", "folder.ulg", "folder.bin"] {
            let out = open_qgc(&state, name);
            assert_eq!(out["type"], "log.error", "{name}: {out}");
            assert_eq!(out["code"], "not_found", "{name}: {out}");
            assert!(out["message"].as_str().is_some_and(|m| !m.is_empty()));
        }
        assert!(state.snapshot().is_none());

        // QGC 目录本身不存在：not_found，且不得创建目录。
        let absent = temp_dir("qgc-open-absent-dir");
        let state2 = LogState::with_qgc_dir(log_dir, absent.clone());
        let out = open_qgc(&state2, "flight.ulg");
        assert_eq!(out["type"], "log.error");
        assert_eq!(out["code"], "not_found");
        assert!(
            !absent.exists(),
            "read-only: must not create a missing directory"
        );
        std::fs::remove_dir_all(&qgc).ok();
    }

    #[test]
    fn qgc_open_success_returns_log_opened_with_source_and_sets_current_readonly() {
        let log_dir = temp_dir("qgc-open-ok-base");
        let qgc = temp_dir("qgc-open-ok-dir");
        std::fs::create_dir_all(&qgc).unwrap();
        let sample = minimal_ulog();
        let file = qgc.join("flight.ulg");
        std::fs::write(&file, &sample).unwrap();
        let before_mtime = std::fs::metadata(&file).unwrap().modified().unwrap();

        let state = LogState::with_qgc_dir(log_dir, qgc.clone());
        let out = open_qgc(&state, "flight.ulg");
        assert_eq!(out["type"], "log.opened", "{out}");
        assert_eq!(out["source"], "qgc");
        assert_eq!(out["path"], "flight.ulg");
        assert_eq!(out["kind"], "ulog");
        assert_eq!(out["autopilot"], "PX4");
        assert_eq!(out["records"], 3, "2 data records + 1 F format record");
        assert_eq!(out["duration_s"], 1.0);
        let messages = out["messages"].as_array().unwrap();
        assert!(messages.iter().any(|m| m["name"] == "vehicle_attitude"));

        // current 快照：name 用文件名，内容是该日志（能取到两条 attitude）。
        let (log, name) = state
            .snapshot()
            .expect("a successful open must set current");
        assert_eq!(name, "flight.ulg");
        assert_eq!(log.count_of("vehicle_attitude"), 2);

        // 只读：原文件字节与 mtime 完全不变，没有多出/少掉任何文件。
        assert_eq!(std::fs::read(&file).unwrap(), sample);
        assert_eq!(
            std::fs::metadata(&file).unwrap().modified().unwrap(),
            before_mtime
        );
        let names: Vec<String> = std::fs::read_dir(&qgc)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["flight.ulg".to_string()]);

        // 打开 QGC 日志后，QGC 列表仍可用（与 log.list 的可写目录互不影响）。
        let list = list_qgc(&state);
        assert_eq!(list["available"], true);
        assert_eq!(list["entries"].as_array().unwrap().len(), 1);
        std::fs::remove_dir_all(&qgc).ok();
    }

    #[test]
    fn qgc_open_bin_returns_dataflash_ardupilot_and_sets_current_readonly() {
        let log_dir = temp_dir("qgc-bin-ok-base");
        let qgc = temp_dir("qgc-bin-ok-dir");
        std::fs::create_dir_all(&qgc).unwrap();
        let sample = minimal_dataflash();
        let file = qgc.join("2026-05-27 18-30-14.bin");
        std::fs::write(&file, &sample).unwrap();
        let before_mtime = std::fs::metadata(&file).unwrap().modified().unwrap();
        let state = LogState::with_qgc_dir(log_dir, qgc.clone());

        let out = open_qgc(&state, "2026-05-27 18-30-14.bin");
        assert_eq!(out["type"], "log.opened", "{out}");
        assert_eq!(out["source"], "qgc");
        assert_eq!(out["path"], "2026-05-27 18-30-14.bin");
        // .bin 按内容魔数解析成 ArduPilot DataFlash（不是靠扩展名猜的）。
        assert_eq!(out["kind"], "dataflash");
        assert_eq!(out["autopilot"], "ArduPilot");
        assert_eq!(out["records"], 4, "2 FMT + 2 ATT records");
        assert_eq!(out["formats"], 2);
        assert!((out["duration_s"].as_f64().unwrap() - 0.02).abs() < 1e-9);
        let messages = out["messages"].as_array().unwrap();
        assert!(messages.iter().any(|m| m["name"] == "ATT"));

        // current 快照：name 用文件名，内容是该 DataFlash 日志。
        let (log, name) = state.snapshot().expect("opening .bin must set current");
        assert_eq!(name, "2026-05-27 18-30-14.bin");
        assert_eq!(log.kind, logparse::FileKind::DataFlash);
        assert_eq!(log.count_of("ATT"), 2);
        let roll = log.series("ATT", "Roll");
        assert_eq!(roll.len(), 2);
        assert!((roll[0].1 - 1.5).abs() < 1e-6);
        assert!((roll[1].1 + 1.25).abs() < 1e-6);

        // 只读：原文件字节与 mtime 完全不变，没有多出/少掉任何文件。
        assert_eq!(std::fs::read(&file).unwrap(), sample);
        assert_eq!(
            std::fs::metadata(&file).unwrap().modified().unwrap(),
            before_mtime
        );
        let names: Vec<String> = std::fs::read_dir(&qgc)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["2026-05-27 18-30-14.bin".to_string()]);

        // 打开 .bin 后 QGC 列表仍能列到它（与可写日志目录互不影响）。
        let list = list_qgc(&state);
        assert_eq!(list["available"], true);
        assert_eq!(list["entries"].as_array().unwrap().len(), 1);
        assert_eq!(list["entries"][0]["name"], "2026-05-27 18-30-14.bin");
        std::fs::remove_dir_all(&qgc).ok();
    }

    #[test]
    fn qgc_open_bad_format_reports_bad_format_and_keeps_current() {
        let log_dir = temp_dir("qgc-badfmt-base");
        let qgc = temp_dir("qgc-badfmt-dir");
        std::fs::create_dir_all(&qgc).unwrap();
        std::fs::write(qgc.join("flight.ulg"), minimal_ulog()).unwrap();
        std::fs::write(
            qgc.join("broken.ulg"),
            b"this is definitely not a ULog file",
        )
        .unwrap();
        let state = LogState::with_qgc_dir(log_dir, qgc.clone());

        let ok = open_qgc(&state, "flight.ulg");
        assert_eq!(ok["type"], "log.opened");
        let out = open_qgc(&state, "broken.ulg");
        assert_eq!(out["type"], "log.error", "{out}");
        assert_eq!(out["code"], "bad_format");
        let msg = out["message"].as_str().unwrap();
        let expected = i18n::tr!("be.srv_ws.log_ws.parse_unknown_file", "scanned" => 0);
        let prefix = expected.split('0').next().unwrap().trim_end();
        assert!(
            msg.starts_with(prefix),
            "reuses the existing open parse error text: {msg}"
        );
        assert_eq!(
            state.snapshot().unwrap().1,
            "flight.ulg",
            "a parse failure must not replace the already-open log"
        );
        // 坏 .bin 同样走 bad_format，也不能顶掉 current。
        std::fs::write(qgc.join("broken.bin"), b"not a dataflash log either").unwrap();
        let out = open_qgc(&state, "broken.bin");
        assert_eq!(out["type"], "log.error", "{out}");
        assert_eq!(out["code"], "bad_format");
        assert_eq!(state.snapshot().unwrap().1, "flight.ulg");
        std::fs::remove_dir_all(&qgc).ok();
    }

    #[test]
    fn qgc_directory_resolution_prefers_env_then_platform_home() {
        fn env_of<'a>(
            pairs: &'a [(&'a str, &'a str)],
        ) -> impl Fn(&str) -> Option<std::ffi::OsString> + 'a {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| std::ffi::OsString::from(v))
            }
        }
        // RGCS_QGC_LOG_DIR 优先于平台默认目录。
        let env = env_of(&[
            ("RGCS_QGC_LOG_DIR", "/custom/qgc"),
            ("USERPROFILE", "/home/u"),
            ("HOME", "/home/u"),
        ]);
        assert_eq!(
            qgc_dir_from(&env, true),
            std::path::PathBuf::from("/custom/qgc")
        );
        assert_eq!(
            qgc_dir_from(&env, false),
            std::path::PathBuf::from("/custom/qgc")
        );

        // 空环境变量忽略；Windows 用 USERPROFILE、Unix 用 HOME。
        let env = env_of(&[
            ("RGCS_QGC_LOG_DIR", ""),
            ("USERPROFILE", "/win/u"),
            ("HOME", "/unix/u"),
        ]);
        let win = std::path::PathBuf::from("/win/u")
            .join("Documents")
            .join("QGroundControl")
            .join("Logs");
        let unix = std::path::PathBuf::from("/unix/u")
            .join("Documents")
            .join("QGroundControl")
            .join("Logs");
        assert_eq!(qgc_dir_from(&env, true), win);
        assert_eq!(qgc_dir_from(&env, false), unix);
        // 单独只有 HOME 时 Windows 也能兜底找到。
        let env = env_of(&[("HOME", "/only/u")]);
        assert_eq!(
            qgc_dir_from(&env, true),
            std::path::PathBuf::from("/only/u")
                .join("Documents")
                .join("QGroundControl")
                .join("Logs")
        );
        // 完全没有 home：空路径，不 panic（list 会 available:false）。
        let env = env_of(&[]);
        assert_eq!(qgc_dir_from(&env, true), std::path::PathBuf::new());
        assert_eq!(qgc_dir_from(&env, false), std::path::PathBuf::new());
    }

    // -----------------------------------------------------------------------
    // kind 嗅探 / 导入 kind / QGC 显式删除（2026-12-16）
    // -----------------------------------------------------------------------

    /// tlog 的最小可嗅探头部：前 8 字节任意 + 第 9 字节 0xFD（与 parse_any_bytes 同条件）。
    fn tlog_bytes() -> Vec<u8> {
        let mut v = vec![0u8; 8];
        v.push(0xFD);
        v.extend_from_slice(&[0u8; 8]);
        v
    }

    fn mcap_bytes() -> Vec<u8> {
        let mut v = b"\x89MCAP0\r\n".to_vec();
        v.extend_from_slice(&[0u8; 8]);
        v
    }

    #[test]
    fn sniff_kind_uses_magic_bytes_not_extension() {
        let dir = temp_dir("sniff-kinds");
        std::fs::create_dir_all(&dir).unwrap();
        let ulog = minimal_ulog();
        let df = minimal_dataflash();
        let tlog = tlog_bytes();
        let mcap = mcap_bytes();
        let mut late_magic = vec![0u8; 16];
        late_magic.extend_from_slice(&ulog);
        let cases: Vec<(&str, Vec<u8>, &str)> = vec![
            ("real.bin", df.clone(), "dataflash"),
            ("real.ulg", ulog.clone(), "ulog"),
            ("link.tlog", tlog.clone(), "tlog"),
            ("rec.mcap", mcap.clone(), "mcap"),
            // 扩展名撒谎：按内容魔数才算数
            ("ulog-content.bin", ulog.clone(), "ulog"),
            ("dataflash-content.ulg", df.clone(), "dataflash"),
            ("tlog-content.ulg", tlog.clone(), "tlog"),
            ("mcap-content.bin", mcap.clone(), "mcap"),
            (
                "garbage.ulg",
                b"not any supported log format".to_vec(),
                "unknown",
            ),
            ("empty.ulg", Vec::new(), "unknown"),
            ("short-ulog.ulg", b"ULog".to_vec(), "unknown"),
            ("short-df.ulg", vec![0xA3], "unknown"),
            // 只读头 16 字节：魔数出现在第 17 字节及以后不算
            ("late-magic.ulg", late_magic, "unknown"),
        ];
        for (name, bytes, want) in &cases {
            let p = dir.join(name);
            std::fs::write(&p, bytes).unwrap();
            assert_eq!(sniff_kind(&p), *want, "{name} should sniff as {want}");
        }
        // 不存在/目录/读失败都不 panic，按 unknown。
        assert_eq!(sniff_kind(&dir.join("missing.ulg")), "unknown");
        assert_eq!(sniff_kind(&dir), "unknown");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn list_files_reports_sniffed_kind_and_keeps_seconds_mtime() {
        let dir = temp_dir("list-kind");
        let qgc_unused = temp_dir("list-kind-qgc-unused");
        std::fs::create_dir_all(&dir).unwrap();
        let base_ms = 1_700_000_005_000u64;
        write_mtime(&dir.join("ap.bin"), &minimal_dataflash(), base_ms);
        write_mtime(&dir.join("px4.ulg"), &minimal_ulog(), base_ms + 1000);
        write_mtime(&dir.join("link.tlog"), &tlog_bytes(), base_ms + 2000);
        write_mtime(&dir.join("rec.mcap"), &mcap_bytes(), base_ms + 3000);
        write_mtime(&dir.join("disguised.bin"), &minimal_ulog(), base_ms + 4000);
        write_mtime(
            &dir.join("disguised.ulg"),
            &minimal_dataflash(),
            base_ms + 5000,
        );
        write_mtime(&dir.join("junk.ulg"), b"junk", base_ms + 6000);
        write_mtime(&dir.join("notes.txt"), b"not a log", base_ms + 7000);
        write_mtime(&dir.join("firmware.px4"), b"not a log", base_ms + 8000);

        let state = LogState::with_qgc_dir(dir.clone(), qgc_unused);
        let out = list_files(&state);
        assert_eq!(out["type"], "log.files");
        let files = out["files"].as_array().unwrap();
        let by_name = |n: &str| {
            files
                .iter()
                .find(|f| f["name"] == n)
                .unwrap_or_else(|| panic!("missing entry {n}"))
        };
        for (name, want_kind) in [
            ("ap.bin", "dataflash"),
            ("px4.ulg", "ulog"),
            ("link.tlog", "tlog"),
            ("rec.mcap", "mcap"),
            ("disguised.bin", "ulog"),
            ("disguised.ulg", "dataflash"),
            ("junk.ulg", "unknown"),
        ] {
            assert_eq!(by_name(name)["kind"], want_kind, "{name}");
        }
        assert!(
            files
                .iter()
                .all(|f| f["name"] != "notes.txt" && f["name"] != "firmware.px4"),
            "non-whitelisted extensions are not listed"
        );
        // app 目录 mtime 仍是秒（不是毫秒）
        assert_eq!(by_name("ap.bin")["mtime"], base_ms / 1000);
        assert_eq!(by_name("disguised.ulg")["mtime"], (base_ms + 5000) / 1000);
        for f in files {
            assert_eq!(
                f.as_object().unwrap().len(),
                4,
                "should be name/size/mtime/kind: {f}"
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn import_file_returns_sniffed_kind() {
        let dir = temp_dir("import-kind");
        std::fs::create_dir_all(&dir).unwrap();
        let state = LogState::new(dir.clone());

        let ulog = minimal_ulog();
        let ok = import_file(&state, "hidden-ulog.bin", &ulog).unwrap();
        assert_eq!(ok["ok"], true);
        assert_eq!(ok["name"], "hidden-ulog.bin");
        assert_eq!(ok["size"], ulog.len());
        assert_eq!(
            ok["kind"], "ulog",
            ".bin extension but ULog content -> ulog"
        );
        assert!(dir.join("hidden-ulog.bin").exists());

        let ok = import_file(&state, "hidden-df.ulg", &minimal_dataflash()).unwrap();
        assert_eq!(
            ok["kind"], "dataflash",
            ".ulg extension but DataFlash content -> dataflash"
        );
        let ok = import_file(&state, "junk.tlog", b"garbage").unwrap();
        assert_eq!(ok["kind"], "unknown");
        let ok = import_file(&state, "rec.mcap", &mcap_bytes()).unwrap();
        assert_eq!(ok["kind"], "mcap");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn qgc_list_and_open_classify_disguised_extensions_by_content_magic() {
        let log_dir = temp_dir("qgc-disguise-app");
        let qgc = temp_dir("qgc-disguise-qgc");
        std::fs::create_dir_all(&qgc).unwrap();
        let ulog = minimal_ulog();
        let df = minimal_dataflash();
        let tlog = tlog_bytes();
        write_mtime(&qgc.join("ulog-in-bin.bin"), &ulog, 1_700_000_003_000);
        write_mtime(&qgc.join("df-in-ulg.ulg"), &df, 1_700_000_002_000);
        write_mtime(&qgc.join("tlog-in-ulg.ulg"), &tlog, 1_700_000_001_000);
        write_mtime(&qgc.join("garbage.ulg"), b"not a log", 1_700_000_000_000);
        let state = LogState::with_qgc_dir(log_dir, qgc.clone());

        let out = list_qgc(&state);
        let entries = out["entries"].as_array().unwrap();
        let kind_of = |n: &str| {
            entries
                .iter()
                .find(|e| e["name"] == n)
                .unwrap_or_else(|| panic!("missing entry {n}"))["kind"]
                .as_str()
                .unwrap()
                .to_string()
        };
        assert_eq!(kind_of("ulog-in-bin.bin"), "ulog");
        assert_eq!(kind_of("df-in-ulg.ulg"), "dataflash");
        assert_eq!(kind_of("tlog-in-ulg.ulg"), "tlog");
        assert_eq!(kind_of("garbage.ulg"), "unknown");

        // 打开伪装扩展名：kind/autopilot 仍以内容魔数的解析结果为准（不是看后缀）
        let ulog_in_bin = open_qgc(&state, "ulog-in-bin.bin");
        assert_eq!(ulog_in_bin["type"], "log.opened", "{ulog_in_bin}");
        assert_eq!(ulog_in_bin["kind"], "ulog");
        assert_eq!(ulog_in_bin["autopilot"], "PX4");
        let df_in_ulg = open_qgc(&state, "df-in-ulg.ulg");
        assert_eq!(df_in_ulg["type"], "log.opened", "{df_in_ulg}");
        assert_eq!(df_in_ulg["kind"], "dataflash");
        assert_eq!(df_in_ulg["autopilot"], "ArduPilot");

        // 嗅探/打开全程只读：四个原文件字节不变
        assert_eq!(std::fs::read(qgc.join("ulog-in-bin.bin")).unwrap(), ulog);
        assert_eq!(std::fs::read(qgc.join("df-in-ulg.ulg")).unwrap(), df);
        assert_eq!(std::fs::read(qgc.join("tlog-in-ulg.ulg")).unwrap(), tlog);
        assert_eq!(
            std::fs::read(qgc.join("garbage.ulg")).unwrap(),
            b"not a log"
        );
        std::fs::remove_dir_all(&qgc).ok();
    }

    #[test]
    fn delete_qgc_files_removes_only_selected_qgc_dir_files() {
        let log_dir = temp_dir("del-qgc-app");
        let root = temp_dir("del-qgc-root");
        let qgc = root.join("Logs");
        std::fs::create_dir_all(&log_dir).unwrap();
        std::fs::create_dir_all(&qgc).unwrap();
        // app 目录同名文件不应被 QGC 删除波及
        std::fs::write(log_dir.join("qgc.ulg"), b"app copy").unwrap();
        std::fs::write(log_dir.join("app.bin"), b"app only").unwrap();
        std::fs::write(qgc.join("qgc.ulg"), minimal_ulog()).unwrap();
        std::fs::write(qgc.join("qgc.bin"), minimal_dataflash()).unwrap();
        std::fs::write(qgc.join("keep.ulg"), minimal_ulog()).unwrap();
        std::fs::write(qgc.join("keep.bin"), minimal_dataflash()).unwrap();
        std::fs::write(qgc.join("notes.txt"), b"x").unwrap();

        let state = LogState::with_qgc_dir(log_dir.clone(), qgc.clone());
        let out = delete_qgc_files(&state, &["qgc.ulg".to_string(), "qgc.bin".to_string()]);
        assert_eq!(out["type"], "log.deleted");
        assert_eq!(out["source"], "qgc");
        let removed: Vec<&str> = out["removed"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap())
            .collect();
        assert_eq!(removed, vec!["qgc.ulg", "qgc.bin"]);
        assert!(out["failed"].as_array().unwrap().is_empty(), "{out}");
        assert!(!qgc.join("qgc.ulg").exists());
        assert!(!qgc.join("qgc.bin").exists());
        // 未选中的 QGC 文件与整个 app 日志目录都原样保留
        assert!(qgc.join("keep.ulg").exists());
        assert!(qgc.join("keep.bin").exists());
        assert!(qgc.join("notes.txt").exists());
        assert!(
            log_dir.join("qgc.ulg").exists(),
            "must not delete a same-named file in the app directory"
        );
        assert!(log_dir.join("app.bin").exists());

        // 删除后列表随之更新
        let list = list_qgc(&state);
        let names: Vec<&str> = list["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap())
            .collect();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"keep.ulg") && names.contains(&"keep.bin"));
        std::fs::remove_dir_all(&root).ok();
        std::fs::remove_dir_all(&log_dir).ok();
    }

    #[test]
    fn delete_qgc_files_rejects_traversal_foreign_ext_and_non_regular() {
        let log_dir = temp_dir("del-qgc-deny-app");
        let root = temp_dir("del-qgc-deny-root");
        let qgc = root.join("Logs");
        std::fs::create_dir_all(&qgc).unwrap();
        let ulog = minimal_ulog();
        std::fs::write(qgc.join("keep.ulg"), &ulog).unwrap();
        std::fs::write(qgc.join("keep.bin"), minimal_dataflash()).unwrap();
        std::fs::write(qgc.join("notes.txt"), b"x").unwrap();
        std::fs::write(qgc.join("link.tlog"), tlog_bytes()).unwrap();
        std::fs::write(qgc.join("firmware.px4"), b"x").unwrap();
        std::fs::write(qgc.join("UPPER.ULG"), &ulog).unwrap();
        std::fs::create_dir_all(qgc.join("folder.ulg")).unwrap();
        std::fs::write(root.join("secret.ulg"), &ulog).unwrap();
        let state = LogState::with_qgc_dir(log_dir, qgc.clone());

        let bad_names: Vec<String> = [
            "../secret.ulg",
            "..\\secret.ulg",
            "sub/keep.ulg",
            "sub\\keep.ulg",
            "C:\\keep.ulg",
            "/etc/passwd.ulg",
            "a..b.ulg",
            ".",
            "..",
            "",
            " keep.ulg",
            "notes.txt",
            "link.tlog",
            "firmware.px4",
            "UPPER.ULG",
            "keep.ulg.bak",
            ".ulg",
            "missing.ulg",
            "folder.ulg",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let out = delete_qgc_files(&state, &bad_names);
        assert_eq!(out["type"], "log.deleted");
        assert_eq!(out["source"], "qgc");
        assert!(
            out["removed"].as_array().unwrap().is_empty(),
            "none of the rejected entries may be deleted: {out}"
        );
        assert_eq!(
            out["failed"].as_array().unwrap().len(),
            bad_names.len(),
            "every rejected entry needs a reason"
        );
        let reason_of = |n: &str| -> String {
            out["failed"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["name"] == n)
                .map(|f| f["reason"].as_str().unwrap_or("").to_string())
                .unwrap_or_default()
        };
        for n in [
            "../secret.ulg",
            "..\\secret.ulg",
            "sub/keep.ulg",
            "sub\\keep.ulg",
            "C:\\keep.ulg",
            "/etc/passwd.ulg",
            "a..b.ulg",
            ".",
            "..",
            "",
            " keep.ulg",
        ] {
            let r = reason_of(n);
            let allowed = [
                i18n::tr!("be.srv_ws.log_ws.qgc_plain_name_only"),
                i18n::tr!("be.srv_ws.common.bad_filename"),
                i18n::tr!("be.srv_ws.log_ws.qgc_path_escape"),
            ];
            assert!(allowed.iter().any(|m| r.contains(m.as_str())), "{n}: {r}");
        }
        for n in [
            "notes.txt",
            "link.tlog",
            "firmware.px4",
            "UPPER.ULG",
            "keep.ulg.bak",
            ".ulg",
        ] {
            let r = reason_of(n);
            let ext = std::path::Path::new(n)
                .extension()
                .and_then(|x| x.to_str())
                .unwrap_or("");
            let expected = i18n::tr!("be.srv_ws.log_ws.qgc_delete_ext_not_allowed", "ext" => ext);
            assert_eq!(r, expected, "{n}: {r}");
        }
        for n in ["missing.ulg", "folder.ulg"] {
            let r = reason_of(n);
            let missing = i18n::tr!("be.srv_ws.log_ws.qgc_file_missing");
            let not_regular = i18n::tr!("be.srv_ws.common.not_regular_file");
            assert!(r == missing || r == not_regular, "{n}: {r}");
        }

        // 原文件一个不少；越界目标还在
        for n in [
            "keep.ulg",
            "keep.bin",
            "notes.txt",
            "link.tlog",
            "firmware.px4",
            "UPPER.ULG",
        ] {
            assert!(qgc.join(n).exists(), "{n} must not be deleted");
        }
        assert!(qgc.join("folder.ulg").is_dir());
        assert!(root.join("secret.ulg").exists());
        assert_eq!(std::fs::read(qgc.join("keep.ulg")).unwrap(), ulog);

        // QGC 目录本身不存在：不 panic、不创建，逐条给失败原因。
        let absent = temp_dir("del-qgc-absent");
        let state2 = LogState::with_qgc_dir(temp_dir("del-qgc-absent-app"), absent.clone());
        let out = delete_qgc_files(&state2, &["keep.ulg".to_string()]);
        assert_eq!(out["source"], "qgc");
        assert!(out["removed"].as_array().unwrap().is_empty());
        assert_eq!(out["failed"].as_array().unwrap().len(), 1);
        assert!(!absent.exists(), "a missing directory must not be created");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn delete_qgc_files_refuses_currently_open_file_until_closed() {
        let log_dir = temp_dir("del-qgc-open-app");
        let qgc = temp_dir("del-qgc-open-qgc");
        std::fs::create_dir_all(&qgc).unwrap();
        let ulog = minimal_ulog();
        std::fs::write(qgc.join("flight.ulg"), &ulog).unwrap();
        std::fs::write(qgc.join("other.bin"), minimal_dataflash()).unwrap();
        let state = LogState::with_qgc_dir(log_dir, qgc.clone());

        let opened = open_qgc(&state, "flight.ulg");
        assert_eq!(opened["type"], "log.opened", "{opened}");
        // 只读打开不改原文件（删除前先确认字节不变）
        assert_eq!(std::fs::read(qgc.join("flight.ulg")).unwrap(), ulog);

        let out = delete_qgc_files(&state, &["flight.ulg".to_string(), "other.bin".to_string()]);
        assert_eq!(out["type"], "log.deleted");
        assert_eq!(out["source"], "qgc");
        let removed: Vec<&str> = out["removed"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap())
            .collect();
        assert_eq!(
            removed,
            vec!["other.bin"],
            "another file that is not open is deleted as usual"
        );
        let failed = out["failed"].as_array().unwrap();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0]["name"], "flight.ulg");
        assert_eq!(
            failed[0]["reason"],
            i18n::tr!("be.srv_ws.log_ws.file_being_parsed_delete")
        );
        assert_eq!(
            std::fs::read(qgc.join("flight.ulg")).unwrap(),
            ulog,
            "the currently open file must be kept with unchanged content"
        );
        assert!(
            state.snapshot().is_some(),
            "a refused delete must not close current"
        );

        // 关闭后即可删除
        let closed = close(&state);
        assert_eq!(closed["type"], "log.closed");
        let out = delete_qgc_files(&state, &["flight.ulg".to_string()]);
        assert_eq!(out["source"], "qgc");
        let removed: Vec<&str> = out["removed"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap())
            .collect();
        assert_eq!(removed, vec!["flight.ulg"]);
        assert!(out["failed"].as_array().unwrap().is_empty(), "{out}");
        assert!(!qgc.join("flight.ulg").exists());
        std::fs::remove_dir_all(&qgc).ok();
    }

    /// 真机自检：本机若存在 QGC Logs（或设置了 RGCS_QGC_LOG_DIR），只读列出并打开最新一条；
    /// 若目录里有 `.bin`（ArduPilot DataFlash），再只读打开最新一条 `.bin` 验证自动识别。
    /// 目录不存在时直接跳过（CI / 干净环境不失败）。只读，不复制/不修改任何文件。
    #[test]
    fn qgc_real_directory_lists_and_opens_newest_readonly_if_present() {
        let dir = resolve_qgc_dir();
        if !dir.is_dir() {
            return;
        }
        let log_dir = temp_dir("qgc-real-base");
        let state = LogState::with_qgc_dir(log_dir, dir.clone());
        let out = list_qgc(&state);
        assert_eq!(out["type"], "log.qgc.list");
        assert_eq!(out["available"], true);
        let entries = out["entries"].as_array().unwrap();
        assert!(entries.len() <= 500);
        for e in entries {
            let name = e["name"].as_str().unwrap();
            assert!(
                name.ends_with(".ulg") || name.ends_with(".bin"),
                "only .ulg/.bin are listed: {name}"
            );
            assert!(
                e["mtime"].as_u64().unwrap() > 0,
                "mtime should be a millisecond timestamp: {name}"
            );
            let kind = e["kind"].as_str().unwrap_or("");
            assert!(
                matches!(kind, "ulog" | "dataflash" | "tlog" | "mcap" | "unknown"),
                "kind must be one of the sniff results: {name} -> {kind:?}"
            );
        }
        // 列表条数应与目录里实际的小写 .ulg/.bin 普通文件数一致（≤500）。
        // 本机 QGC Logs 目前为 49 .ulg + 2 .bin = 51，另有的 .px4 固件不列。
        let actual = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.metadata().is_ok_and(|m| m.is_file()))
            .filter(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                n.ends_with(".ulg") || n.ends_with(".bin")
            })
            .count();
        assert_eq!(
            entries.len(),
            actual.min(500),
            "should list every .ulg/.bin regular file in the directory (capped at 500)"
        );
        if let Some(first) = entries.first() {
            let name = first["name"].as_str().unwrap().to_string();
            let path = dir.join(&name);
            let before = std::fs::read(&path).unwrap();
            let opened = open_qgc(&state, &name);
            assert_eq!(opened["type"], "log.opened", "{name}: {opened}");
            assert_eq!(opened["source"], "qgc");
            if let Some(k) = first["kind"].as_str()
                && k != "unknown"
            {
                assert_eq!(
                    opened["kind"], k,
                    "log.opened.kind must match the list sniff: {name}"
                );
            }
            // 扩展名只决定 UI 徽标；真实类型与飞控族以解析结果为准。
            if name.ends_with(".bin") {
                assert_eq!(opened["kind"], "dataflash", "{name}");
                assert_eq!(opened["autopilot"], "ArduPilot", "{name}");
            } else {
                assert_eq!(opened["kind"], "ulog", "{name}");
                assert_eq!(opened["autopilot"], "PX4", "{name}");
            }
            assert_eq!(state.snapshot().unwrap().1, name);
            assert_eq!(
                std::fs::read(&path).unwrap(),
                before,
                "read-only: the original file bytes must not change"
            );
        }
        // 目录里有 .bin 时：只读打开最新一条，验证 DataFlash / ArduPilot 自动识别与只读。
        if let Some(bin) = entries
            .iter()
            .find(|e| e["name"].as_str().is_some_and(|n| n.ends_with(".bin")))
        {
            let name = bin["name"].as_str().unwrap().to_string();
            let path = dir.join(&name);
            let before = std::fs::read(&path).unwrap();
            let opened = open_qgc(&state, &name);
            assert_eq!(opened["type"], "log.opened", "{name}: {opened}");
            assert_eq!(opened["source"], "qgc");
            assert_eq!(opened["kind"], "dataflash", "{name}");
            assert_eq!(opened["autopilot"], "ArduPilot", "{name}");
            assert_eq!(
                bin["kind"], "dataflash",
                "list sniff should classify .bin as DataFlash: {name}"
            );
            assert!(opened["records"].as_u64().unwrap() > 0, "{name}");
            assert_eq!(state.snapshot().unwrap().1, name);
            assert_eq!(
                std::fs::read(&path).unwrap(),
                before,
                "read-only: the original file bytes must not change"
            );
        }
    }

    // -----------------------------------------------------------------------
    // log.series / log.measure / log.track / log.params：薄包装的帧形状
    //   算法与边界在 logparse::view 的单测；这里只锁 JSON 字段名、空结果 note 与错误文案。
    // -----------------------------------------------------------------------

    use serde_json::{Value, json};

    fn view_format(
        type_id: u16,
        name: &str,
        fields: &[(&str, logparse::FieldKind)],
    ) -> logparse::Format {
        let mut offset = 0u16;
        let mut layouts = Vec::new();
        for (field_name, kind) in fields {
            layouts.push(logparse::FieldLayout {
                name: (*field_name).to_string(),
                kind: *kind,
                offset,
            });
            offset += kind.size();
        }
        logparse::Format {
            type_id,
            length: offset,
            name: name.to_string(),
            format: String::new(),
            columns: fields.iter().map(|(n, _)| (*n).to_string()).collect(),
            fields: layouts,
            computed_length: offset,
            unsupported: None,
            time_field: None,
            time_scale: 1,
        }
    }

    fn view_loaded(lf: logparse::LogFile, name: &str) -> LogState {
        let state = LogState::with_qgc_dir(temp_dir("view-log"), temp_dir("view-qgc"));
        *state.current.lock().expect("current lock") = Some(Loaded {
            log: Arc::new(lf),
            name: name.to_string(),
        });
        state
    }

    /// 合成 DataFlash 日志：两个 GPS 点（t=1s/2s）+ 参数历史（A 变化、B 不变）。
    fn view_dataflash_log() -> logparse::LogFile {
        use logparse::FieldKind::{F32, LatLon1e7};
        let mut lf = logparse::LogFile::with_kind(logparse::FileKind::DataFlash);
        lf.upsert_format(view_format(
            1,
            "GPS",
            &[("Lat", LatLon1e7), ("Lng", LatLon1e7), ("Alt", F32)],
        ));
        for (t, lat, lon, alt) in [
            (1_000_000u64, 473_977_419i32, 85_455_939i32, 488.0f32),
            (2_000_000, 473_980_000, 85_460_000, 490.0),
        ] {
            let mut rec = Vec::new();
            rec.extend_from_slice(&lat.to_le_bytes());
            rec.extend_from_slice(&lon.to_le_bytes());
            rec.extend_from_slice(&alt.to_le_bytes());
            lf.push_record(1, t, &rec);
        }
        lf.param_history = vec![
            logparse::ParamSample {
                time_us: 1_200_000,
                name: "A".into(),
                value: 1.0,
            },
            logparse::ParamSample {
                time_us: 1_500_000,
                name: "B".into(),
                value: 5.0,
            },
            logparse::ParamSample {
                time_us: 2_200_000,
                name: "A".into(),
                value: 2.0,
            },
        ];
        lf
    }

    fn assert_close(actual: &Value, want: f64) {
        let got = actual
            .as_f64()
            .unwrap_or_else(|| panic!("not a number: {actual}"));
        assert!((got - want).abs() < 1e-9, "{got} should be about {want}");
    }

    #[test]
    fn view_wrappers_without_open_log_report_not_found() {
        let state = LogState::with_qgc_dir(temp_dir("view-none"), temp_dir("view-none-qgc"));
        for out in [
            series_window(&state, "GPS", &["Alt".to_string()], 2000, None),
            track(&state, 2000, None),
            params(&state),
        ] {
            assert_eq!(out["type"], "log.error");
            assert_eq!(out["code"], "not_found");
            assert_eq!(out["message"], i18n::tr!("be.srv_ws.common.not_opened_log"));
        }
        let out = measure(
            &state,
            &json!({"req_id": 1, "t0": 0, "t1": 1, "fields": []}),
        );
        assert_eq!(out["type"], "log.measure.data");
        assert_eq!(
            out["error"],
            i18n::tr!("be.srv_ws.log_ws.measure_incomplete")
        );
    }

    #[test]
    fn view_series_frame_keeps_contract() {
        let state = view_loaded(view_dataflash_log(), "flight.bin");
        let fields = ["Lat".to_string(), "Nope".to_string()];
        let out = series_window(&state, "GPS", &fields, 2000, None);
        assert_eq!(out["type"], "log.series.data");
        assert_eq!(out["msg"], "GPS");
        assert_eq!(out["downsampled"], false);
        assert_eq!(out["total"], 2);
        assert!(out["t0"].is_null() && out["t1"].is_null());
        let series = out["series"].as_array().unwrap();
        assert_eq!(series.len(), 1, "nonexistent fields are skipped");
        assert_eq!(series[0]["field"], "Lat");
        let pts = series[0]["points"].as_array().unwrap();
        assert_eq!(pts.len(), 2);
        assert_eq!(pts[0][0], 1_000_000u64);
        assert_close(&pts[0][1], 47.397_741_9);

        let win = series_window(
            &state,
            "GPS",
            &["Alt".to_string()],
            2000,
            Some((1_000_000, 2_000_000)),
        );
        assert_eq!(win["t0"], 1_000_000u64);
        assert_eq!(win["t1"], 2_000_000u64);
        assert_eq!(win["series"][0]["points"].as_array().unwrap().len(), 2);

        let missing = series_window(&state, "NOPE", &["Alt".to_string()], 2000, None);
        assert_eq!(missing["type"], "log.error");
        assert_eq!(missing["code"], "not_found");
        assert_eq!(
            missing["message"],
            i18n::tr!("be.fw_log.view.no_message", "msg" => "NOPE")
        );
    }

    #[test]
    fn view_measure_frame_keeps_contract() {
        let state = view_loaded(view_dataflash_log(), "flight.bin");
        let req = json!({
            "req_id": 7, "path": "flight.bin", "t0": 1_000_000u64, "t1": 2_000_000u64,
            "fields": [{"msg": "GPS", "field": "Alt"}, {"msg": "GPS", "field": "Nope"}]
        });
        let out = measure(&state, &req);
        assert_eq!(out["type"], "log.measure.data");
        assert_eq!(out["req_id"], 7);
        let rows = out["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["msg"], "GPS");
        assert_eq!(rows[0]["stats"]["count"], 2);
        assert_close(&rows[0]["stats"]["min"], 488.0);
        assert_close(&rows[0]["stats"]["max"], 490.0);
        assert_close(&rows[0]["stats"]["mean"], 489.0);
        assert_eq!(rows[1]["stats"], Value::Null);
        assert!(out.get("error").is_none());

        let wrong_path = json!({
            "req_id": 1, "path": "other.bin", "t0": 1_000_000u64, "t1": 2_000_000u64,
            "fields": [{"msg": "GPS", "field": "Alt"}]
        });
        let out = measure(&state, &wrong_path);
        assert_eq!(
            out["error"],
            i18n::tr!("be.srv_ws.log_ws.measure_range_invalid")
        );
        assert!(out["rows"].as_array().unwrap().is_empty());

        let bad_field = json!({
            "req_id": 2, "path": "flight.bin", "t0": 1_000_000u64, "t1": 2_000_000u64,
            "fields": [{"msg": "GPS"}]
        });
        let out = measure(&state, &bad_field);
        assert_eq!(
            out["error"],
            i18n::tr!("be.srv_ws.log_ws.measure_field_invalid")
        );

        let incomplete = json!({"req_id": 3, "path": "flight.bin", "t0": 1, "t1": 2});
        let out = measure(&state, &incomplete);
        assert_eq!(
            out["error"],
            i18n::tr!("be.srv_ws.log_ws.measure_incomplete")
        );
    }

    #[test]
    fn view_track_frame_keeps_contract() {
        let state = view_loaded(view_dataflash_log(), "flight.bin");
        let out = track(&state, 2000, None);
        assert_eq!(out["type"], "log.track");
        assert_eq!(out["total"], 2);
        assert_eq!(out["downsampled"], false);
        assert!(out.get("note").is_none(), "no note when there is data");
        assert!(out["t0"].is_null() && out["t1"].is_null());
        let pts = out["points"].as_array().unwrap();
        assert_eq!(pts.len(), 2);
        assert_close(&pts[0][0], 47.397_741_9);
        assert_close(&pts[0][2], 488.0);
        assert_close(&pts[0][3], 1.0);

        let win = track(&state, 2000, Some((1_000_000, 2_000_000)));
        assert_eq!(win["t0"], 1_000_000u64);
        assert_eq!(win["t1"], 2_000_000u64);
        assert_eq!(win["total"], 2);

        // 全是 (0,0)：note 语义与"没有定位数据"不同，且空结果不带 t0/t1。
        let mut zero = logparse::LogFile::with_kind(logparse::FileKind::Ulog);
        zero.upsert_format(view_format(
            3,
            "vehicle_global_position",
            &[
                ("lat", logparse::FieldKind::F64),
                ("lon", logparse::FieldKind::F64),
                ("alt", logparse::FieldKind::F64),
            ],
        ));
        let mut rec = Vec::new();
        for v in [0.0f64, 0.0, 0.0] {
            rec.extend_from_slice(&v.to_le_bytes());
        }
        zero.push_record(3, 1_000_000, &rec);
        let zero_state = view_loaded(zero, "zero.ulg");
        let out = track(&zero_state, 2000, None);
        assert_eq!(out["total"], 0);
        assert_eq!(out["points"].as_array().unwrap().len(), 0);
        assert_eq!(
            out["note"],
            i18n::tr!("be.fw_log.view.track_zero_only_note")
        );
        assert!(out.get("t0").is_none() && out.get("t1").is_none());

        let empty = view_loaded(
            logparse::LogFile::with_kind(logparse::FileKind::Ulog),
            "empty.ulg",
        );
        let out = track(&empty, 2000, None);
        assert_eq!(
            out["note"],
            i18n::tr!("be.fw_log.view.track_no_position_note")
        );
    }

    #[test]
    fn view_params_frame_keeps_contract() {
        let state = view_loaded(view_dataflash_log(), "flight.bin");
        let out = params(&state);
        assert_eq!(out["type"], "log.params.data");
        assert_eq!(out["total"], 2);
        assert_eq!(out["changed"], 1);
        assert_eq!(out["note"], "");
        let ps = out["params"].as_array().unwrap();
        assert_eq!(ps.len(), 2);
        assert_eq!(ps[0]["name"], "A");
        assert_eq!(ps[0]["changed"], true);
        let a = ps[0]["points"].as_array().unwrap();
        assert_eq!(a.len(), 2);
        assert_close(&a[0][0], 0.2);
        assert_close(&a[0][1], 1.0);
        assert_close(&a[1][0], 1.2);
        assert_close(&a[1][1], 2.0);
        assert_eq!(ps[1]["name"], "B");
        assert_eq!(ps[1]["changed"], false);
        let b = ps[1]["points"].as_array().unwrap();
        assert_eq!(b.len(), 1);
        assert_close(&b[0][0], 0.5);
        assert_close(&b[0][1], 5.0);

        let empty = view_loaded(
            logparse::LogFile::with_kind(logparse::FileKind::Ulog),
            "empty.ulg",
        );
        let out = params(&empty);
        assert_eq!(out["total"], 0);
        assert_eq!(out["changed"], 0);
        assert_eq!(out["params"].as_array().unwrap().len(), 0);
        assert_eq!(out["note"], i18n::tr!("be.fw_log.view.params_empty_ulog"));
    }
}
