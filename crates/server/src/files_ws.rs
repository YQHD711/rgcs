//! 应用数据目录文件管理（proto/files.md）。
//!
//! 文件管理面板与统一导出都走这里。三条硬约束：
//!
//! 1. **只认白名单根目录**：日志 / 固件缓存 / 导出文件 / 瓦片缓存。客户端只能传 `root` 的 id
//!    与文件名，绝不能传路径；文件名统一 `sanitize_name` 之后再进 `canonicalize` 比对父目录，
//!    防止 `..`、绝对路径与符号链接逃逸。
//! 2. **当前打开的日志不可删/改/清**：删除与清理会拿 `LogState` 里正在解析的文件名做比对，
//!    避免解析到一半文件被抽走。
//! 3. **阻塞 I/O 由调用方放 `spawn_blocking`**：WS 分发循环与 HTTP handler 都在 async runtime 上，
//!    直接 `fs::remove_file`/`fs::read_dir` 会卡住同一 runtime 上的遥测推送。

use std::fs;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

pub const ROOT_LOGS: &str = "logs";
pub const ROOT_FIRMWARE: &str = "firmware";
pub const ROOT_EXPORTS: &str = "exports";
pub const ROOT_TILES: &str = "tiles";

/// 单个文件根一次 `files.list` 最多返回多少条（按 mtime 降序取最新的）。
const MAX_ENTRIES: usize = 2000;
/// 通过 HTTP 上传的硬上限（与 /logs/import 一致，路由层再用 DefaultBodyLimit 兜一次）。
pub const MAX_UPLOAD_BYTES: usize = 512 * 1024 * 1024;
static UPLOAD_SEQ: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, PartialEq, Eq)]
enum RootKind {
    /// 逐文件列出、可下载/删除/重命名/导入/清理
    Files,
    /// 只汇总数量与体积、支持整体清理（瓦片缓存动辄上万文件，逐条列出没有意义）
    Aggregate,
}

#[derive(Clone)]
struct Root {
    id: &'static str,
    label: String,
    path: PathBuf,
    kind: RootKind,
}

/// 文件管理根目录集合（启动时按 data_dir 装配，不随请求变化）。
#[derive(Clone)]
pub struct FileStore {
    roots: Vec<Root>,
}

