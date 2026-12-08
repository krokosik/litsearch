//! Serializable output types of the `lit` commands.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GetResponse {
    pub citekey: String,
    pub title: String,
    pub authors: Vec<String>,
    pub year: Option<i32>,
    pub venue: Option<String>,
    pub doi: Option<String>,
    #[serde(rename = "abstract")]
    pub abstract_text: Option<String>,
    pub tags: Vec<String>,
    pub status: String,
    pub notes: String,
    pub key_points: String,
    pub annotations: Vec<crate::vault::Annotation>,
    pub has_pdf: bool,
    pub pages: Option<usize>,
    pub ocr_pages: Option<Vec<u32>>,
    pub note_path: String,
    pub wikilink: String,
}

/// Result of `lit convert`.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ConvertSummary {
    /// Paper notes considered (all, or those named by `--papers`).
    pub scanned: usize,
    /// Notes without a resolvable PDF; nothing to convert.
    pub no_pdf: usize,
    pub md_written: usize,
    /// Already current: skipped by mtime+size, or by sha when only the stamp changed.
    pub md_current: usize,
    /// Citekeys whose PDF changed less than `--settle-secs` ago (maybe still being written);
    /// the next run picks them up.
    #[serde(default)]
    pub deferred: Vec<String>,
    /// OCR'd pages in the files written by this run.
    pub ocr_pages: usize,
    pub md_dir: String,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    pub elapsed_s: f64,
}

/// Why a markdown file no longer matches its PDF or the extractor.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaleMd {
    pub citekey: String,
    /// `extractor` | `ocr_pending` | `pdf_changed`
    pub reason: String,
}

/// Result of `lit status`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusReport {
    pub vault: String,
    pub md_dir: String,
    pub ocr_available: bool,
    /// False in the client build: `lit convert` exists only on the library host.
    pub convert_available: bool,
    /// Set in the client build: where conversion happens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub notes: usize,
    pub with_pdf: usize,
    pub md_files: usize,
    /// Markdown pages produced by OCR, over all files.
    pub ocr_pages: usize,
    /// Pages flagged for OCR that still hold native text, over all files.
    pub ocr_pending_pages: usize,
    /// Papers with a PDF and no markdown yet.
    pub missing_md: Vec<String>,
    pub stale_md: Vec<StaleMd>,
    /// Files without a recorded PDF mtime/size (made by an older version); `lit convert`
    /// or `lit status --deep` settles them.
    pub unverified_md: usize,
    /// Markdown files whose paper note no longer exists.
    pub orphan_md: Vec<String>,
    /// PDFs were hashed (`--deep`).
    pub deep: bool,
}
