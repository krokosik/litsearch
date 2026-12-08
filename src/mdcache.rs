//! Markdown cache: `<vault>/.litsearch/md/<key>.md`, one page-marked file per PDF.

use anyhow::{Context, Result, anyhow, bail};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::Path;
#[cfg(feature = "convert")]
use std::path::PathBuf;

use crate::config::Config;
#[cfg(feature = "convert")]
use crate::pdf::extractor_id;
use crate::pdf::{Extraction, PageSource};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MdFrontmatter {
    pub citekey: String,
    /// Vault-relative.
    pub source_pdf: String,
    pub source_sha256: String,
    /// Modification time (unix seconds) and size of the PDF when it was converted. Lets
    /// `lit convert` skip an unchanged PDF without hashing it. Absent in older files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_mtime: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_size: Option<u64>,
    pub pages: usize,
    pub ocr_pages: Vec<u32>,
    /// Pages the extractor flagged for OCR that stayed without it (OCR off, or OCR failed).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ocr_pending: Vec<u32>,
    pub extractor: String,
    pub generated: String,
}

#[derive(Debug, Clone)]
pub struct MdPage {
    pub page: u32,
    pub ocr: bool,
    pub confidence: Option<f32>,
    pub text: String,
}

pub fn render(fm: &MdFrontmatter, ex: &Extraction) -> Result<String> {
    let mut s = String::from("---\n");
    s.push_str(&serde_yaml::to_string(fm)?);
    s.push_str("---\n\n");
    for p in &ex.pages {
        match (p.source, p.confidence) {
            (PageSource::Ocr, Some(c)) => s.push_str(&format!(
                "<!-- page {} (ocr, conf {:.2}) -->\n\n",
                p.page, c
            )),
            (PageSource::Ocr, None) => s.push_str(&format!("<!-- page {} (ocr) -->\n\n", p.page)),
            _ => s.push_str(&format!("<!-- page {} -->\n\n", p.page)),
        }
        let t = p.text.trim();
        if !t.is_empty() {
            s.push_str(t);
            s.push_str("\n\n");
        }
    }
    Ok(s)
}

/// Write via a temp file in the same directory, then rename, so a syncer never sees a partial file.
pub fn atomic_write(path: &Path, contents: &str) -> Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| anyhow!("no parent for {}", path.display()))?;
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("out");
    // Dot-prefixed temp name with a non-.md suffix so it never looks like a cache entry.
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, contents).with_context(|| format!("write {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("rename to {}", path.display()))?;
    Ok(())
}

pub fn read_frontmatter(path: &Path) -> Option<MdFrontmatter> {
    let text = std::fs::read_to_string(path).ok()?;
    let (fm, _) = crate::vault::split_frontmatter(&text);
    serde_yaml::from_str(fm?).ok()
}

/// True when the cached file is missing, was built from another PDF, or by another extractor.
/// With `retry_ocr`, a file that still has OCR-pending pages is also stale.
#[cfg(feature = "convert")]
pub fn needs_regen(path: &Path, pdf_sha: &str, retry_ocr: bool) -> bool {
    match read_frontmatter(path) {
        Some(fm) => {
            fm.source_sha256 != pdf_sha
                || fm.extractor != extractor_id()
                || (retry_ocr && !fm.ocr_pending.is_empty())
        }
        None => true,
    }
}

/// Identity of the PDF a markdown file was made from.
#[cfg(feature = "convert")]
#[derive(Debug, Clone, Copy)]
pub struct Source<'a> {
    /// Vault-relative path.
    pub rel: &'a str,
    pub sha256: &'a str,
    pub mtime: i64,
    pub size: u64,
}

/// Cheap freshness test: same extractor and same PDF mtime and size as recorded, and (with
/// `retry_ocr`) nothing left to OCR. No hashing. `false` means "check the sha next".
#[cfg(feature = "convert")]
pub fn stamp_current(path: &Path, mtime: i64, size: u64, retry_ocr: bool) -> bool {
    read_frontmatter(path).is_some_and(|fm| {
        fm.extractor == extractor_id()
            && fm.source_mtime == Some(mtime)
            && fm.source_size == Some(size)
            && !(retry_ocr && !fm.ocr_pending.is_empty())
    })
}

/// Record a new mtime, size and PDF path in an otherwise current file (the PDF was touched,
/// copied or moved but its bytes are the same), keeping the body.
#[cfg(feature = "convert")]
pub fn restamp(path: &Path, mtime: i64, size: u64, source_pdf: &str) -> Result<()> {
    let text = std::fs::read_to_string(path)?;
    let (fm, body) = crate::vault::split_frontmatter(&text);
    let mut fm: MdFrontmatter =
        serde_yaml::from_str(fm.ok_or_else(|| anyhow!("{} has no frontmatter", path.display()))?)?;
    fm.source_mtime = Some(mtime);
    fm.source_size = Some(size);
    fm.source_pdf = source_pdf.to_string();
    atomic_write(
        path,
        &format!("---\n{}---\n{body}", serde_yaml::to_string(&fm)?),
    )
}

