//! 纯 TLS 路径的凭据校验策略。
//!
//! 校验顺序（`auth.user` 为空时跳过第一步）：
//! 1. 配置账号精确匹配（沿用原来的语义）；
//! 2. 本机账号：Windows 上走 `LogonUserW`（`LOGON32_LOGON_NETWORK`）真的校验用户名/口令，
//!    失败按 Win32 错误码分类（锁定 / 过期 / 禁用 / 口令错）并打 warn 日志；
//! 3. `auth.allow_anonymous` 为真才无条件放行，默认 false —— 没配账号时默认拒绝。
//!
//! 限速：`CredentialValidator` 拿不到客户端来源 IP，这里的失败计入 `LoginGuard` 的全局桶，
//! 判定用的是同一份 `auth.max_fails` / `fail_window_sec` / `lock_sec`。

use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use ironrdp_server::{CredentialDecision, CredentialValidationError, CredentialValidator, Credentials};
use tracing::{debug, info, warn};

use crate::config::Config;
use crate::handshake::LoginGuard;
use crate::logon::{logon_check, LogonFault};

/// 被拒绝的原因。`AuthReject::reason()` 是给日志用的英文短句。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthReject {
    /// 配置了账号但客户端给的这组不正确。
    ConfiguredAccountMismatch,
    /// 本机账号校验失败，带分类原因。
    LocalAccount(LogonFault),
    /// 没配账号，且 `auth.allow_anonymous` 没打开。
    AnonymousDenied,
}

impl AuthReject {
    /// 日志用原因名。
    pub const fn reason(self) -> &'static str {
        match self {
            Self::ConfiguredAccountMismatch => "does not match the configured account",
            Self::LocalAccount(_) => "local account check failed",
            Self::AnonymousDenied => "no account configured and anonymous login is disabled",
        }
    }

    /// 细分原因（仅本机账号失败时有值）。
    pub const fn fault(self) -> Option<LogonFault> {
        match self {
            Self::LocalAccount(f) => Some(f),
            _ => None,
        }
    }
}

/// 校验实现。
pub struct ServerAuth {
    cfg: Config,
    guard: Arc<LoginGuard>,
    /// 凭据被拒的**全局世代计数**。
    ///
    /// 不能用一个 `AtomicBool`「本会话是否拒过」：`ServerAuth` 是 `Arc` 全体会话共享的
    /// 一份（`session.rs` 的 `Sessions.validator`），一个客户端的坏凭据会把标志置上，
    /// 于是**其它**会话收尾时读到的也是 `true`，被记成登录失败——等于把刚修好的
    /// 「看门狗超时不该计失败」又绕回来了。
    ///
    /// 改用世代计数：每个会话在开始前记下基线，收尾时比一次，只有**自己这条期间**
    /// 发生过拒绝才算。`validate` 与会话收尾跑在同一条会话任务上（`run_connection`
    /// 内同步调用），所以比较不会有竞态。
    rejects: AtomicU64,
}

/// 全局失败桶的键：来源 IP 在 `CredentialValidator` 里拿不到，用未指定地址占位。
const GLOBAL_BUCKET: IpAddr = IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED);

impl ServerAuth {
    /// 新建。
    pub fn new(cfg: Config, guard: Arc<LoginGuard>) -> Self {
        Self {
            cfg,
            guard,
            rejects: AtomicU64::new(0),
        }
    }

    /// 当前拒绝世代。会话开始前取一次当基线。
    pub fn rejects(&self) -> u64 {
        self.rejects.load(Ordering::Relaxed)
    }

    /// 从 `base` 到现在这段期间是否发生过凭据拒绝。
    ///
    /// 会话收尾用它区分「凭据真的被拒」和「握手被看门狗掐断/协议出错」：
    /// 只有前者该计入登录失败（见 `session.rs` 的会话收尾）。
    pub fn rejected_since(&self, base: u64) -> bool {
        self.rejects() != base
    }

    /// 配置账号是否配置齐全（用户名 + 口令）。
    fn configured(&self) -> bool {
        !self.cfg.auth.user.is_empty() && self.cfg.auth.password.is_some()
    }

    /// 与配置账号比对；没配账号时返回 `None`，表示「这一步不表态」。
    fn match_configured(&self, creds: &Credentials) -> Option<core::result::Result<(), AuthReject>> {
        if !self.configured() {
            return None;
        }
        let expected = Credentials {
            username: self.cfg.auth.user.clone(),
            password: self.cfg.auth.password.clone().unwrap_or_default(),
            // 空域必须归一成 None，否则客户端不填域时永远匹配不上。
            domain: Some(self.cfg.auth.domain.clone()).filter(|d| !d.is_empty()),
        };
        // 域沿用精确匹配；用户名按 ASCII 大小写不敏感比，贴近 Windows 账号名语义。
        //
        // 客户端的空域串也要归一成 None：只归一配置侧是不够的，客户端发
        // `Some("")` 而配置侧是 `None` 时同样永远匹配不上——这一条测试抓到过一次。
        let got_domain = creds.domain.clone().filter(|d| !d.is_empty());
        let same = creds.password == expected.password
            && username_eq(&creds.username, &expected.username)
            && got_domain == expected.domain;
        Some(if same { Ok(()) } else { Err(AuthReject::ConfiguredAccountMismatch) })
    }

