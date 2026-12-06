//! Text normalisation applied to per-page extractor output.
//!
//! Steps (in order): flatten bogus tables, NFKC, strip running headers/footers and
//! page-number lines, rejoin hyphenated line breaks, collapse blank-line runs.
//! Page boundaries are never crossed, so page provenance stays exact.

use regex::Regex;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Default, Clone, Serialize, PartialEq)]
pub struct NormStats {
    pub dehyphenated_joined: usize,
    pub dehyphenated_kept: usize,
    pub header_footer_lines_removed: usize,
    pub page_number_lines_removed: usize,
    pub tables_flattened: usize,
}

/// Prefixes after which a hyphen is real even when the next token is lowercase.
const KEEP_PREFIXES: &[&str] = &[
    "non", "anti", "self", "quasi", "semi", "multi", "cross", "ultra", "pseudo", "well", "ill",
    "mid", "narrow", "broad", "high", "low", "long", "short", "single", "near", "far", "full",
    "half", "free", "state", "time", "phase", "light", "field", "fiber", "fibre",
];

/// Right-hand fragments that are word endings, never standalone words.
const SUFFIX_FRAGMENTS: &[&str] = &[
    "tion", "tions", "sion", "sions", "ment", "ments", "ing", "ings", "ed", "ly", "ity", "ities",
    "ness", "able", "ible", "ize", "izer", "izers", "ization", "ation", "ations", "ence", "ances",
    "ance", "ous", "ical", "ically", "ive", "ively", "ial", "ally", "ent", "ant", "ers", "er",
    "es", "al", "ic", "ism", "ist", "ate", "ated", "ates",
];

const BREAK_RE: &str =
    r"(\p{L}{2,})-(?:[ \t]+|[ \t]*\n(?:[ \t]*\n)*[ \t]*(?:#{1,6}[ \t]+)?)(\p{Ll}\p{L}*)";

/// Words that continue a suspended hyphen ("weak- and strong-field"), never a split word.
const FUNCTION_WORDS: &[&str] = &[
    "and", "or", "nor", "to", "of", "the", "in", "on", "as", "than", "versus", "vs",
];

pub struct Vocab {
    words: HashSet<String>,
    hyphenated: HashSet<String>,
}

impl Vocab {
    pub fn build(pages: &[String]) -> Vocab {
        let word = Regex::new(r"\p{L}{3,}").unwrap();
        let hyph = Regex::new(r"\p{L}{2,}-\p{L}{2,}").unwrap();
        let break_re = Regex::new(BREAK_RE).unwrap();
        let (mut words, mut hyphenated) = (HashSet::new(), HashSet::new());
        for p in pages {
            // Hyphenated compounds are collected first, then removed so their halves
            // do not count as standalone words.
            for m in hyph.find_iter(p) {
                hyphenated.insert(m.as_str().to_lowercase());
            }
            // Fragments of words split across lines are not words of the document.
            let broken = break_re.replace_all(p, " ");
            let flat = hyph.replace_all(&broken, " ");
            for m in word.find_iter(&flat) {
                words.insert(m.as_str().to_lowercase());
            }
        }
        Vocab { words, hyphenated }
    }
}

/// Decide whether `left- right` (a hyphen followed by whitespace) is a split word.
/// Returns the replacement text.
pub fn dehyphenate_pair(left: &str, right: &str, vocab: &Vocab) -> (String, bool) {
    let l = left.to_lowercase();
    let r = right.to_lowercase();
    let joined = format!("{l}{r}");
    let hyphened = format!("{l}-{r}");
    let keep = |why: bool| -> (String, bool) {
        if why {
            (format!("{left}-{right}"), false)
        } else {
            (format!("{left}{right}"), true)
        }
    };
    // Real hyphen when the left part is capitalised (Fabry- Perot, Doppler- broadened).
    if left.chars().next().is_some_and(|c| c.is_uppercase()) {
        return keep(true);
    }
    // The document itself tells us.
    if vocab.hyphenated.contains(&hyphened) {
        return keep(true);
    }
    if vocab.words.contains(&joined) {
        return keep(false);
    }
    // A known prefix keeps its hyphen only when what follows is itself a word of this document.
    if KEEP_PREFIXES.contains(&l.as_str()) && vocab.words.contains(&r) {
        return keep(true);
    }
    if SUFFIX_FRAGMENTS.contains(&r.as_str()) {
        return keep(false);
    }
    // Both halves are real words elsewhere in the document, so this is a compound such as narrow-linewidth.
    let both_words = l.chars().count() >= 3
        && r.chars().count() >= 4
        && vocab.words.contains(&l)
        && vocab.words.contains(&r);
    keep(both_words)
}