fn ext_of(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// 文件名消毒：剥掉路径前缀后只保留最后一段，并拒绝一切可能穿越目录/Windows 非法字符。
pub fn sanitize_name(raw: &str) -> Result<String, (u16, String)> {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("").trim();
    if base.is_empty() || base == "." || base == ".." || base.contains("..") {
        return Err((400, i18n::tr!("be.srv_ws.common.bad_filename")));
    }
    if base.chars().count() > 200 {
        return Err((400, i18n::tr!("be.srv_ws.common.bad_filename_too_long")));
    }
    if base.ends_with('.') || base.ends_with(' ') {
        return Err((400, i18n::tr!("be.srv_ws.common.bad_filename_trailing")));
    }
    if base.chars().any(|c| {
        c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
    }) {
        return Err((400, i18n::tr!("be.srv_ws.common.bad_filename_chars")));
    }
    Ok(base.to_string())
}

/// 与 log_ws::same_open_file 同一口径：取最后一段后按 ASCII 大小写不敏感比较。
fn same_open_file(open_rel: &str, disk_name: &str) -> bool {
    let base = open_rel.rsplit(['/', '\\']).next().unwrap_or(open_rel);
    !base.is_empty() && base.eq_ignore_ascii_case(disk_name)
}

fn mtime_ms(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn mtime_system(meta: &fs::Metadata) -> Option<SystemTime> {
    meta.modified().ok()
}

fn read_dir_totals(dir: &Path, count: &mut u64, bytes: &mut u64) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for ent in rd.flatten() {
        let p = ent.path();
        let Ok(md) = ent.metadata() else { continue };
        if md.is_dir() {
            read_dir_totals(&p, count, bytes);
        } else if md.is_file() {
            *count += 1;
            *bytes += md.len();
        }
    }
}

impl FileStore {
    /// 装配白名单根。`firmware` / `exports` / `tiles` 为 None 时对应根不出现（例如 core 档没传 data_dir）。
    pub fn new(
        logs: PathBuf,
        firmware: Option<PathBuf>,
        exports: Option<PathBuf>,
        tiles: Option<PathBuf>,
    ) -> Self {
        let mut roots = vec![Root {
            id: ROOT_LOGS,
            label: i18n::tr!("be.srv_ws.files_ws.root_logs"),
            path: logs,
            kind: RootKind::Files,
        }];
        if let Some(path) = firmware {
            roots.push(Root {
                id: ROOT_FIRMWARE,
                label: i18n::tr!("be.srv_ws.files_ws.root_firmware"),
                path,
                kind: RootKind::Files,
            });
        }
        if let Some(path) = exports {
            roots.push(Root {
                id: ROOT_EXPORTS,
                label: i18n::tr!("be.srv_ws.files_ws.root_exports"),
                path,
                kind: RootKind::Files,
            });
        }
        if let Some(path) = tiles {
            roots.push(Root {
                id: ROOT_TILES,
                label: i18n::tr!("be.srv_ws.files_ws.root_tiles"),
                path,
                kind: RootKind::Aggregate,
            });
        }
        Self { roots }
    }

    fn root(&self, id: &str) -> Result<&Root, (u16, String)> {
        self.roots.iter().find(|r| r.id == id).ok_or_else(|| {
            (
                404,
                i18n::tr!("be.srv_ws.files_ws.unknown_root", "id" => id),
            )
        })
    }

    pub fn root_path(&self, id: &str) -> Option<&Path> {
        self.roots
            .iter()
            .find(|r| r.id == id)
            .map(|r| r.path.as_path())
    }

    /// 列出全部根与文件（`open_log` 为当前正在解析的日志名，用于标记与保护）。
    pub fn list(&self, open_log: Option<&str>) -> Value {
        let mut roots = Vec::with_capacity(self.roots.len());
        for r in &self.roots {
            let exists = r.path.is_dir();
            let mut count = 0u64;
            let mut bytes = 0u64;
            let mut entries: Vec<Value> = Vec::new();
            match r.kind {
                RootKind::Aggregate => {
                    if exists {
                        read_dir_totals(&r.path, &mut count, &mut bytes);
                    }
                }
                RootKind::Files => {
                    if exists && let Ok(rd) = fs::read_dir(&r.path) {
                        let mut rows: Vec<(i64, String, u64, bool)> = Vec::new();
                        for ent in rd.flatten() {
                            let Ok(md) = ent.metadata() else { continue };
                            if !md.is_file() {
                                continue;
                            }
                            let name = ent.file_name().to_string_lossy().to_string();
                            let is_open = r.id == ROOT_LOGS
                                && open_log.is_some_and(|o| same_open_file(o, &name));
                            rows.push((mtime_ms(&md), name, md.len(), is_open));
                        }
                        rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                        count = rows.len() as u64;
                        bytes = rows.iter().map(|x| x.2).sum();
                        for (mtime, name, size, is_open) in rows.into_iter().take(MAX_ENTRIES) {
                            let ext = ext_of(&name);
                            entries.push(json!({
                                "name": name,
                                "size": size,
                                "mtime": mtime,
                                "ext": ext,
                                "open": is_open,
                            }));
                        }
                    }
                }
            }
            roots.push(json!({
                "id": r.id,
                "label": r.label,
                "path": r.path.display().to_string(),
                "exists": exists,
                "writable": r.kind == RootKind::Files,
                "aggregate": r.kind == RootKind::Aggregate,
                "count": count,
                "bytes": bytes,
                "entries": entries,
            }));
        }
        json!({ "type": "files.list", "roots": roots })
    }

    /// 删除文件根下的一批文件（部分失败不整体失败）。
    pub fn delete(&self, root_id: &str, names: &[String], open_log: Option<&str>) -> Value {
        let mut removed: Vec<String> = Vec::new();
        let mut failed: Vec<Value> = Vec::new();
        let mut freed: u64 = 0;
        let root = match self.root(root_id) {
            Ok(r) if r.kind == RootKind::Files => r,
            Ok(_) => {
                return json!({
                    "type": "files.error",
                    "code": "bad_request",
                    "message": i18n::tr!("be.srv_ws.files_ws.delete_not_supported"),
                });
            }
            Err((_, msg)) => {
                return json!({ "type": "files.error", "code": "bad_request", "message": msg });
            }
        };
        for raw in names {
            match self.delete_one(root, raw, open_log) {
                Ok(n) => {
                    freed += n;
                    removed.push(sanitize_name(raw).unwrap_or_else(|_| raw.clone()));
                }
                Err(reason) => failed.push(json!({
                    "name": sanitize_name(raw).unwrap_or_else(|_| raw.clone()),
                    "reason": reason,
                })),
            }
        }
        json!({
            "type": "files.deleted",
            "root": root.id,
            "removed": removed,
            "failed": failed,
            "freed": freed,
        })
    }

    fn delete_one(&self, root: &Root, raw: &str, open_log: Option<&str>) -> Result<u64, String> {
        let base = sanitize_name(raw).map_err(|(_, m)| m)?;
        if root.id == ROOT_LOGS && open_log.is_some_and(|o| same_open_file(o, &base)) {
            return Err(i18n::tr!("be.srv_ws.files_ws.open_log_delete"));
        }
        let path = resolve_file_in(&root.path, &base).map_err(|(_, m)| m)?;
        let size = fs::symlink_metadata(&path).map(|m| m.len()).unwrap_or(0);
        fs::remove_file(&path)
            .map_err(|e| i18n::tr!("be.srv_ws.common.delete_failed", "e" => e))?;
        Ok(size)
    }

    /// 清理旧文件。文件根要求 `days >= 1`；聚合根（瓦片缓存）允许 `days == 0` 表示清空全部。
    pub fn clean(
        &self,
        root_id: &str,
        days: u32,
        open_log: Option<&str>,
    ) -> Result<Value, (u16, String)> {
        let root = self.root(root_id)?;
        match root.kind {
            RootKind::Files => {
                if days == 0 || days > 3650 {
                    return Err((400, i18n::tr!("be.srv_ws.files_ws.keep_days_min")));
                }
            }
            RootKind::Aggregate => {
                if days > 3650 {
                    return Err((400, i18n::tr!("be.srv_ws.files_ws.keep_days_zero")));
                }
            }
        }
        if !root.path.is_dir() {
            return Ok(json!({
                "type": "files.cleaned",
                "root": root.id,
                "days": days,
                "removed": 0,
                "freed": 0,
                "failed": [],
            }));
        }
        let cutoff = if days == 0 {
            None
        } else {
            Some(SystemTime::now() - std::time::Duration::from_secs(u64::from(days) * 86_400))
        };
        let mut removed = 0u64;
        let mut freed = 0u64;
        let mut failed: Vec<Value> = Vec::new();
        match root.kind {
            RootKind::Files => {
                if let Ok(rd) = fs::read_dir(&root.path) {
                    for ent in rd.flatten() {
                        let Ok(md) = ent.metadata() else { continue };
                        if !md.is_file() {
                            continue;
                        }
                        let name = ent.file_name().to_string_lossy().to_string();
                        if root.id == ROOT_LOGS
                            && open_log.is_some_and(|o| same_open_file(o, &name))
                        {
                            continue;
                        }
                        if let Some(c) = cutoff {
                            let Some(m) = mtime_system(&md) else { continue };
                            if m >= c {
                                continue;
                            }
                        }
                        match fs::remove_file(ent.path()) {
                            Ok(()) => {
                                removed += 1;
                                freed += md.len();
                            }
                            Err(e) => failed.push(json!({"name": name, "reason": e.to_string()})),
                        }
                    }
                }
            }
            RootKind::Aggregate => {
                clean_recursive(
                    &root.path,
                    root.path.as_path(),
                    cutoff,
                    &mut removed,
                    &mut freed,
                    &mut failed,
                );
            }
        }
        Ok(json!({
            "type": "files.cleaned",
            "root": root.id,
            "days": days,
            "removed": removed,
            "freed": freed,
            "failed": failed,
        }))
    }

    /// 同一文件根内重命名（扩展名必须保持不变，避免日志分类被改名带偏）。
    pub fn rename(
        &self,
        root_id: &str,
        from: &str,
        to: &str,
        open_log: Option<&str>,
    ) -> Result<Value, (u16, String)> {
        let root = self.root(root_id)?;
        if root.kind != RootKind::Files {
            return Err((400, i18n::tr!("be.srv_ws.files_ws.rename_not_supported")));
        }
        let old = sanitize_name(from)?;
        let new = sanitize_name(to)?;
        if ext_of(&old) != ext_of(&new) {
            return Err((400, i18n::tr!("be.srv_ws.files_ws.rename_ext_fixed")));
        }
        if root.id == ROOT_LOGS && open_log.is_some_and(|o| same_open_file(o, &old)) {
            return Err((409, i18n::tr!("be.srv_ws.files_ws.open_log_rename")));
        }
        let src = resolve_file_in(&root.path, &old)?;
        let dst = src.with_file_name(&new);
        if dst.exists() {
            return Err((
                409,
                i18n::tr!("be.srv_ws.files_ws.target_exists", "new" => new),
            ));
        }
        fs::rename(&src, &dst)
            .map_err(|e| (500, i18n::tr!("be.srv_ws.files_ws.rename_failed", "e" => e)))?;
        Ok(json!({
            "type": "files.renamed",
            "root": root.id,
            "from": old,
            "to": new,
        }))
    }

    /// 写入一个上传文件（原始字节 → 临时文件 → 原子改名）。
    pub fn write_upload(
        &self,
        root_id: &str,
        name: &str,
        body: &[u8],
    ) -> Result<Value, (u16, String)> {
        let root = self.root(root_id)?;
        if root.kind != RootKind::Files {
            return Err((400, i18n::tr!("be.srv_ws.files_ws.upload_not_supported")));
        }
        if body.is_empty() {
            return Err((400, i18n::tr!("be.srv_ws.common.empty_body")));
        }
        if body.len() > MAX_UPLOAD_BYTES {
            return Err((
                413,
                i18n::tr!("be.srv_ws.common.too_large", "size" => body.len()),
            ));
        }
        let base = sanitize_name(name)?;
        let ext = ext_of(&base);
        let allowed: &[&str] = match root.id {
            ROOT_LOGS => &["bin", "ulg", "tlog", "mcap"],
            ROOT_FIRMWARE => &["apj", "px4", "bin", "fw"],
            _ => &[],
        };
        if !allowed.is_empty() && !allowed.contains(&ext.as_str()) {
            return Err((
                400,
                i18n::tr!(
                    "be.srv_ws.files_ws.unsupported_ext",
                    "ext" => ext,
                    "allowed" => allowed.join(" / ")
                ),
            ));
        }
        fs::create_dir_all(&root.path)
            .map_err(|e| (500, i18n::tr!("be.srv_ws.files_ws.mkdir_failed", "e" => e)))?;
        let target = root.path.join(&base);
        let (part, mut file) = (0..100)
            .find_map(|_| {
                let seq = UPLOAD_SEQ.fetch_add(1, Ordering::Relaxed);
                let part = root
                    .path
                    .join(format!(".rgcs-upload-{}-{seq}.part", std::process::id()));
                match OpenOptions::new().write(true).create_new(true).open(&part) {
                    Ok(file) => Some(Ok((part, file))),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => None,
                    Err(e) => Some(Err(e)),
                }
            })
            .unwrap_or_else(|| {
                Err(std::io::Error::other(i18n::tr!(
                    "be.srv_ws.files_ws.unique_temp_failed"
                )))
            })
            .map_err(|e| {
                (
                    500,
                    i18n::tr!("be.srv_ws.files_ws.temp_file_failed", "e" => e),
                )
            })?;
        let write_result = file.write_all(body).and_then(|()| file.sync_all());
        drop(file);
        if let Err(e) = write_result {
            let _ = fs::remove_file(&part);
            return Err((500, i18n::tr!("be.srv_ws.common.write_failed", "e" => e)));
        }
        // hard_link 创建目标名时保证目标不存在；与先检查再 rename 相比没有覆盖竞态。
        let save_result = fs::hard_link(&part, &target);
        let _ = fs::remove_file(&part);
        if let Err(e) = save_result {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                return Err((
                    409,
                    i18n::tr!("be.srv_ws.files_ws.file_exists", "base" => base),
                ));
            }
            return Err((500, i18n::tr!("be.srv_ws.files_ws.save_failed", "e" => e)));
        }
        Ok(json!({
            "ok": true,
            "root": root.id,
            "name": base,
            "size": body.len(),
            "path": target.display().to_string(),
        }))
    }

    /// 解析可下载文件（仅文件根；日志目录的当前解析状态不影响下载）。
    pub fn resolve_download(&self, root_id: &str, name: &str) -> Result<PathBuf, (u16, String)> {
        let root = self.root(root_id)?;
        if root.kind != RootKind::Files {
            return Err((400, i18n::tr!("be.srv_ws.files_ws.download_not_supported")));
        }
        let base = sanitize_name(name)?;
        resolve_file_in(&root.path, &base)
    }
}

