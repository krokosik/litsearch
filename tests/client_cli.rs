//! The `lit` binary without a server: unreachable-server errors (exit code 3) and the
//! commands that run locally from the vault (`read`, `get`, `cite`, `pdf`).

use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if src.is_dir() {
            if e.file_name() != ".litsearch" {
                copy_dir(&src, &dst);
            }
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

struct Env {
    dir: tempfile::TempDir,
}

impl Env {
    fn new() -> Env {
        let dir = tempfile::tempdir().unwrap();
        copy_dir(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/vault"),
            &dir.path().join("vault"),
        );
        std::fs::create_dir_all(dir.path().join("home")).unwrap();
        Env { dir }
    }
    fn vault(&self) -> std::path::PathBuf {
        self.dir.path().join("vault")
    }
    /// Run `lit --json <args>` with an unreachable server configured and an empty HOME.
    fn lit(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_lit"))
            .arg("--json")
            .args(args)
            .env("HOME", self.dir.path().join("home"))
            .env("XDG_CONFIG_HOME", self.dir.path().join("home/.config"))
            .env("LIT_VAULT", self.vault())
            .env("LIT_SERVER", "http://127.0.0.1:1")
            .output()
            .unwrap()
    }
}

fn json(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout is not JSON ({e}): {}",
            String::from_utf8_lossy(&o.stdout)
        )
    })
}

#[test]
fn unreachable_server_is_exit_3_with_clean_json() {
    let e = Env::new();
    for args in [
        &["search", "rydberg"][..],
        &["status"],
        &["similar", "doe1999combloop"],
        &["index"],
    ] {
        let o = e.lit(args);
        assert_eq!(o.status.code(), Some(3), "{args:?}");
        let v = json(&o);
        assert_eq!(v["error"], "server_unreachable", "{v}");
        assert_eq!(v["server"], "http://127.0.0.1:1");
        assert!(v["hint"].as_str().unwrap().contains("lit serve"));
    }
}

#[test]
fn server_flag_beats_env() {
    let e = Env::new();
    let o = e.lit(&["--server", "127.0.0.1:2", "status"]);
    assert_eq!(o.status.code(), Some(3));
    assert_eq!(json(&o)["server"], "http://127.0.0.1:2");
}

#[test]
fn no_server_configured_is_also_exit_3() {
    let e = Env::new();
    let o = Command::new(env!("CARGO_BIN_EXE_lit"))
        .args(["--json", "status"])
        .env("HOME", e.dir.path().join("home"))
        .env("XDG_CONFIG_HOME", e.dir.path().join("home/.config"))
        .env_remove("LIT_SERVER")
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(3));
    assert_eq!(json(&o)["error"], "server_unreachable");
}

const MD: &str = "---\ncitekey: doe1999combloop\nsource_pdf: SYSTEM/BIBLIB/doe1999combloop/doe1999combloop.pdf\nsource_sha256: abc\npages: 2\nocr_pages: []\nextractor: test\ngenerated: now\n---\n\n<!-- page 1 -->\n\nFirst page text.\n\n<!-- page 2 -->\n\nSecond page text.\n";

#[test]
fn read_get_cite_work_without_a_server() {
    let e = Env::new();
    let md_dir = e.vault().join(".litsearch/md");
    std::fs::create_dir_all(&md_dir).unwrap();
    std::fs::write(md_dir.join("doe1999combloop.md"), MD).unwrap();

    let o = e.lit(&["read", "doe1999combloop", "--pages", "2"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v = json(&o);
    assert_eq!(v["pages_returned"], "2");
    assert!(v["text"].as_str().unwrap().contains("Second page text."));
    assert!(!v["text"].as_str().unwrap().contains("First page"));

    // missing markdown: structured error with the fix
    let o = e.lit(&["read", "roe1983cavity"]);
    assert_eq!(o.status.code(), Some(1));
    let v = json(&o);
    assert_eq!(v["error"], "md_missing");
    assert_eq!(v["hint"], "lit index --papers roe1983cavity");

    let o = e.lit(&["get", "doe1999combloop"]);
    assert!(o.status.success());
    let v = json(&o);
    assert_eq!(v["citekey"], "doe1999combloop");
    assert_eq!(v["pages"], 2);
    assert_eq!(v["wikilink"], "[[@doe1999combloop]]");
    let o = e.lit(&["get", "nope"]);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(json(&o)["error"], "not_found");

    let o = e.lit(&["cite", "doe1999combloop"]);
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stdout).starts_with("@article{doe1999combloop,"));
}

#[test]
fn pdf_extracts_locally_and_caches() {
    let e = Env::new();
    let pdf = e
        .vault()
        .join("SYSTEM/BIBLIB/doe1999combloop/doe1999combloop.pdf");
    let pdf = pdf.to_str().unwrap();

    let o = e.lit(&["pdf", "info", pdf]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(json(&o)["pages"].as_u64().unwrap() > 0);

    // `--ocr off` keeps this test independent of OCR models; it is written but not reused.
    let o = e.lit(&["pdf", pdf, "--ocr", "off"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v = json(&o);
    let out = v["out"].as_str().unwrap();
    assert!(out.contains(".cache/lit/pdf/") && Path::new(out).is_file());
    assert!(
        std::fs::read_to_string(out)
            .unwrap()
            .contains("<!-- page 1 -->")
    );

    // default mode: reuse the cached file when nothing is left to OCR
    let o = e.lit(&["pdf", pdf]);
    assert!(o.status.success());
    let v = json(&o);
    if v["ocr_pending"].as_array().unwrap().is_empty() {
        let o = e.lit(&["pdf", pdf]);
        assert_eq!(json(&o)["cached"], true);
    }
}

#[cfg(unix)]
#[test]
fn closed_stdout_ends_quietly_instead_of_panicking() {
    use std::os::unix::process::ExitStatusExt;
    use std::process::Stdio;
    let e = Env::new();
    for _ in 0..5 {
        let mut child = Command::new(env!("CARGO_BIN_EXE_lit"))
            .args(["--json", "get", "doe1999combloop"])
            .env("HOME", e.dir.path().join("home"))
            .env("LIT_VAULT", e.vault())
            .env("LIT_SERVER", "http://127.0.0.1:1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // like `lit ... | head -0`: the reader goes away before the output is written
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
