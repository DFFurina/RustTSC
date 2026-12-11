//! 能力集：服务端广告的位图编码器裁剪。
//!
//! 客户端只会选我们广告过的编码器；广告得越多，协商越慢、可被利用的面越大，
//! 所以这里按配置逐项开关，默认给 RemoteFX + NSCodec + 原始位图。
//! 具体选哪个由客户端能力协商决定，协商结果由 ironrdp-server 内部传给编码器。

use ironrdp::pdu::rdp::capability_sets::{
    BitmapCodecs, Codec, CodecProperty, NsCodec, RemoteFxContainer,
};
use tracing::debug;

use crate::config::CodecCfg;

/// 默认的 MultifragmentUpdate 重组缓冲上限（8 MB），过大会被 mstsc 拒绝。
pub const MAX_REQUEST_SIZE: u32 = 8 * 1024 * 1024;

/// 广告给客户端的能力集与相关上限。
#[derive(Debug, Clone)]
pub struct CapsPlan {
    /// 位图编码器列表。
    pub codecs: BitmapCodecs,
    /// 单个 FastPath 更新的重组上限。
    pub max_request_size: u32,
}

/// 按配置构造能力集。
pub fn plan(cfg: &CodecCfg) -> CapsPlan {
    let mut codecs = Vec::new();
    if cfg.rfx {
        codecs.push(Codec {
            id: 0,
            property: CodecProperty::RemoteFx(RemoteFxContainer::ServerContainer(1)),
        });
    }
    if cfg.image_rfx {
        codecs.push(Codec {
            id: 0,
            property: CodecProperty::ImageRemoteFx(RemoteFxContainer::ServerContainer(1)),
        });
    }
    if cfg.nsc {
        codecs.push(Codec {
            id: 0,
            property: CodecProperty::NsCodec(NsCodec {
                is_dynamic_fidelity_allowed: true,
                is_subsampling_allowed: true,
                color_loss_level: 2,
            }),
        });
    }
    let plan = CapsPlan {
        codecs: BitmapCodecs(codecs),
        max_request_size: MAX_REQUEST_SIZE,
    };
    debug!(
        codecs = plan.codecs.0.len(),
        max_request_size = plan.max_request_size,
        "bitmap codecs advertised"
    );
    plan
}

/// 广告名列表，用于日志与自检输出。
pub fn names(cfg: &CodecCfg) -> Vec<&'static str> {
    let mut v = Vec::new();
    if cfg.rfx {
        v.push("remotefx");
    }
    if cfg.image_rfx {
        v.push("image-remotefx");
    }
    if cfg.nsc {
        v.push("nscodec");
    }
    v.push("bitmap-rle");
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_advertises_rfx_and_nsc() {
        let cfg = CodecCfg::default();
        let p = plan(&cfg);
        assert_eq!(p.codecs.0.len(), 3);
        let has_rfx = p
            .codecs
            .0
            .iter()
            .any(|c| matches!(c.property, CodecProperty::RemoteFx(_)));
        let has_nsc = p
            .codecs
            .0
            .iter()
            .any(|c| matches!(c.property, CodecProperty::NsCodec(_)));
        assert!(has_rfx && has_nsc);
        assert_eq!(
            names(&cfg),
            vec!["remotefx", "image-remotefx", "nscodec", "bitmap-rle"]
        );
    }

    #[test]
    fn all_off_leaves_raw_bitmap() {
        let cfg = CodecCfg {
            rfx: false,
            image_rfx: false,
            nsc: false,
            ..CodecCfg::default()
        };
        let p = plan(&cfg);
        assert!(p.codecs.0.is_empty());
        assert_eq!(names(&cfg), vec!["bitmap-rle"]);
    }
}
