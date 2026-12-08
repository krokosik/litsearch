//! Reading the Obsidian vault: paper notes (`ZETA/PAPERS/@*.md`), PDFs and `refs.bib`.

use anyhow::{Context, Result, anyhow};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::config::Config;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Annotation {
    pub quote: String,
    pub page: Option<u32>,
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Note {
    pub citekey: String,
    /// Vault-relative path, e.g. `ZETA/PAPERS/@key.md`.
    pub note_path: String,
    pub title: String,
    pub authors: Vec<String>,
    pub year: Option<i32>,
    pub venue: Option<String>,
    pub doi: Option<String>,
    pub abstract_text: Option<String>,
    pub tags: Vec<String>,
    pub topics: Vec<String>,
    pub projects: Vec<String>,
    pub status: String,
    /// Vault-relative PDF path, resolved from the `attachment` wikilink.
    pub attachment: Option<String>,
    pub notes: String,
    pub key_points: String,
    pub annotations: Vec<Annotation>,
    pub mtime: i64,
    pub size: u64,
    pub sha256: String,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn file_stamp(path: &Path) -> Result<(i64, u64)> {
    let m = std::fs::metadata(path).with_context(|| format!("stat {}", path.display()))?;
    let mtime = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Ok((mtime, m.len()))
}

/// All `ZETA/PAPERS/@*.md` files, sorted by name.
pub fn scan(cfg: &Config) -> Result<Vec<PathBuf>> {
    let dir = cfg.papers_dir();
    let mut out = vec![];
    for e in std::fs::read_dir(&dir).with_context(|| format!("read {}", dir.display()))? {
        let p = e?.path();
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with('@') && name.ends_with(".md") {
            out.push(p);
        }
    }
    out.sort();
    Ok(out)
}

pub fn citekey_of(path: &Path) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    stem.trim_start_matches('@').to_string()
}

pub fn note_path_for(cfg: &Config, key: &str) -> PathBuf {
    cfg.papers_dir().join(format!("@{key}.md"))
}

/// Split a Markdown file into (frontmatter yaml, body).
pub fn split_frontmatter(text: &str) -> (Option<&str>, &str) {
    let t = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = t
        .strip_prefix("---\n")
        .or_else(|| t.strip_prefix("---\r\n"))
    else {
        return (None, t);
    };
    let mut pos = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            return (Some(&rest[..pos]), &rest[pos + line.len()..]);
        }
        pos += line.len();
    }
    (None, t)
}

