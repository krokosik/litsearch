#![cfg(feature = "server")]
//! JSON snapshots of what `lit` prints, run through the real binary against the in-process
//! server on the fixture vault with the hash embedder. Volatile fields (timestamps,
//! durations, temp paths) are redacted.

mod common;

use common::*;
use insta::{assert_json_snapshot, rounded_redaction};

fn fixture() -> Fixture {
    let f = Fixture::start(Extra::default());
    f.index();
    f
}

#[test]
fn search_hybrid() {
    let f = fixture();
    let o = f.lit(&[
        "search",
        "optical comb generator fiber loop",
        "--limit",
        "4",
    ]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_json_snapshot!(f.json(&o), {"[].score" => rounded_redaction(4)});
}

#[test]
fn search_keyword_with_filters() {
    let f = fixture();
    let o = f.lit(&[
        "search",
        "Brillouin linewidth",
        "--mode",
        "keyword",
        "--topic",
        "terahertz",
        "--status",
        "read",
        "--year-to",
        "2000",
        "--has-pdf",
    ]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_json_snapshot!(f.json(&o), {"[].score" => rounded_redaction(4)});
}

#[test]
fn similar() {
    let f = fixture();
    let o = f.lit(&["similar", "doe1999combloop", "--limit", "3"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_json_snapshot!(f.json(&o), {"[].score" => rounded_redaction(4)});
}

#[test]
fn get() {
    let f = fixture();
    let o = f.lit(&["get", "doe1999combloop"]);
    assert!(o.status.success());
    assert_json_snapshot!(f.json(&o));
}

#[test]
fn read_pages() {
    let f = fixture();
    let o = f.lit(&["read", "doe1999combloop", "--pages", "1"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_json_snapshot!(f.json(&o));
}

#[test]
fn cite() {
    let f = fixture();
    for (name, fmt) in [("bibtex", "bibtex"), ("json", "json")] {
        let o = f.lit(&["cite", "doe1999combloop", "--format", fmt]);
        assert!(o.status.success());
        if fmt == "json" {
            insta::assert_json_snapshot!(name, f.json(&o));
        } else {
            insta::assert_snapshot!(name, String::from_utf8_lossy(&o.stdout));
        }
    }
    let o = f.lit(&["cite", "doe1999combloop", "--format", "wikilink"]);
    insta::assert_snapshot!("wikilink", String::from_utf8_lossy(&o.stdout));
}

#[test]
fn status() {
    let f = fixture();
    let o = f.lit(&["status"]);
    assert!(o.status.success());
    assert_json_snapshot!(f.json(&o), {
        ".last_index" => "[time]",
        ".indexer.recent[].queued_at" => "[time]",
        ".indexer.recent[].started_at" => "[time]",
        ".indexer.recent[].finished_at" => "[time]",
        ".indexer.recent[].summary.elapsed_s" => "[secs]",
    });
}

#[test]
fn errors() {
    let f = fixture();
    let mut all = serde_json::Map::new();
    let mut run = |name: &str, args: &[&str], server: Option<&str>| {
        let o = match server {
            Some(s) => f.lit_at(s, args),
            None => f.lit(args),
        };
        let mut v = f.json(&o);
        v["_exit"] = o.status.code().unwrap().into();
        all.insert(name.into(), v);
    };
    run("get_not_found", &["get", "nope"], None);
    run("read_md_missing", &["read", "poe2025matrices"], None);
    run(
        "read_bad_pages",
        &["read", "doe1999combloop", "--pages", "99"],
        None,
    );
    run("cite_not_found", &["cite", "nope"], None);
    run(
        "cite_bad_format",
        &["cite", "doe1999combloop", "--format", "x"],
        None,
    );
    run("search_empty_query", &["search", "  "], None);
    run("similar_not_indexed", &["similar", "nope"], None);
    run(
        "search_unreachable",
        &["search", "x"],
        Some("http://127.0.0.1:1"),
    );
    run("rerank_unavailable", &["search", "comb", "--rerank"], None);
    assert_json_snapshot!(all);
}
