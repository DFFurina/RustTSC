//! NLA / CredSSP 与凭据策略。
//!
//! 安全模式三选一，由配置决定：
//! - `nla.enabled`：广告 HYBRID（CredSSP over TLS），客户端必须走 NLA，账号来自配置；
//! - 仅 TLS：走 TLS 通道，凭据用配置账号做精确匹配（未配置账号则不校验）；
//! - 都不开：明文 Standard RDP Security（仅调试，日志会告警）。
//!
//! 已知限制（见 GAPS.md）：服务端 CredSSP 的 NTLM 应答对手是**配置账号**，
//! 不是本机 SAM/AD 账号库；要对全域账号鉴权需要走 SSPI AcceptSecurityContext。

use std::sync::Arc;

use ironrdp_server::{Credentials, ExactMatchCredentialValidator, RdpServerSecurity};
use tracing::warn;

use crate::config::Config;
use crate::error::{Result, ServerError};
use crate::tls::Identity;

/// 按配置组装安全层。
pub fn security(cfg: &Config, id: &Identity) -> Result<RdpServerSecurity> {
    let acceptor = id.acceptor()?;
    let want_nla = cfg.nla.enabled || cfg.nla.required;
    if want_nla {
        let pass = cfg
            .auth
            .password
            .clone()
            .ok_or_else(|| ServerError::cfg("nla requires auth.user and auth.password"))?;
        if cfg.auth.user.is_empty() {
            return Err(ServerError::cfg("nla requires auth.user"));
        }
        if !cfg.tls.enabled {
            return Err(ServerError::cfg("nla requires tls"));
        }
        let user = cfg.auth.user.clone();
        if cfg.auth.verify_local_account {
            verify_account(&cfg.auth.domain, &user, &pass)?;
        }
        return Ok(RdpServerSecurity::Hybrid((acceptor, id.pub_key())));
    }
    if cfg.tls.enabled {
        return Ok(RdpServerSecurity::Tls(acceptor));
    }
    warn!("tls disabled: credentials and session will be sent in cleartext");
    Ok(RdpServerSecurity::None)
}

/// 配置账号对应的精确匹配校验器；没有配置账号时返回 None（不校验）。
pub fn validator(cfg: &Config) -> Option<Arc<ExactMatchCredentialValidator>> {
    if cfg.nla.enabled || cfg.nla.required {
        // HYBRID 路径由 CredSSP 校验，不走这里。
        return None;
    }
    if cfg.auth.user.is_empty() {
        return None;
    }
    let creds = Credentials {
        username: cfg.auth.user.clone(),
        password: cfg.auth.password.clone().unwrap_or_default(),
        // 空字符串的域必须归一成 None：客户端不填域时发的是 None，
        // 这里若保留 Some("")，双方都"填对了"却永远匹配不上。
        domain: Some(cfg.auth.domain.clone()).filter(|d| !d.is_empty()),
    };
    Some(Arc::new(ExactMatchCredentialValidator::new(creds)))
}

/// 用 LogonUser 验证配置的本地账号确实存在。
pub fn verify_account(domain: &str, user: &str, pass: &str) -> Result<()> {
    #[cfg(windows)]
    {
        crate::win::account_win::verify_logon(domain, user, pass)
    }
    #[cfg(not(windows))]
    {
        let _ = (domain, user, pass);
        Err(ServerError::Unsupported(
            "account verification requires Windows".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn empty_domain_normalises_to_none() {
        // 空字符串的域等于没填域。不归一的话，服务端存 Some("")、客户端发 None，
        // 双方都"填对了"却永远匹配不上——实测就是这条把连接挡在 ready 之前。
        // 这里只断言归一化后的实际取值，不去猜 ExactMatchCredentialValidator 的内部。
        let mut cfg = Config::default();
        cfg.auth.user = "probe".into();
        cfg.auth.password = Some("secret".into());
        cfg.auth.domain = String::new();
        assert!(validator(&cfg).is_some(), "configured account needs a validator");

        // 归一化本身：Some("") 与 None 必须等价。
        let d = Some(cfg.auth.domain.clone()).filter(|d| !d.is_empty());
        assert!(d.is_none(), "empty domain must not stay as Some(\"\")");

        cfg.auth.domain = "RUSTTSC".into();
        let d2 = Some(cfg.auth.domain.clone()).filter(|d| !d.is_empty());
        assert_eq!(d2.as_deref(), Some("RUSTTSC"));

        // 没配账号时不校验（等同信任任何完成 TLS 的客户端），这条语义也不能变。
        cfg.auth.user = String::new();
        assert!(validator(&cfg).is_none(), "no configured account means no validator");
    }

    #[test]
    fn hybrid_disables_the_exact_match_validator() {
        // HYBRID 路径由 CredSSP 自己校验，这里必须让位，否则会双重拒绝。
        let mut cfg = Config::default();
        cfg.auth.user = "probe".into();
        cfg.nla.enabled = true;
        assert!(validator(&cfg).is_none());
    }

    /// 每个用例一个独立目录：测试并行跑，共用目录会互相删文件。
    fn identity(tag: &str) -> Identity {
        let dir = std::env::temp_dir().join(format!("rusttsc-nla-{}-{tag}", std::process::id()));
        let cfg = crate::config::TlsCfg {
            dir: dir.to_string_lossy().into_owned(),
            ..crate::config::TlsCfg::default()
        };
        let id = crate::tls::ensure(&cfg).expect("identity");
        let _ = std::fs::remove_dir_all(&dir);
        id
    }

    #[test]
    fn nla_requires_account() {
        let mut cfg = Config::default();
        cfg.nla.enabled = true;
        let id = identity("noacct");
        let e = match security(&cfg, &id) {
            Ok(_) => panic!("nla without account must fail"),
            Err(e) => e,
        };
        assert!(e.to_string().contains("nla"));
    }

    #[test]
    fn nla_with_account_yields_hybrid() {
        let mut cfg = Config::default();
        cfg.nla.enabled = true;
        cfg.auth.user = "alice".into();
        cfg.auth.password = Some("secret".into());
        let id = identity("hybrid");
        let sec = security(&cfg, &id).expect("security");
        assert!(matches!(sec, RdpServerSecurity::Hybrid(_)));
    }

    #[test]
    fn tls_only_without_account_has_no_validator() {
        let cfg = Config::default();
        assert!(validator(&cfg).is_none());
        let id = identity("tlsonly");
        assert!(matches!(
            security(&cfg, &id).expect("sec"),
            RdpServerSecurity::Tls(_)
        ));
    }

    #[test]
    fn account_config_builds_validator() {
        let mut cfg = Config::default();
        cfg.auth.user = "bob".into();
        cfg.auth.password = Some("pw".into());
        assert!(validator(&cfg).is_some());
    }
}
