#![allow(unsafe_code)]
//! 原因：`LogonUserW` 是 Win32 入口，需要 unsafe 调用与句柄关闭；
//! 这里只做「配置账号是否存在」的启动期校验，不保存任何口令。

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{LOGON32_LOGON_NETWORK, LOGON32_PROVIDER_DEFAULT, LogonUserW};

use crate::error::{Result, ServerError};

/// 用网络登录类型校验账号口令；成功即证明账号可登录。
pub fn verify_logon(domain: &str, user: &str, pass: &str) -> Result<()> {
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
        Err(e) => Err(ServerError::Config(format!(
            "LogonUser failed for `{user}`: {e}"
        ))),
    }
}

/// 转 UTF-16 并补 0 结尾。
fn wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}
