//! 后端（Rust）侧界面文案的 i18n 运行时：与前端同一套「词典 + locale」理念（D-032）。
//!
//! * 词典：`locales/en.json`（源）与 `locales/zh-CN.json`，编译期嵌入；key 用 `be.*` 前缀
//!   （backend），占位符 `{name}` 由 `tr!` 的 `"name" => value` 参数填入。
//! * 默认 locale = `zh-CN`：未进入任何 locale 上下文时输出词典里的中文原文，
//!   现有行为与测试断言不变。
//! * 上下文：
//!   - async（WS 会话处理、axum handler）用 [`scope`]（task-local，跨 await 有效）；
//!   - 同步 / `spawn_blocking` 闭包用 [`with_locale`]（线程局部，RAII 恢复）。
//!     两者都设置时 task-local 优先。
//! * 缺失 key：先回退另一语言，再回退 key 本身（同前端 translate）。

use std::cell::Cell;
use std::collections::HashMap;
use std::future::Future;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU8, Ordering};

/// 支持的界面语言。默认 [`Locale::ZhCn`]。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Locale {
    #[default]
    ZhCn,
    En,
}

impl Locale {
    /// 从标准标签或前端值解析：`"en"` / `"en-US"` → En，其它（含空）→ ZhCn。
    pub fn from_tag(tag: &str) -> Self {
        let t = tag.trim().to_ascii_lowercase();
        if t == "en" || t.starts_with("en-") || t.starts_with("en_") {
            Locale::En
        } else {
            Locale::ZhCn
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            Locale::ZhCn => "zh-CN",
            Locale::En => "en",
        }
    }
}

static EN_RAW: &str = include_str!("../locales/en.json");
static ZH_RAW: &str = include_str!("../locales/zh-CN.json");

static EN: LazyLock<HashMap<String, String>> = LazyLock::new(|| parse_catalog(EN_RAW, "en.json"));
static ZH: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| parse_catalog(ZH_RAW, "zh-CN.json"));

fn parse_catalog(raw: &str, name: &str) -> HashMap<String, String> {
    let v: serde_json::Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(e) => panic!("i18n catalog {name} is not valid JSON: {e}"),
    };
    let Some(obj) = v.as_object() else {
        panic!("i18n catalog {name} must be a JSON object");
    };
    let mut out = HashMap::with_capacity(obj.len());
    for (k, val) in obj {
        if let Some(s) = val.as_str() {
            out.insert(k.clone(), s.to_string());
        }
    }
    out
}

thread_local! {
    static THREAD_LOCALE: Cell<Option<Locale>> = const { Cell::new(None) };
}

/// 进程级「最近一次界面语言」：由前端的 `lang.set` 帧更新（[`set_global`]）。
/// 用于没有请求上下文的 gcsd 后台任务（日志下载/链路监督等）生成文案时的回退；
/// 有 task-local / 线程级 locale 时以它们为准。单用户本机应用，默认 zh-CN。
static GLOBAL_LOCALE: AtomicU8 = AtomicU8::new(0);

/// 设置进程级回退 locale（`lang.set` 到达时调用）；返回旧值。
pub fn set_global(locale: Locale) -> Locale {
    match GLOBAL_LOCALE.swap(
        match locale {
            Locale::En => 1,
            Locale::ZhCn => 0,
        },
        Ordering::Relaxed,
    ) {
        1 => Locale::En,
        _ => Locale::ZhCn,
    }
}

tokio::task_local! {
    static TASK_LOCALE: Cell<Locale>;
}

/// 当前生效的 locale。task-local 优先，其次线程局部，最后默认 zh-CN。
pub fn current() -> Locale {
    if let Ok(loc) = TASK_LOCALE.try_with(|c| c.get()) {
        return loc;
    }
    if let Some(loc) = THREAD_LOCALE.with(|c| c.get()) {
        return loc;
    }
    if GLOBAL_LOCALE.load(Ordering::Relaxed) == 1 {
        Locale::En
    } else {
        Locale::ZhCn
    }
}

/// 在 task-local 作用域里执行（async）：适用于 WS 会话处理 / axum handler 等跨 await 的路径。
pub async fn scope<F: Future>(locale: Locale, fut: F) -> F::Output {
    TASK_LOCALE.scope(Cell::new(locale), fut).await
}

/// 在同步线程上下文中执行（`spawn_blocking` 闭包、同步分析算法）；返回后恢复原值。
pub fn with_locale<R>(locale: Locale, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Locale>);
    impl Drop for Restore {
        fn drop(&mut self) {
            THREAD_LOCALE.with(|c| c.set(self.0));
        }
    }
    let prev = THREAD_LOCALE.with(|c| c.replace(Some(locale)));
    let _guard = Restore(prev);
    f()
}

/// 带 locale 传播的 `tokio::task::spawn_blocking`：在调用处捕获当前 locale，
/// 在阻塞线程里用 [`with_locale`] 设置后再运行 `f`（阻塞线程不属于 async task，读不到 task-local）。
pub async fn blocking<R, F>(f: F) -> Result<R, tokio::task::JoinError>
where
    R: Send + 'static,
    F: FnOnce() -> R + Send + 'static,
{
    let locale = current();
    tokio::task::spawn_blocking(move || with_locale(locale, f)).await
}

/// 该 key 是否存在于任一语言词典。
pub fn has(key: &str) -> bool {
    EN.contains_key(key) || ZH.contains_key(key)
}

