//! 剪贴板：文本、位图、文件列表。

use std::path::PathBuf;

use crate::PlatformError;

/// 剪贴板位图，BGRA8888 未预乘，行紧密排列，长度 = w*h*4。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClipImage {
    /// 宽（像素）。
    pub w: u32,
    /// 高（像素）。
    pub h: u32,
    /// BGRA 像素，长度必须是 w*h*4。
    pub bgra: Vec<u8>,
}

impl ClipImage {
    /// 新建，检查长度。
    pub fn new(w: u32, h: u32, bgra: Vec<u8>) -> Result<Self, PlatformError> {
        if bgra.len() != (w as usize) * (h as usize) * 4 {
            return Err(PlatformError::Bad("clipboard image size mismatch"));
        }
        Ok(Self { w, h, bgra })
    }
}

/// 剪贴板后端。所有方法都不保证系统剪贴板可用，调用方需容忍 Err。
pub trait Clipboard: Send {
    /// 读文本；系统里没有文本时返回 None。
    fn get_text(&mut self) -> Result<Option<String>, PlatformError>;

    /// 写文本。
    fn set_text(&mut self, s: &str) -> Result<(), PlatformError>;

    /// 读位图；没有位图或平台未实现时返回 Err/None。
    fn get_image(&mut self) -> Result<Option<ClipImage>, PlatformError> {
        Err(PlatformError::Unsupported("clipboard image"))
    }

    /// 写位图。
    fn set_image(&mut self, _img: &ClipImage) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("clipboard image"))
    }

    /// 读文件列表（CF_HDROP 等）。
    fn get_files(&mut self) -> Result<Vec<PathBuf>, PlatformError> {
        Err(PlatformError::Unsupported("clipboard file list"))
    }

    /// 写文件列表。
    fn set_files(&mut self, _paths: &[PathBuf]) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("clipboard file list"))
    }

    /// 剪贴板变化计数：数值变了说明内容被别的进程改过。用于决定是否上报 CLIPRDR。
    fn seq(&mut self) -> Result<u32, PlatformError> {
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_len_checked() {
        assert!(ClipImage::new(2, 2, vec![0; 16]).is_ok());
        assert!(ClipImage::new(2, 2, vec![0; 15]).is_err());
    }
}
