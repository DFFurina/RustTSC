//! NLA / CredSSP 与凭据策略。
//!
//! 安全模式三选一，由配置决定：
//! - `nla.enabled`：广告 HYBRID（CredSSP over TLS），客户端必须走 NLA；
//!   服务端 CredSSP 的 NTLM 应答由 `ironrdp-acceptor` 用配置账号（预置 AuthIdentity）做，
//!   所以这里的账号/口令是**必需**的，且必须与客户端输入一致；
//! - 仅 TLS：走 TLS 通道，凭据交给 `crate::auth::ServerAuth`：
//!   先比配置账号，没配就落到 `LogonUserW` 校验本机账号，都不行才看 `auth.allow_anonymous`；
//! - 都不开：明文 Standard RDP Security（仅调试，日志会告警）。
//!
//! 已知限制（见 GAPS.md 第 6 条）：`ironrdp-acceptor 0.10` 的 `credssp::CredentialsProxyImpl`
//! 是私有类型、`CredsspSequence::init` 是唯一构造入口，没有注入自定义 CredentialsProxy 的接缝，
//! 因此 NLA 路径无法改成对本机 SAM/AD 鉴权。

use std::sync::Arc;

use ironrdp_server::RdpServerSecurity;
use tracing::{info, warn};

use crate::config::Config;
use crate::error::{Result, ServerError};
use crate::tls::Identity;

/// 按配置组装安全层。
pub fn security(cfg: &Config, id: &Identity) -> Result<RdpServerSecurity> {
    let acceptor = id.acceptor()?;
    let want_nla = cfg.nla.enabled || cfg.nla.required;
    if want_nla {
        if cfg.auth.user.is_empty() {
            return Err(ServerError::cfg("nla requires auth.user"));
        }
        if !cfg.tls.enabled {
            return Err(ServerError::cfg("nla requires tls"));
        }
        let pass = cfg.auth.password.clone().ok_or_else(|| {
            ServerError::cfg(
                "nla requires auth.password: the acceptor answers NTLM with the configured account",
            )
        })?;
        let user = cfg.auth.user.clone();
        information(cfg, &user);
        if cfg.auth.verify_local_account {
            crate::logon::verify_logon(&cfg.auth.domain, &user, &pass)?;
        }
        return Ok(RdpServerSecurity::Hybrid((acceptor, id.pub_key())));
    }
    if cfg.tls.enabled {
        return Ok(RdpServerSecurity::Tls(acceptor));
    }
    warn!("tls disabled: credentials and session will be sent in cleartext");
    Ok(RdpServerSecurity::None)
}

/// NLA 路径每次启动都提示账号范围：这台机器上其余账号过不了 NLA。
fn information(cfg: &Config, user: &str) {
    if cfg.auth.verify_local_account {
        info!(user = %user, "nla account verified against the local machine");
    }
    info!(
        user = %user,
        "nla enabled: credssp answers ntlm with the configured account only"
    );
}

/// 纯 TLS 路径的凭据校验器：配置账号 → 本机账号 → `auth.allow_anonymous`。
///
/// NLA 路径由 CredSSP 自己校验（用配置账号），这里必须让位，否则会双重拒绝。
pub fn validator(
    cfg: &Config,
    guard: Arc<crate::handshake::LoginGuard>,
) -> Option<Arc<dyn ironrdp_server::CredentialValidator>> {
    if cfg.nla.enabled || cfg.nla.required {
        return None;
    }
    Some(Arc::new(crate::auth::ServerAuth::new(cfg.clone(), guard)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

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
    fn tls_path_defaults_to_a_validator() {
        // 改动后的语义：纯 TLS 一定有校验器，没配账号时由它默认拒绝。
        let cfg = Config::default();
        let guard = Arc::new(crate::handshake::LoginGuard::new(cfg.auth.clone()));
        assert!(
            validator(&cfg, Arc::clone(&guard)).is_some(),
            "tls path must always carry a validator"
        );
        let id = identity("tlsonly");
        assert!(matches!(
            security(&cfg, &id).expect("sec"),
            RdpServerSecurity::Tls(_)
        ));
    }

    #[test]
    fn nla_defers_to_credssp() {
        // HYBRID 路径由 CredSSP 自己校验，这里必须让位，否则会双重拒绝。
        let mut cfg = Config::default();
        cfg.auth.user = "probe".into();
        cfg.nla.enabled = true;
        let guard = Arc::new(crate::handshake::LoginGuard::new(cfg.auth.clone()));
        assert!(validator(&cfg, guard).is_none());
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
    fn nla_requires_password_for_the_ntlm_answer() {
        // 口令不是可选的：acceptor 拿它做 NTLM 应答，缺了就连不上。
        let mut cfg = Config::default();
        cfg.nla.enabled = true;
        cfg.auth.user = "alice".into();
        let id = identity("nopass");
        let e = match security(&cfg, &id) {
            Ok(_) => panic!("nla without password must fail"),
            Err(e) => e,
        };
        assert!(e.to_string().contains("auth.password"));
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
    fn without_tls_and_nla_security_is_none() {
        let mut cfg = Config::default();
        cfg.tls.enabled = false;
        let id = identity("plain");
        assert!(matches!(
            security(&cfg, &id).expect("sec"),
            RdpServerSecurity::None
        ));
    }
}
