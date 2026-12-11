//! Windows 服务模式：安装 / 卸载 / 启动 / 停止 / 前台运行。
//!
//! 纯控制面，不引入任何自启动行为：安装时默认手动启动（`service.auto_start` 才设自动）。
//! 非 Windows 平台上这些入口统一返回 Unsupported，便于其它平台 `cargo check`。

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::config::ServiceCfg;
use crate::error::{Result, ServerError};

/// 服务命令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceCmd {
    /// 安装服务。
    Install,
    /// 卸载服务。
    Uninstall,
    /// 启动服务。
    Start,
    /// 停止服务。
    Stop,
    /// 查询状态。
    Status,
}

impl ServiceCmd {
    /// 名字，用于日志。
    pub const fn name(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Uninstall => "uninstall",
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Status => "status",
        }
    }
}

/// 执行一条服务控制命令。
pub fn control(cfg: &ServiceCfg, cmd: ServiceCmd) -> Result<()> {
    #[cfg(windows)]
    {
        win::control(cfg, cmd)
    }
    #[cfg(not(windows))]
    {
        let _ = (cfg, cmd);
        Err(ServerError::Unsupported(
            "service control requires Windows".into(),
        ))
    }
}

/// 以服务方式运行（由 SCM 拉起时的入口，内部走 service dispatcher）。
pub fn run_as_service(cfg: crate::Config) -> Result<()> {
    #[cfg(windows)]
    {
        win::run_as_service(cfg)
    }
    #[cfg(not(windows))]
    {
        let _ = cfg;
        Err(ServerError::Unsupported(
            "service mode requires Windows".into(),
        ))
    }
}

/// 当前可执行文件路径（安装服务时写入 ImagePath）。
pub fn exe_path() -> Result<PathBuf> {
    std::env::current_exe().map_err(ServerError::Io)
}

/// 服务启动参数：只带配置文件路径。
pub fn service_args(config_path: Option<&Path>) -> Vec<OsString> {
    match config_path {
        Some(p) => vec![OsString::from("--config"), p.as_os_str().to_owned()],
        None => Vec::new(),
    }
}

