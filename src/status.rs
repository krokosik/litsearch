//! `lit status`: what is converted, what is stale, where things live. Local, read-only.
//!
//! Without `--deep` no PDF is read: freshness comes from mtime and size.

use anyhow::Result;
use std::collections::HashSet;

use crate::api::{StaleMd, StatusReport};
use crate::config::Config;
use crate::pdf::extractor_id;
use crate::{mdcache, vault};

pub fn report(cfg: &Config, deep: bool) -> Result<StatusReport> {
    let files = vault::scan(cfg)?;
    // A build with OCR retries files that still have OCR-pending pages.
    let retry = crate::ocr::AVAILABLE;
    let mut r = StatusReport {
        vault: cfg.vault.display().to_string(),
        md_dir: cfg.md_dir().display().to_string(),
        ocr_available: crate::ocr::AVAILABLE,
        convert_available: cfg!(feature = "convert"),
        note: (!cfg!(feature = "convert")).then(|| {
            "this build cannot convert; conversion runs on the library host and the Markdown syncs here".into()
        }),
        notes: files.len(),
        with_pdf: 0,
        md_files: 0,
        ocr_pages: 0,
        ocr_pending_pages: 0,
        missing_md: vec![],
        stale_md: vec![],
        unverified_md: 0,
        orphan_md: vec![],
        deep,
    };
    let mut keys = HashSet::new();
    for path in &files {
        let key = vault::citekey_of(path);
        keys.insert(key.clone());
        let Ok(note) = vault::parse_note(cfg, path) else {
            continue;
        };
        let Some(pdf) = note.resolve_pdf(cfg) else {
            continue;
        };
        r.with_pdf += 1;
        let md = cfg.md_path(&key);
        let Some(fm) = mdcache::read_frontmatter(&md) else {
            r.missing_md.push(key);
            continue;
        };
        let mut stale = |reason: &str| {
            r.stale_md.push(StaleMd {
                citekey: key.clone(),
                reason: reason.into(),
            })
        };
        if fm.extractor != extractor_id() {
            stale("extractor");
        } else if retry && !fm.ocr_pending.is_empty() {
            stale("ocr_pending");
        } else if deep {
            match std::fs::read(&pdf) {
                Ok(b) if vault::sha256_hex(&b) != fm.source_sha256 => stale("pdf_changed"),
                _ => {}
            }
        } else if let (Some(m), Some(s)) = (fm.source_mtime, fm.source_size) {
            if vault::file_stamp(&pdf).ok() != Some((m, s)) {
                stale("pdf_changed");
            }
        } else {
            r.unverified_md += 1;
        }
    }
    if let Ok(rd) = std::fs::read_dir(cfg.md_dir()) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("md") {
                continue;
            }
            let Some(fm) = mdcache::read_frontmatter(&p) else {
                continue;
            };
            r.md_files += 1;
            r.ocr_pages += fm.ocr_pages.len();
            r.ocr_pending_pages += fm.ocr_pending.len();
            if let Some(stem) = p.file_stem().and_then(|s| s.to_str())
                && !keys.contains(stem)
            {
                r.orphan_md.push(stem.to_string());
            }
        }
    }
    r.orphan_md.sort();
    Ok(r)
}
