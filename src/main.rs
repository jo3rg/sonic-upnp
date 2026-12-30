use anyhow::Result;
use notify::event::ModifyKind;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use sonic_upnp::config::ConfigPaths;
use sonic_upnp::integrations::run_integrations;
use sonic_upnp::scanner::{DirtyFolder, dirty_folders_for};
use sonic_upnp::state::AppState;
use sonic_upnp::upnp::server::build_upnp_router;
use sonic_upnp::upnp::ssdp::run_ssdp;
use sonic_upnp::web::server::build_web_router;
use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::sync::{Notify, watch};
use tokio::time::{Duration, Instant, sleep, timeout};
use tracing::{error, info, warn};

fn resolve_data_dir() -> PathBuf {
    let args: Vec<String> = std::env::args().collect();
    for i in 1..args.len() {
        if args[i] == "--data-dir" && i + 1 < args.len() {
            return PathBuf::from(&args[i + 1]);
        }
    }
    if let Ok(env_dir) = std::env::var("SONIC_UPNP_DATA_DIR") {
        if !env_dir.trim().is_empty() {
            return PathBuf::from(env_dir);
        }
    }
    if let Ok(env_dir) = std::env::var("_APPDATA_OVERRIDE") {
        if !env_dir.trim().is_empty() {
            return PathBuf::from(env_dir).join(".SonicUPnP");
        }
    }
    PathBuf::from("./data/.SonicUPnP")
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let data_dir = resolve_data_dir();
    let paths = ConfigPaths::from_data_dir(data_dir.clone());
    info!("Starting Sonic UPnP v{} (data_dir={})", env!("CARGO_PKG_VERSION"), data_dir.display());

    let state = AppState::initialize(paths)?;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    // Trigger initial incremental scan in background (server answers immediately from redb cache!)
    {
        let st = state.clone();
        tokio::spawn(async move {
            let _ = st.trigger_scan(false).await;
        });
    }

    // Background RadioBrowser refresh
    {
        let st = state.clone();
        tokio::spawn(async move {
            st.refresh_radio_browser().await;
        });
    }

    // Periodic rescan loop + optional filesystem watcher
    spawn_folder_watcher(state.clone(), shutdown_rx.clone());
    spawn_periodic_rescan(state.clone(), shutdown_rx.clone());
    tokio::spawn(run_integrations(state.clone(), shutdown_rx.clone()));

    // Start SSDP discovery responder
    {
        let st = state.clone();
        let rx = shutdown_rx.clone();
        tokio::spawn(async move {
            run_ssdp(st, rx).await;
        });
    }

    let (bind_addr, upnp_port, web_port) = {
        let cfg = state.config.read().unwrap();
        (cfg.bind_addr.clone(), cfg.upnp_port, cfg.web_port)
    };

    let upnp_addr: SocketAddr = format!("{bind_addr}:{upnp_port}").parse()?;
    let web_addr: SocketAddr = format!("{bind_addr}:{web_port}").parse()?;

    let upnp_listener = TcpListener::bind(upnp_addr).await?;
    let web_listener = TcpListener::bind(web_addr).await?;

    info!(
        "UPnP/DLNA MediaServer listening on http://{}:{}/DeviceDescription.xml",
        state.lan_ip, upnp_port
    );
    info!(
        "Web Configuration UI listening on http://{}:{}/",
        state.lan_ip, web_port
    );

    let upnp_app = build_upnp_router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
    let web_app = build_web_router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();

    // Spawn any configured enabled sub-instances on their own UPnP ports & UDNs
    let sub_instances = state.config.read().unwrap().sub_instances.clone();
    let mut sub_handles = Vec::new();
    for inst in sub_instances.into_iter().filter(|i| i.enabled) {
        let sub_dir = data_dir.join(format!("instance-{}", inst.id));
        let sub_paths = ConfigPaths::from_data_dir(sub_dir);
        if let Ok(sub_state) = AppState::initialize_with(sub_paths, state.shared.clone()) {
            {
                let mut scfg = sub_state.config.write().unwrap();
                scfg.friendly_name = inst.name.clone();
                scfg.udn = inst.udn.clone();
                scfg.upnp_port = inst.upnp_port;
                scfg.media_folders = inst.media_folders.clone();
                scfg.exclusions = inst.exclusions.clone();
            }
            if let Some(ref bt) = inst.browse_tree {
                if !bt.trim().is_empty() {
                    let _ = sub_state.update_browse_tree_text(bt);
                }
            }
            let st_scan = sub_state.clone();
            tokio::spawn(async move {
                let _ = st_scan.trigger_scan(false).await;
            });
            let st_ssdp = sub_state.clone();
            let rx_ssdp = shutdown_rx.clone();
            tokio::spawn(async move {
                run_ssdp(st_ssdp, rx_ssdp).await;
            });
            let bind_str = format!("{bind_addr}:{}", inst.upnp_port);
            if let Ok(addr) = bind_str.parse::<SocketAddr>() {
                if let Ok(listener) = TcpListener::bind(addr).await {
                    info!(
                        "Sub-instance '{}' UPnP listening on http://{}:{}/DeviceDescription.xml",
                        inst.name, sub_state.lan_ip, inst.upnp_port
                    );
                    let router = build_upnp_router(sub_state)
                        .into_make_service_with_connect_info::<SocketAddr>();
                    let mut rx_sub = shutdown_rx.clone();
                    sub_handles.push(tokio::spawn(async move {
                        let _ = axum::serve(listener, router)
                            .with_graceful_shutdown(async move {
                                let _ = rx_sub.changed().await;
                            })
                            .await;
                    }));
                } else {
                    warn!("Could not bind sub-instance '{}' on {bind_str}", inst.name);
                }
            }
        }
    }

    let mut rx_upnp = shutdown_rx.clone();
    let mut rx_web = shutdown_rx.clone();

    let upnp_task = tokio::spawn(async move {
        if let Err(e) = axum::serve(upnp_listener, upnp_app)
            .with_graceful_shutdown(async move {
                let _ = rx_upnp.changed().await;
            })
            .await
        {
            error!("UPnP server error: {e}");
        }
    });

    let web_task = tokio::spawn(async move {
        if let Err(e) = axum::serve(web_listener, web_app)
            .with_graceful_shutdown(async move {
                let _ = rx_web.changed().await;
            })
            .await
        {
            error!("Web UI server error: {e}");
        }
    });

    // Wait for SIGINT or SIGTERM
    wait_for_shutdown_signal().await;
    info!("Shutdown signal received; sending SSDP byebye and stopping servers...");
    let _ = shutdown_tx.send(true);
    sleep(Duration::from_millis(250)).await;
    let _ = tokio::join!(upnp_task, web_task);
    for h in sub_handles {
        let _ = h.await;
    }
    info!("Sonic UPnP stopped cleanly.");
    Ok(())
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn spawn_periodic_rescan(state: Arc<AppState>, mut shutdown: watch::Receiver<bool>) {
    tokio::spawn(async move {
        loop {
            let mins = state.config.read().unwrap().rescan_interval_mins;
            let wait_secs = if mins == 0 { 60 } else { (mins as u64) * 60 };
            tokio::select! {
                _ = shutdown.changed() => break,
                _ = sleep(Duration::from_secs(wait_secs)) => {
                    if mins > 0 {
                        let _ = state.trigger_scan(false).await;
                    }
                }
            }
        }
    });
}

/// Changes must stop for this long before a rescan starts.
const QUIET: Duration = Duration::from_millis(1500);
const MAX_SETTLE: Duration = Duration::from_secs(20);
/// Beyond this many folders one pass over the whole library is cheaper.
const MAX_DIRTY_FOLDERS: usize = 500;

/// Folders touched since the last rescan, filled by the watcher thread.
#[derive(Default)]
struct FolderChanges {
    folders: Mutex<BTreeSet<DirtyFolder>>,
    /// Events were lost or there are too many folders: check the whole library.
    everything: AtomicBool,
    wake: Notify,
}

impl FolderChanges {
    fn record(&self, event: notify::Result<notify::Event>) {
        let dirty: Vec<DirtyFolder> = match event {
            Ok(ev) if ev.need_rescan() => {
                self.everything.store(true, Ordering::Relaxed);
                self.wake.notify_one();
                return;
            }
            Ok(ev) => {
                let attributes_only = matches!(ev.kind, EventKind::Modify(ModifyKind::Metadata(_)));
                if !(ev.kind.is_create() || ev.kind.is_modify() || ev.kind.is_remove()) {
                    return;
                }
                ev.paths
                    .iter()
                    .filter(|p| !(attributes_only && p.is_dir()))
                    .flat_map(|p| dirty_folders_for(p))
                    .collect()
            }
            Err(e) => {
                warn!("Folder watcher: {e}");
                return;
            }
        };
        if dirty.is_empty() {
            return;
        }
        let mut folders = self.folders.lock().unwrap();
        folders.extend(dirty);
        if folders.len() > MAX_DIRTY_FOLDERS {
            folders.clear();
            self.everything.store(true, Ordering::Relaxed);
        }
        drop(folders);
        self.wake.notify_one();
    }

    /// Changed folders, or `None` when the whole library has to be checked.
    fn take(&self) -> Option<Vec<DirtyFolder>> {
        let folders = std::mem::take(&mut *self.folders.lock().unwrap());
        (!self.everything.swap(false, Ordering::Relaxed)).then(|| folders.into_iter().collect())
    }
}

fn spawn_folder_watcher(state: Arc<AppState>, mut shutdown: watch::Receiver<bool>) {
    tokio::spawn(async move {
        let mut reload_rx = state.watch_reload_tx.subscribe();

        loop {
            let (enabled, folders) = {
                let cfg = state.config.read().unwrap();
                let mut all = cfg.media_folders.clone();
                for pf in &cfg.playlist_folders {
                    if !all.iter().any(|m| m == pf) {
                        all.push(pf.clone());
                    }
                }
                (cfg.watch_folders, all)
            };

            if !enabled || folders.is_empty() {
                tokio::select! {
                    _ = shutdown.changed() => break,
                    _ = reload_rx.changed() => continue,
                }
            }

            let changes = Arc::new(FolderChanges::default());
            let sink = changes.clone();
            let watcher_res = notify::recommended_watcher(move |res| sink.record(res));

            let mut watcher: RecommendedWatcher = match watcher_res {
                Ok(w) => w,
                Err(e) => {
                    warn!("Folder watcher unavailable: {e}");
                    tokio::select! {
                        _ = shutdown.changed() => break,
                        _ = reload_rx.changed() => continue,
                    }
                }
            };

            for dir in &folders {
                let p = PathBuf::from(dir);
                if p.is_dir() {
                    if let Err(e) = watcher.watch(&p, RecursiveMode::Recursive) {
                        warn!("Could not watch {dir}: {e}");
                    }
                }
            }

            let mut should_exit = false;
            loop {
                tokio::select! {
                    _ = shutdown.changed() => {
                        should_exit = true;
                        break;
                    }
                    _ = reload_rx.changed() => {
                        info!("Folder watcher reloading watches after config update");
                        break;
                    }
                    _ = changes.wake.notified() => {
                        // Let a copy or rip finish: wait for a quiet moment, but not forever.
                        let deadline = Instant::now() + MAX_SETTLE;
                        while Instant::now() < deadline
                            && timeout(QUIET, changes.wake.notified()).await.is_ok() {}
                        let _ = match changes.take() {
                            Some(folders) => state.rescan_folders(folders).await,
                            None => {
                                // A scan already under way may have passed the change.
                                drop(state.scan_lock.lock().await);
                                state.trigger_scan(false).await
                            }
                        };
                    }
                }
            }
            if should_exit {
                break;
            }
        }
    });
}
