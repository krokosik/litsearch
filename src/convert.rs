//! `lit convert`: PDFs to page-marked Markdown under `<vault>/.litsearch/md`, on demand.
//!
//! A PDF whose mtime and size match the stamp in its Markdown frontmatter is skipped without
//! reading it. When they differ, the file is hashed once: same bytes only refresh the
//! stamp, new bytes are converted again.
//!
//! A PDF modified less than `settle_secs` ago may still be getting written (the BibLib plugin
//! writes in place); it is reported as `deferred` and picked up by a later run. Syncthing
//! renames finished files into place, so synced PDFs are never partial.
//!
//! Only one `lit convert` per host runs at a time: [`acquire_lock`] holds an exclusive
//! `flock` on a file in the cache dir (not in the vault, so it is never synced). A second
//! run waits for the first to finish, then finds most papers current.

use anyhow::{Context, Result};
use std::fs::{File, TryLockError};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use crate::api::ConvertSummary as Summary;
use crate::config::Config;
use crate::mdcache;
use crate::pdf::{self, OcrMode};
use crate::vault::{self, Note};

#[derive(Debug, Clone)]
pub struct ConvertOptions {
    /// Convert again even when current.
    pub full: bool,
    pub papers: Option<Vec<String>>,
    pub ocr: OcrMode,
    /// Print one line per paper to stderr.
    pub progress: bool,
    /// Defer PDFs modified less than this many seconds ago (0 disables).
    pub settle_secs: u64,
    /// Keep making passes until nothing changed during one and nothing is deferred.
    pub follow: bool,
}

/// Default for `--settle-secs`.
pub const DEFAULT_SETTLE_SECS: u64 = 30;

impl Default for ConvertOptions {
    fn default() -> Self {
        ConvertOptions {
            full: false,
            papers: None,
            ocr: OcrMode::Auto,
            progress: true,
            settle_secs: DEFAULT_SETTLE_SECS,
            follow: false,
        }
    }
}

/// Whether a file with pages still waiting for OCR is worth another attempt.
pub fn retry_ocr(mode: OcrMode) -> bool {
    mode != OcrMode::Off && crate::ocr::AVAILABLE
}

/// Take the per-host convert lock, waiting (with a note on stderr) if another run holds it.
/// The lock is released when the returned file is dropped or the process exits.
pub fn acquire_lock(path: &Path) -> Result<File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    let f = File::options()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("open lock {}", path.display()))?;
    match f.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            eprintln!(
                "another `lit convert` is running; waiting for it ({})",
                path.display()
            );
            f.lock().context("lock")?;
        }
        Err(TryLockError::Error(e)) => {
            return Err(e).with_context(|| format!("lock {}", path.display()));
        }
    }
    Ok(f)
}

/// Syncthing temp files (`.syncthing.<name>.tmp`, `~syncthing~<name>.tmp`), never a paper.
pub fn is_sync_temp(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
        (n.starts_with(".syncthing.") || n.starts_with("~syncthing~")) && n.ends_with(".tmp")
    })
}

/// True when the file was modified less than `settle_secs` ago. A modification time in the
/// future (clock skew) counts as settled so the file is not deferred forever.
fn unsettled(path: &Path, settle_secs: u64) -> bool {
    if settle_secs == 0 {
        return false;
    }
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|age| age < Duration::from_secs(settle_secs))
}

enum Outcome {
    Written { pages: usize, ocr: usize },
    Current { pages: usize, ocr: usize },
    Deferred,
}

fn convert_one(
    cfg: &Config,
    note: &Note,
    pdf_rel: &str,
    opts: &ConvertOptions,
    sum: &mut Summary,
) -> Result<Outcome> {
    let pdf_abs = &cfg.vault.join(pdf_rel);
    let md_path = cfg.md_path(&note.citekey);
    let retry = retry_ocr(opts.ocr);
    let (mtime, size) = vault::file_stamp(pdf_abs)?;
    let force = opts.full || opts.ocr == OcrMode::Force;
    let current = |fm: mdcache::MdFrontmatter| Outcome::Current {
        pages: fm.pages,
        ocr: fm.ocr_pages.len(),
    };
    if !force
        && mdcache::stamp_current(&md_path, mtime, size, retry)
        && let Some(fm) = mdcache::read_frontmatter(&md_path)
    {
        // Same bytes under another path (BibLib moved its PDFs): only the recorded path
        // changes, nothing is extracted again.
        if fm.source_pdf != pdf_rel {
            mdcache::restamp(&md_path, mtime, size, pdf_rel)?;
        }
        return Ok(current(fm));
    }
    if is_sync_temp(pdf_abs) || unsettled(pdf_abs, opts.settle_secs) {
        return Ok(Outcome::Deferred);
    }
    let bytes = std::fs::read(pdf_abs).with_context(|| format!("read {}", pdf_abs.display()))?;
    let sha = vault::sha256_hex(&bytes);
    if !force
        && !mdcache::needs_regen(&md_path, &sha, retry)
        && let Some(fm) = mdcache::read_frontmatter(&md_path)
    {
        mdcache::restamp(&md_path, mtime, size, pdf_rel)?;
        return Ok(current(fm));
    }
    let ex = pdf::extract(&bytes, opts.ocr, true)?;
    for w in &ex.warnings {
        sum.warnings.push(format!("{}: {w}", note.citekey));
    }
    if !ex.unresolved_ocr_pages.is_empty() {
        sum.warnings.push(format!(
            "{}: {} flagged page(s) left without OCR: {:?}",
            note.citekey,
            ex.unresolved_ocr_pages.len(),
            ex.unresolved_ocr_pages
        ));
    }
    let src = mdcache::Source {
        rel: pdf_rel,
        sha256: &sha,
        mtime,
        size,
    };
    let (_, fm) = mdcache::write(cfg, &note.citekey, src, &ex)?;
    sum.ocr_pages += fm.ocr_pages.len();
    Ok(Outcome::Written {
        pages: fm.pages,
        ocr: fm.ocr_pages.len(),
    })
}