pub fn dehyphenate(text: &str, vocab: &Vocab, stats: &mut NormStats) -> String {
    let re = Regex::new(BREAK_RE).unwrap();
    re.replace_all(text, |c: &regex::Captures| {
        if FUNCTION_WORDS.contains(&c[2].to_lowercase().as_str()) {
            return c[0].to_string();
        }
        let (s, joined) = dehyphenate_pair(&c[1], &c[2], vocab);
        if joined {
            stats.dehyphenated_joined += 1;
        } else {
            stats.dehyphenated_kept += 1;
        }
        s
    })
    .into_owned()
}

fn is_table_line(l: &str) -> bool {
    let t = l.trim();
    t.starts_with('|') && t.ends_with('|') && t.len() >= 2
}

fn is_separator_row(cells: &[&str]) -> bool {
    !cells.is_empty()
        && cells
            .iter()
            .all(|c| !c.is_empty() && c.chars().all(|ch| matches!(ch, '-' | ':' | ' ')))
}

fn split_cells(l: &str) -> Vec<&str> {
    let t = l.trim();
    let inner = &t[1..t.len() - 1];
    inner.split('|').map(|c| c.trim()).collect()
}

/// True when a table block looks like extractor debris (sparse or all-tiny cells).
fn table_is_bogus(rows: &[Vec<&str>]) -> bool {
    let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    let total: usize = rows.iter().map(|r| r.len()).sum();
    if total == 0 {
        return true;
    }
    let non_empty: Vec<&&str> = rows
        .iter()
        .flat_map(|r| r.iter())
        .filter(|c| !c.is_empty())
        .collect();
    let density = non_empty.len() as f64 / total as f64;
    let avg_len = if non_empty.is_empty() {
        0.0
    } else {
        non_empty.iter().map(|c| c.chars().count()).sum::<usize>() as f64 / non_empty.len() as f64
    };
    // Real tables fill most of every row; ragged rows mean the extractor invented columns.
    let sparse_rows = rows
        .iter()
        .filter(|r| r.iter().filter(|c| !c.is_empty()).count() * 10 < r.len() * 8)
        .count();
    let sentence_cell = non_empty.iter().any(|c| c.split_whitespace().count() >= 8);
    density < 0.55
        || (cols >= 8 && avg_len < 5.0)
        || (cols >= 5 && avg_len < 2.5)
        || sparse_rows * 10 > rows.len() * 3
        || sentence_cell
}

pub fn flatten_bogus_tables(text: &str, stats: &mut NormStats) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        if !is_table_line(lines[i]) {
            out.push(lines[i].to_string());
            i += 1;
            continue;
        }
        let start = i;
        while i < lines.len() && is_table_line(lines[i]) {
            i += 1;
        }
        let rows: Vec<Vec<&str>> = lines[start..i]
            .iter()
            .map(|l| split_cells(l))
            .filter(|r| !is_separator_row(r))
            .collect();
        if table_is_bogus(&rows) {
            stats.tables_flattened += 1;
            for r in rows {
                let line = r
                    .into_iter()
                    .filter(|c| !c.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                if !line.is_empty() {
                    out.push(line);
                }
            }
        } else {
            out.extend(lines[start..i].iter().map(|l| l.to_string()));
        }
    }
    out.join("\n")
}