    /// 本机账号校验。
    fn check_local(&self, creds: &Credentials) -> core::result::Result<(), AuthReject> {
        let domain = creds.domain.clone().unwrap_or_default();
        match logon_check(&domain, &creds.username, &creds.password) {
            Ok(()) => Ok(()),
            Err(f) => {
                debug!(fault = %f, user = %creds.username, "local account check failed");
                Err(AuthReject::LocalAccount(f))
            }
        }
    }

    /// 校验一组凭据。
    ///
    /// 优先级是**互斥**的，不能叠加：
    /// 1. 配了账号 → 只比配置账号。此时**不再回落到本机校验**——否则匹配失败会被
    ///    本机校验的失败覆盖，日志里看到的是 `LocalAccount(...)` 而不是「配置账号不
    ///    匹配」，排查时会被带偏；而且那等于拿没配过的账号去试一次真实登录。
    /// 2. 没配账号 → 只由 `allow_anonymous` 决定。默认拒绝，这是安全默认；
    ///    放行必须显式打开。这条分支**不调用**本机校验：那会让「没配账号」的机器
    ///    对外表现为一个可爆破的登录入口。
    pub fn decide(&self, creds: &Credentials) -> core::result::Result<(), AuthReject> {
        if self.configured() {
            return self
                .match_configured(creds)
                .unwrap_or(Err(AuthReject::ConfiguredAccountMismatch));
        }
        // 没配账号时，先看是否显式允许拿本机账号校验（默认关）。
        if self.cfg.auth.check_local_account {
            match self.check_local(creds) {
                Ok(()) => return Ok(()),
                Err(reject) => {
                    if self.cfg.auth.allow_anonymous {
                        debug!(reason = reject.reason(), "anonymous login allowed by config");
                        return Ok(());
                    }
                    return Err(reject);
                }
            }
        }
        if self.cfg.auth.allow_anonymous {
            debug!(user = %creds.username, "anonymous login allowed by config");
            return Ok(());
        }
        Err(AuthReject::AnonymousDenied)
    }
}

#[async_trait::async_trait]
impl CredentialValidator for ServerAuth {
    async fn validate(
        &self,
        credentials: &Credentials,
    ) -> core::result::Result<CredentialDecision, CredentialValidationError> {
        Ok(self.check(credentials))
    }
}

impl ServerAuth {
    /// 校验并把结果落到计数器/标志上。
    ///
    /// 与 `validate` 分开是为了让状态机能在不启异步运行时的前提下单测；
    /// `validate` 只是它的异步外壳。
    fn check(&self, credentials: &Credentials) -> CredentialDecision {
        match self.decide(credentials) {
            Ok(()) => {
                self.guard.success(GLOBAL_BUCKET);
                info!(user = %credentials.username, "credentials accepted");
                CredentialDecision::Accept
            }
            Err(reject) => {
                // 每次拒绝都推进世代，会话收尾靠基线比较认出「自己这条被拒过」。
                self.rejects.fetch_add(1, Ordering::Relaxed);
                // 兜底计数：按 IP 的那份由会话层记，这里保证「有失败发生过」也有人看得到。
                self.guard.fail(GLOBAL_BUCKET);
                match reject.fault() {
                    Some(f) => warn!(
                        user = %credentials.username,
                        reason = reject.reason(),
                        win32 = f.code(),
                        "credentials rejected: {f}"
                    ),
                    None => warn!(
                        user = %credentials.username,
                        reason = reject.reason(),
                        "credentials rejected"
                    ),
                }
                CredentialDecision::Reject
            }
        }
    }
}

