//! Incremental indexing: vault notes + PDFs -> markdown cache, passages, vectors, BM25.

use anyhow::{Context, Result};
use regex::Regex;
use std::collections::HashSet;
use std::time::Instant;

use crate::chunk::{self, CHUNK_SIZE, MAX_CHUNKS, OVERLAP};
use crate::config::Config;
use crate::embed::Embedder;
use crate::mdcache::{self, MdPage};
use crate::pdf::{self, OcrMode};
use crate::store::bm25::{Bm25, DocIn};
use crate::store::meta::{Meta, PaperRow, PassageRow};
use crate::store::vectors::VectorStore;
use crate::vault::{self, Note};

pub struct Stores {
    pub meta: Meta,
    pub vectors: VectorStore,
    pub bm25: Bm25,
}

impl Stores {
    pub fn open(cfg: &Config, embedder: &dyn Embedder) -> Result<Stores> {
        std::fs::create_dir_all(&cfg.state_dir)?;
        Ok(Stores {
            meta: Meta::open(&cfg.db_path())?,
            vectors: VectorStore::open(&cfg.vectors_path(), embedder.dim(), embedder.id())?,
            bm25: Bm25::open(&cfg.bm25_dir())?,
        })
    }
}

#[derive(Debug, Clone)]
pub struct IndexOptions {
    pub full: bool,
    pub papers: Option<Vec<String>>,
    pub md_only: bool,
    pub ocr: OcrMode,
    /// Print progress lines to stderr.
    pub progress: bool,
    /// Checked between papers. When set, the run stops early but still commits the stores.
    pub cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

impl IndexOptions {
    fn cancelled(&self) -> bool {
        self.cancel
            .as_ref()
            .is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed))
    }
}

impl Default for IndexOptions {
    fn default() -> Self {
        IndexOptions {
            full: false,
            papers: None,
            md_only: false,
            ocr: OcrMode::Auto,
            progress: true,
            cancel: None,
        }
    }
}

pub use crate::api::IndexSummary as Summary;

pub struct NewPassage {
    pub kind: &'static str,
    pub source: &'static str,
    pub page_start: Option<u32>,
    pub page_end: Option<u32>,
    pub text: String,
}

