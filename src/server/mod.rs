//! `lit serve`: axum HTTP server over the index, with a background indexer and a vault watcher.
//!
//! There is no authentication. The server binds one address (the host's Tailscale IP), and
//! the network does access control: systemd `IPAddressAllow` plus the tailnet itself.
//! See [`indexer`] for the concurrency model.

pub mod indexer;
pub mod routes;
pub mod watch;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tokio::sync::{Semaphore, oneshot};

use crate::config::Config;
use crate::embed::{Embedder, Reranker};
use crate::index::Stores;
use crate::pdf::OcrMode;
use indexer::{IndexQueue, Snapshot, SnapshotCell};

/// Builds the reranker on first use (it is a ~2 GB model; most searches never need it).
pub type RerankLoader = Box<dyn Fn() -> Result<Arc<dyn Reranker>> + Send + Sync>;

/// Replacement for the in-process OCR behind `/v1/ocr`: `(pdf bytes, 1-based pages, force)`.
pub type OcrFn = Arc<
    dyn Fn(&[u8], &[u32], bool) -> Result<std::collections::BTreeMap<u32, crate::ocr::OcrPage>>
        + Send
        + Sync,
>;

/// Lazily loaded, cached reranker that can be unloaded again.
///
/// The first caller loads it while holding the lock, so concurrent first requests wait
/// instead of loading the model twice. A failed load is not cached (the next request
/// retries). [`unload_if_idle`](Self::unload_if_idle) and [`invalidate`](Self::invalidate)
/// drop the cached `Arc`; the session (and its GPU memory) is freed once the last in-flight
/// request holding a clone has finished.
pub struct LazyReranker {
    loader: RerankLoader,
    cell: std::sync::Mutex<Option<Loaded>>,
}

struct Loaded {
    reranker: Arc<dyn Reranker>,
    last_used: Instant,
}

impl LazyReranker {
    pub fn new(loader: RerankLoader) -> Self {
        LazyReranker {
            loader,
            cell: std::sync::Mutex::new(None),
        }
    }
    pub fn get(&self) -> Result<Arc<dyn Reranker>> {
        let mut g = self
            .cell
            .lock()
            .map_err(|_| anyhow::anyhow!("reranker lock poisoned"))?;
        if let Some(l) = g.as_mut() {
            l.last_used = Instant::now();
            return Ok(l.reranker.clone());
        }
        let t = Instant::now();
        let reranker = (self.loader)()?;
        tracing::info!(ms = t.elapsed().as_millis() as u64, "reranker loaded");
        *g = Some(Loaded {
            reranker: reranker.clone(),
            last_used: Instant::now(),
        });
        Ok(reranker)
    }
    pub fn is_loaded(&self) -> bool {
        self.cell.lock().map(|g| g.is_some()).unwrap_or(false)
    }
    /// Restart the idle clock; call when a request that used [`get`](Self::get) is done.
    pub fn touch(&self) {
        if let Ok(mut g) = self.cell.lock()
            && let Some(l) = g.as_mut()
        {
            l.last_used = Instant::now();
        }
    }
    /// Drop `failed` from the cache after an error so the next request reloads a fresh
    /// session. A newer reranker that already replaced it is left alone.
    pub fn invalidate(&self, failed: &Arc<dyn Reranker>) {
        let taken = match self.cell.lock() {
            Ok(mut g) if g.as_ref().is_some_and(|l| Arc::ptr_eq(&l.reranker, failed)) => g.take(),
            _ => None,
        };
        if taken.is_some() {
            tracing::warn!("reranker unloaded after an error; it reloads on the next rerank");
        }
    }
    /// Unload when nobody has used it for `idle` and no request is running. Never blocks on a
    /// load in progress. Returns whether it unloaded.
    pub fn unload_if_idle(&self, idle: Duration) -> bool {
        let taken = {
            let Ok(mut g) = self.cell.try_lock() else {
                return false;
            };
            // `get` clones under this lock, so a count of 1 means no request holds it.
            let due = g.as_ref().is_some_and(|l| {
                l.last_used.elapsed() >= idle && Arc::strong_count(&l.reranker) == 1
            });
            if due { g.take() } else { None }
        };
        let unloaded = taken.is_some();
        drop(taken);
        if unloaded {
            tracing::info!(idle_s = idle.as_secs(), "reranker unloaded (idle)");
        }
        unloaded
    }
}