/// ASCII 大小写不敏感的用户名比较。
fn username_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.eq_ignore_ascii_case(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    /// 取一条 `reject` 的判定：`decide` 只在 Any 平台上做纯字符串判断。
    fn reject(cfg: &Config, user: &str, pass: &str, domain: Option<&str>) -> AuthReject {
        let auth = ServerAuth::new(cfg.clone(), Arc::new(LoginGuard::new(cfg.auth.clone())));
        auth.decide(&Credentials {
            username: user.into(),
            password: pass.into(),
            domain: domain.map(str::to_owned),
        })
        .expect_err("must be rejected")
    }

    #[test]
    fn no_account_and_default_config_denies() {
        // 默认最严：没配账号、没开匿名开关 → 拒绝。
        let cfg = Config::default();
        assert!(!cfg.auth.allow_anonymous, "anonymous must default to off");
        assert_eq!(
            reject(&cfg, "anyone", "anything", None),
            AuthReject::AnonymousDenied
        );
    }

    #[test]
    fn anonymous_only_when_explicitly_enabled() {
        let mut cfg = Config::default();
        cfg.auth.allow_anonymous = true;
        let auth = ServerAuth::new(cfg.clone(), Arc::new(LoginGuard::new(cfg.auth.clone())));
        assert!(auth
            .decide(&Credentials {
                username: "anyone".into(),
                password: "anything".into(),
                domain: None,
            })
            .is_ok());
    }

    #[test]
    fn configured_account_mismatch_is_reported_as_such() {
        let cfg = Config {
            auth: crate::config::AuthCfg {
                user: "alice".into(),
                password: Some("secret".into()),
                ..crate::config::AuthCfg::default()
            },
            ..Config::default()
        };
        // 口令错
        assert_eq!(
            reject(&cfg, "alice", "wrong", None),
            AuthReject::ConfiguredAccountMismatch
        );
        // 用户名大小写不敏感
        let auth = ServerAuth::new(cfg.clone(), Arc::new(LoginGuard::new(cfg.auth.clone())));
        assert!(auth
            .decide(&Credentials {
                username: "ALICE".into(),
                password: "secret".into(),
                domain: None,
            })
            .is_ok());
        // 域必须一致
        assert_eq!(
            reject(&cfg, "alice", "secret", Some("OTHER")),
            AuthReject::ConfiguredAccountMismatch
        );
        // 空域等价于不填域
        let auth = ServerAuth::new(cfg.clone(), Arc::new(LoginGuard::new(cfg.auth.clone())));
        assert!(auth
            .decide(&Credentials {
                username: "alice".into(),
                password: "secret".into(),
                domain: Some(String::new()),
            })
            .is_ok());
    }

    #[test]
    fn configured_account_does_not_fall_through_to_local_account() {
        // 配了账号就是唯一接受集合，本机真账号也不能顶替（改动前的语义）。
        let mut cfg = Config::default();
        cfg.auth.user = "alice".into();
        cfg.auth.password = Some("secret".into());
        assert_eq!(
            reject(&cfg, "bob", "secret", None),
            AuthReject::ConfiguredAccountMismatch
        );
    }

    #[test]
    fn reject_generation_tracks_the_validate_path() {
        // 会话收尾要判「凭据真被拒」还是「握手被掐断」：只认**自己这条会话期间**
        // 发生过的拒绝，所以基线之外的世代变化才算数。
        let mut cfg = Config::default();
        cfg.auth.user = "alice".into();
        cfg.auth.password = Some("secret".into());
        let auth = ServerAuth::new(cfg.clone(), Arc::new(LoginGuard::new(cfg.auth.clone())));

        // 一条干净会话：基线取得多少，收尾时就还是多少。
        let baseline = auth.rejects();
        assert!(
            !auth.rejected_since(baseline),
            "a session that saw nothing must not count as rejected"
        );

        let wrong = Credentials {
            username: "alice".into(),
            password: "wrong".into(),
            domain: None,
        };
        assert_eq!(auth.check(&wrong), CredentialDecision::Reject);
        assert!(
            auth.rejected_since(baseline),
            "a rejection inside the window must be visible"
        );

        // 关键：另一条会话在**同一时刻之后**才开始。它必须看不到上一次的拒绝，
        // 否则一个客户端的坏凭据会把所有其它会话都记成登录失败。
        let second = auth.rejects();
        assert!(
            !auth.rejected_since(second),
            "a later session must not inherit someone else's rejection"
        );

        let right = Credentials {
            username: "alice".into(),
            password: "secret".into(),
            domain: None,
        };
        assert_eq!(auth.check(&right), CredentialDecision::Accept);
        assert!(
            !auth.rejected_since(second),
            "accepting must not move the generation"
        );
    }

    #[test]
    fn reject_reasons_are_english_and_distinct() {
        assert_eq!(
            AuthReject::AnonymousDenied.reason(),
            "no account configured and anonymous login is disabled"
        );
        assert_eq!(
            AuthReject::ConfiguredAccountMismatch.reason(),
            "does not match the configured account"
        );
        assert!(AuthReject::AnonymousDenied.fault().is_none());
        let f = LogonFault::LockedOut;
        assert_eq!(AuthReject::LocalAccount(f).fault(), Some(f));
    }

    #[cfg(not(windows))]
    #[test]
    fn local_check_is_unavailable_off_windows() {
        // 默认：没配账号就是拒绝，连本机校验都不走——所以原因是「匿名被拒」，
        // 不是「本机校验不可用」。
        let cfg = Config::default();
        assert_eq!(
            reject(&cfg, "anyone", "x", None),
            AuthReject::AnonymousDenied,
            "an unconfigured server must deny instead of trying a local check"
        );

        // 显式打开本机校验后，非 Windows 上才退化成「不可用」。
        let mut cfg2 = Config::default();
        cfg2.auth.check_local_account = true;
        assert_eq!(
            reject(&cfg2, "anyone", "x", None),
            AuthReject::LocalAccount(LogonFault::Unavailable)
        );

        // 再打开匿名开关就放行。
        cfg2.auth.allow_anonymous = true;
        assert!(
            ServerAuth::new(cfg2.clone(), Arc::new(LoginGuard::new(cfg2.auth.clone())))
                .decide(&Credentials {
                    username: "anyone".into(),
                    password: "x".into(),
                    domain: None,
                })
                .is_ok(),
            "allow_anonymous must let an unconfigurable local check through"
        );
    }
}
