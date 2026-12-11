//! 注册表策略读取。
//!
//! Windows 上读 `\Client` 子键与 ADMX 父键两处，子键优先；非 Windows 给只读桩，
//! 保证调用方无需 `#[cfg]`。

/// 机器策略根
pub const POL_TS: &str = r"SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services";
/// 机器策略的客户端子键
pub const POL_TS_CLIENT: &str = r"SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services\Client";
/// 用户设置根
pub const HKCU_TSC: &str = r"Software\Microsoft\Terminal Server Client";

/// 从注册表读到的策略快照。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PolicySnapshot {
    /// `AllowSignedFiles`
    pub allow_signed_files: Option<bool>,
    /// `AllowUnsignedFiles`
    pub allow_unsigned_files: Option<bool>,
    /// `TrustedCertThumbprints`，已按分号拆分并去空白
    pub trusted_cert_thumbprints: Vec<String>,
    /// `RdpSignCertChainRevocationCheck`
    pub cert_chain_revocation_check: Option<bool>,
    /// 每主机历史
    pub mru: Vec<String>,
    /// 默认用户名
    pub default_username: Option<String>,
    /// 默认域
    pub default_domain: Option<String>,
    /// 读到的来源路径，用于日志排查
    pub sources: Vec<String>,
}

impl PolicySnapshot {
    /// 空快照，等价"无任何策略"。
    pub fn empty() -> Self {
        PolicySnapshot::default()
    }

    /// 拆 `TrustedCertThumbprints`：分号分隔，去空白（文档要求大写无空格）。
    pub fn parse_thumbprints(raw: &str) -> Vec<String> {
        raw.split(';')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use winreg::RegKey;

    /// 读一个 DWORD，键或值不存在返回 None。
    fn read_dword(root: &RegKey, path: &str, name: &str) -> Option<u32> {
        let k = root.open_subkey(path).ok()?;
        k.get_value::<u32, _>(name).ok()
    }

    /// 读一个字符串，键或值不存在返回 None。
    fn read_str(root: &RegKey, path: &str, name: &str) -> Option<String> {
        let k = root.open_subkey(path).ok()?;
        k.get_value::<String, _>(name).ok()
    }

    /// 遍历一个子键下的所有 `MRU*` 值，按编号排序。
    fn read_mru(root: &RegKey, path: &str) -> Vec<String> {
        let Ok(k) = root.open_subkey(path) else {
            return Vec::new();
        };
        let mut items: Vec<(u32, String)> = Vec::new();
        for v in k.enum_values().flatten() {
            let (name, _) = v;
            if let Some(num) = name.strip_prefix("MRU") {
                if let Ok(n) = num.parse::<u32>() {
                    if let Ok(s) = k.get_value::<String, _>(&name) {
                        items.push((n, s));
                    }
                }
            }
        }
        items.sort_by_key(|(n, _)| *n);
        items.into_iter().map(|(_, s)| s).collect()
    }

    /// 从两处策略键读同一值：`\Client` 子键优先，父键兜底。
    fn read_policy_dword(hklm: &RegKey, name: &str) -> Option<bool> {
        read_dword(hklm, POL_TS_CLIENT, name)
            .or_else(|| read_dword(hklm, POL_TS, name))
            .map(|v| v != 0)
    }

    /// 读全部客户端策略与每主机历史。
    pub fn load() -> PolicySnapshot {
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let mut snap = PolicySnapshot::empty();

        snap.allow_signed_files = read_policy_dword(&hklm, "AllowSignedFiles");
        snap.allow_unsigned_files = read_policy_dword(&hklm, "AllowUnsignedFiles");
        snap.cert_chain_revocation_check =
            read_policy_dword(&hklm, "RdpSignCertChainRevocationCheck");

        for path in [POL_TS_CLIENT, POL_TS] {
            if let Some(raw) = read_str(&hklm, path, "TrustedCertThumbprints") {
                snap.trusted_cert_thumbprints = PolicySnapshot::parse_thumbprints(&raw);
                break;
            }
        }
        for path in [POL_TS_CLIENT, POL_TS] {
            if read_dword(&hklm, path, "AllowSignedFiles").is_some()
                || read_dword(&hklm, path, "AllowUnsignedFiles").is_some()
            {
                snap.sources.push(format!("HKLM\\{path}"));
            }
        }

        let def = format!("{HKCU_TSC}\\Default");
        snap.mru = read_mru(&hkcu, &def);
        snap.default_username = read_str(&hkcu, &def, "DefaultUserName");
        snap.default_domain = read_str(&hkcu, &def, "DefaultDomain");
        if !snap.mru.is_empty() {
            snap.sources.push(format!("HKCU\\{def}"));
        }
        snap
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    /// 非 Windows：只读桩，返回空快照。
    pub fn load() -> PolicySnapshot {
        PolicySnapshot::empty()
    }
}

pub use imp::load;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_thumbprints_splits_and_trims() {
        let v = PolicySnapshot::parse_thumbprints("AABB;  CCDD ;;; EEFF ");
        assert_eq!(v, vec!["AABB", "CCDD", "EEFF"]);
    }

    #[test]
    fn parse_thumbprints_handles_single() {
        assert_eq!(
            PolicySnapshot::parse_thumbprints("AABBCCDD"),
            vec!["AABBCCDD"]
        );
    }

    #[test]
    fn parse_thumbprints_handles_empty() {
        assert!(PolicySnapshot::parse_thumbprints("").is_empty());
        assert!(PolicySnapshot::parse_thumbprints("  ;  ").is_empty());
    }

    #[test]
    fn empty_snapshot_has_no_overrides() {
        let s = PolicySnapshot::empty();
        assert!(s.allow_signed_files.is_none());
        assert!(s.allow_unsigned_files.is_none());
        assert!(s.trusted_cert_thumbprints.is_empty());
        assert!(s.mru.is_empty());
    }

    #[test]
    fn load_does_not_panic() {
        // 非 Windows 返回空快照；Windows 上读不到也只是空快照
        let s = load();
        assert!(s.trusted_cert_thumbprints.is_empty() || !s.trusted_cert_thumbprints.is_empty());
    }

    #[test]
    fn const_paths_are_well_formed() {
        assert!(POL_TS_CLIENT.starts_with(POL_TS));
        assert!(POL_TS.contains("Terminal Services"));
        assert!(HKCU_TSC.contains("Terminal Server Client"));
    }
}
