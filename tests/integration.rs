#![cfg(feature = "server")]
//! End-to-end on a copy of the fixture vault with the deterministic hash embedder (no models).

use litsearch::config::Config;
use litsearch::embed::HashEmbedder;
use litsearch::index::{self, IndexOptions, Stores};
use litsearch::pdf::OcrMode;
use litsearch::search::{self, Mode, SearchOptions};
use litsearch::store::meta::Filters;
use litsearch::{mdcache, vault};
use std::path::Path;

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if src.is_dir() {
            if e.file_name() == ".litsearch" {
                continue;
            }
            copy_dir(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

fn setup() -> (tempfile::TempDir, Config) {
    let d = tempfile::tempdir().unwrap();
    let vault_dir = d.path().join("vault");
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/vault"),
        &vault_dir,
    );
    let cfg = Config {
        vault: vault_dir,
        state_dir: d.path().join("state"),
        model_cache: d.path().join("m"),
        server: None,
    };
    (d, cfg)
}

fn opts() -> IndexOptions {
    IndexOptions {
        ocr: OcrMode::Off,
        progress: false,
        ..Default::default()
    }
}

#[test]
fn index_search_incremental() {
    let (_d, cfg) = setup();
    let emb = HashEmbedder::default();
    let mut st = Stores::open(&cfg, &emb).unwrap();

    let s = index::run(&cfg, &mut st, &emb, &opts()).unwrap();
    assert_eq!(
        (s.scanned, s.added, s.unchanged, s.errors.len()),
        (3, 3, 0, 0),
        "{s:?}"
    );
    assert_eq!(s.md_written, 2);
    let md = std::fs::read_to_string(cfg.md_path("doe1999combloop")).unwrap();
    assert!(
        md.contains("citekey: doe1999combloop")
            && md.contains("<!-- page 1 -->")
            && md.contains("source_sha256:")
    );

    // has_pdf is false for the note whose PDF is not in the fixture
    assert!(
        !st.meta
            .get_paper("poe2025matrices")
            .unwrap()
            .unwrap()
            .has_pdf
    );
    assert!(
        st.meta
            .get_paper("doe1999combloop")
            .unwrap()
            .unwrap()
            .has_pdf
    );

    // keyword search finds the comb paper (pdf text and annotations), per-paper cap holds
    let mut o = SearchOptions::new("fiber loop comb generator");
    o.mode = Mode::Keyword;
    o.per_paper = 2;
    let hits = search::search(&st.meta, &st.vectors, &st.bm25, &emb, &o).unwrap();
    assert_eq!(hits[0].citekey, "doe1999combloop");
    assert!(
        hits.iter()
            .filter(|h| h.citekey == "doe1999combloop")
            .count()
            <= 2
    );
    assert_eq!(hits[0].wikilink, "[[@doe1999combloop]]");

    // annotation quotes are searchable with their page
    let mut o = SearchOptions::new("Brillouin induced instability narrow linewidth");
    o.mode = Mode::Keyword;
    let hits = search::search(&st.meta, &st.vectors, &st.bm25, &emb, &o).unwrap();
    assert!(
        hits.iter().any(|h| h.source == "notes"
            && h.passage.contains("Brillouin")
            && h.pages.as_deref().is_some_and(|p| p.ends_with('2'))),
        "{hits:#?}"
    );

    // hybrid + filters
    let mut o = SearchOptions::new("matrix congruence");
    o.filters = Filters {
        has_pdf: Some(false),
        ..Default::default()
    };
    let hits = search::search(&st.meta, &st.vectors, &st.bm25, &emb, &o).unwrap();
    assert!(!hits.is_empty() && hits.iter().all(|h| h.citekey == "poe2025matrices"));
    let mut o = SearchOptions::new("comb");
    o.filters = Filters {
        year_from: Some(2000),
        ..Default::default()
    };
    assert!(
        search::search(&st.meta, &st.vectors, &st.bm25, &emb, &o)
            .unwrap()
            .iter()
            .all(|h| h.citekey != "doe1999combloop")
    );

    // second run: nothing changes, md reused
    let s = index::run(&cfg, &mut st, &emb, &opts()).unwrap();
    assert_eq!((s.unchanged, s.added, s.updated), (3, 0, 0), "{s:?}");
    assert_eq!(s.md_written, 0);

    // edit a note (content change): only that paper updates
    let p = vault::note_path_for(&cfg, "poe2025matrices");
    let mut text = std::fs::read_to_string(&p).unwrap();
    text = text.replacen(
        "## Key points\n",
        "## Key points\n- uses zebra quokka congruence trick\n",
        1,
    );
    std::fs::write(&p, text).unwrap();
    let s = index::run(&cfg, &mut st, &emb, &opts()).unwrap();
    assert_eq!((s.updated, s.unchanged), (1, 2), "{s:?}");
    let mut o = SearchOptions::new("zebra quokka");
    o.mode = Mode::Keyword;
    assert_eq!(
        search::search(&st.meta, &st.vectors, &st.bm25, &emb, &o).unwrap()[0].citekey,
        "poe2025matrices"
    );
    assert!(st.vectors.tombstones() > 0);

    // replacing a PDF regenerates its markdown
    let pdf_a = cfg
        .vault
        .join("SYSTEM/BIBLIB/doe1999combloop/doe1999combloop.pdf");
    let pdf_b = cfg
        .vault
        .join("SYSTEM/BIBLIB/roe1983cavity/roe1983cavity.pdf");
    let before = mdcache::read_frontmatter(&cfg.md_path("doe1999combloop")).unwrap();
    std::fs::copy(&pdf_b, &pdf_a).unwrap();
    let s = index::run(&cfg, &mut st, &emb, &opts()).unwrap();
    assert_eq!(s.md_written, 1, "{s:?}");
    let after = mdcache::read_frontmatter(&cfg.md_path("doe1999combloop")).unwrap();
    assert_ne!(before.source_sha256, after.source_sha256);

    // deleting a note removes the paper
    std::fs::remove_file(vault::note_path_for(&cfg, "roe1983cavity")).unwrap();
    let s = index::run(&cfg, &mut st, &emb, &opts()).unwrap();
    assert_eq!(s.removed, 1);
    assert!(st.meta.get_paper("roe1983cavity").unwrap().is_none());
    let mut o = SearchOptions::new("cavity enhanced spontaneous emission");
    o.mode = Mode::Keyword;
    assert!(
        search::search(&st.meta, &st.vectors, &st.bm25, &emb, &o)
            .unwrap()
            .iter()
            .all(|h| h.citekey != "roe1983cavity")
    );
}

#[test]
fn md_only_and_papers_filter() {
    let (_d, cfg) = setup();
    let s = index::run_md_only(
        &cfg,
        &IndexOptions {
            papers: Some(vec!["doe1999combloop".into()]),
            ..opts()
        },
    )
    .unwrap();
    assert_eq!((s.scanned, s.md_written), (1, 1));
    assert!(!cfg.md_path("roe1983cavity").exists());
    assert!(!cfg.state_dir.exists());
    // read slices the cached markdown
    let r = mdcache::read(&cfg, "doe1999combloop", Some("2"), 10_000).unwrap();
    assert_eq!(r.pages_returned, "2");
    assert!(r.text.starts_with("<!-- page 2 -->"));
}

#[test]
fn cite_from_refs_bib() {
    let (_d, cfg) = setup();
    let e = vault::bib_entry(&cfg, "doe1999combloop").unwrap();
    assert!(e.raw.starts_with("@article{doe1999combloop,"));
    assert!(vault::bib_entry(&cfg, "nope").is_err());
}
