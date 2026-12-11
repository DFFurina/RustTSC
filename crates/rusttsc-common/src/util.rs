//! 杂项工具：十六进制、路径、标识符。

use std::path::PathBuf;

/// 十六进制字符串，小写，无 0x 前缀。
pub fn hex(bytes: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(H[(b >> 4) as usize] as char);
        s.push(H[(b & 0x0f) as usize] as char);
    }
    s
}

/// 大写的 SHA-256 风格指纹：`AA:BB:CC:...`。
pub fn hex_colon_upper(bytes: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789ABCDEF";
    let mut s = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            s.push(':');
        }
        s.push(H[(b >> 4) as usize] as char);
        s.push(H[(b & 0x0f) as usize] as char);
    }
    s
}

/// 经典 hexdump，用于日志与调试输出。每行 16 字节。
pub fn hexdump(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 4 + 64);
    for (i, chunk) in bytes.chunks(16).enumerate() {
        s.push_str(&format!("{:08x}  ", i * 16));
        for (j, b) in chunk.iter().enumerate() {
            s.push_str(&format!("{:02x} ", b));
            if j == 7 {
                s.push(' ');
            }
        }
        for j in chunk.len()..16 {
            s.push_str("   ");
            if j == 7 {
                s.push(' ');
            }
        }
        s.push_str(" |");
        for b in chunk {
            s.push(if (0x20..0x7f).contains(b) {
                *b as char
            } else {
                '.'
            });
        }
        s.push_str("|\n");
    }
    s
}

/// 程序配置目录：
/// - Windows: `%APPDATA%\RustTSC`
/// - macOS: `~/Library/Application Support/RustTSC`
/// - Linux/其他: `$XDG_CONFIG_HOME/rusttsc` 或 `~/.config/rusttsc`
pub fn config_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(p) = std::env::var("APPDATA") {
            return PathBuf::from(p).join("RustTSC");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(h) = std::env::var("HOME") {
            return PathBuf::from(h).join("Library/Application Support/RustTSC");
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Ok(x) = std::env::var("XDG_CONFIG_HOME") {
            if !x.is_empty() {
                return PathBuf::from(x).join("rusttsc");
            }
        }
        if let Ok(h) = std::env::var("HOME") {
            return PathBuf::from(h).join(".config/rusttsc");
        }
    }
    PathBuf::from(".rusttsc")
}

/// 数据目录（缓存、日志、指纹库）。
pub fn data_dir() -> PathBuf {
    config_dir()
}

/// 隐藏口令的显示形式：只留长度。
pub fn mask_secret(s: &str) -> String {
    format!("<{} chars>", s.chars().count())
}

/// 生成一个短随机 ID 的字符集（不做加密用途，仅用于文件名/会话标签）。
pub fn short_id(seed: u64) -> String {
    const A: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut s = String::with_capacity(8);
    let mut v = seed;
    for _ in 0..8 {
        s.push(A[(v % 36) as usize] as char);
        v /= 36;
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_lowercase() {
        assert_eq!(hex(&[0x0a, 0xff]), "0aff");
    }

    #[test]
    fn hex_colon_upper_has_separators() {
        assert_eq!(hex_colon_upper(&[0xab, 0x01]), "AB:01");
    }

    #[test]
    fn hexdump_shows_ascii_column() {
        let d = hexdump(b"AB");
        assert!(d.contains("|AB|"));
    }

    #[test]
    fn config_dir_non_empty() {
        assert!(!config_dir().as_os_str().is_empty());
    }

    #[test]
    fn mask_hides_content() {
        assert_eq!(mask_secret("hunter2"), "<7 chars>");
    }

    #[test]
    fn short_id_deterministic() {
        assert_eq!(short_id(12345), short_id(12345));
        assert_eq!(short_id(1).len(), 8);
    }
}
