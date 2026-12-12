#![allow(unsafe_code)]
//! 原因：`LogonUserW` 是 Win32 入口，需要 unsafe 调用与句柄关闭；
//! 这里只做「这组用户名/口令是否有效」的校验，不保存任何口令。
//!
//! 分类与错误码常量在 `crate::logon`（纯逻辑，跨平台可编译）。

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
use windows::Win32::Security::{LogonUserW, LOGON32_LOGON_NETWORK, LOGON32_PROVIDER_DEFAULT};

/// 用网络登录类型校验一组账号口令，返回 Win32 错误码（成功为 0）。
///
/// 网络登录类型不需要交互式登录权限，只证明这组凭据有效。
pub fn logon_user(domain: &str, user: &str, pass: &str) -> core::result::Result<(), u32> {
    let user_w = wide(user);
    let pass_w = wide(pass);
    let domain_w = wide(domain);
    let domain_p = if domain.is_empty() {
        PCWSTR::null()
    } else {
        PCWSTR(domain_w.as_ptr())
    };
    let mut token = HANDLE::default();
    let r = unsafe {
        LogonUserW(
            PCWSTR(user_w.as_ptr()),
            domain_p,
            PCWSTR(pass_w.as_ptr()),
            LOGON32_LOGON_NETWORK,
            LOGON32_PROVIDER_DEFAULT,
            &mut token,
        )
    };
    match r {
        Ok(()) => {
            unsafe {
                let _ = CloseHandle(token);
            }
            Ok(())
        }
        // 必须先读 GetLastError：随后的 CloseHandle 会把错误码覆盖成 0。
        Err(_) => Err(unsafe { GetLastError() }.0),
    }
}

/// 转 UTF-16 并补 0 结尾。
fn wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}