/// 在指定目录下解析一个可下载文件（供 HTTP 下载复用；同样做文件名消毒与 canonicalize 越界校验）。
pub fn resolve_named_in(root: &Path, name: &str) -> Result<PathBuf, (u16, String)> {
    let base = sanitize_name(name)?;
    resolve_file_in(root, &base)
}

/// 解析根目录下的一个普通文件，canonicalize 后校验直接父目录仍是根目录（防符号链接逃逸）。
fn resolve_file_in(root: &Path, base: &str) -> Result<PathBuf, (u16, String)> {
    let dir =
        fs::canonicalize(root).map_err(|_| (404, i18n::tr!("be.srv_ws.files_ws.dir_not_found")))?;
    let candidate = dir.join(base);
    let meta = fs::symlink_metadata(&candidate)
        .map_err(|_| (404, i18n::tr!("be.srv_ws.common.file_not_found")))?;
    if !meta.file_type().is_file() {
        return Err((400, i18n::tr!("be.srv_ws.common.not_regular_file")));
    }
    let real = fs::canonicalize(&candidate)
        .map_err(|_| (404, i18n::tr!("be.srv_ws.common.file_not_found")))?;
    if real.parent() != Some(dir.as_path()) {
        return Err((400, i18n::tr!("be.srv_ws.files_ws.path_escape")));
    }
    Ok(candidate)
}

