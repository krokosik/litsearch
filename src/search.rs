//! Hybrid search: BM25 top-N + vector top-N fused with RRF (k=60).

use anyhow::Result;
use std::collections::HashMap;

use crate::embed::{Embedder, Reranker};
use crate::store::bm25::Bm25;
use crate::store::meta::{Filters, Meta, PassageRow};
use crate::store::vectors::VectorStore;

pub const RRF_K: f32 = 60.0;

pub use crate::api::{Hit, Mode};

#[derive(Debug, Clone)]
pub struct SearchOptions {
    pub query: String,
    pub mode: Mode,
    pub limit: usize,
    pub per_paper: usize,
    pub filters: Filters,
    /// Candidates taken from each retriever before fusion.
    pub top_n: usize,
}

impl SearchOptions {
    pub fn new(query: &str) -> Self {
        SearchOptions {
            query: query.into(),
            mode: Mode::Hybrid,
            limit: 10,
            per_paper: 2,
            filters: Filters::default(),
            top_n: 60,
        }
    }
}

pub fn fmt_pages(a: Option<i64>, b: Option<i64>) -> Option<String> {
    match (a, b) {
        (Some(a), Some(b)) if a != b => Some(format!("{a}-{b}")),
        (Some(a), _) => Some(a.to_string()),
        _ => None,
    }
}

/// Reciprocal-rank fusion over ranked id lists.
pub fn rrf(lists: &[Vec<String>]) -> Vec<(String, f32)> {
    let mut score: HashMap<&str, f32> = HashMap::new();
    for l in lists {
        for (rank, id) in l.iter().enumerate() {
            *score.entry(id.as_str()).or_default() += 1.0 / (RRF_K + rank as f32 + 1.0);
        }
    }
    let mut v: Vec<(String, f32)> = score.into_iter().map(|(k, s)| (k.to_string(), s)).collect();
    v.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.0.cmp(&b.0))
    });
    v
}

/// Candidate passages handed to the cross-encoder: `max(30, limit * 3)`.
pub fn rerank_candidates(limit: usize) -> usize {
    (limit * 3).max(30)
}

/// First stage of a reranked search: the hybrid top [`rerank_candidates`] passages in fused
/// order, with no per-paper cap. Holds the store locks only for this call; scoring happens
/// afterwards in [`rerank`].
pub fn search_candidates(
    meta: &Meta,
    vectors: &VectorStore,
    bm25: &Bm25,
    embedder: &dyn Embedder,
    opts: &SearchOptions,
) -> Result<Vec<Hit>> {
    let n = rerank_candidates(opts.limit);
    let mut o = opts.clone();
    o.limit = n;
    o.per_paper = usize::MAX;
    o.top_n = o.top_n.max(n);
    search(meta, vectors, bm25, embedder, &o)
}

/// Second stage: score candidates with the cross-encoder, order by that score, then apply
/// the per-paper cap and the limit. `Hit::score` becomes the reranker score.
pub fn rerank(
    mut cands: Vec<Hit>,
    query: &str,
    reranker: &dyn Reranker,
    per_paper: usize,
    limit: usize,
) -> Result<Vec<Hit>> {
    let docs: Vec<String> = cands.iter().map(|h| h.passage.clone()).collect();
    let scores = reranker.score(query, &docs)?;
    for (h, s) in cands.iter_mut().zip(scores) {
        h.score = s;
    }
    cands.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut per: HashMap<String, usize> = HashMap::new();
    let mut out = vec![];
    for h in cands {
        if out.len() >= limit {
            break;
        }
        let n = per.entry(h.citekey.clone()).or_default();
        if *n >= per_paper.max(1) {
            continue;
        }
        *n += 1;
        out.push(h);
    }
    Ok(out)
}

pub fn search(
    meta: &Meta,
    vectors: &VectorStore,
    bm25: &Bm25,
    embedder: &dyn Embedder,
    opts: &SearchOptions,
) -> Result<Vec<Hit>> {
    let allowed = if opts.filters.is_empty() {
        None
    } else {
        Some(meta.filter_keys(&opts.filters)?)
    };
    let allowed_vec: Option<Vec<String>> = allowed.as_ref().map(|s| s.iter().cloned().collect());
    let allow_rows = match &allowed {
        Some(keys) => Some(meta.rows_for_keys(keys)?),
        None => None,
    };

    let mut keyword: Vec<(String, f32)> = vec![];
    let mut semantic: Vec<(String, f32)> = vec![];
    if opts.mode != Mode::Semantic {
        keyword = bm25.search(&opts.query, opts.top_n, allowed_vec.as_deref())?;
    }
    if opts.mode != Mode::Keyword {
        let q = embedder.embed(std::slice::from_ref(&opts.query))?;
        for (row, s) in vectors.search(&q[0], opts.top_n, allow_rows.as_ref()) {
            if let Some(p) = meta.passage_by_row(row as i64)? {
                semantic.push((p.pid, s));
            }
        }
    }
    let ranked: Vec<(String, f32)> = match opts.mode {
        Mode::Keyword => keyword,
        Mode::Semantic => semantic,
        Mode::Hybrid => rrf(&[
            keyword.iter().map(|k| k.0.clone()).collect(),
            semantic.iter().map(|k| k.0.clone()).collect(),
        ]),
    };

    let mut per_paper: HashMap<String, usize> = HashMap::new();
    let mut hits = vec![];
    for (pid, score) in ranked {
        if hits.len() >= opts.limit {
            break;
        }
        let Some(p): Option<PassageRow> = meta.passage_by_pid(&pid)? else {
            continue;
        };
        let n = per_paper.entry(p.citekey.clone()).or_default();
        if *n >= opts.per_paper.max(1) {
            continue;
        }
        *n += 1;
        let Some(paper) = meta.get_paper(&p.citekey)? else {
            continue;
        };
        hits.push(Hit {
            wikilink: format!("[[@{}]]", paper.key),
            citekey: paper.key,
            title: paper.title,
            authors: paper.authors,
            year: paper.year,
            score,
            source: p.source,
            pages: fmt_pages(p.page_start, p.page_end),
            passage: p.text,
            note_path: paper.note_path,
        });
    }
    Ok(hits)
}