/// `meta` record text: title, authors, year, venue, tags, abstract.
pub fn meta_text(n: &Note) -> String {
    let mut s = n.title.clone();
    let mut line = vec![];
    if !n.authors.is_empty() {
        line.push(n.authors.join(", "));
    }
    if let Some(y) = n.year {
        line.push(format!("({y})"));
    }
    if let Some(v) = &n.venue {
        line.push(v.clone());
    }
    if !line.is_empty() {
        s.push('\n');
        s.push_str(&line.join(" "));
    }
    let tags: Vec<&String> = n.tags.iter().filter(|t| *t != "literature_note").collect();
    if !tags.is_empty() {
        s.push_str(&format!(
            "\nTags: {}",
            tags.iter()
                .map(|t| t.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if let Some(a) = &n.abstract_text {
        s.push_str("\n\n");
        s.push_str(a);
    }
    s
}

pub fn annotation_text(n: &Note) -> String {
    n.annotations
        .iter()
        .map(|a| {
            let page = a.page.map(|p| format!("[p.{p}] ")).unwrap_or_default();
            match &a.comment {
                Some(c) if !a.quote.is_empty() => format!("{page}\"{}\" -- {c}", a.quote),
                Some(c) => format!("{page}{c}"),
                None => format!("{page}\"{}\"", a.quote),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Build all passages for one paper. `pdf_pages` is the markdown cache content, if any.
pub fn build_passages(n: &Note, pdf_pages: Option<&[MdPage]>) -> Vec<NewPassage> {
    let mut out = vec![];
    // meta
    for (t, _, _) in chunk::split_into_passages(&meta_text(n), CHUNK_SIZE * 2, OVERLAP, 8) {
        out.push(NewPassage {
            kind: "meta",
            source: "abstract",
            page_start: None,
            page_end: None,
            text: t,
        });
    }
    // notes: free text, then annotation quotes with their pages
    let mut free = String::new();
    if !n.notes.trim().is_empty() {
        free.push_str(&format!("Notes:\n{}\n\n", n.notes.trim()));
    }
    if !n.key_points.trim().is_empty() {
        free.push_str(&format!("Key points:\n{}\n", n.key_points.trim()));
    }
    for (t, _, _) in chunk::split_into_passages(&free, CHUNK_SIZE, OVERLAP, MAX_CHUNKS) {
        out.push(NewPassage {
            kind: "notes",
            source: "notes",
            page_start: None,
            page_end: None,
            text: t,
        });
    }
    let page_re = Regex::new(r"\[p\.(\d+)\]").unwrap();
    for (t, _, _) in
        chunk::split_into_passages(&annotation_text(n), CHUNK_SIZE, OVERLAP, MAX_CHUNKS)
    {
        let pages: Vec<u32> = page_re
            .captures_iter(&t)
            .filter_map(|c| c[1].parse().ok())
            .collect();
        out.push(NewPassage {
            kind: "notes",
            source: "notes",
            page_start: pages.iter().min().copied(),
            page_end: pages.iter().max().copied(),
            text: format!("Annotations:\n{t}"),
        });
    }
    // pdf
    if let Some(pages) = pdf_pages {
        let ocr: HashSet<u32> = pages.iter().filter(|p| p.ocr).map(|p| p.page).collect();
        let raw: Vec<(u32, String)> = pages.iter().map(|p| (p.page, p.text.clone())).collect();
        let kept = chunk::cut_references(&raw);
        for c in chunk::chunk_pages(&kept, CHUNK_SIZE, OVERLAP, MAX_CHUNKS) {
            let is_ocr = (c.page_start..=c.page_end).any(|p| ocr.contains(&p));
            out.push(NewPassage {
                kind: "pdf",
                source: if is_ocr { "ocr" } else { "pdf" },
                page_start: Some(c.page_start),
                page_end: Some(c.page_end),
                text: c.text,
            });
        }
    }
    out
}

struct MdOutcome {
    sha: String,
    pages: usize,
    ocr_pages: usize,
    written: bool,
    mtime: i64,
    size: u64,
}

/// Make sure the markdown cache for this paper's PDF is current.
fn ensure_md(
    cfg: &Config,
    note: &Note,
    pdf_abs: &std::path::Path,
    ocr: OcrMode,
    summary: &mut Summary,
) -> Result<MdOutcome> {
    let bytes = std::fs::read(pdf_abs).with_context(|| format!("read {}", pdf_abs.display()))?;
    let (mtime, size) = vault::file_stamp(pdf_abs)?;
    let sha = vault::sha256_hex(&bytes);
    let md_path = cfg.md_path(&note.citekey);
    if !mdcache::needs_regen(&md_path, &sha, retry_ocr(ocr)) {
        let fm = mdcache::read_frontmatter(&md_path).expect("checked by needs_regen");
        summary.md_reused += 1;
        return Ok(MdOutcome {
            sha,
            pages: fm.pages,
            ocr_pages: fm.ocr_pages.len(),
            written: false,
            mtime,
            size,
        });
    }
    let ex = pdf::extract(&bytes, ocr, true)?;
    for w in &ex.warnings {
        summary.warnings.push(format!("{}: {w}", note.citekey));
    }
    if !ex.unresolved_ocr_pages.is_empty() {
        summary.warnings.push(format!(
            "{}: {} flagged page(s) left without OCR: {:?}",
            note.citekey,
            ex.unresolved_ocr_pages.len(),
            ex.unresolved_ocr_pages
        ));
    }
    let rel = note.attachment.clone().unwrap_or_default();
    let (_, fm) = mdcache::write(cfg, &note.citekey, &rel, &sha, &ex)?;
    summary.md_written += 1;
    summary.ocr_pages += fm.ocr_pages.len();
    Ok(MdOutcome {
        sha,
        pages: fm.pages,
        ocr_pages: fm.ocr_pages.len(),
        written: true,
        mtime,
        size,
    })
}

fn retry_ocr(mode: OcrMode) -> bool {
    mode != OcrMode::Off && crate::ocr::AVAILABLE
}

fn selected(opts: &IndexOptions, key: &str) -> bool {
    opts.papers
        .as_ref()
        .is_none_or(|p| p.iter().any(|k| k == key))
}

/// Markdown cache only: no models, no database.
pub fn run_md_only(cfg: &Config, opts: &IndexOptions) -> Result<Summary> {
    let t0 = Instant::now();
    let mut sum = Summary::default();
    let files = vault::scan(cfg)?;
    let targets: Vec<_> = files
        .iter()
        .filter(|p| selected(opts, &vault::citekey_of(p)))
        .collect();
    for (i, path) in targets.iter().enumerate() {
        sum.scanned += 1;
        let mut step = || -> Result<()> {
            let note = vault::parse_note(cfg, path)?;
            let Some(pdf) = note.resolve_pdf(cfg) else {
                return Ok(());
            };
            let t = Instant::now();
            let o = ensure_md(cfg, &note, &pdf, opts.ocr, &mut sum)?;
            if opts.progress {
                eprintln!(
                    "[{}/{}] {}: md {} ({} pages, {} ocr, {:.1}s)",
                    i + 1,
                    targets.len(),
                    note.citekey,
                    if o.written { "written" } else { "current" },
                    o.pages,
                    o.ocr_pages,
                    t.elapsed().as_secs_f64()
                );
            }
            Ok(())
        };
        if let Err(e) = step() {
            sum.errors
                .push(format!("{}: {e:#}", vault::citekey_of(path)));
        }
    }
    sum.elapsed_s = t0.elapsed().as_secs_f64();
    Ok(sum)
}

pub fn run(
    cfg: &Config,
    stores: &mut Stores,
    embedder: &dyn Embedder,
    opts: &IndexOptions,
) -> Result<Summary> {
    let t0 = Instant::now();
    let mut sum = Summary::default();
    let files = vault::scan(cfg)?;
    let on_disk: HashSet<String> = files.iter().map(|p| vault::citekey_of(p)).collect();
    let targets: Vec<_> = files
        .iter()
        .filter(|p| selected(opts, &vault::citekey_of(p)))
        .collect();

    let mut cancelled = false;
    for (i, path) in targets.iter().enumerate() {
        if opts.cancelled() {
            cancelled = true;
            break;
        }
        sum.scanned += 1;
        let key = vault::citekey_of(path);
        match index_one(
            cfg,
            stores,
            embedder,
            opts,
            path,
            i + 1,
            targets.len(),
            &mut sum,
        ) {
            Ok(()) => {}
            Err(e) => {
                eprintln!("[{}/{}] {key}: ERROR {e:#}", i + 1, targets.len());
                sum.errors.push(format!("{key}: {e:#}"));
            }
        }
    }

    if !cancelled {
        for p in stores.meta.all_papers()? {
            if selected(opts, &p.key) && !on_disk.contains(&p.key) {
                remove_paper(stores, &p.key)?;
                sum.removed += 1;
                if opts.progress {
                    eprintln!("removed {}", p.key);
                }
            }
        }
    }
    stores.bm25.commit()?;
    let (live, total) = (stores.vectors.live(), stores.vectors.count());
    if total > 200 && stores.vectors.tombstones() * 100 / total.max(1) > 30 {
        let map = stores.vectors.compact()?;
        stores.meta.remap_rows(&map)?;
        if opts.progress {
            eprintln!("compacted vectors: {total} -> {live} rows");
        }
    }
    stores.meta.set_info(
        "last_index",
        &chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
    )?;
    stores.meta.set_info("model", embedder.id())?;
    sum.elapsed_s = t0.elapsed().as_secs_f64();
    Ok(sum)
}

fn remove_paper(stores: &mut Stores, key: &str) -> Result<()> {
    let rows = stores.meta.delete_paper(key)?;
    stores
        .vectors
        .tombstone(&rows.iter().map(|r| *r as usize).collect::<Vec<_>>())?;
    stores.bm25.delete_paper(key)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn index_one(
    cfg: &Config,
    stores: &mut Stores,
    embedder: &dyn Embedder,
    opts: &IndexOptions,
    path: &std::path::Path,
    i: usize,
    n: usize,
    sum: &mut Summary,
) -> Result<()> {
    let t = Instant::now();
    let (mtime, size) = vault::file_stamp(path)?;
    let key = vault::citekey_of(path);
    let existing = stores.meta.get_paper(&key)?;

    // Note change detection: mtime+size first, then sha256.
    let stamp_same = existing
        .as_ref()
        .is_some_and(|e| e.note_mtime == mtime && e.note_size == size as i64);
    let note = vault::parse_note(cfg, path)?;
    let note_changed = match &existing {
        None => true,
        Some(_) if stamp_same => false,
        Some(e) => {
            let changed = e.note_sha != note.sha256;
            if !changed {
                stores.meta.touch_note(&key, mtime, size as i64)?;
            }
            changed
        }
    };

    // PDF change detection.
    let pdf_abs = note.resolve_pdf(cfg);
    let mut md: Option<MdOutcome> = None;
    let mut pdf_changed = false;
    match (&pdf_abs, &existing) {
        (Some(p), e) => {
            let (pm, ps) = vault::file_stamp(p)?;
            let stamp_same = e
                .as_ref()
                .is_some_and(|e| e.pdf_mtime == pm && e.pdf_size == ps as i64);
            let md_stale = mdcache::needs_regen(
                &cfg.md_path(&key),
                e.as_ref().and_then(|e| e.pdf_sha.as_deref()).unwrap_or(""),
                retry_ocr(opts.ocr),
            );
            if e.is_none() || !stamp_same || md_stale || opts.full {
                let o = ensure_md(cfg, &note, p, opts.ocr, sum)?;
                pdf_changed = e.as_ref().and_then(|e| e.pdf_sha.as_deref()) != Some(o.sha.as_str())
                    || o.written;
                if !pdf_changed && !stamp_same {
                    stores.meta.touch_pdf(&key, o.mtime, o.size as i64)?;
                }
                md = Some(o);
            }
        }
        (None, Some(e)) if e.has_pdf => pdf_changed = true,
        _ => {}
    }

    if !(note_changed || pdf_changed || opts.full) {
        sum.unchanged += 1;
        if opts.progress {
            eprintln!("[{i}/{n}] {key}: unchanged");
        }
        return Ok(());
    }

    // Load md pages for chunking (from cache, whether just written or reused).
    let (pages_count, ocr_count, pdf_sha, pdf_stamp, md_pages) = match (&pdf_abs, &md) {
        (Some(_), o) => {
            let (_, pages) = mdcache::load_pages(cfg, &key)?;
            let (sha, pm, ps, np, no) = match o {
                Some(o) => (o.sha.clone(), o.mtime, o.size as i64, o.pages, o.ocr_pages),
                None => {
                    let e = existing.as_ref().unwrap();
                    (
                        e.pdf_sha.clone().unwrap_or_default(),
                        e.pdf_mtime,
                        e.pdf_size,
                        e.pages as usize,
                        e.ocr_pages as usize,
                    )
                }
            };
            (np, no, Some(sha), (pm, ps), Some(pages))
        }
        _ => (0, 0, None, (0, 0), None),
    };

    let new = build_passages(&note, md_pages.as_deref());
    let texts: Vec<String> = new.iter().map(|p| p.text.clone()).collect();
    let mut vecs = Vec::with_capacity(texts.len());
    for batch in texts.chunks(32) {
        vecs.extend(embedder.embed(batch)?);
    }
    let first = stores.vectors.append(&vecs)?;
    let mut counters = std::collections::HashMap::<&str, usize>::new();
    let rows: Vec<PassageRow> = new
        .iter()
        .enumerate()
        .map(|(j, p)| {
            let idx = counters.entry(p.kind).or_default();
            let pid = format!("{key}:{}:{idx}", p.kind);
            *idx += 1;
            PassageRow {
                row: (first + j) as i64,
                pid,
                citekey: key.clone(),
                kind: p.kind.into(),
                source: p.source.into(),
                page_start: p.page_start.map(|x| x as i64),
                page_end: p.page_end.map(|x| x as i64),
                text: p.text.clone(),
            }
        })
        .collect();
    let paper = PaperRow {
        key: key.clone(),
        title: note.title.clone(),
        authors: note.authors.clone(),
        year: note.year,
        venue: note.venue.clone(),
        tags: note.tags.clone(),
        topics: note.topics.clone(),
        projects: note.projects.clone(),
        status: note.status.clone(),
        has_pdf: pdf_abs.is_some(),
        pages: pages_count as i64,
        ocr_pages: ocr_count as i64,
        note_path: note.note_path.clone(),
        pdf_path: note.attachment.clone().filter(|_| pdf_abs.is_some()),
        note_mtime: mtime,
        note_size: size as i64,
        note_sha: note.sha256.clone(),
        pdf_mtime: pdf_stamp.0,
        pdf_size: pdf_stamp.1,
        pdf_sha,
    };
    let old_rows = stores.meta.replace_paper(&paper, &rows)?;
    stores
        .vectors
        .tombstone(&old_rows.iter().map(|r| *r as usize).collect::<Vec<_>>())?;
    stores.bm25.delete_paper(&key)?;
    let tags = note.tags.join(" ");
    for r in &rows {
        stores.bm25.add(&DocIn {
            pid: &r.pid,
            citekey: &key,
            kind: &r.kind,
            text: &r.text,
            title: &note.title,
            tags: &tags,
            year: note.year,
        })?;
    }
    if existing.is_some() {
        sum.updated += 1;
    } else {
        sum.added += 1;
    }
    sum.passages_added += rows.len();
    if opts.progress {
        let c = |k: &str| rows.iter().filter(|r| r.kind == k).count();
        eprintln!(
            "[{i}/{n}] {key}: {} pdf + {} notes + {} meta passages{} ({:.1}s)",
            c("pdf"),
            c("notes"),
            c("meta"),
            if ocr_count > 0 {
                format!(", {ocr_count} ocr pages")
            } else {
                String::new()
            },
            t.elapsed().as_secs_f64()
        );
    }
    Ok(())
}
