//! Passage chunking. `split_into_passages` ports the function of the same name from zotero-mcp
//! (MIT). It works on character offsets, and page offsets map each passage to `page_start`/`page_end`.

use regex::Regex;

pub const CHUNK_SIZE: usize = 1500;
pub const OVERLAP: usize = 200;
/// Guard against pathologically long documents (the original capped at 20).
pub const MAX_CHUNKS: usize = 400;

/// Split `text` into overlapping passages on natural boundaries.
/// Returns `(passage, char_start, char_end)` with offsets into the *stripped* text.
pub fn split_into_passages(
    text: &str,
    chunk_size: usize,
    overlap: usize,
    max_chunks: usize,
) -> Vec<(String, usize, usize)> {
    let text = text.trim();
    if text.is_empty() {
        return vec![];
    }
    let overlap = if overlap >= chunk_size {
        chunk_size / 4
    } else {
        overlap
    };
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut out = vec![];
    let mut start = 0usize;
    const SEPS: [&str; 5] = ["\n\n", ". ", ".\n", "\n", " "];
    while start < n && out.len() < max_chunks {
        let mut end = (start + chunk_size).min(n);
        if end < n {
            let window = &chars[start..end];
            for sep in SEPS {
                let sc: Vec<char> = sep.chars().collect();
                if let Some(idx) = rfind(window, &sc)
                    && idx >= (chunk_size as f64 * 0.5) as usize
                {
                    end = start + idx + sc.len();
                    break;
                }
            }
        }
        let raw: String = chars[start..end].iter().collect();
        let chunk = raw.trim();
        if !chunk.is_empty() {
            out.push((chunk.to_string(), start, end.min(n)));
        }
        if end >= n {
            break;
        }
        let new_start = end.saturating_sub(overlap);
        start = if new_start > start { new_start } else { end };
    }
    out
}

