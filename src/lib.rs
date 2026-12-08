//! litsearch: a small local tool for an Obsidian literature vault. PDFs to page-marked
//! Markdown (with local OCR), paper notes, citations. Search is left to `rg`.
pub mod api;
pub mod config;
#[cfg(feature = "convert")]
pub mod convert;
pub mod local;
pub mod mdcache;
pub mod normalize;
pub mod ocr;
pub mod pdf;
pub mod pdfcmd;
#[cfg(feature = "ocr")]
pub mod render;
pub mod status;
pub mod vault;
