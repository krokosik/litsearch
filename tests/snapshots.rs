//! JSON snapshots of what `lit` prints, through the real binary on the fixture vault.
//! Volatile fields (timestamps, durations, temp paths) are redacted.

#![cfg(feature = "convert")]

mod common;

use common::*;
use insta::assert_json_snapshot;

fn fixture() -> Fixture {
    let f = Fixture::new();
    f.convert(&[]);
    f
}

#[test]
fn convert_summary() {
    let f = Fixture::new();
    let v = f.convert(&[]);
    assert_json_snapshot!(v, {".elapsed_s" => "[secs]"});
    // second run: everything current
    let v = f.convert(&[]);
    assert_json_snapshot!("convert_summary_second_run", v, {".elapsed_s" => "[secs]"});
}

#[test]
fn status_before_and_after() {
    let f = Fixture::new();
    let o = f.lit(&["status"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_json_snapshot!("status_before", f.json(&o), {".ocr_available" => "[bool]"});
    f.convert(&[]);
    let o = f.lit(&["status", "--deep"]);
    assert_json_snapshot!("status_after_deep", f.json(&o), {
        ".ocr_available" => "[bool]",
        ".stale_md" => "[depends on OCR in the build]",
    });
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
fn errors() {
    let f = Fixture::new();
    f.convert(&["--papers", "doe1999combloop"]);
    let mut all = serde_json::Map::new();
    let mut run = |name: &str, args: &[&str]| {
        let o = f.lit(args);
        let mut v = f.json(&o);
        v["_exit"] = o.status.code().unwrap().into();
        all.insert(name.into(), v);
    };
    run("get_not_found", &["get", "nope"]);
    run("read_md_missing", &["read", "roe1983cavity"]);
    run(
        "read_bad_pages",
        &["read", "doe1999combloop", "--pages", "99"],
    );
    run("cite_not_found", &["cite", "nope"]);
    run(
        "cite_bad_format",
        &["cite", "doe1999combloop", "--format", "x"],
    );
    run(
        "convert_unknown_paper",
        &[
            "convert",
            "--ocr",
            "off",
            "--settle-secs",
            "0",
            "--papers",
            "nope",
        ],
    );
    assert_json_snapshot!(all, {".convert_unknown_paper.elapsed_s" => "[secs]"});
}