/// Key for repeated-line detection: strip markdown decoration, lowercase, collapse digits.
fn line_key(l: &str) -> String {
    let s: String = l
        .chars()
        .filter(|c| !matches!(c, '#' | '*' | '_' | '<' | '>' | '`'))
        .collect::<String>()
        .replace("/u", "")
        .to_lowercase();
    let s = Regex::new(r"\d+")
        .unwrap()
        .replace_all(s.trim(), "#")
        .into_owned();
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn page_number_re() -> Regex {
    Regex::new(r"^\s*[#*_<>/u\s]*(?:page\s+)?\d{1,4}(?:\s*(?:of|/)\s*\d{1,4})?[*_<>/u\s]*$")
        .unwrap()
}

/// Remove repeated running headers/footers and standalone page numbers.
pub fn strip_headers_footers(pages: &mut [String], stats: &mut NormStats) {
    let n = pages.len();
    // Lines repeating on most pages.
    let mut repeated: HashSet<String> = HashSet::new();
    if n >= 4 {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for p in pages.iter() {
            let mut seen = HashSet::new();
            for l in p.lines() {
                let t = l.trim();
                if t.is_empty() || t.chars().count() > 120 {
                    continue;
                }
                let k = line_key(t);
                if k.chars().filter(|c| c.is_alphabetic()).count() < 3 {
                    continue;
                }
                if seen.insert(k.clone()) {
                    *counts.entry(k).or_default() += 1;
                }
            }
        }
        let threshold = ((n as f64) * 0.4).ceil().max(3.0) as usize;
        repeated = counts
            .into_iter()
            .filter(|(_, c)| *c >= threshold)
            .map(|(k, _)| k)
            .collect();
    }
    let pn = page_number_re();
    for p in pages.iter_mut() {
        let lines: Vec<&str> = p.lines().collect();
        let non_empty_idx: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, l)| !l.trim().is_empty())
            .map(|(i, _)| i)
            .collect();
        let edge: HashSet<usize> = non_empty_idx
            .iter()
            .take(3)
            .chain(non_empty_idx.iter().rev().take(3))
            .copied()
            .collect();
        let mut kept = Vec::with_capacity(lines.len());
        for (i, l) in lines.iter().enumerate() {
            let t = l.trim();
            if !t.is_empty() && edge.contains(&i) && pn.is_match(t) {
                stats.page_number_lines_removed += 1;
                continue;
            }
            if !repeated.is_empty()
                && !t.is_empty()
                && t.chars().count() <= 120
                && repeated.contains(&line_key(t))
            {
                stats.header_footer_lines_removed += 1;
                continue;
            }
            kept.push(*l);
        }
        *p = kept.join("\n");
    }
}

pub fn collapse_blank_lines(text: &str) -> String {
    let re = Regex::new(r"\n[ \t]*\n(?:[ \t]*\n)+").unwrap();
    let t = re.replace_all(text, "\n\n");
    t.trim().to_string()
}

/// NFKC (ligatures, fullwidth forms, ...) except for characters whose compatibility
/// mapping destroys meaning in scientific text: super/subscripts (`n²` would become
/// `n2`, `⁸⁵Rb` `85Rb`) and vulgar fractions (`¼` is often a mis-decoded `=`).
pub fn nfkc_keep_scripts(s: &str) -> String {
    let keep = |c: char| matches!(c, '\u{b2}' | '\u{b3}' | '\u{b9}' | '\u{2070}'..='\u{209f}' | '\u{bc}'..='\u{be}');
    let mut out = String::with_capacity(s.len());
    let mut run = String::new();
    for c in s.chars() {
        if keep(c) {
            out.extend(run.nfkc());
            run.clear();
            out.push(c);
        } else {
            run.push(c);
        }
    }
    out.extend(run.nfkc());
    out
}

