//! `lit pdf`: PDF (path or URL) to page-marked Markdown, for any PDF.

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::pdf::{self, OcrMode};
use crate::{mdcache, vault};

pub struct PdfOptions<'a> {
    pub out: Option<&'a Path>,
    pub to_stdout: bool,
    pub ocr: OcrMode,
    pub raw: bool,
    pub pages: Option<&'a str>,
    pub json: bool,
}

pub fn pdf_cache_dir() -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("HOME unset"))?;
    Ok(home.join(".cache/lit/pdf"))
}

fn is_url(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://")
}

/// Download to a temp file, read it back, delete the file.
fn download(url: &str) -> Result<Vec<u8>> {
    const MAX: u64 = 500 * 1024 * 1024;
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout(Duration::from_secs(300))
        .redirects(8)
        .user_agent(concat!("lit/", env!("CARGO_PKG_VERSION")))
        .build();
    let resp = agent
        .get(url)
        .call()
        .map_err(|e| anyhow!("download {url}: {e}"))?;
    let tmp = std::env::temp_dir().join(format!(
        "lit-dl-{}-{}.pdf",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let result = (|| -> Result<Vec<u8>> {
        let mut f = std::fs::File::create(&tmp)?;
        let n = std::io::copy(&mut resp.into_reader().take(MAX), &mut f)?;
        if n == 0 {
            bail!("empty response from {url}");
        }
        Ok(std::fs::read(&tmp)?)
    })();
    let _ = std::fs::remove_file(&tmp);
    let bytes = result?;
    if !bytes.starts_with(b"%PDF") {
        bail!("{url} did not return a PDF");
    }
    Ok(bytes)
}

fn load_input(input: &str) -> Result<(Vec<u8>, String)> {
    if is_url(input) {
        let stem = input
            .split(['?', '#'])
            .next()
            .unwrap_or(input)
            .rsplit('/')
            .next()
            .map(|s| s.trim_end_matches(".pdf").to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "download".into());
        Ok((download(input)?, stem))
    } else {
        let bytes = std::fs::read(input).with_context(|| format!("read {input}"))?;
        let stem = Path::new(input)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("document")
            .to_string();
        Ok((bytes, stem))
    }
}

/// `lit pdf <path-or-url>` and `lit pdf info <path-or-url>`. Prints to stdout.
///
/// Text is extracted locally and pages the extractor flags are OCR'd locally (CPU), unless
/// `--ocr off` or the build has no `ocr` feature; then they keep their native text and the
/// output carries `ocr_pending`.
pub fn pdf_command(args: &[String], o: &PdfOptions) -> Result<()> {
    let (info_mode, input) = match args {
        [i, p] if i == "info" => (true, p),
        [p] => (false, p),
        _ => bail!("usage: lit pdf <path-or-url> | lit pdf info <path-or-url>"),
    };
    let (bytes, stem) = load_input(input)?;
    if info_mode {
        let info = pdf::info(&bytes)?;
        if o.json {
            println!("{}", serde_json::to_string_pretty(&info)?);
        } else {
            println!(
                "pages: {}  kind: {}  text pages: {}  chars: {}",
                info.pages, info.kind, info.text_pages, info.chars
            );
            println!(
                "needs OCR: {:?}  (OCR in this binary: {})",
                info.pages_needing_ocr, info.ocr_available
            );
            if let Some(t) = &info.title {
                println!("title: {t}");
            }
        }
        return Ok(());
    }

    let sha = vault::sha256_hex(&bytes);
    let can_ocr = crate::ocr::AVAILABLE;
    let default_dest = pdf_cache_dir()?.join(format!("{sha}.md"));

    // Cache hit: same bytes, default settings, and nothing left to retry.
    if o.out.is_none()
        && o.ocr == OcrMode::Auto
        && !o.raw
        && let Some(fm) = mdcache::read_frontmatter(&default_dest)
        && fm.extractor == pdf::extractor_id()
        && (fm.ocr_pending.is_empty() || !can_ocr)
    {
        let text = std::fs::read_to_string(&default_dest)?;
        return emit(o, &default_dest, &text, &fm, None, true);
    }

    let ex = pdf::extract(&bytes, o.ocr, !o.raw)?;

    let fm = mdcache::MdFrontmatter {
        citekey: stem,
        source_pdf: input.clone(),
        source_sha256: sha.clone(),
        source_mtime: None,
        source_size: None,
        pages: ex.pages.len(),
        ocr_pages: ex.ocr_pages(),
        ocr_pending: ex.unresolved_ocr_pages.clone(),
        extractor: pdf::extractor_id(),
        generated: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
    };
    let text = mdcache::render(&fm, &ex)?;
    let dest = o
        .out
        .map(Path::to_path_buf)
        .unwrap_or_else(|| default_dest.clone());
    // `--stdout`/`--raw` without `--out` print only; everything else is written (and cached).
    let print_only = o.to_stdout || (o.raw && o.out.is_none());
    if !print_only {
        mdcache::atomic_write(&dest, &text)?;
    }
    emit(o, &dest, &text, &fm, Some(&ex), false)
}

fn emit(
    o: &PdfOptions,
    dest: &Path,
    text: &str,
    fm: &mdcache::MdFrontmatter,
    ex: Option<&pdf::Extraction>,
    cached: bool,
) -> Result<()> {
    let mut body = text.to_string();
    if let Some(spec) = o.pages {
        let parsed = mdcache::parse_pages(text);
        body = mdcache::slice(fm, &parsed, Some(spec), usize::MAX)?.text;
    }
    let mut warnings: Vec<String> = ex.map(|e| e.warnings.clone()).unwrap_or_default();
    if !fm.ocr_pending.is_empty() {
        warnings.push(format!(
            "ocr_pending: pages {:?} need OCR and were left with native text; rerun with OCR \
             enabled",
            fm.ocr_pending
        ));
    }
    let print_only = o.to_stdout || (o.raw && o.out.is_none());
    let mut summary = json!({
        "out": if print_only { Value::Null } else { json!(dest) },
        "cached": cached,
        "pages": fm.pages,
        "ocr_pages": fm.ocr_pages,
        "ocr_pending": fm.ocr_pending,
        "warnings": warnings,
    });
    if let Some(e) = ex {
        summary["norm"] = serde_json::to_value(&e.norm)?;
    }
    if print_only {
        print!("{body}");
        eprintln!("{}", serde_json::to_string(&summary)?);
        return Ok(());
    }
    if o.json {
        println!("{}", serde_json::to_string_pretty(&summary)?);
    } else {
        println!(
            "{} {} ({} pages, {} OCR{})",
            if cached { "cached" } else { "wrote" },
            dest.display(),
            fm.pages,
            fm.ocr_pages.len(),
            if fm.ocr_pending.is_empty() {
                String::new()
            } else {
                format!(", WARNING ocr_pending {:?}", fm.ocr_pending)
            }
        );
    }
    Ok(())
}
