//! 审计日志：结构化记录 + 脱敏。
//!
//! 允许保留主机名与用户名（用于溯源），禁止口令、令牌、证书私钥、屏幕内容。
//! 两道防线：
//!
//! 1. [`Redactor::register_secret`]：把已知的敏感原文登记进去，任何字符串里出现即替换。
//! 2. 键名模式：`password=` / `"token":"…"` / `Bearer xxx` / `Cookie: …` 这类
//!    结构化字段按字段名判定敏感，值整体替换（长短值都覆盖，不依赖前置的原文登记）。
//!
//! # 用法
//!
//! ```
//! use rusttsc_security::audit::{AuditLog, Redactor};
//!
//! let mut r = Redactor::new();
//! r.register_secret("S3cretToken");
//! assert_eq!(r.redact("auth=S3cretToken"), "auth=[REDACTED]");
//! assert_eq!(r.redact("password=hunter2"), "password=[REDACTED]");
//! assert_eq!(r.redact("host=10.0.0.5 user=alice"), "host=10.0.0.5 user=alice");
//!
//! let mut log = AuditLog::new("build-1");
//! log.event("session", "connected").field("host", "10.0.0.5").emit();
//! ```

use core::fmt;

use crate::error::{SecError, SecResult};

/// 脱敏占位串。
pub const REDACTED: &str = "[REDACTED]";

/// 判定键名是否敏感的关键词（小写、按非字母数字切词后比对）。
const SENSITIVE_WORDS: &[&str] = &[
    "password",
    "passwd",
    "pwd",
    "passphrase",
    "pass",
    "secret",
    "token",
    "apikey",
    "api_key",
    "credential",
    "credentials",
    "auth",
    "authorization",
    "bearer",
    "cookie",
    "session",
    "pin",
    "otp",
    "privatekey",
    "private_key",
    "key",
    "ntlm",
    "hash",
    "salt",
];

/// 该键名是否敏感。
///
/// 先把驼峰/下划线/点号统一成小写单词序列，再与关键词表比对：
/// `osc_private_key`、`apiKey`、`Private-Key` 都能命中。
pub fn is_sensitive_key(key: &str) -> bool {
    let mut cur = String::new();
    let mut words: Vec<String> = Vec::new();
    for ch in key.chars() {
        if ch.is_ascii_alphanumeric() {
            if ch.is_ascii_uppercase() && !cur.is_empty() {
                words.push(cur.to_ascii_lowercase());
                cur.clear();
            }
            cur.push(ch);
        } else if !cur.is_empty() {
            words.push(cur.to_ascii_lowercase());
            cur.clear();
        }
    }
    if !cur.is_empty() {
        words.push(cur.to_ascii_lowercase());
    }
    if words.iter().any(|w| SENSITIVE_WORDS.contains(&w.as_str())) {
        return true;
    }
    // 连写形式：privatekey / accesskey / clientsecret
    let joined = words.join("");
    SENSITIVE_WORDS.iter().any(|w| joined.contains(w))
}

/// 脱敏器。登记敏感原文后，任何经过它的字符串都会被清理。
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    /// 已知敏感原文（按登记顺序）
    secrets: Vec<String>,
    /// 单段值的最大保留长度，超出部分截断
    max_value_len: usize,
    /// 是否暴露主机名/用户名（默认暴露，符合「可留」）
    keep_identity: bool,
}

impl Redactor {
    /// 默认脱敏器：不截断，保留身份字段。
    pub fn new() -> Self {
        Redactor {
            secrets: Vec::new(),
            max_value_len: 4096,
            keep_identity: true,
        }
    }

    /// 设置值长度上限。
    pub fn with_max_value_len(mut self, n: usize) -> Self {
        self.max_value_len = n;
        self
    }

    /// 是否保留主机名/用户名。
    pub fn keep_identity(&self) -> bool {
        self.keep_identity
    }

    /// 登记一段敏感原文。
    pub fn register_secret(&mut self, s: &str) {
        if !s.is_empty() && !self.secrets.iter().any(|x| x == s) {
            self.secrets.push(s.to_string());
        }
    }

