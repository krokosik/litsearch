//! OCR for pages the native extractor flagged. Compiled only with the `ocr` feature.

use anyhow::Result;
use std::collections::BTreeMap;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OcrPage {
    pub text: String,
    pub confidence: Option<f32>,
    /// True when the OCR pipeline actually produced the text (vs falling back to native).
    pub from_ocr: bool,
}

pub const AVAILABLE: bool = cfg!(feature = "ocr");

/// OCR the given 1-indexed pages. `force` OCRs even pages with trusted native text.
#[cfg(feature = "ocr")]
pub fn ocr_pages(bytes: &[u8], pages: &[u32], force: bool) -> Result<BTreeMap<u32, OcrPage>> {
    use pdf_inspector::vision::PageContentSource;
    use pdf_inspector::vision::{OcrMode, OcrPdfOptions, process_pdf_with_ocr_mem};
    let mut opts = OcrPdfOptions::auto().page_numbers(pages.iter().copied());
    if force {
        opts = opts.mode(OcrMode::Force);
    }
    let r =
        process_pdf_with_ocr_mem(bytes, opts).map_err(|e| anyhow::anyhow!("OCR failed: {e}"))?;
    let mut out = BTreeMap::new();
    for p in r.pages {
        let from_ocr = !matches!(p.provenance.source, PageContentSource::Native);
        out.insert(
            p.page_number,
            OcrPage {
                text: p.markdown,
                confidence: p.provenance.ocr_confidence,
                from_ocr,
            },
        );
    }
    Ok(out)
}

#[cfg(not(feature = "ocr"))]
pub fn ocr_pages(_bytes: &[u8], _pages: &[u32], _force: bool) -> Result<BTreeMap<u32, OcrPage>> {
    anyhow::bail!("this build has no OCR support (enable the `ocr` cargo feature)")
}
