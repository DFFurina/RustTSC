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

use ironrdp_server::{Credentials, RdpServerSecurity};
use tracing::{info, warn};

use crate::config::Config;
use crate::error::{Result, ServerError};
use crate::tls::Identity;

/// 配置账号对应的凭据；没配账号时返回 `None`。
///
/// 这份凭据有两个用途：
/// - 纯 TLS 路径：`ServerAuth` 拿它跟客户端给的凭据比；
/// - HYBRID/HYBRID_EX 路径：必须交给 `RdpServer`（`set_credentials`），
///   acceptor 会用它构造 `AuthIdentity` 去应答 CredSSP 的 NTLM 挑战。
///   不传的话 acceptor 直接报 `no credentials while doing credssp`。
pub fn configured_account(cfg: &Config) -> Option<Credentials> {
    if cfg.auth.user.is_empty() {
        return None;
    }
    Some(Credentials {
        username: cfg.auth.user.clone(),
        password: cfg.auth.password.clone().unwrap_or_default(),
        // 空字符串的域必须归一成 None：客户端不填域时发的是 None，
        // 这里若保留 Some("")，双方都"填对了"却永远匹配不上。
        domain: Some(cfg.auth.domain.clone()).filter(|d| !d.is_empty()),
    })
}

/// 按配置组装安全层。
pub fn security(cfg: &Config, id: &Identity) -> Result<RdpServerSecurity> {
    let acceptor = id.acceptor()?;
    let want_nla = cfg.nla.enabled || cfg.nla.required;
    if want_nla {
        if cfg.auth.user.is_empty() {
            return Err(ServerError::cfg(
                "nla requires auth.user: the acceptor answers NTLM with the configured account",
            ));
        }
        if !cfg.tls.enabled {
            return Err(ServerError::cfg("nla requires tls"));
        }
        let user = cfg.auth.user.clone();
        let account = configured_account(cfg).filter(|c| !c.password.is_empty()).ok_or_else(|| {
            ServerError::cfg(
                "nla requires auth.password: the acceptor answers NTLM with the configured account",
            )
        })?;
        information(cfg, &user);
        if cfg.auth.verify_local_account {
            let pass = account.password.clone();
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

/// 纯 TLS 路径的凭据校验器：配置账号（或显式开的 `check_local_account`）→ `auth.allow_anonymous`。
///
/// 返回具体类型而不是 `dyn CredentialValidator`：会话收尾要读它的 `rejected()`
/// 来判断这条连接的凭据有没有真的被拒（决定要不要计一次登录失败）。
///
/// NLA 路径由 CredSSP 用配置账号自己校验，这里必须让位，否则会双重拒绝。
pub fn validator(cfg: &Config, guard: Arc<crate::handshake::LoginGuard>) -> Option<Arc<crate::auth::ServerAuth>> {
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
        // 口令和用户名缺一不可：acceptor 用它们做 NTLM 应答，缺了客户端会拿到
        // `no credentials while doing credssp`。
        let mut cfg = Config::default();
        cfg.nla.enabled = true;
        cfg.auth.user = "alice".into();
        let id = identity("nopass");
        let e = match security(&cfg, &id) {
            Ok(_) => panic!("nla without password must fail"),
            Err(e) => e,
        };
        // 消息必须**点名实际缺的那一项**。配置里 `auth.user` 是填了的，所以它不该
        // 出现在消息里——旧实现把两项一起列出来，这里才会断言 `auth.user`。
        let msg = e.to_string();
        assert!(msg.contains("auth.password"), "got: {msg}");
        assert!(
            !msg.contains("auth.user"),
            "auth.user is configured, so it must not be named as missing: {msg}"
        );
    }

    #[test]
    fn configured_account_is_handed_to_the_acceptor() {
        // 这条是 F3 的核心判据：有配置账号时 `configured_account` 必须真的有值，
        // 因为 `session.rs` 就是拿它去 `RdpServer::set_credentials` 的；返回 None 的话
        // acceptor 又会报 `no credentials while doing credssp`。
        let mut cfg = Config::default();
        assert!(
            configured_account(&cfg).is_none(),
            "no account configured must produce no credentials"
        );

        cfg.auth.user = "alice".into();
        cfg.auth.password = Some("secret".into());
        cfg.auth.domain = String::new();
        let creds = configured_account(&cfg).expect("configured account must produce credentials");
        assert_eq!(creds.username, "alice");
        assert_eq!(creds.password, "secret");
        assert!(creds.domain.is_none(), "empty domain must normalise to None");

        cfg.auth.domain = "RUSTTSC".into();
        assert_eq!(
            configured_account(&cfg).expect("cred").domain.as_deref(),
            Some("RUSTTSC")
        );
    }

    #[test]
    fn configured_account_applies_to_the_tls_path_too() {
        // 纯 TLS 路径同样要拿到这份凭据（校验器靠它比配置账号）。
        let mut cfg = Config::default();
        cfg.auth.user = "alice".into();
        cfg.auth.password = Some("secret".into());
        assert!(configured_account(&cfg).is_some());
        assert_eq!(
            configured_account(&cfg).expect("cred").password,
            "secret"
        );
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
