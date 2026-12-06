//! Filesystem watcher: queues incremental reindexes of the papers whose note or PDF changed.
//!
//! Watches `<vault>/ZETA/PAPERS` (notes, non-recursive) and `<vault>/SYSTEM/BIBLIB` (PDFs,
//! recursive). Events are debounced: the affected keys are collected until the directory has
//! been quiet for `debounce`, then queued as one job. `<vault>/.litsearch/` (our own writes)
//! and Syncthing temp files are ignored.

use std::collections::BTreeSet;
use std::path::{Component, Path};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use notify::{Event, EventKind, RecursiveMode, Watcher as _};

use super::indexer::IndexQueue;
use crate::api::IndexRequest;
use crate::config::Config;

/// Syncthing temp files (`.syncthing.<name>.tmp`, `~syncthing~<name>.tmp`) and its folder
/// markers/versions.
pub fn is_ignored_name(name: &str) -> bool {
    name.starts_with(".syncthing.")
        || name.contains("~syncthing~")
        || name == ".stfolder"
        || name == ".stversions"
        || name.ends_with(".tmp")
}

/// Citekey affected by a change at `path`, if it is one we index.
pub fn classify(cfg: &Config, path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    if is_ignored_name(name) {
        return None;
    }
    if path.components().any(|c| c.as_os_str() == ".litsearch") {
        return None;
    }
    if let Ok(rel) = path.strip_prefix(cfg.papers_dir()) {
        // Direct children only: `@<key>.md`.
        let mut it = rel.components();
        return match (it.next(), it.next()) {
            (Some(Component::Normal(f)), None) => {
                let f = f.to_str()?;
                (f.starts_with('@') && f.ends_with(".md")).then(|| {
                    f.trim_start_matches('@')
                        .trim_end_matches(".md")
                        .to_string()
                })
            }
            _ => None,
        };
    }
    if let Ok(rel) = path.strip_prefix(cfg.biblib_dir()) {
        let mut it = rel.components();
        let (Some(Component::Normal(key)), Some(_)) = (it.next(), it.next()) else {
            return None;
        };
        let is_pdf = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
        return is_pdf.then(|| key.to_string_lossy().into_owned());
    }
    None
}

pub struct Watcher {
    _watcher: notify::RecommendedWatcher,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Watcher {
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub fn spawn(cfg: &Config, queue: Arc<IndexQueue>, debounce: Duration) -> Result<Watcher> {
    let (tx, rx) = channel::<notify::Result<Event>>();
    let mut w = notify::recommended_watcher(move |res| {
        let _ = tx.send(res);
    })
    .context("create file watcher")?;
    w.watch(&cfg.papers_dir(), RecursiveMode::NonRecursive)
        .with_context(|| format!("watch {}", cfg.papers_dir().display()))?;
    w.watch(&cfg.biblib_dir(), RecursiveMode::Recursive)
        .with_context(|| format!("watch {}", cfg.biblib_dir().display()))?;
    tracing::info!(
        papers = %cfg.papers_dir().display(),
        biblib = %cfg.biblib_dir().display(),
        debounce_ms = debounce.as_millis() as u64,
        "watching vault"
    );

    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let cfg = cfg.clone();
    let thread = std::thread::Builder::new()
        .name("lit-watch".into())
        .spawn(move || {
            let mut keys: BTreeSet<String> = BTreeSet::new();
            let mut last = Instant::now();
            while !stop2.load(Ordering::Relaxed) {
                match rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(Ok(ev)) => {
                        if matches!(ev.kind, EventKind::Access(_)) {
                            continue;
                        }
                        for p in &ev.paths {
                            if let Some(k) = classify(&cfg, p) {
                                tracing::debug!(key = %k, path = %p.display(), kind = ?ev.kind, "change");
                                keys.insert(k);
                                last = Instant::now();
                            }
                        }
                    }
                    Ok(Err(e)) => tracing::warn!("watcher error: {e}"),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                if !keys.is_empty() && last.elapsed() >= debounce {
                    let papers: Vec<String> = std::mem::take(&mut keys).into_iter().collect();
                    let r = queue.enqueue(
                        IndexRequest {
                            papers: Some(papers.clone()),
                            ..Default::default()
                        },
                        "watch",
                    );
                    tracing::info!(job = r.job_id, coalesced = r.coalesced, papers = ?papers, "queued reindex");
                }
            }
        })
        .context("spawn watcher thread")?;
    Ok(Watcher {
        _watcher: w,
        stop,
        thread: Some(thread),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config {
            vault: "/v".into(),
            state_dir: "/s".into(),
            model_cache: "/m".into(),
            server: None,
        }
    }

    #[test]
    fn classifies_notes_and_pdfs() {
        let c = cfg();
        let k = |p: &str| classify(&c, Path::new(p));
        assert_eq!(
            k("/v/ZETA/PAPERS/@smith2020.md").as_deref(),
            Some("smith2020")
        );
        assert_eq!(k("/v/ZETA/PAPERS/notes.md"), None);
        assert_eq!(k("/v/ZETA/PAPERS/sub/@x.md"), None);
        assert_eq!(
            k("/v/SYSTEM/BIBLIB/smith2020/smith2020.pdf").as_deref(),
            Some("smith2020")
        );
        assert_eq!(k("/v/SYSTEM/BIBLIB/smith2020/notes.txt"), None);
        assert_eq!(k("/v/SYSTEM/BIBLIB/refs.bib"), None);
        assert_eq!(k("/v/SYSTEM/BIBLIB/smith2020"), None);
        assert_eq!(k("/v/ZETA/OTHER/@x.md"), None);
    }

    #[test]
    fn ignores_syncthing_and_own_writes() {
        let c = cfg();
        let k = |p: &str| classify(&c, Path::new(p));
        assert_eq!(k("/v/ZETA/PAPERS/.syncthing.@smith2020.md.tmp"), None);
        assert_eq!(k("/v/ZETA/PAPERS/~syncthing~@smith2020.md.tmp"), None);
        assert_eq!(k("/v/SYSTEM/BIBLIB/a/.syncthing.a.pdf.tmp"), None);
        assert_eq!(k("/v/SYSTEM/BIBLIB/a/~syncthing~a.pdf.tmp"), None);
        assert_eq!(k("/v/.litsearch/md/smith2020.md"), None);
        assert_eq!(k("/v/.litsearch/md/.smith2020.md.123.tmp"), None);
    }
}
