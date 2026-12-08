//! Library-level end to end on a copy of the fixture vault: `convert` (incremental, `--full`,
//! `--papers`), `status`, `read`, `get`, `cite`. OCR is off, so no models are needed.

#![cfg(feature = "convert")]

mod common;

use common::*;
use litsearch::convert::{self, ConvertOptions};
use litsearch::pdf::OcrMode;
use litsearch::{local, mdcache, status, vault};
use std::time::{Duration, SystemTime};

fn opts() -> ConvertOptions {
    ConvertOptions {
        ocr: OcrMode::Off,
        progress: false,
        settle_secs: 0,
        follow: false,
        ..Default::default()
    }
}

#[test]
fn convert_is_incremental() {
    let f = Fixture::new();
    let cfg = &f.cfg;
    assert!(!cfg.md_dir().exists());

    let s = convert::run(cfg, &opts()).unwrap();
    assert_eq!(
        (
            s.scanned,
            s.md_written,
            s.md_current,
            s.no_pdf,
            s.errors.len()
        ),
        (3, 2, 0, 1, 0),
        "{s:?}"
    );
    let md = std::fs::read_to_string(cfg.md_path("doe1999combloop")).unwrap();
    assert!(
        md.contains("citekey: doe1999combloop")
            && md.contains("<!-- page 1 -->")
            && md.contains("source_sha256:")
            && md.contains("source_mtime:")
            && md.contains("source_size:")
    );
    assert!(
        !cfg.md_path("poe2025matrices").exists(),
        "note without a PDF"
    );

    // second pass: both skipped by mtime+size, nothing rewritten
    let before = std::fs::read(cfg.md_path("doe1999combloop")).unwrap();
    let s = convert::run(cfg, &opts()).unwrap();
    assert_eq!((s.md_written, s.md_current), (0, 2), "{s:?}");
    assert_eq!(
        before,
        std::fs::read(cfg.md_path("doe1999combloop")).unwrap()
    );

    // `--full` converts again
    let s = convert::run(
        cfg,
        &ConvertOptions {
            full: true,
            ..opts()
        },
    )
    .unwrap();
    assert_eq!((s.md_written, s.md_current), (2, 0), "{s:?}");

    // `--papers` selects; an unknown key is reported
    std::fs::remove_file(cfg.md_path("roe1983cavity")).unwrap();
    std::fs::remove_file(cfg.md_path("doe1999combloop")).unwrap();
    let s = convert::run(
        cfg,
        &ConvertOptions {
            papers: Some(vec!["doe1999combloop".into(), "nope".into()]),
            ..opts()
        },
    )
    .unwrap();
    assert_eq!((s.scanned, s.md_written), (1, 1), "{s:?}");
    assert_eq!(s.errors, vec!["nope: no paper note"]);
    assert!(cfg.md_path("doe1999combloop").exists() && !cfg.md_path("roe1983cavity").exists());
}

#[test]
fn touched_pdf_is_rehashed_not_reconverted_and_replaced_pdf_is() {
    let f = Fixture::new();
    let cfg = &f.cfg;
    convert::run(cfg, &opts()).unwrap();
    let key = "doe1999combloop";
    let first = mdcache::read_frontmatter(&cfg.md_path(key)).unwrap();

    // same bytes, newer mtime: sha matches, the stamp is refreshed, nothing is converted
    let pdf = f.pdf(key);
    let later = SystemTime::now() + Duration::from_secs(3600);
    std::fs::File::options()
        .write(true)
        .open(&pdf)
        .unwrap()
        .set_modified(later)
        .unwrap();
    let s = convert::run(cfg, &opts()).unwrap();
    assert_eq!((s.md_written, s.md_current), (0, 2), "{s:?}");
    let touched = mdcache::read_frontmatter(&cfg.md_path(key)).unwrap();
    assert_eq!(touched.source_sha256, first.source_sha256);
    assert_ne!(touched.source_mtime, first.source_mtime);
    assert_eq!(touched.generated, first.generated);
    assert_eq!(
        mdcache::parse_pages(&std::fs::read_to_string(cfg.md_path(key)).unwrap()).len(),
        3,
        "body kept by restamp"
    );

    // different bytes: converted again
    std::fs::copy(f.pdf("roe1983cavity"), &pdf).unwrap();
    let s = convert::run(cfg, &opts()).unwrap();
    assert_eq!(s.md_written, 1, "{s:?}");
    let after = mdcache::read_frontmatter(&cfg.md_path(key)).unwrap();
    assert_ne!(first.source_sha256, after.source_sha256);
}

