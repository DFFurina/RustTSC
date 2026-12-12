//! 本机账号登录校验与失败分类。
//!
//! 分类与错误码是纯逻辑，任何平台都能编译测试；真正的 `LogonUserW` 调用在
//! `win/account_win.rs`（unsafe 只允许出现在那里）。非 Windows 上 `logon_check`
//! 直接返回 `Unavailable`。

use crate::error::{Result, ServerError};

/// 登录校验失败的原因。`LogonUserW` 的 `GetLastError` 只有这几种可分辨。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogonFault {
    /// 用户名不存在或口令不对（Windows 不区分这两者）。
    BadUserOrPass,
    /// 账号被锁定（ERROR_ACCOUNT_LOCKED_OUT）。
    LockedOut,
    /// 口令已过期（ERROR_PASSWORD_EXPIRED）。
    PasswordExpired,
    /// 强制要求改口令（ERROR_PASSWORD_MUST_CHANGE）。
    PasswordMustChange,
    /// 账号被禁用（ERROR_ACCOUNT_DISABLED）。
    AccountDisabled,
    /// 账号受限（ERROR_ACCOUNT_RESTRICTION）。
    AccountRestricted,
    /// 登录时段不在允许范围内（ERROR_INVALID_LOGON_HOURS）。
    InvalidLogonHours,
    /// 该账号不被允许这种登录类型（ERROR_LOGON_TYPE_NOT_GRANTED / ERROR_INVALID_LOGON_TYPE）。
    /// 登录类型不被允许。带上原始码：1385 与 1367 是同一类原因但码不同，
    /// 折叠成一个变体会让 `code()` 丢失原始值（round-trip 测试就是这么抓到的）。
    LogonTypeNotGranted(u32),
    /// 本机账号校验不可用（非 Windows）。
    Unavailable,
    /// 其它 Win32 错误码，原样带上。
    Other(u32),
}

impl LogonFault {
    /// 日志用的原因名。
    pub const fn reason(self) -> &'static str {
        match self {
            Self::BadUserOrPass => "bad username or password",
            Self::LockedOut => "account locked out",
            Self::PasswordExpired => "password expired",
            Self::PasswordMustChange => "password must change",
            Self::AccountDisabled => "account disabled",
            Self::AccountRestricted => "account restricted",
            Self::InvalidLogonHours => "logon hours restricted",
            Self::LogonTypeNotGranted(_) => "logon type not granted",
            Self::Unavailable => "local account check unavailable",
            Self::Other(_) => "logon failed",
        }
    }

    /// 对应的 Win32 错误码；`Unavailable` 不是 Win32 错误，返回 0。
    pub const fn code(self) -> u32 {
        match self {
            Self::BadUserOrPass => WIN32_ERROR_LOGON_FAILURE,
            Self::LockedOut => WIN32_ERROR_ACCOUNT_LOCKED_OUT,
            Self::PasswordExpired => WIN32_ERROR_PASSWORD_EXPIRED,
            Self::PasswordMustChange => WIN32_ERROR_PASSWORD_MUST_CHANGE,
            Self::AccountDisabled => WIN32_ERROR_ACCOUNT_DISABLED,
            Self::AccountRestricted => WIN32_ERROR_ACCOUNT_RESTRICTION,
            Self::InvalidLogonHours => WIN32_ERROR_INVALID_LOGON_HOURS,
            Self::LogonTypeNotGranted(code) => code,
            Self::Unavailable => 0,
            Self::Other(code) => code,
        }
    }
}

impl core::fmt::Display for LogonFault {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} (win32 {})", self.reason(), self.code())
    }
}

/// Win32 错误码常量。数值跨版本固定，写在这里是为了让分类函数在非 Windows 上也能编译测试。
pub const WIN32_ERROR_LOGON_FAILURE: u32 = 1326;
/// 见 `WIN32_ERROR_LOGON_FAILURE`。
pub const WIN32_ERROR_ACCOUNT_LOCKED_OUT: u32 = 1909;
/// 见 `WIN32_ERROR_LOGON_FAILURE`。
pub const WIN32_ERROR_PASSWORD_EXPIRED: u32 = 1330;
/// 见 `WIN32_ERROR_LOGON_FAILURE`。
pub const WIN32_ERROR_PASSWORD_MUST_CHANGE: u32 = 1907;
/// 见 `WIN32_ERROR_LOGON_FAILURE`。
pub const WIN32_ERROR_ACCOUNT_DISABLED: u32 = 1331;
/// 见 `WIN32_ERROR_LOGON_FAILURE`。
pub const WIN32_ERROR_ACCOUNT_RESTRICTION: u32 = 1327;
/// 见 `WIN32_ERROR_LOGON_FAILURE`。
pub const WIN32_ERROR_INVALID_LOGON_HOURS: u32 = 1328;
/// 见 `WIN32_ERROR_LOGON_FAILURE`。
pub const WIN32_ERROR_LOGON_TYPE_NOT_GRANTED: u32 = 1385;
/// 见 `WIN32_ERROR_LOGON_FAILURE`。
pub const WIN32_ERROR_INVALID_LOGON_TYPE: u32 = 1367;

