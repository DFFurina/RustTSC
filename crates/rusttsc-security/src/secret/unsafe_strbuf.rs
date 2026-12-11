#![allow(unsafe_code)]
//! `String` 缓冲的就地擦除。
//!
//! # 为什么允许 unsafe
//!
//! 「把一段已经交给别人的 `String` 的底层缓冲写零，但不改变它的长度」在安全 Rust 里
//! 做不到：`String::clear`/`truncate` 只改长度不写缓冲，`as_bytes_mut` 是 unsafe。
//! 而这条操作对本 crate 的凭据路径有意义——口令从 `String` 拷进 [`crate::SecretString`]
//! 之后，源 `String` 仍会在堆上留一份明文直到被释放。
//!
//! 作用域被压到最小：只做「按字节写 0」，不改变长度、不改变容量、不改变 UTF-8 有效性
//! （写 0 得到的是合法的 NUL 字符，仍是合法 UTF-8），因此**不需要 `unsafe` 的
//! `unsafe` 前提也不会产生悬垂指针**：切片来自 `String` 自己的缓冲，写 0 不触碰长度字段。
//!
//! 这是本 crate 单处为「给标准库类型补缺失的安全接口」而开的口子；除本文件与
//! `lock/sys.rs`（裸 FFI）外没有其他 unsafe。

/// 把 `String` 的底层字节缓冲逐字节覆写为 0，**保持长度**。
///
/// 写 0 得到 NUL 字符，是合法 UTF-8，因此 `String` 的不变量仍然成立。
pub fn zeroize_string_bytes(s: &mut String) {
    // SAFETY: 只写 0，不改变长度/容量，也不移动缓冲。
    // 写 0 得到 NUL 字符，仍是合法 UTF-8，因此 String 的不变量（内容为合法 UTF-8）成立。
    let bytes = unsafe { s.as_mut_vec() };
    for b in bytes.iter_mut() {
        *b = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zeroizes_and_keeps_length() {
        let mut s = String::from("hunter2");
        let len = s.len();
        zeroize_string_bytes(&mut s);
        assert_eq!(s.len(), len, "length must be preserved");
        assert!(s.as_bytes().iter().all(|b| *b == 0));
    }

    #[test]
    fn result_is_still_valid_utf8_and_byte_length_holds() {
        let mut s = String::from("口令 with unicode");
        let n_bytes = s.len();
        let n_chars = s.chars().count();
        assert!(n_bytes > n_chars, "CJK 字符应占多字节");
        zeroize_string_bytes(&mut s);
        // 逐字节写 0：**字节长度**保持（这是 iodized 语义的契约）；
        // 字符数会变，因为一个 3 字节的 CJK 字符被拆成 3 个 NUL 字符。
        assert_eq!(s.len(), n_bytes, "byte length must be preserved");
        assert_eq!(s.as_bytes(), vec![0u8; n_bytes].as_slice());
        // 结果仍是合法 UTF-8（NUL 是合法字符），String 的不变量未被破坏。
        assert!(s.chars().all(|c| c == '\0'));
        assert!(s.chars().count() > n_chars);
    }

    #[test]
    fn empty_string_is_a_noop() {
        let mut s = String::new();
        zeroize_string_bytes(&mut s);
        assert!(s.is_empty());
    }
}
