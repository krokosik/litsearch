//! The single background indexer and the read snapshots that searches run against.
//!
//! Concurrency model
//! -----------------
//! * One dedicated OS thread owns the *writer* [`Stores`] (SQLite connection, vector file,
//!   tantivy writer). It runs [`index::run`] for one job at a time, taken from a queue.
//! * Requests that arrive while a job is still *waiting* are merged into it (union of papers,
//!   OR of `full`), so a burst of watcher events or repeated `lit index` calls costs one run.
//!   A request that arrives while a job is *running* waits as the next (single) pending job.
//! * Searches never touch the writer. They use a [`Snapshot`]: a second, read-only set of
//!   handles opened between jobs. It is pinned to a consistent state:
//!     - SQLite: `BEGIN` + a read pins the WAL snapshot, so later commits stay invisible;
//!     - vectors: row count and tombstones are copied into memory at open; the file is
//!       append-only, and a compaction renames a new inode into place while the old mmap
//!       stays valid;
//!     - tantivy: the snapshot's reader is never reloaded, so it keeps the last committed
//!       segment set (the files stay readable on Linux even if a merge unlinks them).
//! * When a job that changed something finishes, the worker opens a fresh snapshot and swaps
//!   it in (`RwLock<Arc<Snapshot>>`; the write lock is held for the pointer swap only).
//!   Queries in flight keep the old `Arc` until they finish. Searches therefore see the
//!   index as of the last completed job, never a half-indexed paper, and are never blocked
//!   by indexing, embedding or OCR.

use std::collections::VecDeque;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};

use anyhow::Result;

use crate::api::{IndexRequest, IndexResponse, IndexStatusResponse, JobInfo, JobState};
use crate::config::Config;
use crate::embed::Embedder;
use crate::index::{self, IndexOptions, Stores};
use crate::pdf::OcrMode;

pub struct Snapshot {
    /// A search holds this lock for its whole duration (milliseconds); concurrent searches
    /// against one snapshot therefore run one after another.
    pub stores: Mutex<Stores>,
    pub generation: u64,
}

impl Snapshot {
    pub fn open(cfg: &Config, embedder: &dyn Embedder, generation: u64) -> Result<Snapshot> {
        let stores = Stores::open(cfg, embedder)?;
        stores.meta.begin_snapshot()?;
        Ok(Snapshot {
            stores: Mutex::new(stores),
            generation,
        })
    }

    pub fn lock(&self) -> std::sync::MutexGuard<'_, Stores> {
        self.stores.lock().unwrap_or_else(|e| e.into_inner())
    }
}

const RECENT_JOBS: usize = 20;

struct Pending {
    info: JobInfo,
    ocr: Option<OcrMode>,
}

struct Inner {
    next_id: u64,
    pending: Option<Pending>,
    running: Option<JobInfo>,
    recent: VecDeque<JobInfo>,
    shutdown: bool,
}

pub struct IndexQueue {
    inner: Mutex<Inner>,
    cv: Condvar,
    cancel: Arc<AtomicBool>,
    /// OCR mode for jobs that do not ask for one (watcher, startup scan).
    default_ocr: OcrMode,
}

fn now() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