/// What `convert` looks at: each selected note and its PDF, with mtimes and sizes. A change
/// between two snapshots means the vault moved while a pass was running.
fn fingerprint(cfg: &Config, opts: &ConvertOptions) -> Vec<String> {
    let Ok(files) = vault::scan(cfg) else {
        return vec![];
    };
    files
        .iter()
        .filter(|p| selected(opts, p))
        .map(|p| {
            let note = vault::file_stamp(p).ok();
            let pdf = vault::parse_note(cfg, p)
                .ok()
                .and_then(|n| n.resolve_pdf_rel(cfg))
                .map(|rel| (vault::file_stamp(&cfg.vault.join(&rel)).ok(), rel));
            format!("{}:{note:?}:{pdf:?}", p.display())
        })
        .collect()
}

fn selected(opts: &ConvertOptions, path: &Path) -> bool {
    opts.papers
        .as_ref()
        .is_none_or(|w| w.contains(&vault::citekey_of(path)))
}

/// Most passes `follow` makes, and how long it waits for deferred PDFs to settle on top of
/// `settle_secs`.
const MAX_PASSES: usize = 10;
const SETTLE_GRACE_SECS: u64 = 30;

/// Convert, and with `opts.follow` keep going until the vault is quiet: another pass when a
/// note or PDF changed while one was running (a systemd path unit does not start a service
/// that is already active, so such a change would otherwise wait for the next trigger), and
/// when PDFs were deferred, once they have settled. Counts of written papers and OCR'd pages
/// add up over the passes; the other fields describe the last pass.
pub fn run(cfg: &Config, opts: &ConvertOptions) -> Result<Summary> {
    let t0 = Instant::now();
    if !opts.follow {
        return run_pass(cfg, opts);
    }
    let (mut written, mut ocr_pages, mut warnings) = (0, 0, vec![]);
    let mut waited = Duration::ZERO;
    let mut passes = 0;
    loop {
        passes += 1;
        let before = fingerprint(cfg, opts);
        let mut sum = run_pass(cfg, opts)?;
        written += sum.md_written;
        ocr_pages += sum.ocr_pages;
        for w in std::mem::take(&mut sum.warnings) {
            if !warnings.contains(&w) {
                warnings.push(w);
            }
        }
        let changed = fingerprint(cfg, opts) != before;
        let patient = waited < Duration::from_secs(opts.settle_secs + SETTLE_GRACE_SECS);
        let again = passes < MAX_PASSES && (changed || (!sum.deferred.is_empty() && patient));
        if !again {
            sum.md_written = written;
            sum.ocr_pages = ocr_pages;
            sum.warnings = warnings;
            sum.elapsed_s = t0.elapsed().as_secs_f64();
            return Ok(sum);
        }
        if !changed {
            let nap = Duration::from_secs(5);
            std::thread::sleep(nap);
            waited += nap;
        }
    }
}

fn run_pass(cfg: &Config, opts: &ConvertOptions) -> Result<Summary> {
    let t0 = Instant::now();
    let mut sum = Summary {
        md_dir: cfg.md_dir().display().to_string(),
        ..Summary::default()
    };
    let files = vault::scan(cfg)?;
    if let Some(wanted) = &opts.papers {
        for k in wanted {
            if !files.iter().any(|p| vault::citekey_of(p) == *k) {
                sum.errors.push(format!("{k}: no paper note"));
            }
        }
    }
    let targets: Vec<_> = files.iter().filter(|p| selected(opts, p)).collect();
    for (i, path) in targets.iter().enumerate() {
        sum.scanned += 1;
        let key = vault::citekey_of(path);
        let t = Instant::now();
        let res = (|| -> Result<Option<Outcome>> {
            let note = vault::parse_note(cfg, path)?;
            let Some(pdf) = note.resolve_pdf_rel(cfg) else {
                return Ok(None);
            };
            Ok(Some(convert_one(cfg, &note, &pdf, opts, &mut sum)?))
        })();
        match res {
            Ok(None) => sum.no_pdf += 1,
            Ok(Some(o)) => {
                let (word, pages, ocr) = match o {
                    Outcome::Deferred => {
                        sum.deferred.push(key.clone());
                        if opts.progress {
                            eprintln!(
                                "[{}/{}] {key}: deferred (PDF changed < {}s ago)",
                                i + 1,
                                targets.len(),
                                opts.settle_secs
                            );
                        }
                        continue;
                    }
                    Outcome::Written { pages, ocr } => {
                        sum.md_written += 1;
                        ("written", pages, ocr)
                    }
                    Outcome::Current { pages, ocr } => {
                        sum.md_current += 1;
                        ("current", pages, ocr)
                    }
                };
                if opts.progress {
                    eprintln!(
                        "[{}/{}] {key}: md {word} ({pages} pages, {ocr} ocr, {:.1}s)",
                        i + 1,
                        targets.len(),
                        t.elapsed().as_secs_f64()
                    );
                }
            }
            Err(e) => {
                if opts.progress {
                    eprintln!("[{}/{}] {key}: ERROR {e:#}", i + 1, targets.len());
                }
                sum.errors.push(format!("{key}: {e:#}"));
            }
        }
    }
    sum.elapsed_s = t0.elapsed().as_secs_f64();
    Ok(sum)
}