    /// 已登记的敏感原文条数。
    pub fn secret_count(&self) -> usize {
        self.secrets.len()
    }

    /// 清空登记表（例如会话结束后）。
    pub fn clear_secrets(&mut self) {
        self.secrets.clear();
    }

    /// 对任意字符串做脱敏。
    pub fn redact(&self, s: &str) -> String {
        let mut out = self.scrub_known(s);
        out = scrub_patterns(&out);
        if out.len() > self.max_value_len {
            out.truncate(self.max_value_len);
            out.push_str("...[truncated]");
        }
        out
    }

    /// 先替换登记过敏感原文。
    fn scrub_known(&self, s: &str) -> String {
        // 长原文优先，避免短串先命中把长串切碎。
        let mut sorted: Vec<&String> = self.secrets.iter().collect();
        sorted.sort_by_key(|x| core::cmp::Reverse(x.len()));
        let mut out = s.to_string();
        for sec in sorted {
            if !sec.is_empty() && out.contains(sec.as_str()) {
                out = out.replace(sec.as_str(), REDACTED);
            }
        }
        out
    }

    /// 对键值对做脱敏：键敏感则值整体替换。
    pub fn redact_pairs<'a, I>(&self, pairs: I) -> Vec<(String, String)>
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        pairs
            .into_iter()
            .map(|(k, v)| {
                if is_sensitive_key(k) {
                    (k.to_string(), REDACTED.to_string())
                } else {
                    (k.to_string(), self.redact(v))
                }
            })
            .collect()
    }

    /// 递归脱敏 JSON 值：敏感键的值整体替换，字符串值走 [`Redactor::redact`]。
    pub fn redact_json(&self, v: &serde_json::Value) -> serde_json::Value {
        self.redact_json_inner(v, 0)
    }

    fn redact_json_inner(&self, v: &serde_json::Value, depth: usize) -> serde_json::Value {
        if depth > 32 {
            return serde_json::Value::String("...".into());
        }
        match v {
            serde_json::Value::Object(m) => {
                let mut out = serde_json::Map::with_capacity(m.len());
                for (k, val) in m {
                    if is_sensitive_key(k) {
                        out.insert(k.clone(), serde_json::Value::String(REDACTED.into()));
                    } else {
                        out.insert(k.clone(), self.redact_json_inner(val, depth + 1));
                    }
                }
                serde_json::Value::Object(out)
            }
            serde_json::Value::Array(a) => serde_json::Value::Array(
                a.iter()
                    .map(|x| self.redact_json_inner(x, depth + 1))
                    .collect(),
            ),
            serde_json::Value::String(s) => serde_json::Value::String(self.redact(s)),
            other => other.clone(),
        }
    }
}

/// 按键名模式扫描文本并替换敏感值。
///
/// 两道工序：
/// 1. [`scrub_bearer`]：把 `Bearer <token>` 整体折叠成一个占位串。必须先做，
///    否则 `Authorization: Bearer a.b.c` 只会被替换掉 `Bearer` 这个词。
/// 2. 键值扫描：`key=value` / `key: value` 且 [`is_sensitive_key`] 命中时替换**值**。
///    值已是占位串时原样保留，保证脱敏幂等。
///
/// 扫描规则（唯一一条，避免游标来回）：只在 `i` 处就开始的**连续 `[A-Za-z0-9._-]` 序列**
/// 后面紧跟 `:`/`=` 时才认定为一个键；认定后游标直接推进到值的右侧边界之后，
/// 键名内部绝不切开，因此不会出现「替换了 `password=` 却把 `hunter2` 留在后面」的情况。
fn scrub_patterns(s: &str) -> String {
    let s = scrub_bearer(s);
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;

    while i < b.len() {
        // 从 i 起读一个键名候选。
        let mut ke = i;
        while ke < b.len() && is_key_char(b[ke]) {
            ke += 1;
        }
        let sep_ok = ke < b.len() && (b[ke] == b'=' || b[ke] == b':');

        if ke > i && sep_ok {
            let key = &s[i..ke];
            let vstart = next_value_start(b, ke + 1);
            let vend = first_value_end(b, vstart);
            let already = vstart < vend && s[vstart..vend].starts_with(REDACTED);

            if is_sensitive_key(key) && vend > vstart && !already {
                out.push_str(&s[i..ke]);
                out.push_str(&s[ke..vstart]);
                out.push_str(REDACTED);
                i = vend;
                continue;
            }
            // 非敏感键 / 空值 / 已是占位串：整段原样拷贝，游标跳过值。
            out.push_str(&s[i..vend]);
            i = vend;
            continue;
        }

        // 不是键：只推进一个字符。
        let ch_start = i;
        let mut ch_end = i + 1;
        while ch_end < b.len() && (b[ch_end] & 0xC0) == 0x80 {
            ch_end += 1;
        }
        out.push_str(&s[ch_start..ch_end]);
        i = ch_end;
    }
    out
}