fn yaml_str(v: &serde_yaml::Value) -> Option<String> {
    match v {
        serde_yaml::Value::String(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
        serde_yaml::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn parse_authors(v: Option<&serde_yaml::Value>) -> Vec<String> {
    let Some(serde_yaml::Value::Sequence(seq)) = v else {
        return vec![];
    };
    seq.iter()
        .filter_map(|a| match a {
            serde_yaml::Value::String(s) => Some(s.trim().to_string()),
            serde_yaml::Value::Mapping(_) => {
                let get = |k: &str| a.get(k).and_then(yaml_str).unwrap_or_default();
                let literal = get("literal");
                if !literal.is_empty() {
                    return Some(literal);
                }
                let name = format!("{} {}", get("given"), get("family"))
                    .trim()
                    .to_string();
                Some(name).filter(|n| !n.is_empty())
            }
            _ => None,
        })
        .filter(|s| !s.is_empty())
        .collect()
}

fn parse_year(fm: &serde_yaml::Value) -> Option<i32> {
    if let Some(y) = fm.get("year").and_then(yaml_str)
        && let Some(y) = y.get(..4).and_then(|s| s.parse().ok())
    {
        return Some(y);
    }
    let dp = fm
        .get("issued")?
        .get("date-parts")?
        .as_sequence()?
        .first()?
        .as_sequence()?
        .first()?;
    yaml_str(dp)?.parse().ok()
}

static WIKI_PDF: OnceLock<Regex> = OnceLock::new();

/// `[[SYSTEM/BIBLIB/k/k.pdf|PDF]]` -> `SYSTEM/BIBLIB/k/k.pdf`
pub fn wikilink_target(s: &str) -> Option<String> {
    let re = WIKI_PDF.get_or_init(|| Regex::new(r"\[\[([^\]|#]+)(?:[#|][^\]]*)?\]\]").unwrap());
    re.captures(s).map(|c| c[1].trim().to_string())
}

static CALLOUT: OnceLock<Regex> = OnceLock::new();
static PAGE_IN_LINK: OnceLock<Regex> = OnceLock::new();

/// Parse the `<!-- zotero-annotations:start/end -->` block with PDF++ callouts.
pub fn parse_annotations(block: &str) -> Vec<Annotation> {
    let head = CALLOUT.get_or_init(|| Regex::new(r"^>\s*\[!PDF\|[^\]]*\]\s*(.*)$").unwrap());
    let page_re = PAGE_IN_LINK.get_or_init(|| Regex::new(r"#page=(\d+)|\bp\.\s*(\d+)").unwrap());
    let mut out: Vec<Annotation> = vec![];
    let mut cur: Option<(Option<u32>, Vec<String>, Option<String>)> = None;
    let flush = |cur: &mut Option<(Option<u32>, Vec<String>, Option<String>)>,
                 out: &mut Vec<Annotation>| {
        if let Some((page, quote, comment)) = cur.take() {
            let quote = quote.join(" ").trim().to_string();
            if !quote.is_empty() || comment.is_some() {
                out.push(Annotation {
                    quote,
                    page,
                    comment,
                });
            }
        }
    };
    for line in block.lines() {
        let l = line.trim_end();
        if let Some(c) = head.captures(l) {
            flush(&mut cur, &mut out);
            let page = page_re
                .captures(&c[1])
                .and_then(|m| m.get(1).or_else(|| m.get(2)))
                .and_then(|m| m.as_str().parse().ok());
            cur = Some((page, vec![], None));
        } else if let Some(body) = l.strip_prefix('>') {
            let body = body.trim();
            if let Some((_, quote, comment)) = cur.as_mut() {
                if let Some(c) = body.strip_prefix("**Comment:**") {
                    *comment = Some(c.trim().to_string());
                } else if let Some(c) = comment.as_mut() {
                    c.push(' ');
                    c.push_str(body);
                } else if !body.is_empty() {
                    quote.push(body.to_string());
                }
            }
        } else if l.trim().is_empty() {
            flush(&mut cur, &mut out);
        }
    }
    flush(&mut cur, &mut out);
    out
}

const ANN_START: &str = "<!-- zotero-annotations:start -->";
const ANN_END: &str = "<!-- zotero-annotations:end -->";

/// Body sections: all `## Notes` bodies, `## Key points`, and the annotations block.
fn parse_body(body: &str) -> (String, String, Vec<Annotation>) {
    let (mut without_ann, mut annotations) = (String::new(), vec![]);
    let mut rest = body;
    while let Some(s) = rest.find(ANN_START) {
        without_ann.push_str(&rest[..s]);
        let after = &rest[s + ANN_START.len()..];
        match after.find(ANN_END) {
            Some(e) => {
                annotations.extend(parse_annotations(&after[..e]));
                rest = &after[e + ANN_END.len()..];
            }
            None => {
                annotations.extend(parse_annotations(after));
                rest = "";
            }
        }
    }
    without_ann.push_str(rest);

    let (mut notes, mut keys) = (vec![], vec![]);
    let mut section: Option<String> = None;
    let mut buf: Vec<&str> = vec![];
    let mut commit = |section: &Option<String>, buf: &mut Vec<&str>| {
        let text = buf.join("\n").trim().to_string();
        buf.clear();
        if text.is_empty() {
            return;
        }
        match section.as_deref().map(|s| s.to_lowercase()).as_deref() {
            Some("notes") => notes.push(text),
            Some("key points") => keys.push(text),
            _ => {}
        }
    };
    for line in without_ann.lines() {
        if let Some(h) = line.strip_prefix("## ") {
            commit(&section, &mut buf);
            section = Some(h.trim().to_string());
        } else {
            buf.push(line);
        }
    }
    commit(&section, &mut buf);
    (notes.join("\n\n"), keys.join("\n\n"), annotations)
}

pub fn parse_note_text(
    cfg: &Config,
    path: &Path,
    text: &str,
    mtime: i64,
    size: u64,
) -> Result<Note> {
    let key = citekey_of(path);
    let (fm_text, body) = split_frontmatter(text);
    let fm: serde_yaml::Value = match fm_text {
        Some(t) => {
            serde_yaml::from_str(t).with_context(|| format!("frontmatter of {}", path.display()))?
        }
        None => serde_yaml::Value::Null,
    };
    let tags: Vec<String> = fm
        .get("tags")
        .and_then(|t| t.as_sequence())
        .map(|s| {
            s.iter()
                .filter_map(yaml_str)
                .map(|t| t.trim().trim_start_matches('#').to_string())
                .filter(|t| !t.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let nested = |prefix: &str| -> Vec<String> {
        tags.iter()
            .filter_map(|t| t.strip_prefix(prefix).map(|r| r.to_string()))
            .collect()
    };
    let attachment = fm
        .get("attachment")
        .and_then(|a| match a {
            serde_yaml::Value::Sequence(s) => s
                .iter()
                .filter_map(yaml_str)
                .find(|s| s.to_lowercase().contains(".pdf")),
            other => yaml_str(other),
        })
        .and_then(|s| wikilink_target(&s).or(Some(s)));
    let (notes, key_points, annotations) = parse_body(body);
    let note_rel = path
        .strip_prefix(&cfg.vault)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned();
    Ok(Note {
        title: fm
            .get("title")
            .and_then(yaml_str)
            .unwrap_or_else(|| key.clone()),
        authors: parse_authors(fm.get("author")),
        year: parse_year(&fm),
        venue: fm
            .get("container-title")
            .and_then(yaml_str)
            .or_else(|| fm.get("publisher").and_then(yaml_str)),
        doi: fm.get("DOI").and_then(yaml_str),
        abstract_text: fm.get("abstract").and_then(yaml_str),
        topics: nested("topic/"),
        projects: nested("project/"),
        status: fm
            .get("reading-status")
            .and_then(yaml_str)
            .unwrap_or_default(),
        tags,
        attachment,
        notes,
        key_points,
        annotations,
        citekey: key,
        note_path: note_rel,
        mtime,
        size,
        sha256: sha256_hex(text.as_bytes()),
    })
}

pub fn parse_note(cfg: &Config, path: &Path) -> Result<Note> {
    let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    let (mtime, size) = file_stamp(path)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut n = parse_note_text(cfg, path, &text, mtime, size)?;
    n.sha256 = sha256_hex(&bytes);
    Ok(n)
}

impl Note {
    /// Vault-relative path of the paper's PDF, if it exists. The layout of
    /// `SYSTEM/BIBLIB` changes (BibLib moved from one folder per paper to flat files), so
    /// nothing is hardcoded: the note's `attachment` link first, then
    /// `SYSTEM/BIBLIB/<key>.pdf`, then `SYSTEM/BIBLIB/<key>/<key>.pdf`.
    pub fn resolve_pdf_rel(&self, cfg: &Config) -> Option<String> {
        let k = &self.citekey;
        self.attachment
            .iter()
            .cloned()
            .chain([
                format!("SYSTEM/BIBLIB/{k}.pdf"),
                format!("SYSTEM/BIBLIB/{k}/{k}.pdf"),
            ])
            .find(|rel| cfg.vault.join(rel).is_file())
    }

    /// Absolute PDF path, see [`Note::resolve_pdf_rel`].
    pub fn resolve_pdf(&self, cfg: &Config) -> Option<PathBuf> {
        self.resolve_pdf_rel(cfg).map(|rel| cfg.vault.join(rel))
    }

    pub fn wikilink(&self) -> String {
        format!("[[@{}]]", self.citekey)
    }
}

// ---------------------------------------------------------------------------
// refs.bib
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct BibEntry {
    pub key: String,
    pub entry_type: String,
    pub fields: BTreeMap<String, String>,
    /// The entry exactly as written in refs.bib.
    #[serde(skip)]
    pub raw: String,
}

fn parse_bib_fields(body: &str) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    let b = body.as_bytes();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b',') {
            i += 1;
        }
        let ns = i;
        while i < b.len() && b[i] != b'=' && b[i] != b',' {
            i += 1;
        }
        if i >= b.len() || b[i] != b'=' {
            break;
        }
        let name = body[ns..i].trim().to_lowercase();
        i += 1;
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let val_start = i;
        let value;
        if i < b.len() && b[i] == b'{' {
            let mut depth = 0;
            let vs = i + 1;
            while i < b.len() {
                match b[i] {
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            value = body[vs..i.min(b.len())].to_string();
            i += 1;
        } else if i < b.len() && b[i] == b'"' {
            i += 1;
            let vs = i;
            while i < b.len() && b[i] != b'"' {
                i += 1;
            }
            value = body[vs..i.min(b.len())].to_string();
            i += 1;
        } else {
            while i < b.len() && b[i] != b',' {
                i += 1;
            }
            value = body[val_start..i.min(b.len())].trim().to_string();
        }
        if !name.is_empty() {
            fields.insert(name, value);
        }
    }
    fields
}

/// Parse a refs.bib string into entries keyed by citation key.
pub fn parse_bib(text: &str) -> HashMap<String, BibEntry> {
    let mut out = HashMap::new();
    let b = text.as_bytes();
    let mut i = 0;
    while let Some(off) = text[i..].find('@') {
        let at = i + off;
        // an entry starts at the beginning of a line
        if at > 0 && b[at - 1] != b'\n' {
            i = at + 1;
            continue;
        }
        let Some(open_rel) = text[at..].find('{') else {
            break;
        };
        let open = at + open_rel;
        let entry_type = text[at + 1..open].trim().to_lowercase();
        let mut depth = 0;
        let mut j = open;
        while j < b.len() {
            match b[j] {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            j += 1;
        }
        let inner = &text[open + 1..j.min(b.len())];
        let end = (j + 1).min(b.len());
        i = end;
        if matches!(entry_type.as_str(), "comment" | "string" | "preamble") {
            continue;
        }
        if let Some((key, rest)) = inner.split_once(',') {
            let key = key.trim().to_string();
            out.insert(
                key.clone(),
                BibEntry {
                    key,
                    entry_type,
                    fields: parse_bib_fields(rest),
                    raw: text[at..end].to_string(),
                },
            );
        }
    }
    out
}

pub fn load_bib(cfg: &Config) -> Result<HashMap<String, BibEntry>> {
    let p = cfg.refs_bib();
    let text = std::fs::read_to_string(&p).with_context(|| format!("read {}", p.display()))?;
    Ok(parse_bib(&text))
}

pub fn bib_entry(cfg: &Config, key: &str) -> Result<BibEntry> {
    load_bib(cfg)?
        .remove(key)
        .ok_or_else(|| anyhow!("no refs.bib entry for `{key}`"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config { vault: "/v".into() }
    }

    const NOTE: &str = r#"---
id: k1
title: "A: Title"
issued:
  date-parts:
    - - "2024"
author:
  - family: Doe
    given: Jane
    literal: ""
  - literal: "CERN Collaboration"
  - "Plain String"
tags:
  - literature_note
  - topic/terahertz/eo-comb
  - project/rydar
reading-status: to-read
attachment:
  - "[[SYSTEM/BIBLIB/k1/k1.pdf|PDF]]"
---

# A

## Notes

My note.

## Key points
- one

## Annotations
<!-- zotero-annotations:start -->
<!-- zotero:AAA xref:1 -->
> [!PDF|yellow] [[k1.pdf#page=3|k1, p.3]]
> Quoted text here
> continues.
> **Comment:** nice

<!-- zotero:BBB xref:2 -->
> [!PDF|red] [[k1.pdf#page=7|k1, p.7]]
> Second quote
<!-- zotero-annotations:end -->

## Notes

Publisher: X
"#;

    #[test]
    fn parses_frontmatter_and_sections() {
        let n = parse_note_text(&cfg(), Path::new("/v/ZETA/PAPERS/@k1.md"), NOTE, 1, 2).unwrap();
        assert_eq!(n.citekey, "k1");
        assert_eq!(n.title, "A: Title");
        assert_eq!(n.year, Some(2024));
        assert_eq!(
            n.authors,
            vec!["Jane Doe", "CERN Collaboration", "Plain String"]
        );
        assert_eq!(n.topics, vec!["terahertz/eo-comb"]);
        assert_eq!(n.projects, vec!["rydar"]);
        assert_eq!(n.status, "to-read");
        assert_eq!(n.attachment.as_deref(), Some("SYSTEM/BIBLIB/k1/k1.pdf"));
        assert_eq!(n.note_path, "ZETA/PAPERS/@k1.md");
        assert!(n.notes.contains("My note.") && n.notes.contains("Publisher: X"));
        assert_eq!(n.key_points, "- one");
        assert_eq!(n.annotations.len(), 2);
        assert_eq!(n.annotations[0].page, Some(3));
        assert_eq!(n.annotations[0].quote, "Quoted text here continues.");
        assert_eq!(n.annotations[0].comment.as_deref(), Some("nice"));
        assert_eq!(n.annotations[1].page, Some(7));
        assert!(!n.notes.contains("Quoted"));
    }

    #[test]
    fn bib_parsing() {
        let bib = "@article{a1,\n\tauthor = {Zhara, {\\\" O}zhar},\n\ttitle = {Ultra {flat}},\n\tyear = {2008},\n}\n@book{b2,\n title = \"X\",\n year = 1999\n}\n";
        let m = parse_bib(bib);
        assert_eq!(m.len(), 2);
        assert_eq!(m["a1"].fields["title"], "Ultra {flat}");
        assert_eq!(m["a1"].entry_type, "article");
        assert!(m["a1"].raw.starts_with("@article{a1,") && m["a1"].raw.ends_with('}'));
        assert_eq!(m["b2"].fields["year"], "1999");
    }
}