/// Normalise all pages of one document. `pages` are the raw per-page texts.
pub fn normalize_pages(pages: &[String]) -> (Vec<String>, NormStats) {
    let mut stats = NormStats::default();
    let mut out: Vec<String> = pages
        .iter()
        .map(|p| {
            let flat = flatten_bogus_tables(p, &mut stats);
            nfkc_keep_scripts(&flat)
        })
        .collect();
    strip_headers_footers(&mut out, &mut stats);
    let vocab = Vocab::build(&out);
    out = out
        .iter()
        .map(|p| collapse_blank_lines(&dehyphenate(p, &vocab, &mut stats)))
        .collect();
    (out, stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vocab(s: &str) -> Vocab {
        Vocab::build(&[s.to_string()])
    }

    #[test]
    fn joins_true_split_words() {
        let mut st = NormStats::default();
        let v = vocab("it is impossible to know");
        assert_eq!(
            dehyphenate("this is impos- sible now", &v, &mut st),
            "this is impossible now"
        );
        assert_eq!(
            dehyphenate("a polar-\nizer here", &vocab("nothing"), &mut st),
            "a polarizer here"
        );
        assert_eq!(st.dehyphenated_joined, 2);
    }

    #[test]
    fn keeps_real_hyphens() {
        let mut st = NormStats::default();
        let v = vocab("x linear response");
        assert_eq!(
            dehyphenate("weak- and strong-field", &v, &mut st),
            "weak- and strong-field"
        );
        assert_eq!(
            dehyphenate("is multi-\n\n## plied by", &v, &mut st),
            "is multiplied by"
        );
        assert_eq!(
            dehyphenate("Doppler- broadened line", &v, &mut st),
            "Doppler-broadened line"
        );
        assert_eq!(
            dehyphenate("a non- linear effect", &v, &mut st),
            "a non-linear effect"
        );
        // document says the compound is hyphenated
        let v2 = vocab("the electro-optic effect");
        assert_eq!(
            dehyphenate("an electro- optic comb", &v2, &mut st),
            "an electro-optic comb"
        );
        // never touch dashes without a following lowercase letter
        assert_eq!(
            dehyphenate("range 3- 5 and A- B", &v, &mut st),
            "range 3- 5 and A- B"
        );
        assert!(st.dehyphenated_kept >= 3);
    }

    #[test]
    fn strips_headers_and_page_numbers() {
        let mk = |n: usize, body: &str| {
            format!("PHYS. REV. APPLIED 5, 03400{n} (2016)\n\n{body}\n\n{n}")
        };
        let words = [
            "alpha atoms",
            "beta lasers",
            "gamma cavity",
            "delta fibres",
            "epsilon combs",
        ];
        let pages: Vec<String> = (1..=5)
            .map(|n| mk(n, &format!("Body text {} for page {n}.", words[n - 1])))
            .collect();
        let (out, st) = normalize_pages(&pages);
        for (i, p) in out.iter().enumerate() {
            assert!(!p.contains("PHYS. REV."), "{p}");
            assert!(p.starts_with(&format!("Body text {}", words[i])), "{p}");
        }
        assert_eq!(st.header_footer_lines_removed, 5);
        assert_eq!(st.page_number_lines_removed, 5);
    }

    #[test]
    fn short_docs_keep_headers_but_drop_page_numbers() {
        let pages = vec![
            "Title line\n\nBody\n\n1".to_string(),
            "Title line\n\nMore\n\n2".to_string(),
        ];
        let (out, _) = normalize_pages(&pages);
        assert_eq!(out[0], "Title line\n\nBody");
    }

    #[test]
    fn flattens_only_bogus_tables() {
        let bogus = "| 1 |  |  |  |  |  |  |  |  |\n|---|---|---|---|---|---|---|---|---|\n| 2 | 0 |  |  | x |  |  |  |  |";
        let real = "| Name | Value |\n|---|---|\n| alpha | 1.23 |\n| beta | 4.56 |";
        let mut st = NormStats::default();
        let out = flatten_bogus_tables(&format!("{bogus}\n\ntext\n\n{real}"), &mut st);
        assert_eq!(st.tables_flattened, 1);
        assert!(!out.contains("|---|---|---|---|"));
        assert!(out.contains("1\n2 0 x"));
        assert!(out.contains("| alpha | 1.23 |"));
    }

    #[test]
    fn nfkc_applies() {
        let (out, _) = normalize_pages(&["e\u{fb03}cient \u{fb01}eld".to_string()]);
        assert_eq!(out[0], "efficient field");
        assert_eq!(nfkc_keep_scripts("n² ⁸⁵Rb ¼ \u{ff21}"), "n² ⁸⁵Rb ¼ A");
    }
}
