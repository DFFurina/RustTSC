//! 命令行参数。只读 argv 与环境变量，绝不读 stdin——`main()` 到窗口可见之间
//! 不许有任何可能阻塞的 IO。

use rusttsc_net::CertPolicy;

use crate::session::SessionConfig;

/// 用法说明。
pub const USAGE: &str = "\
rusttsc-gui [options]

  --host <host>      RDP server (or RUSTTSC_HOST)
  --port <port>      RDP port, default 3389
  --user <user>      account name (or RUSTTSC_USER)
  --password <pw>    password (or RUSTTSC_PASSWORD; empty means no connect)
  --domain <dom>     AD domain
  --width <px>       requested desktop width, default 1280
  --height <px>      requested desktop height, default 800
  --cert <policy>    strict | tofu | insecure, default strict
  --tls13            require TLS 1.3
  --no-nla           disable CredSSP/NLA
  --no-dynamic-resolution
                     keep the local scaling only, never ask the server for a new size
  --demo             draw the built-in test pattern instead of waiting for pixels
  --self-test <ms>   render, print a STARTUP line, then exit after <ms> milliseconds
  --trace            enable debug logging
  -h, --help         this text
";

/// 解析结果。
#[derive(Debug, Clone)]
pub struct Args {
    /// 会话参数；`host` 为空表示不连。
    pub session: SessionConfig,
    /// 命令行顺序的错误信息。
    pub error: Option<String>,
    /// 强制画自检图案。
    pub demo: bool,
    /// 自检模式：跑多久之后退出。
    pub self_test_ms: Option<u64>,
    /// 打开调试日志。
    pub trace: bool,
}

impl Args {
    /// 从环境变量与 argv 建参数。
    pub fn from_env_and_args<I: IntoIterator<Item = String>>(argv: I) -> Self {
        let mut a = Args {
            session: SessionConfig {
                host: std::env::var("RUSTTSC_HOST").unwrap_or_default(),
                port: 3389,
                user: std::env::var("RUSTTSC_USER").unwrap_or_default(),
                password: std::env::var("RUSTTSC_PASSWORD").unwrap_or_default(),
                domain: std::env::var("RUSTTSC_DOMAIN")
                    .ok()
                    .filter(|s| !s.is_empty()),
                desktop: (1280, 800),
                require_tls13: false,
                nla: true,
                cert: CertPolicy::Strict,
                dynamic_resolution: true,
            },
            error: None,
            demo: false,
            self_test_ms: None,
            trace: false,
        };
        let mut it = argv.into_iter().skip(1).peekable();
        while let Some(arg) = it.next() {
            let mut next = |what: &str| -> Result<String, String> {
                it.next().ok_or_else(|| format!("{what} needs a value"))
            };
            let r: Result<(), String> = match arg.as_str() {
                "-h" | "--help" => {
                    a.error = Some(USAGE.to_string());
                    Ok(())
                }
                "--host" => next("--host").map(|v| a.session.host = v),
                "--port" => next("--port").and_then(|v| {
                    a.session.port = v.parse().map_err(|_| format!("bad port: {v}"))?;
                    Ok(())
                }),
                "--user" => next("--user").map(|v| a.session.user = v),
                "--password" => next("--password").map(|v| a.session.password = v),
                "--domain" => next("--domain").map(|v| a.session.domain = Some(v)),
                "--width" => next("--width").and_then(|v| {
                    a.session.desktop.0 = v.parse().map_err(|_| format!("bad width: {v}"))?;
                    Ok(())
                }),
                "--height" => next("--height").and_then(|v| {
                    a.session.desktop.1 = v.parse().map_err(|_| format!("bad height: {v}"))?;
                    Ok(())
                }),
                "--cert" => next("--cert").and_then(|v| {
                    a.session.cert = match v.as_str() {
                        "strict" => CertPolicy::Strict,
                        "insecure" => CertPolicy::Insecure,
                        "tofu" => CertPolicy::Tofu {
                            store: tofu_path(&a.session.host),
                        },
                        other => return Err(format!("bad cert policy: {other}")),
                    };
                    Ok(())
                }),
                "--tls13" => {
                    a.session.require_tls13 = true;
                    Ok(())
                }
                "--no-nla" => {
                    a.session.nla = false;
                    Ok(())
                }
                "--no-dynamic-resolution" => {
                    a.session.dynamic_resolution = false;
                    Ok(())
                }
                "--demo" => {
                    a.demo = true;
                    Ok(())
                }
                "--trace" => {
                    a.trace = true;
                    Ok(())
                }
                "--self-test" => next("--self-test").and_then(|v| {
                    a.self_test_ms = Some(v.parse().map_err(|_| format!("bad ms: {v}"))?);
                    Ok(())
                }),
                other => Err(format!("unknown argument: {other}")),
            };
            if let Err(e) = r {
                a.error = Some(e);
                break;
            }
        }
        a
    }
}

