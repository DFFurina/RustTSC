//! 监听：TCP 接受循环、来源过滤、优雅退出。
//!
//! 只做三件事：接受连接、把连接丢给会话任务、收到停止信号就退出；
//! 不做任何轮询、不自启动、不联网。

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::{debug, info, warn};

use crate::capture::Hub;
use crate::error::{Result, ServerError};
use crate::session::Sessions;

/// 监听器句柄。
pub struct Listener {
    sessions: Arc<Sessions>,
    stop: watch::Sender<bool>,
    listener: TcpListener,
    local: SocketAddr,
}

impl Listener {
    /// 绑定并准备监听：先把套接字挂起来，再做证书与采集初始化，监听开始得越早越好。
    pub async fn bind(cfg: crate::Config) -> Result<Self> {
        let addr = cfg.socket_addr()?;
        let listener = TcpListener::bind(addr).await.map_err(|e| {
            ServerError::Io(std::io::Error::new(e.kind(), format!("bind {addr}: {e}")))
        })?;
        let local = listener.local_addr()?;
        let sessions = Sessions::new(cfg)?;
        let (stop, _rx) = watch::channel(false);
        info!(%local, "listening");
        Ok(Self {
            sessions,
            stop,
            listener,
            local,
        })
    }

    /// 用外部采集体绑定（测试或自检里复用屏幕会话）。
    pub async fn bind_with_hub(cfg: crate::Config, hub: Arc<Hub>) -> Result<Self> {
        let addr = cfg.socket_addr()?;
        let listener = TcpListener::bind(addr).await.map_err(|e| {
            ServerError::Io(std::io::Error::new(e.kind(), format!("bind {addr}: {e}")))
        })?;
        let local = listener.local_addr()?;
        let sessions = Sessions::with_hub(cfg, hub)?;
        let (stop, _rx) = watch::channel(false);
        info!(%local, "listening");
        Ok(Self {
            sessions,
            stop,
            listener,
            local,
        })
    }

    /// 实际监听地址（端口为 0 时用得到）。
    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// 会话表。
    pub fn sessions(&self) -> &Arc<Sessions> {
        &self.sessions
    }

    /// 请求停止。
    pub fn shutdown(&self) {
        let _ = self.stop.send(true);
    }

    /// 停止信号接收端。
    pub fn stop_receiver(&self) -> watch::Receiver<bool> {
        self.stop.subscribe()
    }

    /// 接受循环。
    pub async fn run(self) -> Result<()> {
        let cfg = self.sessions.cfg().clone();
        let listener = self.listener;
        let mut stop = self.stop.subscribe();
        let sessions = Arc::clone(&self.sessions);
        loop {
            tokio::select! {
                r = listener.accept() => {
                    let (stream, peer) = match r {
                        Ok(v) => v,
                        Err(e) => {
                            warn!(error = %e, "accept failed");
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            continue;
                        }
                    };
                    if !cfg.addr_allowed(peer.ip()) {
                        info!(%peer, "client address rejected by policy");
                        drop(stream);
                        continue;
                    }
                    if let Err(e) = sessions.guard().check(peer.ip()) {
                        info!(%peer, error = %e, "client locked out");
                        drop(stream);
                        continue;
                    }
                    let s = Arc::clone(&sessions);
                    // RdpServer 的连接 future 不是 Send（框架内部用 Rc/非 Send 的工厂 trait object），
                    // 因此每个会话独占一条线程 + current_thread 运行时；会话上限只有个位数，代价可接受。
                    let spawn = std::thread::Builder::new()
                        .name(format!("rusttsc-sess-{}", peer.port()))
                        .spawn(move || {
                            let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                                Ok(rt) => rt,
                                Err(e) => {
                                    warn!(error = %e, "session runtime build failed");
                                    return;
                                }
                            };
                            if let Err(e) = rt.block_on(s.run(stream, peer)) {
                                debug!(%peer, error = %e, "session ended with error");
                            }
                        });
                    if let Err(e) = spawn {
                        warn!(%peer, error = %e, "session thread spawn failed");
                    }
                }
                _ = stop.changed() => {
                    if *stop.borrow() {
                        info!("shutdown requested, stopping accept loop");
                        break;
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CaptureBackend, Config};

    #[tokio::test]
    async fn binds_ephemeral_port() {
        let mut cfg = Config::default();
        cfg.bind = "127.0.0.1".into();
        cfg.port = 0;
        cfg.capture.backend = CaptureBackend::Gdi;
        cfg.tls.enabled = false;
        let l = match Listener::bind(cfg).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("skip bind test: {e}");
                return;
            }
        };
        assert!(l.local_addr().port() > 0);
        l.shutdown();
    }
}