impl IndexQueue {
    pub fn new(default_ocr: OcrMode) -> Arc<IndexQueue> {
        Arc::new(IndexQueue {
            inner: Mutex::new(Inner {
                next_id: 1,
                pending: None,
                running: None,
                recent: VecDeque::new(),
                shutdown: false,
            }),
            cv: Condvar::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            default_ocr,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Queue (or merge into the waiting job) an index request.
    pub fn enqueue(&self, req: IndexRequest, source: &str) -> IndexResponse {
        let mut g = self.lock();
        if let Some(p) = g.pending.as_mut() {
            p.info.full |= req.full;
            p.info.papers = match (p.info.papers.take(), req.papers) {
                (Some(mut a), Some(b)) => {
                    for k in b {
                        if !a.contains(&k) {
                            a.push(k);
                        }
                    }
                    Some(a)
                }
                _ => None,
            };
            if !p.info.sources.iter().any(|s| s == source) {
                p.info.sources.push(source.to_string());
            }
            p.ocr = req.ocr.or(p.ocr);
            let job_id = p.info.id;
            self.cv.notify_all();
            return IndexResponse {
                job_id,
                coalesced: true,
            };
        }
        let id = g.next_id;
        g.next_id += 1;
        g.pending = Some(Pending {
            info: JobInfo {
                id,
                state: JobState::Queued,
                sources: vec![source.to_string()],
                full: req.full,
                papers: req.papers,
                queued_at: now(),
                started_at: None,
                finished_at: None,
                summary: None,
                error: None,
            },
            ocr: req.ocr,
        });
        self.cv.notify_all();
        IndexResponse {
            job_id: id,
            coalesced: false,
        }
    }

    pub fn is_busy(&self) -> bool {
        let g = self.lock();
        g.running.is_some() || g.pending.is_some()
    }

    pub fn status(&self, job: Option<u64>) -> IndexStatusResponse {
        let g = self.lock();
        let found = job.and_then(|id| {
            g.pending
                .as_ref()
                .map(|p| &p.info)
                .into_iter()
                .chain(g.running.as_ref())
                .chain(g.recent.iter())
                .find(|j| j.id == id)
                .cloned()
        });
        IndexStatusResponse {
            running: g.running.clone(),
            pending: g.pending.as_ref().map(|p| p.info.clone()),
            job: found,
            recent: g.recent.iter().cloned().collect(),
        }
    }

    /// Ask the worker to stop after the paper it is on, and to drop anything still waiting.
    pub fn shutdown(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        let mut g = self.lock();
        g.shutdown = true;
        if let Some(mut p) = g.pending.take() {
            p.info.state = JobState::Cancelled;
            p.info.finished_at = Some(now());
            push_recent(&mut g.recent, p.info);
        }
        self.cv.notify_all();
    }

    /// Block until a job is available; `None` after shutdown.
    fn next(&self) -> Option<(JobInfo, OcrMode)> {
        let mut g = self.lock();
        loop {
            if g.shutdown {
                return None;
            }
            if let Some(p) = g.pending.take() {
                let mut info = p.info;
                info.state = JobState::Running;
                info.started_at = Some(now());
                g.running = Some(info.clone());
                return Some((info, p.ocr.unwrap_or(self.default_ocr)));
            }
            g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn finish(&self, mut info: JobInfo) {
        info.finished_at = Some(now());
        let mut g = self.lock();
        g.running = None;
        push_recent(&mut g.recent, info);
    }
}

fn push_recent(recent: &mut VecDeque<JobInfo>, info: JobInfo) {
    recent.push_front(info);
    recent.truncate(RECENT_JOBS);
}

/// Called by the worker after a job that changed the index, to swap in a fresh snapshot.
pub type Publish = Arc<dyn Fn() + Send + Sync>;

pub fn spawn_worker(
    cfg: Config,
    mut stores: Stores,
    embedder: Arc<dyn Embedder>,
    queue: Arc<IndexQueue>,
    publish: Publish,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("lit-indexer".into())
        .spawn(move || {
            while let Some((mut info, ocr)) = queue.next() {
                tracing::info!(
                    job = info.id,
                    full = info.full,
                    papers = ?info.papers.as_ref().map(|p| p.len()),
                    sources = ?info.sources,
                    "index job started"
                );
                let opts = IndexOptions {
                    full: info.full,
                    papers: info.papers.clone(),
                    md_only: false,
                    ocr,
                    progress: false,
                    cancel: Some(queue.cancel.clone()),
                };
                let res = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    index::run(&cfg, &mut stores, embedder.as_ref(), &opts)
                }));
                match res {
                    Ok(Ok(sum)) => {
                        let changed = sum.added + sum.updated + sum.removed > 0;
                        tracing::info!(
                            job = info.id,
                            scanned = sum.scanned,
                            added = sum.added,
                            updated = sum.updated,
                            removed = sum.removed,
                            unchanged = sum.unchanged,
                            md_written = sum.md_written,
                            ocr_pages = sum.ocr_pages,
                            errors = sum.errors.len(),
                            elapsed_s = format!("{:.1}", sum.elapsed_s),
                            "index job finished"
                        );
                        for w in &sum.warnings {
                            tracing::warn!(job = info.id, "{w}");
                        }
                        for e in &sum.errors {
                            tracing::error!(job = info.id, "{e}");
                        }
                        info.state = if queue.cancel.load(Ordering::Relaxed) {
                            JobState::Cancelled
                        } else {
                            JobState::Done
                        };
                        info.summary = Some(sum);
                        if changed {
                            publish();
                        }
                    }
                    Ok(Err(e)) => {
                        tracing::error!(job = info.id, "index job failed: {e:#}");
                        info.state = JobState::Failed;
                        info.error = Some(format!("{e:#}"));
                    }
                    Err(_) => {
                        tracing::error!(job = info.id, "index job panicked");
                        info.state = JobState::Failed;
                        info.error = Some("indexer panicked".into());
                    }
                }
                queue.finish(info);
            }
            // Flush: tantivy segments are committed per job; commit again in case a failed job
            // left staged documents (vectors are synced on every append).
            if let Err(e) = stores.bm25.commit() {
                tracing::error!("final tantivy commit failed: {e:#}");
            }
            tracing::info!("indexer stopped");
        })
}

/// Swap-in cell for the current snapshot.
pub struct SnapshotCell(RwLock<Arc<Snapshot>>);

impl SnapshotCell {
    pub fn new(s: Snapshot) -> Self {
        SnapshotCell(RwLock::new(Arc::new(s)))
    }
    pub fn get(&self) -> Arc<Snapshot> {
        self.0.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub fn set(&self, s: Snapshot) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(papers: Option<&[&str]>, full: bool) -> IndexRequest {
        IndexRequest {
            full,
            papers: papers.map(|p| p.iter().map(|s| s.to_string()).collect()),
            ocr: None,
        }
    }

    #[test]
    fn waiting_requests_coalesce() {
        let q = IndexQueue::new(OcrMode::Off);
        let a = q.enqueue(req(Some(&["a"]), false), "watch");
        assert!(!a.coalesced);
        let b = q.enqueue(req(Some(&["b", "a"]), true), "api");
        assert!(b.coalesced && b.job_id == a.job_id);
        let st = q.status(Some(a.job_id));
        let j = st.job.unwrap();
        assert_eq!(j.papers, Some(vec!["a".into(), "b".into()]));
        assert!(j.full);
        assert_eq!(j.sources, vec!["watch", "api"]);
        // a whole-vault request widens the job
        q.enqueue(req(None, false), "startup");
        assert_eq!(q.status(None).pending.unwrap().papers, None);
    }

    #[test]
    fn running_job_does_not_absorb_new_requests() {
        let q = IndexQueue::new(OcrMode::Off);
        let a = q.enqueue(req(Some(&["a"]), false), "api");
        let (info, ocr) = q.next().unwrap();
        assert_eq!((info.id, ocr), (a.job_id, OcrMode::Off));
        let b = q.enqueue(req(Some(&["b"]), false), "api");
        assert!(!b.coalesced && b.job_id != a.job_id);
        let c = q.enqueue(req(Some(&["c"]), false), "api");
        assert!(c.coalesced && c.job_id == b.job_id);
        assert!(q.is_busy());
        q.finish(info);
        assert_eq!(q.status(None).recent.len(), 1);
    }

    #[test]
    fn shutdown_drops_pending_and_wakes_worker() {
        let q = IndexQueue::new(OcrMode::Off);
        q.enqueue(req(None, false), "api");
        q.shutdown();
        assert!(q.next().is_none());
        let st = q.status(None);
        assert_eq!(st.recent[0].state, JobState::Cancelled);
    }
}