/// 把 Win32 错误码分类成可诊断的原因。锁定、过期、禁用不能混进「口令错」。
pub const fn classify(code: u32) -> LogonFault {
    match code {
        WIN32_ERROR_LOGON_FAILURE => LogonFault::BadUserOrPass,
        WIN32_ERROR_ACCOUNT_LOCKED_OUT => LogonFault::LockedOut,
        WIN32_ERROR_PASSWORD_EXPIRED => LogonFault::PasswordExpired,
        WIN32_ERROR_PASSWORD_MUST_CHANGE => LogonFault::PasswordMustChange,
        WIN32_ERROR_ACCOUNT_DISABLED => LogonFault::AccountDisabled,
        WIN32_ERROR_ACCOUNT_RESTRICTION => LogonFault::AccountRestricted,
        WIN32_ERROR_INVALID_LOGON_HOURS => LogonFault::InvalidLogonHours,
        WIN32_ERROR_LOGON_TYPE_NOT_GRANTED | WIN32_ERROR_INVALID_LOGON_TYPE => {
            LogonFault::LogonTypeNotGranted(code)
        }
        other => LogonFault::Other(other),
    }
}

/// 校验一组账号口令能否在本机登录。
pub fn logon_check(domain: &str, user: &str, pass: &str) -> core::result::Result<(), LogonFault> {
    #[cfg(windows)]
    {
        crate::win::account_win::logon_user(domain, user, pass).map_err(classify)
    }
    #[cfg(not(windows))]
    {
        let _ = (domain, user, pass);
        Err(LogonFault::Unavailable)
    }
}

/// 启动期用 `LogonUser` 验证配置账号在本机确实可登录。
pub fn verify_logon(domain: &str, user: &str, pass: &str) -> Result<()> {
    match logon_check(domain, user, pass) {
        Ok(()) => Ok(()),
        Err(f) => Err(ServerError::Config(format!(
            "LogonUser failed for `{user}`: {f}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locked_out_is_not_a_bad_password() {
        // 锁定账号必须单独分类：混进「口令错」会让日志和失败计数都读错。
        assert_eq!(classify(1909), LogonFault::LockedOut);
        assert_eq!(classify(1326), LogonFault::BadUserOrPass);
        assert_ne!(classify(1909), LogonFault::BadUserOrPass);
    }

    #[test]
    fn expired_and_disabled_are_distinct() {
        assert_eq!(classify(1330), LogonFault::PasswordExpired);
        assert_eq!(classify(1907), LogonFault::PasswordMustChange);
        assert_eq!(classify(1331), LogonFault::AccountDisabled);
        assert_eq!(classify(1327), LogonFault::AccountRestricted);
        assert_eq!(classify(1328), LogonFault::InvalidLogonHours);
    }

    #[test]
    fn logon_type_variants_share_one_fault() {
        assert_eq!(classify(1385), LogonFault::LogonTypeNotGranted(1385));
        assert_eq!(classify(1367), LogonFault::LogonTypeNotGranted(1367));
    }

    #[test]
    fn unknown_code_keeps_the_raw_value() {
        assert_eq!(classify(5), LogonFault::Other(5));
        assert_eq!(classify(5).code(), 5);
    }

    #[test]
    fn fault_codes_round_trip() {
        for c in [1326u32, 1909, 1330, 1907, 1331, 1327, 1328, 1385, 1367] {
            assert_eq!(classify(c).code(), c);
        }
        assert_eq!(LogonFault::Unavailable.code(), 0);
    }

    #[test]
    fn reason_strings_are_english() {
        assert_eq!(LogonFault::LockedOut.reason(), "account locked out");
        assert_eq!(LogonFault::BadUserOrPass.reason(), "bad username or password");
        assert!(LogonFault::BadUserOrPass.to_string().contains("win32 1326"));
    }
}