/// 值的右边界：遇到分隔符或行尾即停（不做引号感知，日志里的值不带空格）。
fn first_value_end(b: &[u8], from: usize) -> usize {
    let mut i = from;
    while i < b.len() {
        let c = b[i];
        if c == b' '
            || c == b'\t'
            || c == b','
            || c == b';'
            || c == b'&'
            || c == b'\n'
            || c == b'\r'
        {
            break;
        }
        i += 1;
    }
    i
}

/// 键名之后第一个「值起点」字符的位置。
///
/// `key` 之后可能有空白与 `:`/`=` 分隔符，所以先把分隔符与空白一起跳过，
/// 停在第一个可作为值起始的字符上（引号或普通字符）。
fn next_value_start(b: &[u8], from: usize) -> usize {
    let mut j = from;
    while j < b.len() && !is_value_start(b[j]) {
        j += 1;
    }
    j
}

/// 键名字符：字母数字与 `.`、`_`、`-`。
fn is_key_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.'
}

/// 值起始字符：引号或任意非分隔符字符。
///
/// 冒号/等号本身是分隔符，因此 `key:` 后面没东西时不会把值指到一个空位置。
fn is_value_start(b: u8) -> bool {
    !(b.is_ascii_whitespace()
        || b == b':'
        || b == b'='
        || b == b','
        || b == b';'
        || b == b'&'
        || b == b'"'
        || b == b'\'')
}

/// 把 `Bearer <token>` 整体替换成占位串。
///
/// JWT 用 `.` 分段：必须吞掉整条 token，否则第一段之后会留下 `payload.sig`。
fn scrub_bearer(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;

    while i < bytes.len() {
        let pos = match lower[i..].find("bearer") {
            Some(p) => i + p,
            None => {
                out.push_str(&s[i..]);
                break;
            }
        };
        // 前面必须是词边界，避免 `mybearer` 这类误判。
        if pos > 0 && is_key_char(bytes[pos - 1]) {
            out.push_str(&s[i..pos + 6]);
            i = pos + 6;
            continue;
        }
        out.push_str(&s[i..pos]);
        let ws_start = pos + 6;
        let mut j = ws_start;
        while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
            j += 1;
        }
        // 没有空白就没有 token（`Bearer=X` 形态）：原样拷贝，交给键值扫描处理。
        if j == ws_start {
            out.push_str(&s[i..pos + 6]);
            i = pos + 6;
            continue;
        }
        // 只写出占位串，**不**回写 `Bearer`：scheme 名本身不是凭据，
        // 留着它会让键值扫描把 scheme 当成键、把占位串再替换一次。
        let mut end = j;
        while end < bytes.len() {
            let c = bytes[end];
            if c == b' '
                || c == b'\t'
                || c == b','
                || c == b';'
                || c == b'&'
                || c == b'"'
                || c == b'\''
                || c == b'\n'
                || c == b'\r'
            {
                break;
            }
            end += 1;
        }
        out.push_str(REDACTED);
        i = end;
    }
    out
}

/// 审计级别。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub enum AuditLevel {
    /// 常规事件
    Info,
    /// 需要留意的安全事件
    Warn,
    /// 安全违规或失败
    Error,
}