#[cfg(windows)]
mod win {
    use std::ffi::OsString;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, OnceLock};
    use std::time::Duration;

    use tokio::sync::watch;
    use tracing::{error, info};
    use windows_service::service::{
        ServiceAccess, ServiceControl, ServiceControlAccept, ServiceErrorControl, ServiceExitCode,
        ServiceInfo, ServiceStartType, ServiceState, ServiceStatus, ServiceType,
    };
    use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
    use windows_service::service_dispatcher;
    use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

    use super::{ServiceCfg, ServiceCmd};
    use crate::config::Config;
    use crate::error::{Result, ServerError};

    /// SCM 拉起时传入的配置。
    static CONFIG: OnceLock<Config> = OnceLock::new();
    /// 停止信号。
    static STOP: OnceLock<watch::Sender<bool>> = OnceLock::new();

    windows_service::define_windows_service!(ffi_service_main, service_main);

    /// 打开服务管理器。
    fn manager(access: ServiceManagerAccess) -> Result<ServiceManager> {
        ServiceManager::local_computer(None::<&str>, access)
            .map_err(|e| ServerError::Service(format!("scm: {e}")))
    }

    /// 执行服务控制命令。
    pub fn control(cfg: &ServiceCfg, cmd: ServiceCmd) -> Result<()> {
        let name = cfg.name.clone();
        match cmd {
            ServiceCmd::Install => {
                let mgr =
                    manager(ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)?;
                let exe = super::exe_path()?;
                let start = if cfg.auto_start {
                    ServiceStartType::AutoStart
                } else {
                    ServiceStartType::OnDemand
                };
                let info = ServiceInfo {
                    name: OsString::from(&name),
                    display_name: OsString::from(&cfg.display_name),
                    service_type: ServiceType::OWN_PROCESS,
                    start_type: start,
                    error_control: ServiceErrorControl::Normal,
                    executable_path: exe,
                    launch_arguments: cfg.args.iter().map(OsString::from).collect(),
                    dependencies: vec![],
                    account_name: None,
                    account_password: None,
                };
                let svc = mgr
                    .create_service(&info, ServiceAccess::CHANGE_CONFIG)
                    .map_err(|e| ServerError::Service(format!("create: {e}")))?;
                let _ = svc.set_description(&cfg.description);
                info!(service = %name, "service installed");
                Ok(())
            }
            ServiceCmd::Uninstall => {
                let mgr = manager(ServiceManagerAccess::CONNECT)?;
                let svc = mgr
                    .open_service(&name, ServiceAccess::DELETE | ServiceAccess::STOP)
                    .map_err(|e| ServerError::Service(format!("open: {e}")))?;
                let _ = svc.stop();
                std::thread::sleep(Duration::from_millis(300));
                svc.delete()
                    .map_err(|e| ServerError::Service(format!("delete: {e}")))?;
                info!(service = %name, "service uninstalled");
                Ok(())
            }
            ServiceCmd::Start => {
                let mgr = manager(ServiceManagerAccess::CONNECT)?;
                let svc = mgr
                    .open_service(&name, ServiceAccess::START)
                    .map_err(|e| ServerError::Service(format!("open: {e}")))?;
                svc.start(&cfg.args)
                    .map_err(|e| ServerError::Service(format!("start: {e}")))?;
                info!(service = %name, "service start requested");
                Ok(())
            }
            ServiceCmd::Stop => {
                let mgr = manager(ServiceManagerAccess::CONNECT)?;
                let svc = mgr
                    .open_service(&name, ServiceAccess::STOP | ServiceAccess::QUERY_STATUS)
                    .map_err(|e| ServerError::Service(format!("open: {e}")))?;
                let _ = svc.stop();
                info!(service = %name, "service stop requested");
                Ok(())
            }
            ServiceCmd::Status => {
                let mgr = manager(ServiceManagerAccess::CONNECT)?;
                let svc = mgr
                    .open_service(&name, ServiceAccess::QUERY_STATUS)
                    .map_err(|e| ServerError::Service(format!("open: {e}")))?;
                let st = svc
                    .query_status()
                    .map_err(|e| ServerError::Service(format!("query: {e}")))?;
                println!("{}: {:?}", name, st.current_state);
                Ok(())
            }
        }
    }

    /// 交给 SCM 接管。
    pub fn run_as_service(cfg: Config) -> Result<()> {
        let name = cfg.service.name.clone();
        let _ = CONFIG.set(cfg);
        service_dispatcher::start(&name, ffi_service_main)
            .map_err(|e| ServerError::Service(format!("dispatcher: {e}")))
    }

    /// 服务主函数。
    fn service_main(_args: Vec<OsString>) {
        let Some(cfg) = CONFIG.get().cloned() else {
            error!("service config missing");
            return;
        };
        let name = cfg.service.name.clone();
        let (tx, _rx) = watch::channel(false);
        let _ = STOP.set(tx);
        let handler = move |event: ServiceControl| match event {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                if let Some(tx) = STOP.get() {
                    let _ = tx.send(true);
                }
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        };
        let Ok(handle) = service_control_handler::register(&name, handler) else {
            error!("service registration failed");
            return;
        };
        let running = ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: ServiceState::Running,
            controls_accepted: ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
            exit_code: ServiceExitCode::Win32(0),
            checkpoint: 0,
            wait_hint: Duration::from_secs(10),
            process_id: None,
        };
        let _ = handle.set_service_status(running.clone());
        if let Err(e) = serve(cfg) {
            error!(error = %e, "service run failed");
        }
        let stopped = ServiceStatus {
            current_state: ServiceState::Stopped,
            ..running
        };
        let _ = handle.set_service_status(stopped);
    }

    /// 服务态下的服务端主循环。
    fn serve(cfg: Config) -> Result<()> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| ServerError::Service(format!("runtime: {e}")))?;
        rt.block_on(async move {
            let hub = crate::capture::Hub::open(&cfg.capture, Arc::new(AtomicBool::new(false)))?;
            let listener = crate::listener::Listener::bind(cfg, hub).await?;
            let run = listener.run();
            tokio::pin!(run);
            tokio::select! {
                r = &mut run => r,
                _ = wait_stop() => {
                    info!("service stop signal received");
                    Ok(())
                }
            }
        })
    }

    /// 等服务停止信号。
    async fn wait_stop() {
        let Some(tx) = STOP.get() else {
            core::future::pending::<()>().await;
            return;
        };
        let mut rx = tx.subscribe();
        let _ = rx.changed().await;
    }
}