fn lookup(locale: Locale, key: &str) -> Option<&'static str> {
    let table = match locale {
        Locale::En => &*EN,
        Locale::ZhCn => &*ZH,
    };
    if let Some(s) = table.get(key) {
        return Some(s.as_str());
    }
    let fallback = match locale {
        Locale::En => &*ZH,
        Locale::ZhCn => &*EN,
    };
    fallback.get(key).map(|s| s.as_str())
}

fn interpolate(template: &str, params: &[(&str, String)]) -> String {
    if params.is_empty() {
        return template.to_string();
    }
    let mut out = template.to_string();
    for (name, value) in params {
        let needle = format!("{{{name}}}");
        if out.contains(&needle) {
            out = out.replace(&needle, value);
        }
    }
    out
}

/// 按当前 locale 渲染 `key`，用 `params` 替换 `{name}` 占位符。
///
/// 缺失 key → 另一语言 → key 本身；未提供的占位符保持原样（同前端 translate）。
pub fn translate(key: &str, params: &[(&str, String)]) -> String {
    let locale = current();
    match lookup(locale, key) {
        Some(template) => interpolate(template, params),
        None => key.to_string(),
    }
}

/// 按指定 locale 渲染（不读上下文；前端测试 / 单元测试 / 一次性脚本友好）。
pub fn translate_for(locale: Locale, key: &str, params: &[(&str, String)]) -> String {
    match lookup(locale, key) {
        Some(template) => interpolate(template, params),
        None => key.to_string(),
    }
}

/// 词典里的原始模板（不插值）；缺失返回 `None`。
pub fn raw(locale: Locale, key: &str) -> Option<&'static str> {
    lookup(locale, key)
}

/// 词典条目数（测试 / 诊断用）。
pub fn catalog_len(locale: Locale) -> usize {
    match locale {
        Locale::En => EN.len(),
        Locale::ZhCn => ZH.len(),
    }
}

/// 所有 key（已排序；测试用）。
pub fn keys(locale: Locale) -> Vec<&'static str> {
    let table = match locale {
        Locale::En => &*EN,
        Locale::ZhCn => &*ZH,
    };
    let mut ks: Vec<&'static str> = table.keys().map(|s| s.as_str()).collect();
    ks.sort_unstable();
    ks
}

/// 当前 locale 下渲染文案。用法：
/// ```ignore
/// i18n::tr!("be.logtools.unknown_tool", "name" => tool);
/// i18n::tr!("be.gcsd.log.error");
/// ```
#[macro_export]
macro_rules! tr {
    ($key:expr $(,)?) => {
        $crate::translate($key, &[])
    };
    ($key:expr, $($name:literal => $value:expr),+ $(,)?) => {{
        $crate::translate($key, &[$(($name, format!("{}", $value))),+])
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogs_have_same_keys_and_placeholders() {
        let en = keys(Locale::En);
        let zh = keys(Locale::ZhCn);
        assert_eq!(en, zh, "en / zh-CN key sets must match");
        let holders = |s: &str| {
            let mut v: Vec<String> = Vec::new();
            let mut rest = s;
            while let Some(i) = rest.find('{') {
                let after = &rest[i + 1..];
                if let Some(j) = after.find('}') {
                    v.push(after[..j].to_string());
                    rest = &after[j + 1..];
                } else {
                    break;
                }
            }
            v.sort();
            v
        };
        for k in en {
            let a = raw(Locale::En, k).unwrap();
            let b = raw(Locale::ZhCn, k).unwrap();
            assert!(!a.trim().is_empty(), "empty en value: {k}");
            assert!(!b.trim().is_empty(), "empty zh-CN value: {k}");
            assert_eq!(holders(a), holders(b), "placeholder mismatch: {k}");
            if k != "be.lang_name" {
                assert!(
                    !a.chars().any(|c| ('\u{3400}'..='\u{9fff}').contains(&c)),
                    "en source text contains CJK: {k}"
                );
            }
        }
    }

    #[test]
    fn default_locale_is_zh_and_translate_falls_back_to_key() {
        assert_eq!(Locale::default(), Locale::ZhCn);
        assert_eq!(Locale::from_tag("en"), Locale::En);
        assert_eq!(Locale::from_tag("EN-us"), Locale::En);
        assert_eq!(Locale::from_tag("zh-CN"), Locale::ZhCn);
        assert_eq!(Locale::from_tag(""), Locale::ZhCn);
        assert_eq!(current(), Locale::ZhCn);
        assert_eq!(translate("be.no.such.key", &[]), "be.no.such.key");
    }

    #[test]
    fn with_locale_switches_and_restores() {
        // 词典当前可能尚无条目：用 raw 检查上下文只影响 lookup，不要求 key 存在。
        assert_eq!(current(), Locale::ZhCn);
        let got = with_locale(Locale::En, current);
        assert_eq!(got, Locale::En);
        assert_eq!(current(), Locale::ZhCn);
        let nested = with_locale(Locale::En, || with_locale(Locale::ZhCn, current));
        assert_eq!(nested, Locale::ZhCn);
        assert_eq!(current(), Locale::ZhCn);
    }

    #[test]
    fn macro_compiles_with_and_without_params() {
        let a = tr!("be.missing.key");
        assert_eq!(a, "be.missing.key");
        let b = with_locale(Locale::En, || tr!("be.missing.key", "x" => 1, "y" => "z"));
        assert_eq!(b, "be.missing.key");
    }

    #[test]
    fn scope_sets_task_locale_across_await() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            assert_eq!(current(), Locale::ZhCn);
            let got = scope(Locale::En, async {
                tokio::task::yield_now().await;
                current()
            })
            .await;
            assert_eq!(got, Locale::En);
            assert_eq!(current(), Locale::ZhCn);
        });
    }
}