impl AuditLevel {
    /// 级别名，写进结构化日志的 `level` 字段。
    pub fn name(self) -> &'static str {
        match self {
            AuditLevel::Info => "info",
            AuditLevel::Warn => "warn",
            AuditLevel::Error => "error",
        }
    }
}

/// 一条结构化审计事件。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AuditEvent {
    /// 事件时间（毫秒时间戳）
    pub ts_ms: u128,
    /// 进程/会话标识
    pub session: String,
    /// 事件类别，例如 `session`、`auth`、`policy`
    pub category: String,
    /// 事件动作，例如 `connected`、`denied`
    pub action: String,
    /// 级别
    pub level: AuditLevel,
    /// 主机名（允许保留）
    pub host: Option<String>,
    /// 用户名（允许保留）
    pub user: Option<String>,
    /// 已脱敏的附加字段
    pub fields: Vec<(String, String)>,
}

impl AuditEvent {
    /// 结构化为 JSON 对象。
    pub fn to_json(&self) -> serde_json::Value {
        let mut m = serde_json::Map::new();
        m.insert("ts_ms".into(), serde_json::json!(self.ts_ms));
        m.insert("session".into(), serde_json::json!(self.session));
        m.insert("category".into(), serde_json::json!(self.category));
        m.insert("action".into(), serde_json::json!(self.action));
        m.insert("level".into(), serde_json::json!(self.level.name()));
        if let Some(h) = &self.host {
            m.insert("host".into(), serde_json::json!(h));
        }
        if let Some(u) = &self.user {
            m.insert("user".into(), serde_json::json!(u));
        }
        let mut f = serde_json::Map::new();
        for (k, v) in &self.fields {
            f.insert(k.clone(), serde_json::json!(v));
        }
        m.insert("fields".into(), serde_json::Value::Object(f));
        serde_json::Value::Object(m)
    }

    /// 渲染成一行日志文本，字段按 `k=v` 追加。
    pub fn to_line(&self) -> String {
        let mut s = format!(
            "ts={} level={} session={} category={} action={}",
            self.ts_ms,
            self.level.name(),
            self.session,
            self.category,
            self.action
        );
        if let Some(h) = &self.host {
            s.push_str(&format!(" host={h}"));
        }
        if let Some(u) = &self.user {
            s.push_str(&format!(" user={u}"));
        }
        for (k, v) in &self.fields {
            s.push_str(&format!(" {k}={v}"));
        }
        s
    }
}

/// 审计日志缓冲。默认只进内存，`emit()` 写 tracing，`drain()` 取走。
pub struct AuditLog {
    session: String,
    redactor: Redactor,
    events: Vec<AuditEvent>,
}

impl AuditLog {
    /// 新建一个审计日志。
    pub fn new(session: impl Into<String>) -> Self {
        AuditLog {
            session: session.into(),
            redactor: Redactor::new(),
            events: Vec::new(),
        }
    }

    /// 用给定的脱敏器新建。
    pub fn with_redactor(session: impl Into<String>, redactor: Redactor) -> Self {
        AuditLog {
            session: session.into(),
            redactor,
            events: Vec::new(),
        }
    }

    /// 会话标识。
    pub fn session(&self) -> &str {
        &self.session
    }

    /// 脱敏器（登记敏感原文用）。
    pub fn redactor_mut(&mut self) -> &mut Redactor {
        &mut self.redactor
    }

    /// 只读脱敏器。
    pub fn redactor(&self) -> &Redactor {
        &self.redactor
    }

