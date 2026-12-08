//! Shared helpers: the fixture vault copied to a temp dir, and the `lit` binary pointed at it.
#![allow(dead_code)]

use litsearch::config::Config;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

pub fn copy_dir(from: &Path, to: &Path) {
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

pub fn fixture_vault() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/vault")
}

pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub cfg: Config,
}

impl Fixture {
    pub fn new() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().join("vault");
        copy_dir(&fixture_vault(), &vault);
        std::fs::create_dir_all(dir.path().join("home")).unwrap();
        Fixture {
            dir,
            cfg: Config { vault },
        }
    }

    pub fn pdf(&self, key: &str) -> PathBuf {
        self.cfg
            .vault
            .join(format!("SYSTEM/BIBLIB/{key}/{key}.pdf"))
    }

    /// Run `lit --json <args>` with an empty HOME and no config file.
    pub fn lit(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_lit"))
            .arg("--json")
            .args(args)
            .env("HOME", self.dir.path().join("home"))
            .env("XDG_CONFIG_HOME", self.dir.path().join("home/.config"))
            .env("LIT_VAULT", &self.cfg.vault)
            .output()
            .unwrap()
    }

    /// Stdout as JSON, with the temp dir replaced by `[TMP]` so paths are stable.
    pub fn json(&self, o: &Output) -> Value {
        let text =
            String::from_utf8_lossy(&o.stdout).replace(self.dir.path().to_str().unwrap(), "[TMP]");
        serde_json::from_str(&text).unwrap_or_else(|e| {
            panic!(
                "stdout is not JSON ({e}): {text}\nstderr: {}",
                String::from_utf8_lossy(&o.stderr)
            )
        })
    }

    /// `lit convert` with OCR off (independent of OCR models), asserting success.
    pub fn convert(&self, extra: &[&str]) -> Value {
        // fixture PDFs were just copied, so no settle window
        let mut args = vec!["convert", "--ocr", "off", "--settle-secs", "0"];
        args.extend_from_slice(extra);
        let o = self.lit(&args);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        self.json(&o)
    }
}

/// A one-page PDF holding only an image: no text layer, so the extractor flags it for OCR.
pub fn scanned_pdf() -> Vec<u8> {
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