pub struct ServerOptions {
    pub cfg: Config,
    pub bind: SocketAddr,
    /// Watch the vault and queue incremental reindexes.
    pub watch: bool,
    /// Queue an incremental scan at startup.
    pub scan: bool,
    /// Reported by `/v1/health` and `/v1/status`.
    pub device: String,
    pub debounce: Duration,
    /// OCR mode for watcher and startup jobs.
    pub ocr: OcrMode,
    /// How to build the reranker for `rerank` searches; `None` answers them with 501.
    pub reranker: Option<RerankLoader>,
    /// Unload the reranker after this long without a rerank request; zero keeps it loaded.
    pub rerank_idle: Duration,
    /// Override the in-process OCR used by `/v1/ocr` (tests).
    pub ocr_fn: Option<OcrFn>,
}

impl ServerOptions {
    pub fn new(cfg: Config, bind: SocketAddr) -> Self {
        ServerOptions {
            cfg,
            bind,
            watch: true,
            scan: true,
            device: "cpu".into(),
            debounce: Duration::from_millis(1500),
            ocr: OcrMode::Auto,
            reranker: None,
            rerank_idle: Duration::ZERO,
            ocr_fn: None,
        }
    }
}

pub struct AppState {
    pub cfg: Config,
    pub embedder: Arc<dyn Embedder>,
    pub snapshot: SnapshotCell,
    pub queue: Arc<IndexQueue>,
    pub device: String,
    pub watching: AtomicBool,
    pub started: Instant,
    /// One OCR job at a time (memory-hungry); the indexer's own OCR is not counted.
    pub ocr_slots: Semaphore,
    pub generation: AtomicU64,
    pub reranker: Option<LazyReranker>,
    pub ocr_fn: Option<OcrFn>,
}

pub struct ServerHandle {
    pub addr: SocketAddr,
    pub state: Arc<AppState>,
    shutdown: Option<oneshot::Sender<()>>,
    server: tokio::task::JoinHandle<std::io::Result<()>>,
    worker: Option<std::thread::JoinHandle<()>>,
    watcher: Option<watch::Watcher>,
}

impl ServerHandle {
    /// Stop accepting requests, let in-flight ones finish, stop the watcher, cancel the
    /// indexer between papers and flush the stores.
    pub async fn shutdown(mut self) -> Result<()> {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        let _ = self.server.await;
        if let Some(w) = self.watcher.take() {
            let _ = tokio::task::spawn_blocking(move || w.stop()).await;
        }
        self.state.queue.shutdown();
        if let Some(w) = self.worker.take() {
            let _ = tokio::task::spawn_blocking(move || w.join()).await;
        }
        tracing::info!("shut down cleanly");
        Ok(())
    }
}