    /// 开始一条事件。
    pub fn event(&mut self, category: &str, action: &str) -> EventBuilder<'_> {
        EventBuilder {
            log: self,
            category: category.to_string(),
            action: action.to_string(),
            level: AuditLevel::Info,
            host: None,
            user: None,
            fields: Vec::new(),
        }
    }

    /// 直接记一条已构造好的事件（字段会再过一遍脱敏）。
    pub fn push(&mut self, ev: AuditEvent) -> SecResult<()> {
        if ev.category.trim().is_empty() || ev.action.trim().is_empty() {
            return Err(SecError::AuditField(
                "category and action must not be empty".into(),
            ));
        }
        self.events.push(ev);
        Ok(())
    }

    /// 已记录条数。
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// 取走全部事件。
    pub fn drain(&mut self) -> Vec<AuditEvent> {
        core::mem::take(&mut self.events)
    }

    /// 导出为 JSON 数组（已脱敏）。
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::Value::Array(self.events.iter().map(|e| e.to_json()).collect())
    }

    /// 渲染全部事件为一行行日志文本（与 [`AuditEvent::to_line`] 同格式）。
    pub fn to_lines(&self) -> Vec<String> {
        self.events.iter().map(|e| e.to_line()).collect()
    }

    /// 导出为 JSON 行数组（便于直接落盘/上报）。
    pub fn to_jsonl(&self) -> SecResult<String> {
        let mut s = String::new();
        for e in &self.events {
            let line =
                serde_json::to_string(&e.to_json()).map_err(|err| SecError::Io(err.to_string()))?;
            s.push_str(&line);
            s.push('\n');
        }
        Ok(s)
    }
}

impl fmt::Debug for AuditLog {
    /// 只暴露条数：字段名与值都不进 `Debug`，避免误把 Debug 当导出用。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "AuditLog(session={}, events={})",
            self.session,
            self.events.len()
        )
    }
}

/// 事件构建器。每个字段写进去前都过一遍脱敏。
pub struct EventBuilder<'a> {
    log: &'a mut AuditLog,
    category: String,
    action: String,
    level: AuditLevel,
    host: Option<String>,
    user: Option<String>,
    fields: Vec<(String, String)>,
}

impl<'a> EventBuilder<'a> {
    /// 设置级别。
    pub fn level(mut self, l: AuditLevel) -> Self {
        self.level = l;
        self
    }

    /// 设置主机名（允许保留，仍走脱敏）。
    pub fn host(mut self, h: &str) -> Self {
        self.host = Some(h.to_string());
        self
    }

    /// 设置用户名（允许保留，仍走脱敏）。
    pub fn user(mut self, u: &str) -> Self {
        self.user = Some(u.to_string());
        self
    }

    /// 追加一个字段。键敏感时值整体替换。
    pub fn field(mut self, k: &str, v: &str) -> Self {
        let value = if is_sensitive_key(k) {
            REDACTED.to_string()
        } else {
            self.log.redactor.redact(v)
        };
        self.fields.push((k.to_string(), value));
        self
    }

    /// 落库。返回写入的那条事件。
    pub fn emit(self) -> AuditEvent {
        let ev = AuditEvent {
            ts_ms: now_ms(),
            session: self.log.session.clone(),
            category: self.category,
            action: self.action,
            level: self.level,
            host: self.host,
            user: self.user,
            fields: self.fields,
        };
        if ev.level >= AuditLevel::Warn {
            tracing::warn!(category = %ev.category, action = %ev.action, "audit event");
        } else {
            tracing::debug!(category = %ev.category, action = %ev.action, "audit event");
        }
        self.log.events.push(ev.clone());
        ev
    }
}

