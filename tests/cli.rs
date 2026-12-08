//! The `lit` binary: commands that run on any PDF or without a configured vault.

mod common;

use common::*;
use std::process::{Command, Output};

#[test]
fn removed_server_commands_and_flags_are_gone() {
    let f = Fixture::new();
    for args in [
        &["serve"][..],
        &["search", "x"],
        &["similar", "x"],
        &["index"],
        &["--server", "http://x", "status"],
        &["status", "--state-dir", "/x"],
    ] {
        let o = f.lit(args);
        assert_eq!(o.status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn old_config_with_server_key_still_works() {
    let f = Fixture::new();
    let cfgdir = f.dir.path().join("home/.config/lit");
    std::fs::create_dir_all(&cfgdir).unwrap();
    std::fs::write(
        cfgdir.join("config.toml"),
        format!(
            "vault = {:?}\nserver = \"http://127.0.0.1:1\"\n",
            f.cfg.vault.to_str().unwrap()
        ),
    )
    .unwrap();
    let o: Output = Command::new(env!("CARGO_BIN_EXE_lit"))
        .args(["--json", "status"])
        .env("HOME", f.dir.path().join("home"))
        .env("XDG_CONFIG_HOME", f.dir.path().join("home/.config"))
        .env_remove("LIT_VAULT")
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(f.json(&o)["notes"], 3);
}

#[test]
fn pdf_extracts_locally_and_caches() {
    let f = Fixture::new();
    let pdf = f.pdf("doe1999combloop");
    let pdf = pdf.to_str().unwrap();

    let o = f.lit(&["pdf", "info", pdf]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(f.json(&o)["pages"].as_u64().unwrap() > 0);

    // `--ocr off` keeps this test independent of OCR models
    let o = f.lit(&["pdf", pdf, "--ocr", "off"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v = f.json(&o);
    let out = v["out"]
        .as_str()
        .unwrap()
        .replace("[TMP]", f.dir.path().to_str().unwrap());
    assert!(out.contains(".cache/lit/pdf/") && std::path::Path::new(&out).is_file());
    assert!(
        std::fs::read_to_string(&out)
            .unwrap()
            .contains("<!-- page 1 -->")
    );

    // default mode: reuse the cached file when nothing is left to OCR
    let o = f.lit(&["pdf", pdf]);
    assert!(o.status.success());
    if f.json(&o)["ocr_pending"].as_array().unwrap().is_empty() {
        let o = f.lit(&["pdf", pdf]);
        assert_eq!(f.json(&o)["cached"], true);
    }
}

#[test]
fn scanned_pdf_is_flagged_for_ocr() {
    let f = Fixture::new();
    let src = f.dir.path().join("scan.pdf");
    std::fs::write(&src, scanned_pdf()).unwrap();
    let o = f.lit(&["pdf", "info", src.to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(f.json(&o)["pages_needing_ocr"], serde_json::json!([1]));

    let o = f.lit(&["pdf", src.to_str().unwrap(), "--ocr", "off", "--stdout"]);
    assert!(o.status.success());
    let summary: serde_json::Value =
        serde_json::from_slice(String::from_utf8_lossy(&o.stderr).trim().as_bytes()).unwrap();
    assert_eq!(summary["ocr_pending"], serde_json::json!([1]));
}

#[cfg(unix)]
#[test]
fn closed_stdout_ends_quietly_instead_of_panicking() {
    use std::os::unix::process::ExitStatusExt;
    use std::process::Stdio;
    let f = Fixture::new();
    for _ in 0..5 {
        let mut child = Command::new(env!("CARGO_BIN_EXE_lit"))
            .args(["--json", "get", "doe1999combloop"])
            .env("HOME", f.dir.path().join("home"))
            .env("LIT_VAULT", &f.cfg.vault)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdout.take());
        let out = child.wait_with_output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !err.contains("panicked") && !err.contains("Broken pipe"),
            "{err}"
        );
        assert!(
            out.status.code() == Some(0) || out.status.signal() == Some(13),
            "{:?}",
            out.status
        );
    }
}

#[cfg(feature = "convert")]
mod convert_host {
    use super::*;
    use std::fs::File;
    use std::time::{Duration, SystemTime};

    fn convert_cmd(f: &Fixture, extra: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_lit"));
        c.args(["--json", "convert", "--ocr", "off"])
            .args(extra)
            .env("HOME", f.dir.path().join("home"))
            .env("XDG_CACHE_HOME", f.dir.path().join("cache"))
            .env("LIT_VAULT", &f.cfg.vault);
        c
    }

    #[test]
    fn fresh_pdfs_are_deferred_until_settled() {
        let f = Fixture::new();
        // just copied: inside the default 30 s window
        let o = convert_cmd(&f, &["--papers", "doe1999combloop"])
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let v = f.json(&o);
        assert_eq!(v["deferred"], serde_json::json!(["doe1999combloop"]));
        assert_eq!(v["md_written"], 0);
        assert!(!f.cfg.md_path("doe1999combloop").exists());

        // a PDF last modified long ago is converted
        let old = SystemTime::now() - Duration::from_secs(3600);
        File::options()
            .write(true)
            .open(f.pdf("doe1999combloop"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        let o = convert_cmd(&f, &["--papers", "doe1999combloop"])
            .output()
            .unwrap();
        let v = f.json(&o);
        assert_eq!(
            (
                v["md_written"].as_u64(),
                v["deferred"].as_array().map(Vec::len)
            ),
            (Some(1), Some(0))
        );

        // `--settle-secs 0` turns the window off
        let o = convert_cmd(&f, &["--settle-secs", "0", "--papers", "roe1983cavity"])
            .output()
            .unwrap();
        assert_eq!(f.json(&o)["md_written"], 1);
    }

    #[test]
    fn second_convert_waits_for_the_lock() {
        let f = Fixture::new();
        let lock = f.dir.path().join("cache/lit/convert.lock");
        std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
        let held = File::create(&lock).unwrap();
        held.lock().unwrap();

        let mut child = convert_cmd(&f, &["--settle-secs", "0", "--papers", "doe1999combloop"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        assert!(child.try_wait().unwrap().is_none(), "ran while locked");
        assert!(!f.cfg.md_path("doe1999combloop").exists());

        drop(held);
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("waiting"));
        assert!(f.cfg.md_path("doe1999combloop").is_file());
    }
}

#[cfg(not(feature = "convert"))]
mod client_build {
    use super::*;

    #[test]
    fn convert_is_not_a_command() {
        let f = Fixture::new();
        assert_eq!(f.lit(&["convert"]).status.code(), Some(2));
    }

    #[test]
    fn status_and_read_point_at_the_library_host() {
        let f = Fixture::new();
        let v = f.json(&f.lit(&["status"]));
        assert_eq!(v["convert_available"], false);
        assert!(v["note"].as_str().unwrap().contains("library host"));
        let o = f.lit(&["read", "doe1999combloop"]);
        assert_eq!(o.status.code(), Some(1));
        let v = f.json(&o);
        assert_eq!(v["error"], "md_missing");
        assert!(v["hint"].as_str().unwrap().contains("library host"));
    }
}

#[cfg(feature = "ocr")]
mod render {
    use super::*;

    #[test]
    fn renders_a_page_to_png_in_the_cache_not_the_vault() {
        // PDFium comes from the wrapper or `nix develop`; without it there is nothing to test.
        if std::env::var_os("PDFIUM_LIB_PATH").is_none() {
            eprintln!("skipped: PDFIUM_LIB_PATH not set");
            return;
        }
        let f = Fixture::new();
        let pdf = f.pdf("doe1999combloop");
        let pdf = pdf.to_str().unwrap();

        // default destination: <cache>/lit/render/<sha>/p1.png, JSON output
        let o = Command::new(env!("CARGO_BIN_EXE_lit"))
            .args(["--json", "render", pdf, "--pages", "1,3"])
            .env("HOME", f.dir.path().join("home"))
            .env_remove("XDG_CACHE_HOME")
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        let pages = v["pages"].as_array().unwrap();
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[1]["page"], 3);
        let path = pages[0]["path"].as_str().unwrap();
        assert!(path.contains(".cache/lit/render/") && path.ends_with("p1.png"));
        let png = std::fs::read(path).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        // IHDR: width and height, long edge within the default cap
        let w = u32::from_be_bytes(png[16..20].try_into().unwrap());
        let h = u32::from_be_bytes(png[20..24].try_into().unwrap());
        assert!(w.max(h) <= 2000 && w.min(h) > 100, "{w}x{h}");

        // --max-px shrinks the image
        let o = f.lit(&["render", pdf, "--pages", "1", "--max-px", "400"]);
        assert!(o.status.success());
        let out = f.dir.path().join("pngs");
        let o = Command::new(env!("CARGO_BIN_EXE_lit"))
            .args(["render", pdf, "--pages", "2", "--max-px", "400", "--out"])
            .arg(&out)
            .env("HOME", f.dir.path().join("home"))
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        // piped stdout is JSON, like every command
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["pages"][0]["path"], out.join("p2.png").to_str().unwrap());
        let png = std::fs::read(out.join("p2.png")).unwrap();
        let w = u32::from_be_bytes(png[16..20].try_into().unwrap());
        let h = u32::from_be_bytes(png[20..24].try_into().unwrap());
        assert!(w.max(h) <= 400, "{w}x{h}");

        // a citekey works too, and out-of-range pages are a clean error
        let o = f.lit(&[
            "render",
            "doe1999combloop",
            "--pages",
            "1",
            "--out",
            out.to_str().unwrap(),
        ]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let o = f.lit(&[
            "render",
            "doe1999combloop",
            "--pages",
            "99",
            "--out",
            out.to_str().unwrap(),
        ]);
        assert_eq!(o.status.code(), Some(1));
        assert!(f.json(&o)["message"].as_str().unwrap().contains("no pages"));
    }

    #[test]
    fn refuses_to_write_into_the_vault() {
        let f = Fixture::new();
        let inside = f.cfg.vault.join("pngs");
        let o = f.lit(&[
            "render",
            "doe1999combloop",
            "--pages",
            "1",
            "--out",
            inside.to_str().unwrap(),
        ]);
        assert_eq!(o.status.code(), Some(1));
        assert!(f.json(&o)["message"].as_str().unwrap().contains("vault"));
        assert!(!inside.exists());
    }
}
