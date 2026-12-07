//! `lit convert`: PDFs to page-marked Markdown under `<vault>/.litsearch/md`, on demand.
//!
//! A PDF whose mtime and size match the stamp in its Markdown frontmatter is skipped without
//! reading it. When they differ, the file is hashed once: same bytes only refresh the
//! stamp, new bytes are converted again.

use anyhow::{Context, Result};
use std::time::Instant;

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
}

impl Default for ConvertOptions {
    fn default() -> Self {
        ConvertOptions {
            full: false,
            papers: None,
            ocr: OcrMode::Auto,
            progress: true,
        }
    }
}

/// Whether a file with pages still waiting for OCR is worth another attempt.
pub fn retry_ocr(mode: OcrMode) -> bool {
    mode != OcrMode::Off && crate::ocr::AVAILABLE
}

enum Outcome {
    Written { pages: usize, ocr: usize },
    Current { pages: usize, ocr: usize },
}

fn convert_one(
    cfg: &Config,
    note: &Note,
    pdf_abs: &std::path::Path,
    opts: &ConvertOptions,
    sum: &mut Summary,
) -> Result<Outcome> {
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
        return Ok(current(fm));
    }
    let bytes = std::fs::read(pdf_abs).with_context(|| format!("read {}", pdf_abs.display()))?;
    let sha = vault::sha256_hex(&bytes);
    if !force
        && !mdcache::needs_regen(&md_path, &sha, retry)
        && let Some(fm) = mdcache::read_frontmatter(&md_path)
    {
        mdcache::restamp(&md_path, mtime, size)?;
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
    let rel = note.attachment.clone().unwrap_or_default();
    let src = mdcache::Source {
        rel: &rel,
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

pub fn run(cfg: &Config, opts: &ConvertOptions) -> Result<Summary> {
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
    let targets: Vec<_> = files
        .iter()
        .filter(|p| {
            opts.papers
                .as_ref()
                .is_none_or(|w| w.contains(&vault::citekey_of(p)))
        })
        .collect();
    for (i, path) in targets.iter().enumerate() {
        sum.scanned += 1;
        let key = vault::citekey_of(path);
        let t = Instant::now();
        let res = (|| -> Result<Option<Outcome>> {
            let note = vault::parse_note(cfg, path)?;
            let Some(pdf) = note.resolve_pdf(cfg) else {
                return Ok(None);
            };
            Ok(Some(convert_one(cfg, &note, &pdf, opts, &mut sum)?))
        })();
        match res {
            Ok(None) => sum.no_pdf += 1,
            Ok(Some(o)) => {
                let (word, pages, ocr) = match o {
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