#[test]
fn legacy_markdown_without_stamp_is_checked_by_sha_then_stamped() {
    let f = Fixture::new();
    let cfg = &f.cfg;
    convert::run(cfg, &opts()).unwrap();
    let p = cfg.md_path("doe1999combloop");
    let text = std::fs::read_to_string(&p).unwrap();
    let legacy: String = text
        .lines()
        .filter(|l| !l.starts_with("source_mtime:") && !l.starts_with("source_size:"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&p, legacy).unwrap();
    let r = status::report(cfg, false).unwrap();
    assert_eq!(r.unverified_md, 1);
    let s = convert::run(cfg, &opts()).unwrap();
    assert_eq!((s.md_written, s.md_current), (0, 2), "{s:?}");
    assert!(
        mdcache::read_frontmatter(&p)
            .unwrap()
            .source_mtime
            .is_some()
    );
    assert_eq!(status::report(cfg, false).unwrap().unverified_md, 0);
}

#[test]
fn status_reports_missing_stale_and_ocr() {
    let f = Fixture::new();
    let cfg = &f.cfg;
    let r = status::report(cfg, false).unwrap();
    assert_eq!((r.notes, r.with_pdf, r.md_files), (3, 2, 0));
    assert_eq!(r.missing_md, vec!["doe1999combloop", "roe1983cavity"]);
    assert!(r.md_dir.ends_with(".litsearch/md"));

    convert::run(cfg, &opts()).unwrap();
    let r = status::report(cfg, false).unwrap();
    assert!(r.missing_md.is_empty(), "{r:?}");
    assert_eq!((r.md_files, r.ocr_pages), (2, 0));
    // the roe fixture PDF has a page the extractor flags for OCR; with OCR in the build, a
    // later `lit convert` would retry it, so it counts as stale
    assert_eq!(r.ocr_pending_pages, 1, "{r:?}");
    let pending: Vec<_> = r
        .stale_md
        .iter()
        .map(|s| (s.citekey.as_str(), s.reason.as_str()))
        .collect();
    let expect_pending: &[(&str, &str)] = if litsearch::ocr::AVAILABLE {
        &[("roe1983cavity", "ocr_pending")]
    } else {
        &[]
    };
    assert_eq!(pending, expect_pending);

    // PDF replaced: stale by stamp; deep agrees
    std::fs::copy(f.pdf("roe1983cavity"), f.pdf("doe1999combloop")).unwrap();
    for deep in [false, true] {
        let r = status::report(cfg, deep).unwrap();
        assert_eq!(r.deep, deep);
        assert!(
            r.stale_md
                .iter()
                .any(|s| s.citekey == "doe1999combloop" && s.reason == "pdf_changed"),
            "{r:?}"
        );
    }

    // a markdown file whose note is gone
    std::fs::copy(
        cfg.md_path("roe1983cavity"),
        cfg.md_dir().join("gone2000.md"),
    )
    .unwrap();
    assert_eq!(
        status::report(cfg, false).unwrap().orphan_md,
        vec!["gone2000"]
    );
}

#[test]
fn flagged_pages_without_ocr_are_pending_and_retried() {
    let f = Fixture::new();
    let cfg = &f.cfg;
    std::fs::write(f.pdf("roe1983cavity"), scanned_pdf()).unwrap();
    let s = convert::run(cfg, &opts()).unwrap();
    assert_eq!(s.md_written, 2, "{s:?}");
    assert!(
        s.warnings.iter().any(|w| w.contains("without OCR")),
        "{s:?}"
    );
    let fm = mdcache::read_frontmatter(&cfg.md_path("roe1983cavity")).unwrap();
    assert_eq!(fm.ocr_pending, vec![1]);

    let r = status::report(cfg, false).unwrap();
    assert_eq!(r.ocr_pending_pages, 1);
    if litsearch::ocr::AVAILABLE {
        // a build with OCR would retry this paper: reported stale, and `--ocr off` skips it
        assert_eq!(r.stale_md[0].reason, "ocr_pending");
        let s = convert::run(cfg, &opts()).unwrap();
        assert_eq!((s.md_written, s.md_current), (0, 2), "{s:?}");
    }
}

#[test]
fn read_get_cite() {
    let f = Fixture::new();
    let cfg = &f.cfg;
    assert!(matches!(
        local::read(cfg, "doe1999combloop", None, 100),
        Err(local::ReadError::MdMissing { .. })
    ));
    convert::run(cfg, &opts()).unwrap();
    let r = local::read(cfg, "doe1999combloop", Some("2"), 10_000).unwrap();
    assert_eq!(r.pages_returned, "2");
    assert!(r.text.starts_with("<!-- page 2 -->"));
    let g = local::get(cfg, "doe1999combloop").unwrap().unwrap();
    assert_eq!((g.pages, g.has_pdf), (Some(3), true));
    assert!(local::get(cfg, "nope").unwrap().is_none());
    let e = vault::bib_entry(cfg, "doe1999combloop").unwrap();
    assert!(e.raw.starts_with("@article{doe1999combloop,"));
    assert!(vault::bib_entry(cfg, "nope").is_err());
}

fn move_pdf_flat(f: &Fixture, key: &str) {
    let flat = f.cfg.vault.join(format!("SYSTEM/BIBLIB/{key}.pdf"));
    std::fs::rename(f.pdf(key), &flat).unwrap(); // a rename keeps the mtime
    std::fs::remove_dir(f.cfg.vault.join(format!("SYSTEM/BIBLIB/{key}"))).unwrap();
}

#[test]
fn moved_pdf_only_updates_the_recorded_path() {
    let f = Fixture::new();
    let cfg = &f.cfg;
    convert::run(cfg, &opts()).unwrap();
    let key = "doe1999combloop";
    let before = std::fs::read_to_string(cfg.md_path(key)).unwrap();
    assert!(before.contains("source_pdf: SYSTEM/BIBLIB/doe1999combloop/doe1999combloop.pdf"));

    // BibLib flattens the layout; the note still links the old path, so the flat file is
    // found by the fallback
    move_pdf_flat(&f, key);
    let r = status::report(cfg, false).unwrap();
    assert!(r.missing_md.is_empty(), "{r:?}");
    assert!(r.stale_md.iter().all(|s| s.citekey != key), "{r:?}");
    let s = convert::run(cfg, &opts()).unwrap();
    assert_eq!(
        (s.md_written, s.md_current, s.errors.len()),
        (0, 2, 0),
        "{s:?}"
    );
    let after = std::fs::read_to_string(cfg.md_path(key)).unwrap();
    assert!(after.contains("source_pdf: SYSTEM/BIBLIB/doe1999combloop.pdf"));
    // nothing was extracted again: same body and generation time, only the path differs
    assert_eq!(
        after.replace("doe1999combloop.pdf", "doe1999combloop/doe1999combloop.pdf"),
        before
    );

    // once the note's link is updated too, the same holds
    let note = vault::note_path_for(cfg, key);
    let text = std::fs::read_to_string(&note).unwrap();
    std::fs::write(
        &note,
        text.replace(
            "BIBLIB/doe1999combloop/doe1999combloop.pdf",
            "BIBLIB/doe1999combloop.pdf",
        ),
    )
    .unwrap();
    let s = convert::run(cfg, &opts()).unwrap();
    assert_eq!((s.md_written, s.md_current), (0, 2), "{s:?}");
    assert_eq!(std::fs::read_to_string(cfg.md_path(key)).unwrap(), after);
}

#[test]
fn flat_pdf_without_a_link_and_the_attachment_link_take_precedence() {
    let f = Fixture::new();
    let cfg = &f.cfg;
    let key = "doe1999combloop";
    let n = vault::parse_note(cfg, &vault::note_path_for(cfg, key)).unwrap();
    assert_eq!(
        n.resolve_pdf_rel(cfg).as_deref(),
        Some("SYSTEM/BIBLIB/doe1999combloop/doe1999combloop.pdf")
    );
    // a flat copy exists as well: the attachment link still wins
    std::fs::copy(
        f.pdf(key),
        cfg.vault.join("SYSTEM/BIBLIB/doe1999combloop.pdf"),
    )
    .unwrap();
    assert_eq!(
        n.resolve_pdf_rel(cfg).as_deref(),
        Some("SYSTEM/BIBLIB/doe1999combloop/doe1999combloop.pdf")
    );
    // link broken: flat first, then the old folder
    std::fs::remove_file(f.pdf(key)).unwrap();
    assert_eq!(
        n.resolve_pdf_rel(cfg).as_deref(),
        Some("SYSTEM/BIBLIB/doe1999combloop.pdf")
    );
}

#[test]
fn follow_waits_for_a_fresh_pdf_to_settle() {
    let f = Fixture::new();
    let cfg = &f.cfg;
    let o = ConvertOptions {
        settle_secs: 1,
        follow: true,
        papers: Some(vec!["doe1999combloop".into()]),
        ..opts()
    };
    // just copied by the fixture: deferred, then converted once it has settled
    let s = convert::run(cfg, &o).unwrap();
    assert_eq!((s.md_written, s.deferred.len()), (1, 0), "{s:?}");
}
