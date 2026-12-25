//! 连接管理器的持久化：`<data_dir>/link-state.json`（`last_ok` + 最近使用）。
//!
//! 统一前：`last-link.txt` 只有上次成功端点，而「最近使用」「上次连通」存在浏览器
//! localStorage —— 换浏览器/清站点数据就丢，且与后端各自维护一份。现在只由后端写：
//! 用户显式 `link.connect <具体端点>` 时记入 `recent`；成功建链时更新 `last_ok` 并置顶 `recent`。
//!
//! 兼容：`link-state.json` 不存在时读旧 `last-link.txt` 作为 `last_ok`（只读迁移，不再写旧文件）。
//! 写入走「同目录临时文件 + sync_all + rename」原子替换，与 settings 的保存策略一致。

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;

pub(crate) const MAX_RECENT: usize = 20;
const STATE_FILE: &str = "link-state.json";
const LEGACY_FILE: &str = "last-link.txt";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub(crate) struct LinkStore {
    /// 上次成功建链的端点（空 = 无）。
    pub last_ok: String,
    /// 最近使用过的端点：最近在前、去重、最多 20 条。
    pub recent: Vec<String>,
}

impl LinkStore {
    pub(crate) fn load(data_dir: &Path) -> Self {
        let path = data_dir.join(STATE_FILE);
        match std::fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<LinkStore>(&raw) {
                Ok(mut s) => {
                    s.normalize();
                    s
                }
                Err(e) => {
                    tracing::warn!(error = %e, path = %path.display(), "link-state.json is corrupt; ignoring it and falling back to the legacy last-link.txt");
                    Self::from_legacy(data_dir)
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::from_legacy(data_dir),
            Err(e) => {
                tracing::warn!(error = %e, path = %path.display(), "Failed to read link-state.json; ignoring it");
                Self::from_legacy(data_dir)
            }
        }
    }

    fn from_legacy(data_dir: &Path) -> Self {
        let mut s = Self::default();
        if let Ok(raw) = std::fs::read_to_string(data_dir.join(LEGACY_FILE)) {
            let ep = raw.trim();
            if !ep.is_empty() && !ep.eq_ignore_ascii_case("auto") {
                s.record_success(ep);
            }
        }
        s
    }

    fn normalize(&mut self) {
        self.last_ok = self.last_ok.trim().to_string();
        let mut out: Vec<String> = Vec::new();
        for raw in std::mem::take(&mut self.recent) {
            let s = raw.trim();
            if s.is_empty() || s.eq_ignore_ascii_case("auto") || out.iter().any(|x| x == s) {
                continue;
            }
            out.push(s.to_string());
            if out.len() >= MAX_RECENT {
                break;
            }
        }
        self.recent = out;
    }

    /// 记一次成功建链：更新 `last_ok` 并放进 `recent` 首位。
    pub(crate) fn record_success(&mut self, endpoint: &str) {
        let s = endpoint.trim();
        if s.is_empty() || s.eq_ignore_ascii_case("auto") {
            return;
        }
        self.last_ok = s.to_string();
        self.record_use(s);
    }

    /// 记一次用户显式指定的端点（成功与否都进「最近使用」；`auto` 不记）。
    pub(crate) fn record_use(&mut self, endpoint: &str) {
        let s = endpoint.trim();
        if s.is_empty() || s.eq_ignore_ascii_case("auto") {
            return;
        }
        self.normalize();
        self.recent.retain(|x| x != s);
        self.recent.insert(0, s.to_string());
        self.recent.truncate(MAX_RECENT);
    }

    /// 原子写盘：同目录临时文件 → sync_all → rename；失败时清理临时文件。
    pub(crate) fn save(&self, data_dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(data_dir)?;
        let path = data_dir.join(STATE_FILE);
        let tmp = data_dir.join(format!(".link-state.json.tmp-{}", std::process::id()));
        let body = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        let write = (|| -> std::io::Result<()> {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&body)?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(e) = write {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        if let Err(e) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let d = std::env::temp_dir().join(format!(
            "rgcs-link-store-{}-{}-{}",
            tag,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn record_success_updates_last_ok_and_recent_front() {
        let mut s = LinkStore::default();
        s.record_use("tcp:127.0.0.1:5760");
        s.record_success("serial:COM14:115200");
        assert_eq!(s.last_ok, "serial:COM14:115200");
        assert_eq!(s.recent, vec!["serial:COM14:115200", "tcp:127.0.0.1:5760"]);
        // 重复使用置顶且不重复
        s.record_use("tcp:127.0.0.1:5760");
        assert_eq!(s.recent, vec!["tcp:127.0.0.1:5760", "serial:COM14:115200"]);
        assert_eq!(
            s.last_ok, "serial:COM14:115200",
            "record_use must not change last_ok"
        );
    }

    #[test]
    fn auto_and_blank_are_never_recorded() {
        let mut s = LinkStore::default();
        s.record_use("auto");
        s.record_use("  ");
        s.record_success("AUTO");
        assert!(s.recent.is_empty());
        assert!(s.last_ok.is_empty());
    }

    #[test]
    fn recent_is_deduped_and_capped_at_20() {
        let mut s = LinkStore::default();
        for i in 0..30 {
            s.record_use(&format!("serial:COM{i}:115200"));
        }
        assert_eq!(s.recent.len(), MAX_RECENT);
        assert_eq!(s.recent[0], "serial:COM29:115200");
        assert_eq!(s.recent[19], "serial:COM10:115200");
        s.record_use("serial:COM20:115200");
        assert_eq!(
            s.recent.len(),
            MAX_RECENT,
            "still 20 entries after moving duplicates to the top"
        );
        assert_eq!(s.recent[0], "serial:COM20:115200");
        assert_eq!(
            s.recent
                .iter()
                .filter(|x| *x == "serial:COM20:115200")
                .count(),
            1
        );
    }

    #[test]
    fn save_and_load_roundtrip_without_tmp_residue() {
        let d = temp_dir("roundtrip");
        let mut s = LinkStore::default();
        s.record_success("serial:COM14:115200");
        s.record_use("tcp:127.0.0.1:5760");
        s.save(&d).unwrap();
        assert_eq!(LinkStore::load(&d), s);
        let leftovers: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "should not leave temporary files behind"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn legacy_last_link_txt_is_migrated_when_state_file_missing() {
        let d = temp_dir("legacy");
        std::fs::write(d.join("last-link.txt"), "serial:COM14:115200\n").unwrap();
        let s = LinkStore::load(&d);
        assert_eq!(s.last_ok, "serial:COM14:115200");
        assert_eq!(s.recent, vec!["serial:COM14:115200"]);
        // 新文件存在时不再看 legacy
        std::fs::write(d.join("last-link.txt"), "tcp:127.0.0.1:5760").unwrap();
        let mut s2 = s.clone();
        s2.record_success("tcp:127.0.0.1:5760");
        s2.save(&d).unwrap();
        let loaded = LinkStore::load(&d);
        assert_eq!(loaded.last_ok, "tcp:127.0.0.1:5760");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn corrupt_state_file_falls_back_to_legacy_and_never_panics() {
        let d = temp_dir("corrupt");
        std::fs::write(d.join("link-state.json"), "{not json").unwrap();
        std::fs::write(d.join("last-link.txt"), "tcp:127.0.0.1:5760").unwrap();
        let s = LinkStore::load(&d);
        assert_eq!(s.last_ok, "tcp:127.0.0.1:5760");
        let _ = std::fs::remove_dir_all(&d);
    }
}
