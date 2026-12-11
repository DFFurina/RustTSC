//! Linux / macOS 剪贴板：调用系统自带工具，不引入额外依赖。
//!
//! macOS 用 pbcopy/pbpaste；Wayland 用 wl-copy/wl-paste；X11 用 xclip。

use std::io::Write;
use std::process::{Command, Stdio};

use crate::clip::Clipboard;
use crate::PlatformError;

/// 命令行工具后端。
///
/// `Pb` 只在 macOS 上被 `detect()` 选中，Linux 编译时因此没有构造点。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    dead_code,
    reason = "Pb is only selected on macOS; Linux builds never construct it"
)]
enum Backend {
    /// macOS pbcopy/pbpaste。
    Pb,
    /// Wayland wl-copy/wl-paste。
    Wl,
    /// X11 xclip。
    Xclip,
    /// 环境里没有可用工具。
    None,
}

/// 可用的剪贴板命令。
pub struct CmdClip {
    be: Backend,
    seq: u32,
}

impl CmdClip {
    /// 按环境变量挑一个后端。
    pub fn new() -> Self {
        Self {
            be: detect(),
            seq: 0,
        }
    }
}

impl Default for CmdClip {
    fn default() -> Self {
        Self::new()
    }
}

/// 选择后端。
fn detect() -> Backend {
    #[cfg(target_os = "macos")]
    {
        Backend::Pb
    }
    #[cfg(not(target_os = "macos"))]
    {
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            Backend::Wl
        } else if std::env::var_os("DISPLAY").is_some() {
            Backend::Xclip
        } else {
            Backend::None
        }
    }
}

impl Clipboard for CmdClip {
    fn get_text(&mut self) -> Result<Option<String>, PlatformError> {
        let out = match self.be {
            Backend::Pb => Command::new("pbpaste").output()?,
            Backend::Wl => Command::new("wl-paste").arg("--no-newline").output()?,
            Backend::Xclip => Command::new("xclip")
                .args(["-selection", "clipboard", "-o"])
                .output()?,
            Backend::None => return Err(PlatformError::Unsupported("clipboard command")),
        };
        if !out.status.success() {
            return Err(PlatformError::Refused("clipboard read"));
        }
        Ok(Some(String::from_utf8_lossy(&out.stdout).into_owned()))
    }

    fn set_text(&mut self, s: &str) -> Result<(), PlatformError> {
        let (cmd, args): (&str, &[&str]) = match self.be {
            Backend::Pb => ("pbcopy", &[]),
            Backend::Wl => ("wl-copy", &[]),
            Backend::Xclip => ("xclip", &["-selection", "clipboard"]),
            Backend::None => return Err(PlatformError::Unsupported("clipboard command")),
        };
        let mut ch = Command::new(cmd).args(args).stdin(Stdio::piped()).spawn()?;
        if let Some(si) = ch.stdin.as_mut() {
            si.write_all(s.as_bytes())?;
        }
        let st = ch.wait()?;
        if !st.success() {
            return Err(PlatformError::Refused("clipboard write"));
        }
        self.seq = self.seq.wrapping_add(1);
        Ok(())
    }

    fn seq(&mut self) -> Result<u32, PlatformError> {
        // 命令行后端拿不到系统级变化计数，只能报自己写过的次数。
        Ok(self.seq)
    }
}
