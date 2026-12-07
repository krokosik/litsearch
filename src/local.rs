//! `get` and `read`: straight from the vault and the Markdown cache.

use anyhow::Result;

use crate::api::GetResponse;
use crate::config::Config;
use crate::{mdcache, vault};

/// Parse the paper note for `key`. `None` when there is no such note.
pub fn get(cfg: &Config, key: &str) -> Result<Option<GetResponse>> {
    let p = vault::note_path_for(cfg, key);
    if !p.is_file() {
        return Ok(None);
    }
    let n = vault::parse_note(cfg, &p)?;
    let md = mdcache::read_frontmatter(&cfg.md_path(key));
    Ok(Some(GetResponse {
        wikilink: n.wikilink(),
        has_pdf: n.resolve_pdf(cfg).is_some(),
        pages: md.as_ref().map(|m| m.pages),
        ocr_pages: md.as_ref().map(|m| m.ocr_pages.clone()),
        citekey: n.citekey,
        title: n.title,
        authors: n.authors,
        year: n.year,
        venue: n.venue,
        doi: n.doi,
        abstract_text: n.abstract_text,
        tags: n.tags,
        status: n.status,
        notes: n.notes,
        key_points: n.key_points,
        annotations: n.annotations,
        note_path: n.note_path,
    }))
}

/// Why `read` could not return text.
#[derive(Debug)]
pub enum ReadError {
    /// No cached markdown for the key.
    MdMissing {
        key: String,
    },
    Other(anyhow::Error),
}

/// Page-sliced read from `.litsearch/md/<key>.md`.
pub fn read(
    cfg: &Config,
    key: &str,
    pages: Option<&str>,
    max_chars: usize,
) -> Result<mdcache::ReadResult, ReadError> {
    if !cfg.md_path(key).is_file() {
        return Err(ReadError::MdMissing { key: key.into() });
    }
    mdcache::read(cfg, key, pages, max_chars).map_err(ReadError::Other)
}
