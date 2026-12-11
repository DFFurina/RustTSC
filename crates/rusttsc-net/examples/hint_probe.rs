//! Minimal decode check: feed our X.224 CR bytes into ironrdp's decoder.
//!
//! If this fails, `rusttsc-server` (which delegates to `ironrdp-server`) will never
//! answer our Connection Request, no matter how correct the rest of the stack is.

use ironrdp_async::FramedRead;
use ironrdp_pdu::{decode, find_size, nego::ConnectionRequest, x224::X224, X224_HINT};
use ironrdp_tokio::TokioFramed;
use tokio::io::{AsyncRead, ReadBuf};

/// 内存流：严格按 `ReadBuf::remaining()` 的容量喂数据，越界一字不写。
struct Mem(Vec<u8>, usize);

impl AsyncRead for Mem {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let remaining = buf.remaining();
        if remaining == 0 || self.1 >= self.0.len() {
            return std::task::Poll::Ready(Ok(()));
        }
        let n = (self.0.len() - self.1).min(remaining);
        buf.put_slice(&self.0[self.1..self.1 + n]);
        self.1 += n;
        std::task::Poll::Ready(Ok(()))
    }
}

fn main() {
    // 我们客户端实际发出的 X.224 CR：
    // TPKT(4) + LI(1) + CR(1) + DST-REF(2) + SRC-REF(2) + CLASS(1) + RDP_NEG_REQ(8) + cookie+CRLF(8)
    let cr: Vec<u8> = vec![
        0x03, 0x00, 0x25, 0x00, 0x21, 0xe0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x08, 0x00,
        0x03, 0x00, 0x00, 0x00, 0x52, 0x75, 0x73, 0x74, 0x54, 0x53, 0x43, 0x0d, 0x0a,
    ];
    println!("frame len = {}", cr.len());
    println!("find_size(bytes) = {:?}", find_size(&cr));

    let mut framed: TokioFramed<Mem> =
        TokioFramed::new_with_leftover(Mem(cr.clone(), 0), bytes::BytesMut::new());
    println!("buffered before read = {}", framed.get_inner().1.len());

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    rt.block_on(async {
        match framed.read_by_hint(&X224_HINT).await {
            Ok(pdu) => {
                let n = pdu.len();
                println!("read_by_hint OK len={n}");
                match decode::<X224<ConnectionRequest>>(&pdu) {
                    Ok(req) => println!(
                        "decode OK protocol={:?} flags={:?} has_nego={}",
                        req.0.protocol,
                        req.0.flags,
                        req.0.nego_data.is_some()
                    ),
                    Err(e) => println!("decode ERR = {e}"),
                }
            }
            Err(e) => println!("read_by_hint ERR = {e}"),
        }
    });
}
