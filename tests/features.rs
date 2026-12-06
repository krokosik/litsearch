#![cfg(feature = "server")]
#![allow(clippy::field_reassign_with_default)]
//! Filters, `--per-paper`, `similar`, `--rerank` and the `lit pdf` OCR path, end to end on
//! the fixture vault (plus a few extra notes) with the hash embedder.

mod common;

use common::*;
use litsearch::api::*;
use litsearch::client::{self, ClientError, PdfOptions};
use litsearch::embed::Reranker;
use litsearch::ocr::OcrPage;
use litsearch::pdf::OcrMode;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const BEN: &str = "doe1999combloop";
const GOY: &str = "roe1983cavity";
const IKR: &str = "poe2025matrices";
const R24: &str = "rydbergelectro2024";
const R21: &str = "rydbergtwo2021";

fn extra_notes() -> Vec<(&'static str, String)> {
    vec![
        note(
            R24,
            "Rydberg atom electrometry with heterodyne readout",
            2024,
            &["#topic/rydberg-atoms/electrometry", "#project/thz-link"],
            "reading",
            "Rydberg atom electrometry measures microwave electric fields with heterodyne readout.",
        ),
        note(
            R21,
            "Rydberg sensors overview",
            2021,
            &["topic/rydberg-atoms", "project/other"],
            "read",
            "An overview of Rydberg sensors and their sensitivity limits.",
        ),
    ]
}

fn keys(c: &litsearch::client::Client, f: Filters) -> BTreeSet<String> {
    let mut r = SearchRequest::new("rydberg comb matrix cavity electrometry");
    r.mode = Mode::Semantic;
    r.limit = 100;
    r.per_paper = 20;
    r.filters = f;
    c.search(&r)
        .unwrap()
        .hits
        .into_iter()
        .map(|h| h.citekey)
        .collect()
}