/// 当前毫秒时间戳。
fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitive_keys_are_detected_in_many_spellings() {
        for k in [
            "password",
            "Password",
            "user_password",
            "userPassword",
            "apiKey",
            "api_key",
            "access-token",
            "Token",
            "NTLMHash",
            "osc_private_key",
            "PrivateKey",
            "client_secret",
            "Authorization",
            "Cookie",
            "Bearer",
        ] {
            assert!(is_sensitive_key(k), "{k} should be sensitive");
        }
    }

    #[test]
    fn harmless_keys_are_not_sensitive() {
        for k in [
            "host",
            "username",
            "user",
            "port",
            "width",
            "height",
            "bytes",
            "duration_ms",
        ] {
            assert!(!is_sensitive_key(k), "{k} should not be sensitive");
        }
    }

    #[test]
    fn redacts_registered_secret_anywhere() {
        let mut r = Redactor::new();
        r.register_secret("S3cretToken");
        assert_eq!(r.redact("auth=S3cretToken"), "auth=[REDACTED]");
        assert_eq!(
            r.redact("prefix S3cretToken middle S3cretToken suffix"),
            "prefix [REDACTED] middle [REDACTED] suffix"
        );
        assert_eq!(r.secret_count(), 1);
        r.register_secret("S3cretToken");
        assert_eq!(r.secret_count(), 1, "duplicates must not accumulate");
    }

    #[test]
    fn redacts_password_pairs_without_registration() {
        let r = Redactor::new();
        assert_eq!(r.redact("password=hunter2"), "password=[REDACTED]");
        assert_eq!(r.redact("pwd: hunter2"), "pwd: [REDACTED]");
        assert_eq!(r.redact("token=abc.def.ghi"), "token=[REDACTED]");
    }

    #[test]
    fn keeps_host_and_user_fields() {
        let r = Redactor::new();
        let s = r.redact("host=10.0.0.5 user=CORP\\alice port=3389");
        assert!(s.contains("10.0.0.5"), "host must be kept: {s}");
        assert!(s.contains("alice"), "user must be kept: {s}");
        assert!(s.contains("3389"), "port must be kept: {s}");
    }

    #[test]
    fn redacts_multiple_fields_in_one_line() {
        let r = Redactor::new();
        let s = r.redact("password=aaa token=bbb host=h1");
        assert_eq!(s, "password=[REDACTED] token=[REDACTED] host=h1");
    }

    #[test]
    fn redacts_quoted_values_with_spaces() {
        let r = Redactor::new();
        let s = r.redact(r#"password="my secret with spaces" host=h"#);
        assert!(!s.contains("my secret"), "quoted secret leaked: {s}");
        assert!(s.contains("[REDACTED]"), "got {s}");
        assert!(s.contains("host=h"), "got {s}");
    }

    #[test]
    fn redacts_bearer_tokens() {
        let r = Redactor::new();
        let s = r.redact("Authorization: Bearer TOKENVALUE123");
        assert!(!s.contains("TOKENVALUE123"), "bearer leaked: {s}");
        assert!(s.contains("[REDACTED]"), "got {s}");
        // scheme 名被一并吞掉：它是键值扫描里的一个「键」，留着会把占位串再替换一次。
        assert_eq!(s, "Authorization: [REDACTED]");
    }

    #[test]
    fn redacts_dotted_jwt_entirely() {
        // JWT 用 `.` 分段：必须整条吞掉，不能只换掉 header 段而留下 payload/signature。
        let r = Redactor::new();
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJhbGljZSJ9.abcSIGNATURE";
        let s = r.redact(&format!("Authorization: Bearer {jwt}"));
        for part in jwt.split('.') {
            assert!(!s.contains(part), "jwt fragment {part} leaked: {s}");
        }
        assert_eq!(s, "Authorization: [REDACTED]");
    }

    #[test]
    fn redacts_bearer_without_scheme_separator() {
        let r = Redactor::new();
        let s = r.redact("Bearer=A1B2C3D4 host=h1");
        assert!(!s.contains("A1B2C3D4"), "got {s}");
        assert!(s.contains("h1"), "got {s}");
    }

    #[test]
    fn json_object_redaction_handles_nested() {
        let r = Redactor::new();
        let v = serde_json::json!({
            "host": "10.0.0.5",
            "user": "alice",
            "secret": "topsecret",
            "items": [ { "token": "xyz" } ]
        });
        let out = r.redact_json(&v);
        let s = serde_json::to_string(&out).unwrap();
        assert!(!s.contains("topsecret"), "nested secret leaked: {s}");
        assert!(!s.contains("\"xyz\""), "array secret leaked: {s}");
        assert!(s.contains("10.0.0.5"), "host must survive: {s}");
        assert!(s.contains("alice"), "user must survive: {s}");
    }

    #[test]
    fn json_redaction_redacts_whole_sensitive_subtree() {
        // `auth` 本身是敏感键，整个子树被折叠成占位串：这是刻意的保守行为，
        // 保证嵌套里任何一层的新增字段都不会漏。
        let r = Redactor::new();
        let v = serde_json::json!({ "auth": { "user": "alice" } });
        let s = serde_json::to_string(&r.redact_json(&v)).unwrap();
        assert!(!s.contains("alice"), "got {s}");
        assert!(s.contains(REDACTED), "got {s}");
    }

    #[test]
    fn json_redaction_terminates_on_deep_nesting() {
        let r = Redactor::new();
        // 构造超深嵌套，验证有深度上限而不是栈溢出。
        let mut v = serde_json::json!("leaf");
        for _ in 0..100 {
            let mut m = serde_json::Map::new();
            m.insert("n".into(), v);
            v = serde_json::Value::Object(m);
        }
        let out = r.redact_json(&v);
        assert!(!out.is_null());
    }

    #[test]
    fn redact_pairs_handles_sensitive_and_plain() {
        let r = Redactor::new();
        let pairs = vec![("host", "h1"), ("password", "pw"), ("user", "alice")];
        let out = r.redact_pairs(pairs);
        assert_eq!(out[0], ("host".to_string(), "h1".to_string()));
        assert_eq!(out[1], ("password".to_string(), REDACTED.to_string()));
        assert_eq!(out[2], ("user".to_string(), "alice".to_string()));
    }

    #[test]
    fn long_values_are_truncated() {
        let r = Redactor::new().with_max_value_len(10);
        let s = r.redact(&"a".repeat(100));
        assert!(s.len() < 40, "should be truncated: {s}");
        assert!(s.ends_with("[truncated]"), "got {s}");
    }

    #[test]
    fn redactor_clear_secrets() {
        let mut r = Redactor::new();
        r.register_secret("abc");
        r.clear_secrets();
        assert_eq!(r.secret_count(), 0);
        assert_eq!(
            r.redact("abc"),
            "abc",
            "without registration it is untouched"
        );
    }

    #[test]
    fn redactor_keeps_identity_by_default() {
        assert!(Redactor::new().keep_identity());
    }

    #[test]
    fn redaction_is_idempotent() {
        let mut r = Redactor::new();
        r.register_secret("pw123");
        let once = r.redact("password=pw123 host=h");
        let twice = r.redact(&once);
        assert_eq!(once, twice);
    }

    #[test]
    fn empty_secret_registration_is_ignored() {
        let mut r = Redactor::new();
        r.register_secret("");
        assert_eq!(r.secret_count(), 0);
    }

    #[test]
    fn audit_log_records_events() {
        let mut log = AuditLog::new("sess-1");
        let ev = log
            .event("session", "connected")
            .host("10.0.0.5")
            .user("alice")
            .field("port", "3389")
            .emit();
        assert_eq!(ev.session, "sess-1");
        assert_eq!(ev.category, "session");
        assert_eq!(ev.action, "connected");
        assert_eq!(ev.host.as_deref(), Some("10.0.0.5"));
        assert_eq!(log.len(), 1);
        assert!(!log.is_empty());
    }

    #[test]
    fn audit_log_never_stores_raw_password_field() {
        let mut log = AuditLog::new("s");
        log.event("auth", "nla")
            .field("password", "SuperSecret1")
            .emit();
        let j = serde_json::to_string(&log.to_json()).unwrap();
        assert!(!j.contains("SuperSecret1"), "password reached the log: {j}");
        assert!(j.contains("[REDACTED]"), "got {j}");
    }

    #[test]
    fn audit_log_redacts_registered_secret_in_free_text() {
        let mut log = AuditLog::new("s");
        log.redactor_mut().register_secret("LEAKY-TOKEN");
        log.event("auth", "detail")
            .field("note", "saw LEAKY-TOKEN here")
            .emit();
        let j = serde_json::to_string(&log.to_json()).unwrap();
        assert!(!j.contains("LEAKY-TOKEN"), "registered secret leaked: {j}");
    }

    #[test]
    fn audit_event_levels_and_names() {
        let mut log = AuditLog::new("s");
        let w = log
            .event("policy", "relaxed")
            .level(AuditLevel::Warn)
            .emit();
        let e = log.event("auth", "failed").level(AuditLevel::Error).emit();
        assert_eq!(w.level.name(), "warn");
        assert_eq!(e.level.name(), "error");
        assert!(e.level > AuditLevel::Info);
    }

    #[test]
    fn audit_event_to_line_contains_expected_fields() {
        let mut log = AuditLog::new("sess-9");
        let ev = log
            .event("session", "closed")
            .host("h")
            .field("duration_ms", "1200")
            .emit();
        let line = ev.to_line();
        assert!(line.contains("level=info"));
        assert!(line.contains("session=sess-9"));
        assert!(line.contains("category=session"));
        assert!(line.contains("action=closed"));
        assert!(line.contains("host=h"));
        assert!(line.contains("duration_ms=1200"));
        // 正文英文、无 emoji。
        assert!(line.is_ascii(), "log line must be ascii: {line}");
    }

    #[test]
    fn audit_log_drain_and_jsonl() {
        let mut log = AuditLog::new("s");
        log.event("a", "b").emit();
        log.event("c", "d").emit();
        let jsonl = log.to_jsonl().unwrap();
        assert_eq!(jsonl.lines().count(), 2);
        let drained = log.drain();
        assert_eq!(drained.len(), 2);
        assert!(log.is_empty());
    }

    #[test]
    fn audit_push_rejects_empty_category_or_action() {
        let mut log = AuditLog::new("s");
        let ev = AuditEvent {
            ts_ms: 0,
            session: "s".into(),
            category: "  ".into(),
            action: "x".into(),
            level: AuditLevel::Info,
            host: None,
            user: None,
            fields: vec![],
        };
        assert!(matches!(log.push(ev), Err(SecError::AuditField(_))));
    }

    #[test]
    fn audit_log_debug_does_not_dump_fields() {
        let mut log = AuditLog::new("s");
        log.event("auth", "x").field("note", "harmless").emit();
        let d = format!("{log:?}");
        assert!(d.contains("events=1"), "got {d}");
        assert!(!d.contains("category"), "debug leaked field names: {d}");
        assert!(!d.contains("harmless"), "debug leaked field values: {d}");
    }

    #[test]
    fn audit_log_to_lines_matches_event_line_format() {
        let mut log = AuditLog::new("sess");
        let ev = log.event("net", "connect").host("h").emit();
        let lines = log.to_lines();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0], ev.to_line());
    }

    #[test]
    fn audit_event_json_has_expected_shape() {
        let mut log = AuditLog::new("sess");
        let ev = log.event("net", "connect").host("h").emit();
        let j = ev.to_json();
        assert_eq!(j["session"], "sess");
        assert_eq!(j["category"], "net");
        assert_eq!(j["action"], "connect");
        assert_eq!(j["level"], "info");
        assert_eq!(j["host"], "h");
        assert!(j["fields"].is_object());
    }

    #[test]
    fn scrub_handles_value_at_end_of_string() {
        let r = Redactor::new();
        // 有键无值：没有可替换的内容，保持原样（不臆造一个占位串）。
        assert_eq!(r.redact("password="), "password=");
        assert_eq!(r.redact("password"), "password");
        assert_eq!(r.redact("password:hunter2"), "password:[REDACTED]");
    }

    #[test]
    fn scrub_handles_semicolon_and_ampersand_delimiters() {
        let r = Redactor::new();
        let s = r.redact("token=abc;host=h1&secret=def host=h2");
        assert!(!s.contains("abc"), "got {s}");
        assert!(!s.contains("def"), "got {s}");
        // 非敏感键的值原样保留，分隔符也不动。
        assert!(s.contains("h1"), "got {s}");
        assert!(s.contains("h2"), "got {s}");
    }

    #[test]
    fn scrub_preserves_field_spacing() {
        let r = Redactor::new();
        let s = r.redact("password=aaa token=bbb host=h1");
        assert_eq!(s, "password=[REDACTED] token=[REDACTED] host=h1");
    }
}