/// Write the cache file for one paper. Returns the path.
#[cfg(feature = "convert")]
pub fn write(
    cfg: &Config,
    key: &str,
    src: Source,
    ex: &Extraction,
) -> Result<(PathBuf, MdFrontmatter)> {
    let fm = MdFrontmatter {
        citekey: key.to_string(),
        source_pdf: src.rel.to_string(),
        source_sha256: src.sha256.to_string(),
        source_mtime: Some(src.mtime),
        source_size: Some(src.size),
        pages: ex.pages.len(),
        ocr_pages: ex.ocr_pages(),
        ocr_pending: ex.unresolved_ocr_pages.clone(),
        extractor: extractor_id(),
        generated: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
    };
    let path = cfg.md_path(key);
    atomic_write(&path, &render(&fm, ex)?)?;
    Ok((path, fm))
}

/// Parse a cache file body into pages.
pub fn parse_pages(text: &str) -> Vec<MdPage> {
    let (_, body) = crate::vault::split_frontmatter(text);
    let marker =
        Regex::new(r"(?m)^<!-- page (\d+)(?: \(ocr(?:, conf ([0-9.]+))?\))? -->[ \t]*$").unwrap();
    let ms: Vec<_> = marker.captures_iter(body).collect();
    let mut out = vec![];
    for (i, c) in ms.iter().enumerate() {
        let m = c.get(0).unwrap();
        let end = ms
            .get(i + 1)
            .map(|n| n.get(0).unwrap().start())
            .unwrap_or(body.len());
        out.push(MdPage {
            page: c[1].parse().unwrap_or(0),
            ocr: c.get(0).unwrap().as_str().contains("(ocr"),
            confidence: c.get(2).and_then(|x| x.as_str().parse().ok()),
            text: body[m.end()..end].trim().to_string(),
        });
    }
    out
}

pub fn load_pages(cfg: &Config, key: &str) -> Result<(MdFrontmatter, Vec<MdPage>)> {
    let path = cfg.md_path(key);
    let text = std::fs::read_to_string(&path)
        .map_err(|_| anyhow!("no markdown for `{key}` at {}", path.display()))?;
    let (fm, _) = crate::vault::split_frontmatter(&text);
    let fm: MdFrontmatter =
        serde_yaml::from_str(fm.ok_or_else(|| anyhow!("{} has no frontmatter", path.display()))?)?;
    Ok((fm, parse_pages(&text)))
}

/// Parse `3`, `2-5`, `2,4-6`, `7-` (to the end) into a sorted, deduplicated page list within 1..=total.
pub fn parse_page_spec(spec: &str, total: u32) -> Result<Vec<u32>> {
    let mut v = vec![];
    for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (a, b) = match part.split_once('-') {
            Some((a, b)) => (a.trim(), Some(b.trim())),
            None => (part, None),
        };
        let a: u32 = a.parse().map_err(|_| anyhow!("bad page spec `{part}`"))?;
        let b: u32 = match b {
            None => a,
            Some("") => total,
            Some(b) => b.parse().map_err(|_| anyhow!("bad page spec `{part}`"))?,
        };
        if a == 0 || b < a {
            bail!("bad page range `{part}`");
        }
        v.extend(a..=b.min(total));
    }
    v.sort_unstable();
    v.dedup();
    if v.is_empty() {
        bail!("no pages in `{spec}` (document has {total})");
    }
    Ok(v)
}