fn rfind(hay: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    (0..=hay.len() - needle.len())
        .rev()
        .find(|&i| &hay[i..i + needle.len()] == needle)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Chunk {
    pub text: String,
    pub page_start: u32,
    pub page_end: u32,
}

const PAGE_JOIN: &str = "\n\n";

/// Chunk a paper given as `(page_number, text)`, mapping each passage to its page range.
pub fn chunk_pages(
    pages: &[(u32, String)],
    chunk_size: usize,
    overlap: usize,
    max_chunks: usize,
) -> Vec<Chunk> {
    // Document = pages joined by a blank line; starts[i] is the char offset of page i.
    let mut doc = String::new();
    let mut starts: Vec<(usize, u32)> = vec![];
    let mut len = 0usize;
    for (n, t) in pages {
        let t = t.trim();
        if t.is_empty() {
            continue;
        }
        if !doc.is_empty() {
            doc.push_str(PAGE_JOIN);
            len += PAGE_JOIN.chars().count();
        }
        starts.push((len, *n));
        doc.push_str(t);
        len += t.chars().count();
    }
    if doc.is_empty() {
        return vec![];
    }
    let page_at = |off: usize| -> u32 {
        starts
            .iter()
            .rev()
            .find(|(s, _)| *s <= off)
            .map(|(_, p)| *p)
            .unwrap_or(starts[0].1)
    };
    split_into_passages(&doc, chunk_size, overlap, max_chunks)
        .into_iter()
        .map(|(text, s, e)| {
            // Trim leading whitespace from the offsets so a passage that begins in the
            // gap between pages is attributed to the page its text is on.
            let chars: Vec<char> = doc.chars().skip(s).take(e - s).collect();
            let lead = chars.iter().take_while(|c| c.is_whitespace()).count();
            let trail = chars.iter().rev().take_while(|c| c.is_whitespace()).count();
            let (a, b) = (s + lead, (e - trail).max(s + lead + 1) - 1);
            Chunk {
                text,
                page_start: page_at(a),
                page_end: page_at(b),
            }
        })
        .collect()
}

/// Drop a trailing References/Bibliography section. Conservative: the heading must be a
/// heading on its own line in the last 40% of the text. When unsure, keep everything.
/// Stops cutting at a later Appendix/Supplement heading.
pub fn cut_references(pages: &[(u32, String)]) -> Vec<(u32, String)> {
    let heading = Regex::new(r"(?i)^\s*(?:#{1,4}\s*)?(?:\*\*|__)?\s*(?:\d+\.?\s+)?(references|bibliography|literature cited|works cited|references and notes)\s*:?\s*(?:\*\*|__)?\s*$").unwrap();
    let after = Regex::new(r"(?i)^\s*(?:#{1,4}\s*)?(?:\*\*)?\s*(appendix|appendices|supplementa\w*|supporting information)\b").unwrap();
    let total: usize = pages.iter().map(|(_, t)| t.chars().count() + 1).sum();
    if total == 0 {
        return pages.to_vec();
    }
    let threshold = (total as f64 * 0.6) as usize;
    // Find the first heading in the last 40% as a (page index, line index) pair, and the point where cutting ends.
    let mut pos = 0usize;
    let mut cut_start: Option<(usize, usize)> = None;
    let mut cut_end: Option<(usize, usize)> = None;
    'outer: for (pi, (_, t)) in pages.iter().enumerate() {
        for (li, line) in t.lines().enumerate() {
            if cut_start.is_none() {
                if pos >= threshold && heading.is_match(line) {
                    cut_start = Some((pi, li));
                }
            } else if after.is_match(line) {
                cut_end = Some((pi, li));
                break 'outer;
            }
            pos += line.chars().count() + 1;
        }
    }
    let Some((sp, sl)) = cut_start else {
        return pages.to_vec();
    };
    let mut out = vec![];
    for (pi, (n, t)) in pages.iter().enumerate() {
        let lines: Vec<&str> = t.lines().collect();
        let keep: Vec<&str> = lines
            .iter()
            .enumerate()
            .filter(|(li, _)| {
                let after_start = (pi, *li) >= (sp, sl);
                let before_end = cut_end.map(|e| (pi, *li) < e).unwrap_or(true);
                !(after_start && before_end)
            })
            .map(|(_, l)| *l)
            .collect();
        out.push((*n, keep.join("\n")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_short() {
        assert!(split_into_passages("  \n ", 100, 10, 10).is_empty());
        let p = split_into_passages("hello world", 100, 10, 10);
        assert_eq!(p, vec![("hello world".to_string(), 0, 11)]);
    }

    #[test]
    fn snaps_to_paragraph_in_second_half() {
        // 60 chars, a paragraph break at 70% of the window.
        let text = format!("{}\n\n{}", "a".repeat(70), "b".repeat(100));
        let p = split_into_passages(&text, 100, 10, 10);
        assert_eq!(p[0].0, "a".repeat(70));
        assert_eq!((p[0].1, p[0].2), (0, 72));
        assert!(p[1].1 == 62); // overlap 10 from end 72
    }

    #[test]
    fn ignores_separator_in_first_half() {
        let text = format!("{}\n\n{}", "a".repeat(20), "b".repeat(200));
        let p = split_into_passages(&text, 100, 10, 10);
        // the only "\n\n" is before 50% so it is ignored; no other separator -> hard cut at 100
        assert_eq!((p[0].1, p[0].2), (0, 100));
    }

    #[test]
    fn sentence_then_word_fallbacks() {
        let sentence = format!("{}. {}", "word ".repeat(14).trim_end(), "x".repeat(200));
        let p = split_into_passages(&sentence, 100, 10, 10);
        assert!(p[0].0.ends_with('.'), "{:?}", p[0].0);
        let words = "alpha beta gamma delta ".repeat(20);
        let p = split_into_passages(&words, 100, 10, 10);
        assert!(p.iter().all(|(t, _, _)| t.chars().count() <= 100));
        // the snap point is a space, so non-final passages end on a whole word
        assert!(
            p[0].0.ends_with("delta")
                || p[0].0.ends_with("gamma")
                || p[0].0.ends_with("beta")
                || p[0].0.ends_with("alpha")
        );
    }

    #[test]
    fn overlap_and_progress() {
        let text = "abcdefghij".repeat(100);
        let p = split_into_passages(&text, 100, 20, 1000);
        assert!(p.len() > 5);
        for w in p.windows(2) {
            assert_eq!(w[0].2 - w[1].1, 20);
        }
        assert_eq!(p.last().unwrap().2, 1000);
        // overlap >= size must still make progress
        assert!(!split_into_passages(&text, 50, 80, 1000).is_empty());
    }

    #[test]
    fn max_chunks_guard() {
        let text = "word ".repeat(2000);
        assert_eq!(split_into_passages(&text, 100, 10, 5).len(), 5);
    }

    #[test]
    fn unicode_offsets_are_chars() {
        let text = "ą".repeat(250);
        let p = split_into_passages(&text, 100, 0, 10);
        assert_eq!((p[1].1, p[1].2), (100, 200));
    }

    #[test]
    fn page_mapping() {
        let pages = vec![
            (1, "one ".repeat(60)),
            (2, "two ".repeat(60)),
            (3, "three ".repeat(60)),
        ];
        let ch = chunk_pages(&pages, 200, 20, 100);
        assert_eq!(ch.first().unwrap().page_start, 1);
        assert_eq!(ch.last().unwrap().page_end, 3);
        // every chunk's page range is ordered, and no chunk that contains "two" claims only page 3
        for c in &ch {
            assert!(c.page_start <= c.page_end);
            if c.text.starts_with("two") && !c.text.contains("three") {
                assert_eq!(c.page_start, 2);
            }
            if c.text.contains("one") && c.text.contains("two") {
                assert_eq!((c.page_start, c.page_end), (1, 2));
            }
        }
        // sparse page numbers (page 2 empty) keep the real numbers
        let ch = chunk_pages(
            &[(1, "aaa".into()), (2, "  ".into()), (4, "bbb".into())],
            100,
            10,
            10,
        );
        assert_eq!((ch[0].page_start, ch[0].page_end), (1, 4));
    }

    #[test]
    fn references_cut() {
        let body = |n: u32| {
            (
                n,
                format!("Body text page {n}. {}", "lorem ipsum ".repeat(30)),
            )
        };
        let mut pages: Vec<(u32, String)> = (1..=6).map(body).collect();
        pages[4]
            .1
            .push_str("\n\n## References\n\n[1] A. Author, Title, 2020.\n");
        pages[5].1 = "[2] B. Author, Another, 2021.".into();
        let out = cut_references(&pages);
        assert!(!out[4].1.contains("References") && !out[4].1.contains("[1]"));
        assert!(out[4].1.contains("Body text page 5"));
        assert_eq!(out[5].1, "");
        // heading early in the document (first 60%) is left alone
        let mut early: Vec<(u32, String)> = (1..=6).map(body).collect();
        early[0].1.push_str("\n\nReferences\n\nfoo");
        assert_eq!(cut_references(&early), early);
        // appendix after references is kept
        let mut app = pages.clone();
        app[5].1 = "[2] B.\n\n## Appendix A\n\nKept text".into();
        let out = cut_references(&app);
        assert!(out[5].1.contains("Kept text") && !out[5].1.contains("[2]"));
        // no heading, nothing changes
        let plain: Vec<(u32, String)> = (1..=4).map(body).collect();
        assert_eq!(cut_references(&plain), plain);
    }
}
