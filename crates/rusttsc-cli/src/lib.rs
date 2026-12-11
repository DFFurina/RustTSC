//! RustTSC 命令行客户端。

use std::process::ExitCode;

pub mod args;
pub mod error;
pub mod net;
pub mod png;
pub mod run;

/// 入口，返回进程退出码。
pub fn main_entry() -> ExitCode {
    let argv: Vec<String> = std::env::args().collect();
    match args::Cli::parse(&argv) {
        Ok(cli) => match run::run(cli) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                // 出错信息走 stderr，正文英文。
                eprintln!("rusttsc: {e}");
                ExitCode::from(1)
            }
        },
        Err(args::ArgError::Help(text)) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rusttsc: {e}\n\n{HELP}");
            ExitCode::from(2)
        }
    }
}

/// 帮助文本。
pub const HELP: &str = "\
RustTSC - cross-platform RDP client

USAGE:
  rusttsc [OPTIONS] <host[:port]>
  rusttsc <file.rdp>
  rusttsc --dump-plan <host[:port]>

CONNECTION:
  /v:<host[:port]>        server address (also accepted as a bare argument)
  /u:<user>               user name
  /d:<domain>             domain
  /p:<password>           password (prefer RUSTTSC_PASSWORD env)
  /g:<gateway>            RD Gateway host
  /proxy:<url>            SOCKS5 (socks5://host:port) or HTTP CONNECT proxy
  /a:<cookie>             load balance info / pre-connect cookie

DISPLAY:
  /w:<width> /h:<height>  desktop size (default 1920x1080)
  /bpp:<8|15|16|24|32>    color depth (default 32)
  /f                      fullscreen
  /multimon               use all monitors

GRAPHICS:
  /codec:<auto|egfx|rfx|nsc|progressive|bitmap>   codec preference
  /fps:<n>                target frame rate (default from experience tier)
  /cache:<kb>             bitmap cache size hint

SECURITY:
  /cert:<strict|tofu|insecure>   certificate policy (default strict)
  /tls:<1.2|1.3>          minimum TLS version
  /nla:<on|off>           enable CredSSP/NLA (default on)
  /standard:<on|off>      allow Standard RDP Security fallback (default off)

EXPERIENCE:
  /type:<1..7|auto>       connection type; auto probes bandwidth
  /nobackground /nofontsmoothing /nodwm /nodrag /noanims /nothemes
  /perfcache              enable persistent bitmap cache

REDIRECTION:
  /clipboard:<on|off>     clipboard redirection (default on)
  /audio:<on|off>         audio playback (default off in CLI)

DIAGNOSTICS:
  /log:<level>            off|error|warn|info|debug|trace (default info)
  /dump-plan              print the connection plan and exit
  /metrics                print live metrics to stderr
  /dial:<sec>             full-stack connect through rusttsc-net; runs the session
                          loop for <sec> seconds when > 0 (TLS + NLA + connection
                          sequence, the path the GUI uses)
  /capture:<path>         write the last frame of the session loop to <path> as PNG
                          (needs /dial:<sec> with <sec> > 0)
  /timeout:<sec>          per-stage timeout (default 10)

  /help, /?               show this text

NOTES:
  No value is ever logged. Passwords from /p: are masked in diagnostics.
";