fn fmt_range(a: u32, b: u32) -> String {
    if a == b {
        a.to_string()
    } else {
        format!("{a}-{b}")
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ReadResult {
    pub citekey: String,
    pub pages_total: usize,
    /// Pages whose text is included, e.g. `2-3`.
    pub pages_returned: String,
    pub truncated: bool,
    /// Next range to request when truncated.
    pub next_pages: Option<String>,
    pub ocr_pages: Vec<u32>,
    pub text: String,
}

/// Slice cached markdown by page. `pages=None` means the whole document.
pub fn read(cfg: &Config, key: &str, pages: Option<&str>, max_chars: usize) -> Result<ReadResult> {
    let (fm, all) = load_pages(cfg, key)?;
    slice(&fm, &all, pages, max_chars)
}

pub fn slice(
    fm: &MdFrontmatter,
    all: &[MdPage],
    spec: Option<&str>,
    max_chars: usize,
) -> Result<ReadResult> {
    let total = all.len() as u32;
    let wanted: Vec<u32> = match spec {
        Some(s) => parse_page_spec(s, total)?,
        None => (1..=total).collect(),
    };
    let wanted_last = *wanted.last().unwrap_or(&0);
    let mut text = String::new();
    let (mut included, mut truncated_page) = (vec![], false);
    for &n in &wanted {
        let Some(p) = all.iter().find(|p| p.page == n) else {
            continue;
        };
        let marker = match (p.ocr, p.confidence) {
            (true, Some(c)) => format!("<!-- page {} (ocr, conf {:.2}) -->\n\n", p.page, c),
            (true, None) => format!("<!-- page {} (ocr) -->\n\n", p.page),
            _ => format!("<!-- page {} -->\n\n", p.page),
        };
        let chunk = format!("{marker}{}\n\n", p.text);
        let used = text.chars().count();
        if used + chunk.chars().count() > max_chars {
            if included.is_empty() {
                // First page alone exceeds the budget: return a prefix of it.
                text.extend(chunk.chars().take(max_chars));
                included.push(n);
                truncated_page = true;
            }
            break;
        }
        text.push_str(&chunk);
        included.push(n);
    }
    let last = included.last().copied();
    let truncated = truncated_page || last.is_some_and(|l| l < wanted_last);
    let next_pages = last
        .filter(|l| *l < wanted_last)
        .map(|l| fmt_range(l + 1, wanted_last));
    Ok(ReadResult {
        citekey: fm.citekey.clone(),
        pages_total: fm.pages,
        pages_returned: match (included.first(), last) {
            (Some(a), Some(b)) => fmt_range(*a, b),
            _ => String::new(),
        },
        truncated,
        next_pages,
        ocr_pages: fm.ocr_pages.clone(),
        text: text.trim_end().to_string() + "\n",
    })
}

#[cfg(all(test, feature = "convert"))]
mod tests {
    use super::*;
    use crate::normalize::NormStats;
    use crate::pdf::PageText;

    fn ex() -> Extraction {
        let mk = |page, text: &str, ocr: bool| PageText {
            page,
            text: text.into(),
            source: if ocr {
                PageSource::Ocr
            } else {
                PageSource::Native
            },
            confidence: ocr.then_some(0.93),
            ocr_reasons: vec![],
            flagged: ocr,
        };
        Extraction {
            pages: vec![
                mk(1, "first page", false),
                mk(2, "second page ocr", true),
                mk(3, "third page", false),
            ],
            norm: NormStats::default(),
            unresolved_ocr_pages: vec![],
            warnings: vec![],
        }
    }

    fn src<'a>(rel: &'a str, sha: &'a str) -> Source<'a> {
        Source {
            rel,
            sha256: sha,
            mtime: 100,
            size: 5,
        }
    }

    fn cfg(dir: &Path) -> Config {
        Config {
            vault: dir.to_path_buf(),
        }
    }

    #[test]
    fn write_parse_roundtrip_and_regen() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let (path, fm) = write(&c, "k", src("SYSTEM/BIBLIB/k/k.pdf", "abc"), &ex()).unwrap();
        assert_eq!(fm.ocr_pages, vec![2]);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("<!-- page 1 -->") && text.contains("<!-- page 2 (ocr, conf 0.93) -->")
        );
        let pages = parse_pages(&text);
        assert_eq!(pages.len(), 3);
        assert!(
            pages[1].ocr && pages[1].confidence == Some(0.93) && pages[1].text == "second page ocr"
        );
        assert!(!needs_regen(&path, "abc", true));
        assert!(needs_regen(&path, "different", true));
        assert!(needs_regen(&c.md_path("missing"), "abc", false));
        // stamp shortcut, and restamp keeps the body
        assert!(stamp_current(&path, 100, 5, true));
        assert!(!stamp_current(&path, 101, 5, true));
        restamp(&path, 200, 6, "SYSTEM/BIBLIB/k.pdf").unwrap();
        assert_eq!(
            read_frontmatter(&path).unwrap().source_pdf,
            "SYSTEM/BIBLIB/k.pdf"
        );
        assert!(stamp_current(&path, 200, 6, true));
        assert_eq!(
            parse_pages(&std::fs::read_to_string(&path).unwrap()).len(),
            3
        );
        // no temp files left behind
        let left: Vec<_> = std::fs::read_dir(c.md_dir())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left.len(), 1);
    }

    #[test]
    fn page_specs() {
        assert_eq!(parse_page_spec("2-3", 10).unwrap(), vec![2, 3]);
        assert_eq!(parse_page_spec("1,3-4,3", 10).unwrap(), vec![1, 3, 4]);
        assert_eq!(parse_page_spec("8-", 10).unwrap(), vec![8, 9, 10]);
        assert_eq!(parse_page_spec("9-99", 10).unwrap(), vec![9, 10]);
        assert!(parse_page_spec("0", 10).is_err());
        assert!(parse_page_spec("5-3", 10).is_err());
        assert!(parse_page_spec("11", 10).is_err());
    }

    #[test]
    fn read_slices_and_truncates() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write(&c, "k", src("p.pdf", "abc"), &ex()).unwrap();
        let r = read(&c, "k", Some("2-3"), 10_000).unwrap();
        assert_eq!(r.pages_returned, "2-3");
        assert!(!r.truncated && r.next_pages.is_none());
        assert!(
            r.text.starts_with("<!-- page 2 (ocr, conf 0.93) -->")
                && r.text.contains("third page")
                && !r.text.contains("first page")
        );
        // budget fits only page 1
        let r = read(&c, "k", None, 40).unwrap();
        assert_eq!(r.pages_returned, "1");
        assert!(r.truncated);
        assert_eq!(r.next_pages.as_deref(), Some("2-3"));
        assert!(read(&c, "nope", None, 10).is_err());
    }
}