/// Papers most similar to `key`: nearest passages to the mean of the paper's `meta`
/// (title/abstract) vectors, best passage per paper, the paper itself excluded.
/// `None` when the paper is not indexed.
pub fn similar(
    meta: &Meta,
    vectors: &VectorStore,
    key: &str,
    limit: usize,
    top_n: usize,
) -> Result<Option<Vec<Hit>>> {
    if meta.get_paper(key)?.is_none() {
        return Ok(None);
    }
    let own = meta.passages_for(key)?;
    let mut rows: Vec<usize> = own
        .iter()
        .filter(|p| p.kind == "meta")
        .map(|p| p.row as usize)
        .collect();
    if rows.is_empty() {
        rows = own.iter().take(20).map(|p| p.row as usize).collect();
    }
    let mut q = vec![0f32; vectors.dim()];
    let mut n = 0;
    for r in rows {
        if let Some(v) = vectors.get(r) {
            q.iter_mut().zip(v).for_each(|(a, b)| *a += b);
            n += 1;
        }
    }
    if n == 0 {
        return Ok(Some(vec![]));
    }
    let mut seen = std::collections::HashSet::new();
    let mut hits = vec![];
    for (row, score) in vectors.search(&q, top_n, None) {
        if hits.len() >= limit {
            break;
        }
        let Some(p) = meta.passage_by_row(row as i64)? else {
            continue;
        };
        if p.citekey == key || !seen.insert(p.citekey.clone()) {
            continue;
        }
        let Some(paper) = meta.get_paper(&p.citekey)? else {
            continue;
        };
        hits.push(Hit {
            wikilink: format!("[[@{}]]", paper.key),
            citekey: paper.key,
            title: paper.title,
            authors: paper.authors,
            year: paper.year,
            score,
            source: p.source,
            pages: fmt_pages(p.page_start, p.page_end),
            passage: p.text,
            note_path: paper.note_path,
        });
    }
    Ok(Some(hits))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rrf_merges_ranks() {
        let a = vec!["x".to_string(), "y".to_string(), "z".to_string()];
        let b = vec!["y".to_string(), "w".to_string()];
        let r = rrf(&[a, b]);
        assert_eq!(r[0].0, "y");
        assert!((r[0].1 - (1.0 / 62.0 + 1.0 / 61.0)).abs() < 1e-6);
        assert_eq!(r.len(), 4);
    }

    fn hit(key: &str, score: f32, passage: &str) -> Hit {
        Hit {
            citekey: key.into(),
            title: key.into(),
            authors: vec![],
            year: None,
            score,
            source: "pdf".into(),
            pages: None,
            passage: passage.into(),
            note_path: String::new(),
            wikilink: format!("[[@{key}]]"),
        }
    }

    struct ByLength;
    impl Reranker for ByLength {
        fn score(&self, _q: &str, docs: &[String]) -> Result<Vec<f32>> {
            Ok(docs.iter().map(|d| d.len() as f32).collect())
        }
    }

    #[test]
    fn rerank_orders_then_caps_per_paper_then_limits() {
        let cands = vec![
            hit("a", 0.9, "x"),
            hit("a", 0.8, "xxxx"),
            hit("a", 0.7, "xxxxx"),
            hit("b", 0.6, "xx"),
            hit("c", 0.5, "xxx"),
        ];
        let r = rerank(cands, "q", &ByLength, 2, 3).unwrap();
        let got: Vec<(&str, f32)> = r.iter().map(|h| (h.citekey.as_str(), h.score)).collect();
        // a:5 and a:4 fit the cap, a:1 is dropped later; limit 3 keeps a,a,c
        assert_eq!(got, vec![("a", 5.0), ("a", 4.0), ("c", 3.0)]);
        assert_eq!(rerank_candidates(5), 30);
        assert_eq!(rerank_candidates(20), 60);
    }

    #[test]
    fn page_formatting() {
        assert_eq!(fmt_pages(Some(3), Some(3)).as_deref(), Some("3"));
        assert_eq!(fmt_pages(Some(3), Some(4)).as_deref(), Some("3-4"));
        assert_eq!(fmt_pages(None, None), None);
    }
}