/// Tofu 指纹库路径：用户配置目录下按主机名分文件。
pub fn tofu_path(host: &str) -> std::path::PathBuf {
    let base = std::env::var_os("RUSTTSC_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(std::path::PathBuf::from))
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(std::path::PathBuf::from))
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    base.join("RustTSC")
        .join("tofu")
        .join(format!("{host}.txt"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Args {
        Args::from_env_and_args(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn defaults_are_strict_and_nla_on() {
        let a = parse(&["rusttsc-gui"]);
        assert_eq!(a.session.port, 3389);
        assert_eq!(a.session.desktop, (1280, 800));
        assert_eq!(a.session.cert, CertPolicy::Strict);
        assert!(a.session.nla);
        assert!(!a.session.require_tls13);
        assert!(a.session.dynamic_resolution, "默认跟随窗口尺寸");
        assert!(a.error.is_none());
    }

    #[test]
    fn dynamic_resolution_can_be_turned_off() {
        let a = parse(&["rusttsc-gui", "--no-dynamic-resolution"]);
        assert!(!a.session.dynamic_resolution);
        assert!(a.error.is_none());
    }

    #[test]
    fn flags_are_parsed() {
        let a = parse(&[
            "rusttsc-gui",
            "--host",
            "10.0.0.9",
            "--port",
            "3390",
            "--user",
            "bee",
            "--password",
            "pw",
            "--domain",
            "RUSTTSC",
            "--width",
            "1920",
            "--height",
            "1080",
            "--tls13",
            "--no-nla",
            "--demo",
            "--self-test",
            "2500",
        ]);
        assert_eq!(a.session.host, "10.0.0.9");
        assert_eq!(a.session.port, 3390);
        assert_eq!(a.session.user, "bee");
        assert_eq!(a.session.password, "pw");
        assert_eq!(a.session.domain.as_deref(), Some("RUSTTSC"));
        assert_eq!(a.session.desktop, (1920, 1080));
        assert!(a.session.require_tls13);
        assert!(!a.session.nla);
        assert!(a.demo);
        assert_eq!(a.self_test_ms, Some(2500));
        assert!(a.error.is_none());
    }

    #[test]
    fn tofu_policy_carries_a_store_path() {
        let a = parse(&["rusttsc-gui", "--host", "rdp.example", "--cert", "tofu"]);
        match &a.session.cert {
            CertPolicy::Tofu { store } => {
                let s = store.to_string_lossy().replace('\\', "/");
                assert!(s.ends_with("RustTSC/tofu/rdp.example.txt"), "got {s}");
            }
            other => panic!("expected Tofu, got {other:?}"),
        }
    }

    #[test]
    fn insecure_is_accepted() {
        let a = parse(&["rusttsc-gui", "--cert", "insecure"]);
        assert_eq!(a.session.cert, CertPolicy::Insecure);
    }

    #[test]
    fn bad_values_report_instead_of_panicking() {
        assert!(parse(&["rusttsc-gui", "--port", "nope"]).error.is_some());
        assert!(parse(&["rusttsc-gui", "--width"]).error.is_some());
        assert!(parse(&["rusttsc-gui", "--cert", "maybe"]).error.is_some());
        assert!(parse(&["rusttsc-gui", "--wat"]).error.is_some());
    }

    #[test]
    fn help_is_available() {
        let a = parse(&["rusttsc-gui", "--help"]);
        assert!(a.error.as_deref().unwrap_or("").contains("--host"));
    }

    #[test]
    fn session_config_is_built_the_way_the_bridge_expects() {
        let a = parse(&[
            "rusttsc-gui",
            "--host",
            "h",
            "--user",
            "u",
            "--password",
            "p",
        ]);
        let o = a.session.to_opts();
        assert_eq!(o.dial.host, "h");
        assert_eq!(o.user, "u");
        assert_eq!(a.session.label(), "h:3389");
    }
}
