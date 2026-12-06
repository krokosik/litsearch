//! Per-page PDF text extraction with OCR fallback and normalisation.

use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};

use crate::normalize::{self, NormStats};
use crate::ocr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OcrMode {
    #[default]
    Auto,
    Off,
    Force,
}

impl std::str::FromStr for OcrMode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "auto" => Ok(OcrMode::Auto),
            "off" => Ok(OcrMode::Off),
            "force" => Ok(OcrMode::Force),
            o => Err(format!("unknown OCR mode `{o}` (auto|off|force)")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PageSource {
    Native,
    Ocr,
}

#[derive(Debug, Clone, Serialize)]
pub struct PageText {
    /// 1-based page number.
    pub page: u32,
    pub text: String,
    pub source: PageSource,
    pub confidence: Option<f32>,
    pub ocr_reasons: Vec<String>,
    /// The native extractor flagged this page (whether or not OCR then ran).
    pub flagged: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Extraction {
    pub pages: Vec<PageText>,
    pub norm: NormStats,
    /// Flagged pages that were left with native text (OCR off or failed).
    pub unresolved_ocr_pages: Vec<u32>,
    pub warnings: Vec<String>,
}

impl Extraction {
    pub fn ocr_pages(&self) -> Vec<u32> {
        self.pages
            .iter()
            .filter(|p| p.source == PageSource::Ocr)
            .map(|p| p.page)
            .collect()
    }
}

pub const INSPECTOR_VERSION: &str = "1.27.2";

pub fn extractor_id() -> String {
    format!(
        "pdf-inspector {INSPECTOR_VERSION} + litsearch {}",
        env!("CARGO_PKG_VERSION")
    )
}

/// Native extraction only (no OCR, no normalisation). Panics inside the extractor are caught.
pub fn extract_native(bytes: &[u8]) -> Result<pdf_inspector::PagesExtractionResult> {
    std::panic::catch_unwind(|| pdf_inspector::extract_pages_markdown_mem(bytes, None))
        .map_err(|_| anyhow!("pdf-inspector panicked"))?
        .map_err(|e| anyhow!("pdf-inspector: {e}"))
}

/// Extract every page, running OCR in this process. `normalize_text=false` returns raw
/// extractor text (for before/after comparison).
pub fn extract(bytes: &[u8], mode: OcrMode, normalize_text: bool) -> Result<Extraction> {
    extract_with(bytes, mode, normalize_text, &ocr::ocr_pages)
}

/// Where OCR happens: `(pdf bytes, 1-based pages, force) -> pages`. The client passes a
/// provider that forwards to the server's `/v1/ocr`.
pub type OcrProvider<'a> =
    &'a dyn Fn(&[u8], &[u32], bool) -> Result<std::collections::BTreeMap<u32, ocr::OcrPage>>;

pub fn extract_with(
    bytes: &[u8],
    mode: OcrMode,
    normalize_text: bool,
    ocr_provider: OcrProvider,
) -> Result<Extraction> {
    let native = extract_native(bytes)?;
    let mut warnings = vec![];
    let reasons = |page1: u32| -> Vec<String> {
        native
            .ocr_reasons_by_page
            .iter()
            .find(|r| r.page == page1)
            .map(|r| r.reasons.clone())
            .unwrap_or_default()
    };
    let mut pages: Vec<PageText> = native
        .pages
        .iter()
        .map(|p| {
            let page = p.page + 1; // PageMarkdown.page is 0-indexed
            let mut ocr_reasons = reasons(page);
            if ocr_reasons.is_empty()
                && let Some(r) = &p.ocr_reason
            {
                ocr_reasons.push(r.clone());
            }
            PageText {
                page,
                text: p.markdown.clone(),
                source: PageSource::Native,
                confidence: None,
                ocr_reasons,
                flagged: p.needs_ocr || native.pages_needing_ocr.contains(&page),
            }
        })
        .collect();

    let targets: Vec<u32> = match mode {
        OcrMode::Off => vec![],
        OcrMode::Auto => pages.iter().filter(|p| p.flagged).map(|p| p.page).collect(),
        OcrMode::Force => pages.iter().map(|p| p.page).collect(),
    };
    if !targets.is_empty() {
        match ocr_provider(bytes, &targets, mode == OcrMode::Force) {
            Ok(res) => {
                for p in pages.iter_mut() {
                    if let Some(o) = res.get(&p.page)
                        && o.from_ocr
                    {
                        p.text = o.text.clone();
                        p.source = PageSource::Ocr;
                        p.confidence = o.confidence;
                    }
                }
            }
            Err(e) => warnings.push(format!("OCR skipped for {} page(s): {e}", targets.len())),
        }
    }
    let unresolved_ocr_pages = pages
        .iter()
        .filter(|p| p.flagged && p.source == PageSource::Native)
        .map(|p| p.page)
        .collect();

    let mut norm = NormStats::default();
    if normalize_text {
        let raw: Vec<String> = pages.iter().map(|p| p.text.clone()).collect();
        let (clean, st) = normalize::normalize_pages(&raw);
        norm = st;
        for (p, t) in pages.iter_mut().zip(clean) {
            p.text = t;
        }
    }
    Ok(Extraction {
        pages,
        norm,
        unresolved_ocr_pages,
        warnings,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct PdfInfo {
    pub pages: usize,
    pub kind: String,
    pub text_pages: usize,
    pub pages_needing_ocr: Vec<u32>,
    pub ocr_reasons: Vec<(u32, Vec<String>)>,
    pub title: Option<String>,
    pub chars: usize,
    pub ocr_available: bool,
}

pub fn info(bytes: &[u8]) -> Result<PdfInfo> {
    let native = extract_native(bytes)?;
    let kind = match pdf_inspector::classify_pdf_mem(bytes) {
        Ok(c) => format!("{:?}", c.pdf_type),
        Err(_) => "Unknown".into(),
    };
    let flagged = &native.pages_needing_ocr;
    let n = native.pages.len();
    let chars = native
        .pages
        .iter()
        .map(|p| p.markdown.chars().count())
        .sum();
    let title = pdf_inspector::process_pdf_mem(bytes)
        .ok()
        .and_then(|r| r.title)
        .filter(|t| !t.trim().is_empty());
    Ok(PdfInfo {
        pages: n,
        kind,
        text_pages: n - flagged.len().min(n),
        pages_needing_ocr: flagged.clone(),
        ocr_reasons: native
            .ocr_reasons_by_page
            .iter()
            .map(|r| (r.page, r.reasons.clone()))
            .collect(),
        title,
        chars,
        ocr_available: ocr::AVAILABLE,
    })
}