fn clean_recursive(
    root: &Path,
    dir: &Path,
    cutoff: Option<SystemTime>,
    removed: &mut u64,
    freed: &mut u64,
    failed: &mut Vec<Value>,
) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for ent in rd.flatten() {
        let p = ent.path();
        let Ok(md) = fs::symlink_metadata(ent.path()) else {
            continue;
        };
        if md.is_dir() {
            clean_recursive(root, &p, cutoff, removed, freed, failed);
            continue;
        }
        if !md.is_file() {
            continue;
        }
        if let Some(c) = cutoff {
            let Some(m) = mtime_system(&md) else { continue };
            if m >= c {
                continue;
            }
        }
        let rel = p
            .strip_prefix(root)
            .map(|x| x.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| p.display().to_string());
        match fs::remove_file(&p) {
            Ok(()) => {
                *removed += 1;
                *freed += md.len();
            }
            Err(e) => failed.push(json!({"name": rel, "reason": e.to_string()})),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    fn temp_root(tag: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "rgcs-files-test-{}-{}-{n}",
            std::process::id(),
            tag
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn store_in(base: &Path) -> FileStore {
        fs::create_dir_all(base.join("logs")).unwrap();
        fs::create_dir_all(base.join("firmware")).unwrap();
        fs::create_dir_all(base.join("exports")).unwrap();
        fs::create_dir_all(base.join("tiles/z/1")).unwrap();
        FileStore::new(
            base.join("logs"),
            Some(base.join("firmware")),
            Some(base.join("exports")),
            Some(base.join("tiles")),
        )
    }

    #[test]
    fn sanitize_name_rejects_traversal_and_illegal_chars() {
        assert_eq!(sanitize_name("build.log").unwrap(), "build.log");
        assert_eq!(sanitize_name("C:\\tmp\\a.bin").unwrap(), "a.bin");
        for bad in ["", "..", ".", "a..b", "x\0y", "b:c", "trail."] {
            assert!(sanitize_name(bad).is_err(), "should reject: {bad:?}");
        }
    }

    #[test]
    fn list_marks_open_log_and_aggregates_tiles() {
        let base = temp_root("list");
        let store = store_in(&base);
        fs::write(base.join("logs/now.bin"), b"abc").unwrap();
        fs::write(base.join("logs/other.ulg"), b"defg").unwrap();
        fs::write(base.join("firmware/a.apj"), b"12345").unwrap();
        fs::write(base.join("tiles/z/1/2.png"), b"xx").unwrap();
        fs::write(base.join("tiles/z/1/3.png"), b"yyy").unwrap();
        let v = store.list(Some("NOW.bin"));
        let roots = v["roots"].as_array().unwrap();
        let logs = roots.iter().find(|r| r["id"] == "logs").unwrap();
        assert_eq!(logs["count"], 2);
        assert_eq!(logs["bytes"], 7);
        let open_cnt = logs["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["open"] == true)
            .count();
        assert_eq!(open_cnt, 1);
        let tiles = roots.iter().find(|r| r["id"] == "tiles").unwrap();
        assert_eq!(tiles["aggregate"], true);
        assert_eq!(tiles["count"], 2);
        assert_eq!(tiles["bytes"], 5);
        assert!(tiles["entries"].as_array().unwrap().is_empty());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn delete_protects_open_log_and_reports_partial_failure() {
        let base = temp_root("delete");
        let store = store_in(&base);
        fs::write(base.join("logs/open.bin"), b"abc").unwrap();
        fs::write(base.join("logs/free.bin"), b"1234").unwrap();
        let names = vec![
            "open.bin".to_string(),
            "free.bin".to_string(),
            "missing.bin".to_string(),
        ];
        let v = store.delete("logs", &names, Some("open.bin"));
        assert_eq!(v["type"], "files.deleted");
        assert_eq!(v["removed"], json!(["free.bin"]));
        assert_eq!(v["freed"], 4);
        assert_eq!(v["failed"].as_array().unwrap().len(), 2);
        assert!(base.join("logs/open.bin").exists());
        assert!(!base.join("logs/free.bin").exists());
        // 聚合根不能逐文件删除
        let bad = store.delete("tiles", &["x".to_string()], None);
        assert_eq!(bad["type"], "files.error");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn clean_tiles_all_and_reject_zero_days_for_files() {
        let base = temp_root("clean");
        let store = store_in(&base);
        fs::write(base.join("tiles/z/1/2.png"), b"xx").unwrap();
        fs::write(base.join("tiles/z/1/3.png"), b"yyy").unwrap();
        assert!(store.clean("logs", 0, None).is_err());
        let v = store.clean("tiles", 0, None).unwrap();
        assert_eq!(v["removed"], 2);
        assert_eq!(v["freed"], 5);
        assert!(!base.join("tiles/z/1/2.png").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rename_checks_open_file_and_extension() {
        let base = temp_root("rename");
        let store = store_in(&base);
        fs::write(base.join("logs/a.bin"), b"abc").unwrap();
        assert!(
            store
                .rename("logs", "a.bin", "b.bin", Some("a.bin"))
                .is_err()
        );
        assert!(store.rename("logs", "a.bin", "b.ulg", None).is_err());
        let v = store.rename("logs", "a.bin", "b.bin", None).unwrap();
        assert_eq!(v["to"], "b.bin");
        assert!(base.join("logs/b.bin").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn upload_writes_atomically_and_enforces_ext() {
        let base = temp_root("upload");
        let store = store_in(&base);
        // 导出目录不限制扩展名
        let v = store
            .write_upload("exports", "report.txt", b"hello")
            .unwrap();
        assert_eq!(v["size"], 5);
        assert!(base.join("exports/report.txt").exists());
        assert_eq!(
            store.write_upload("exports", "report.txt", b"replacement"),
            Err((
                409,
                i18n::tr!("be.srv_ws.files_ws.file_exists", "base" => "report.txt")
            ))
        );
        assert_eq!(fs::read(base.join("exports/report.txt")).unwrap(), b"hello");
        // 固件缓存只收固件扩展名
        assert!(store.write_upload("firmware", "x.txt", b"x").is_err());
        assert!(store.write_upload("firmware", "x.apj", b"x").is_ok());
        // 日志目录只收日志扩展名，空体拒绝
        assert!(store.write_upload("logs", "x.txt", b"x").is_err());
        assert!(store.write_upload("logs", "x.bin", b"").is_err());
        // 聚合根拒绝
        assert!(store.write_upload("tiles", "x.png", b"x").is_err());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn resolve_download_rejects_escape_and_dirs() {
        let base = temp_root("download");
        let store = store_in(&base);
        fs::write(base.join("exports/a.txt"), b"ok").unwrap();
        assert!(store.resolve_download("exports", "a.txt").is_ok());
        assert!(store.resolve_download("exports", "../logs/x").is_err());
        assert!(store.resolve_download("tiles", "a").is_err());
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn clean_tiles_does_not_follow_symlink_directories() {
        use std::os::unix::fs::symlink;

        let base = temp_root("clean-symlink");
        let store = store_in(&base);
        let outside = base.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep.png"), b"keep").unwrap();
        symlink(&outside, base.join("tiles/external")).unwrap();

        let result = store.clean("tiles", 0, None).unwrap();
        assert_eq!(result["removed"], 0);
        assert_eq!(fs::read(outside.join("keep.png")).unwrap(), b"keep");
        let _ = fs::remove_dir_all(&base);
    }
}