fn set(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn every_filter_works_through_the_api() {
    let f = Fixture::start(Extra {
        notes: extra_notes(),
        ..Default::default()
    });
    f.index();
    let c = &f.client;
    let f_ = |g: fn(&mut Filters)| {
        let mut x = Filters::default();
        g(&mut x);
        keys(c, x)
    };

    assert_eq!(keys(c, Filters::default()), set(&[BEN, GOY, IKR, R24, R21]));

    // tags arrive with or without `#`, and nested tags match by prefix
    for t in [
        "topic/rydberg-atoms",
        "#topic/rydberg-atoms",
        "Topic/Rydberg-Atoms",
    ] {
        let mut x = Filters::default();
        x.tag = Some(t.into());
        assert_eq!(keys(c, x), set(&[R24, R21]), "tag {t}");
    }
    assert_eq!(
        f_(|x| x.tag = Some("topic/rydberg-atoms/electrometry".into())),
        set(&[R24])
    );
    assert_eq!(
        f_(|x| x.tag = Some("literature_note".into())),
        set(&[BEN, GOY, IKR, R24, R21])
    );

    // --topic rydberg-atoms matches the nested topic/rydberg-atoms/... tags
    for t in [
        "rydberg-atoms",
        "#topic/rydberg-atoms",
        "topic/rydberg-atoms/",
    ] {
        let mut x = Filters::default();
        x.topic = Some(t.into());
        assert_eq!(keys(c, x), set(&[R24, R21]), "topic {t}");
    }
    assert_eq!(f_(|x| x.topic = Some("terahertz".into())), set(&[BEN]));
    assert_eq!(
        f_(|x| x.topic = Some("rydberg-atoms/electrometry".into())),
        set(&[R24])
    );
    assert!(f_(|x| x.topic = Some("rydberg".into())).is_empty());

    for t in ["thz-link", "#project/thz-link", "project/thz-link"] {
        let mut x = Filters::default();
        x.project = Some(t.into());
        assert_eq!(keys(c, x), set(&[R24]), "project {t}");
    }

    // status: an empty reading-status counts as `unread`
    assert_eq!(f_(|x| x.status = Some("read".into())), set(&[BEN, R21]));
    assert_eq!(f_(|x| x.status = Some("unread".into())), set(&[GOY, IKR]));
    assert_eq!(f_(|x| x.status = Some("reading".into())), set(&[R24]));

    assert_eq!(f_(|x| x.year_from = Some(2021)), set(&[IKR, R24, R21]));
    assert_eq!(f_(|x| x.year_to = Some(1999)), set(&[BEN, GOY]));
    assert_eq!(
        f_(|x| {
            x.year_from = Some(2000);
            x.year_to = Some(2024);
        }),
        set(&[R24, R21])
    );

    assert_eq!(f_(|x| x.has_pdf = Some(true)), set(&[BEN, GOY]));
    assert_eq!(f_(|x| x.has_pdf = Some(false)), set(&[IKR, R24, R21]));

    // filters combine with AND
    assert_eq!(
        f_(|x| {
            x.topic = Some("rydberg-atoms".into());
            x.status = Some("read".into());
            x.has_pdf = Some(false);
        }),
        set(&[R21])
    );
    // an empty allow-set yields no hits (not everything)
    assert!(f_(|x| x.tag = Some("nonexistent".into())).is_empty());
}

#[test]
fn cli_flags_reach_the_allow_set() {
    let f = Fixture::start(Extra {
        notes: extra_notes(),
        ..Default::default()
    });
    f.index();
    let run = |extra: &[&str]| -> BTreeSet<String> {
        let mut args = vec!["search", "rydberg comb matrix cavity", "--mode", "semantic"];
        args.extend_from_slice(&["--limit", "50", "--per-paper", "20"]);
        args.extend_from_slice(extra);
        let o = f.lit(&args);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        f.json(&o)
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["citekey"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(run(&["--topic", "rydberg-atoms"]), set(&[R24, R21]));
    assert_eq!(run(&["--tag", "#topic/rydberg-atoms"]), set(&[R24, R21]));
    assert_eq!(run(&["--project", "thz-link"]), set(&[R24]));
    assert_eq!(run(&["--status", "read"]), set(&[BEN, R21]));
    assert_eq!(
        run(&["--year-from", "2021", "--year-to", "2024"]),
        set(&[R24, R21])
    );
    assert_eq!(run(&["--has-pdf"]), set(&[BEN, GOY]));
    assert_eq!(run(&["--has-pdf", "true"]), set(&[BEN, GOY]));
    assert_eq!(run(&["--has-pdf", "false"]), set(&[IKR, R24, R21]));
}

#[test]
fn per_paper_defaults_to_two_and_is_enforced() {
    assert_eq!(SearchRequest::new("q").per_paper, 2);
    let req: SearchRequest = serde_json::from_str(r#"{"query":"q"}"#).unwrap();
    assert_eq!((req.per_paper, req.limit, req.rerank), (2, 10, false));

    let f = Fixture::start(Extra::default());
    f.index();
    let count = |per_paper: usize| -> usize {
        let mut r = SearchRequest::new("comb generator fiber loop modulator");
        r.mode = Mode::Keyword;
        r.limit = 50;
        r.per_paper = per_paper;
        let hits = f.client.search(&r).unwrap().hits;
        let mut n: BTreeMap<String, usize> = BTreeMap::new();
        hits.iter()
            .for_each(|h| *n.entry(h.citekey.clone()).or_default() += 1);
        *n.get(BEN).unwrap_or(&0)
    };
    // the server default (no `per_paper` sent) is also 2
    let o = f.lit(&[
        "search",
        "comb generator fiber loop modulator",
        "--mode",
        "keyword",
        "--limit",
        "50",
    ]);
    let hits = f.json(&o);
    let ben = hits
        .as_array()
        .unwrap()
        .iter()
        .filter(|h| h["citekey"] == BEN)
        .count();
    assert_eq!(ben, 2);
    assert_eq!(count(1), 1);
    assert_eq!(count(2), 2);
    assert!(
        count(20) > 2,
        "the cap, not the corpus, limited the results"
    );
}

#[test]
fn similar_excludes_the_paper_itself() {
    let f = Fixture::start(Extra {
        notes: extra_notes(),
        ..Default::default()
    });
    f.index();
    for key in [BEN, GOY, IKR, R24, R21] {
        let r = f
            .client
            .similar(&SimilarRequest {
                key: key.into(),
                limit: 10,
            })
            .unwrap();
        assert!(!r.hits.is_empty(), "{key}");
        assert!(
            r.hits.iter().all(|h| h.citekey != key),
            "{key}: {:?}",
            r.hits
        );
        let uniq: BTreeSet<_> = r.hits.iter().map(|h| &h.citekey).collect();
        assert_eq!(uniq.len(), r.hits.len(), "one hit per paper");
    }
    // the closest neighbour of an electrometry paper is the other Rydberg paper
    let r = f
        .client
        .similar(&SimilarRequest {
            key: R24.into(),
            limit: 3,
        })
        .unwrap();
    assert_eq!(r.hits[0].citekey, R21);
}

#[test]
fn rerank_is_lazy_cached_and_applies_cap_then_limit() {
    let loads = Arc::new(AtomicUsize::new(0));
    let l = loads.clone();
    let f = Fixture::start(Extra {
        reranker: Some(Box::new(move || {
            l.fetch_add(1, Ordering::SeqCst);
            Ok(Arc::new(FnReranker(Box::new(|d| {
                // "Brillouin" passages win; otherwise prefer longer text
                if d.contains("Brillouin") {
                    100.0
                } else {
                    d.len() as f32 / 1000.0
                }
            }))) as Arc<dyn Reranker>)
        })),
        ..Default::default()
    });
    f.index();
    assert_eq!(loads.load(Ordering::SeqCst), 0, "loaded before first use");
    // plain searches never load it
    f.client
        .search(&SearchRequest::new("comb generator"))
        .unwrap();
    assert_eq!(loads.load(Ordering::SeqCst), 0);

    let mut req = SearchRequest::new("comb generator linewidth");
    req.limit = 4;
    req.rerank = true;
    let r = f.client.search(&req).unwrap();
    assert_eq!(loads.load(Ordering::SeqCst), 1);
    assert_eq!(r.hits.len(), 4);
    assert!(r.hits[0].passage.contains("Brillouin"), "{:?}", r.hits[0]);
    assert_eq!(r.hits[0].score, 100.0, "score is the reranker score");
    assert!(r.hits.windows(2).all(|w| w[0].score >= w[1].score));
    let mut per: BTreeMap<&str, usize> = BTreeMap::new();
    r.hits
        .iter()
        .for_each(|h| *per.entry(&h.citekey).or_default() += 1);
    assert!(per.values().all(|&n| n <= 2), "{per:?}");

    // cached: a second rerank search does not reload
    f.client.search(&req).unwrap();
    assert_eq!(loads.load(Ordering::SeqCst), 1);

    // the CLI flag reaches the API
    let o = f.lit(&[
        "search",
        "comb generator linewidth",
        "--rerank",
        "--limit",
        "3",
    ]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v = f.json(&o);
    assert_eq!(v.as_array().unwrap().len(), 3);
    assert_eq!(v[0]["score"], 100.0);
}

#[test]
fn rerank_without_a_reranker_is_501_and_load_failures_are_500() {
    let f = Fixture::start(Extra::default());
    f.index();
    let mut req = SearchRequest::new("comb");
    req.rerank = true;
    match f.client.search(&req) {
        Err(ClientError::Api {
            status: 501, error, ..
        }) => assert_eq!(error, "rerank_unavailable"),
        other => panic!("expected 501, got {other:?}"),
    }
    drop(f);

    let f = Fixture::start(Extra {
        reranker: Some(Box::new(|| anyhow::bail!("model missing"))),
        ..Default::default()
    });
    f.index();
    match f.client.search(&req) {
        Err(ClientError::Api {
            status: 500,
            message,
            ..
        }) => {
            assert!(message.contains("model missing"), "{message}")
        }
        other => panic!("expected 500, got {other:?}"),
    }
    // plain search still works
    assert!(
        !f.client
            .search(&SearchRequest::new("comb"))
            .unwrap()
            .hits
            .is_empty()
    );
}

/// A one-page PDF holding only an image: no text layer, so the extractor flags it for OCR.
fn scanned_pdf() -> Vec<u8> {
    let mut out: Vec<u8> = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![];
    let content = b"q 612 0 0 792 0 0 cm /Im0 Do Q";
    let img = vec![200u8; 64];
    let objs: Vec<Vec<u8>> = vec![
        b"<</Type/Catalog/Pages 2 0 R>>".to_vec(),
        b"<</Type/Pages/Kids[3 0 R]/Count 1>>".to_vec(),
        b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]/Contents 4 0 R/Resources<</XObject<</Im0 5 0 R>>>>>>".to_vec(),
        [format!("<</Length {}>>\nstream\n", content.len()).as_bytes(), content, b"\nendstream"].concat(),
        [
            b"<</Type/XObject/Subtype/Image/Width 8/Height 8/ColorSpace/DeviceGray/BitsPerComponent 8/Length 64>>\nstream\n".as_slice(),
            &img,
            b"\nendstream",
        ]
        .concat(),
    ];
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend(o);
        out.extend(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend(
        format!(
            "trailer\n<</Size {}/Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n",
            objs.len() + 1
        )
        .as_bytes(),
    );
    out
}

#[test]
fn lit_pdf_sends_pages_needing_ocr_to_the_server() {
    let pdf = scanned_pdf();
    let info = litsearch::pdf::info(&pdf).unwrap();
    assert_eq!(info.pages_needing_ocr, vec![1], "{info:?}");

    let calls: Arc<Mutex<Vec<Vec<u32>>>> = Default::default();
    let c = calls.clone();
    let f = Fixture::start(Extra {
        ocr_fn: Some(Arc::new(move |bytes, pages, _force| {
            assert!(bytes.starts_with(b"%PDF"));
            c.lock().unwrap().push(pages.to_vec());
            Ok(pages
                .iter()
                .map(|p| {
                    (
                        *p,
                        OcrPage {
                            text: format!("Recognised scan text on page {p}"),
                            confidence: Some(0.93),
                            from_ocr: true,
                        },
                    )
                })
                .collect())
        })),
        ..Default::default()
    });
    let src = f.dir.path().join("scan.pdf");
    std::fs::write(&src, &pdf).unwrap();
    let out = f.dir.path().join("scan.md");
    let args = vec![src.to_str().unwrap().to_string()];
    let opts = |out| PdfOptions {
        out: Some(out),
        to_stdout: false,
        ocr: OcrMode::Auto,
        raw: false,
        pages: None,
        json: true,
        // what a slim client build does: OCR only through the server
        local_ocr: false,
    };
    client::pdf_command(&args, Some(&f.url()), &opts(&out)).unwrap();
    assert_eq!(
        *calls.lock().unwrap(),
        vec![vec![1u32]],
        "one /v1/ocr call for page 1"
    );
    let md = std::fs::read_to_string(&out).unwrap();
    assert!(md.contains("Recognised scan text on page 1"), "{md}");
    assert!(
        md.contains("ocr_pages:") && !md.contains("ocr_pending: [1]"),
        "{md}"
    );

    // --ocr off never contacts the server
    let out2 = f.dir.path().join("scan-off.md");
    let mut o = opts(&out2);
    o.ocr = OcrMode::Off;
    client::pdf_command(&args, Some(&f.url()), &o).unwrap();
    assert_eq!(calls.lock().unwrap().len(), 1);
    assert!(
        !std::fs::read_to_string(&out2)
            .unwrap()
            .contains("Recognised")
    );

    // server unreachable: the page keeps its native text and is reported as pending
    let out3 = f.dir.path().join("scan-dead.md");
    client::pdf_command(&args, Some("http://127.0.0.1:1"), &opts(&out3)).unwrap();
    let md = std::fs::read_to_string(&out3).unwrap();
    assert!(
        md.contains("ocr_pending") && !md.contains("Recognised"),
        "{md}"
    );
}