/// Open the stores, start the indexer and (optionally) the watcher, bind and serve.
pub async fn start(opts: ServerOptions, embedder: Arc<dyn Embedder>) -> Result<ServerHandle> {
    let ServerOptions {
        cfg,
        bind,
        watch,
        scan,
        device,
        debounce,
        ocr,
        reranker,
        rerank_idle,
        ocr_fn,
    } = opts;

    // The writer handles belong to the indexer thread; searches get their own snapshot.
    let (writer, first) = {
        let (cfg, emb) = (cfg.clone(), embedder.clone());
        tokio::task::spawn_blocking(move || -> Result<(Stores, Snapshot)> {
            let writer = Stores::open(&cfg, emb.as_ref())?;
            let snap = Snapshot::open(&cfg, emb.as_ref(), 1)?;
            Ok((writer, snap))
        })
        .await??
    };
    {
        let g = first.lock();
        tracing::info!(
            papers = g.meta.paper_count().unwrap_or(0),
            passages = g.meta.passage_count().unwrap_or(0),
            model = embedder.id(),
            "index opened"
        );
    }

    let queue = IndexQueue::new(ocr);
    let state = Arc::new(AppState {
        cfg: cfg.clone(),
        embedder: embedder.clone(),
        snapshot: SnapshotCell::new(first),
        queue: queue.clone(),
        device,
        watching: AtomicBool::new(false),
        started: Instant::now(),
        ocr_slots: Semaphore::new(1),
        generation: AtomicU64::new(1),
        reranker: reranker.map(LazyReranker::new),
        ocr_fn,
    });

    if !rerank_idle.is_zero() && state.reranker.is_some() {
        // Holds only a weak reference, so it ends once the state is gone.
        let weak = Arc::downgrade(&state);
        let tick = (rerank_idle / 4).clamp(Duration::from_secs(1), Duration::from_secs(30));
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(tick).await;
                let Some(s) = weak.upgrade() else { break };
                // Dropping a session frees GPU memory synchronously; keep that off the executor.
                let _ = tokio::task::spawn_blocking(move || {
                    if let Some(r) = &s.reranker {
                        r.unload_if_idle(rerank_idle);
                    }
                })
                .await;
            }
        });
    }

    let publish: indexer::Publish = {
        let state = state.clone();
        Arc::new(move || {
            let g = state.generation.fetch_add(1, Ordering::SeqCst) + 1;
            match Snapshot::open(&state.cfg, state.embedder.as_ref(), g) {
                Ok(s) => {
                    state.snapshot.set(s);
                    tracing::info!(generation = g, "published new index snapshot");
                }
                Err(e) => tracing::error!("could not open new snapshot: {e:#}"),
            }
        })
    };
    let worker = indexer::spawn_worker(cfg.clone(), writer, embedder, queue.clone(), publish)
        .context("spawn indexer")?;

    let watcher = if watch {
        match watch::spawn(&cfg, queue.clone(), debounce) {
            Ok(w) => {
                state.watching.store(true, Ordering::Relaxed);
                Some(w)
            }
            Err(e) => {
                tracing::error!("watcher disabled: {e:#}");
                None
            }
        }
    } else {
        None
    };
    if scan {
        let r = queue.enqueue(Default::default(), "startup");
        tracing::info!(job = r.job_id, "queued startup scan");
    }

    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .with_context(|| format!("bind {bind}"))?;
    let addr = listener.local_addr()?;
    let (tx, rx) = oneshot::channel::<()>();
    let app = routes::router(state.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = rx.await;
            })
            .await
    });
    tracing::info!(%addr, api_version = crate::api::API_VERSION, version = crate::api::SERVER_VERSION, "listening");
    Ok(ServerHandle {
        addr,
        state,
        shutdown: Some(tx),
        server,
        worker: Some(worker),
        watcher,
    })
}

/// Serve until SIGTERM or SIGINT, then shut down gracefully.
pub async fn run(opts: ServerOptions, embedder: Arc<dyn Embedder>) -> Result<()> {
    let handle = start(opts, embedder).await?;
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    tokio::select! {
        _ = term.recv() => tracing::info!("SIGTERM received"),
        _ = int.recv() => tracing::info!("SIGINT received"),
    }
    handle.shutdown().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct Fixed;
    impl Reranker for Fixed {
        fn score(&self, _q: &str, docs: &[String]) -> Result<Vec<f32>> {
            Ok(vec![0.0; docs.len()])
        }
    }

    fn lazy() -> (LazyReranker, Arc<AtomicUsize>) {
        let loads = Arc::new(AtomicUsize::new(0));
        let l = loads.clone();
        let lr = LazyReranker::new(Box::new(move || {
            l.fetch_add(1, Ordering::SeqCst);
            Ok(Arc::new(Fixed) as Arc<dyn Reranker>)
        }));
        (lr, loads)
    }

    #[test]
    fn loads_once_and_unloads_when_idle() {
        let (lr, loads) = lazy();
        let r = lr.get().unwrap();
        lr.get().unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 1);
        // In use: not unloaded even though the timeout is zero.
        assert!(!lr.unload_if_idle(Duration::ZERO));
        drop(r);
        assert!(!lr.unload_if_idle(Duration::from_secs(3600)));
        assert!(lr.unload_if_idle(Duration::ZERO));
        assert!(!lr.is_loaded());
        lr.get().unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn invalidate_drops_only_the_failed_instance() {
        let (lr, loads) = lazy();
        let old = lr.get().unwrap();
        lr.invalidate(&old);
        assert!(!lr.is_loaded());
        let new = lr.get().unwrap();
        lr.invalidate(&old); // stale: must not evict the fresh one
        assert!(lr.is_loaded());
        drop(new);
        assert_eq!(loads.load(Ordering::SeqCst), 2);
    }
}
