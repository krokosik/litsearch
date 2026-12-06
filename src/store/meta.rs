//! SQLite metadata: papers and passages. Passage `row` equals the row in the vector file.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PaperRow {
    pub key: String,
    pub title: String,
    pub authors: Vec<String>,
    pub year: Option<i32>,
    pub venue: Option<String>,
    pub tags: Vec<String>,
    pub topics: Vec<String>,
    pub projects: Vec<String>,
    pub status: String,
    pub has_pdf: bool,
    pub pages: i64,
    pub ocr_pages: i64,
    pub note_path: String,
    pub pdf_path: Option<String>,
    pub note_mtime: i64,
    pub note_size: i64,
    pub note_sha: String,
    pub pdf_mtime: i64,
    pub pdf_size: i64,
    pub pdf_sha: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PassageRow {
    pub row: i64,
    pub pid: String,
    pub citekey: String,
    /// meta | notes | pdf
    pub kind: String,
    /// pdf | ocr | abstract | notes
    pub source: String,
    pub page_start: Option<i64>,
    pub page_end: Option<i64>,
    pub text: String,
}

pub use crate::api::Filters;

pub struct Meta {
    conn: Connection,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS papers(
  key TEXT PRIMARY KEY, title TEXT NOT NULL, authors TEXT NOT NULL, year INTEGER, venue TEXT,
  tags TEXT NOT NULL, topics TEXT NOT NULL, projects TEXT NOT NULL, status TEXT NOT NULL,
  has_pdf INTEGER NOT NULL, pages INTEGER NOT NULL, ocr_pages INTEGER NOT NULL,
  note_path TEXT NOT NULL, pdf_path TEXT, note_mtime INTEGER NOT NULL, note_size INTEGER NOT NULL,
  note_sha TEXT NOT NULL, pdf_mtime INTEGER NOT NULL, pdf_size INTEGER NOT NULL, pdf_sha TEXT,
  indexed_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')));
CREATE TABLE IF NOT EXISTS passages(
  row INTEGER PRIMARY KEY, pid TEXT NOT NULL UNIQUE, citekey TEXT NOT NULL, kind TEXT NOT NULL,
  source TEXT NOT NULL, page_start INTEGER, page_end INTEGER, text TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS passages_citekey ON passages(citekey);
CREATE TABLE IF NOT EXISTS info(k TEXT PRIMARY KEY, v TEXT NOT NULL);
";

fn j(v: &[String]) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "[]".into())
}
fn unj(s: String) -> Vec<String> {
    serde_json::from_str(&s).unwrap_or_default()
}

fn paper_from(r: &rusqlite::Row) -> rusqlite::Result<PaperRow> {
    Ok(PaperRow {
        key: r.get("key")?,
        title: r.get("title")?,
        authors: unj(r.get("authors")?),
        year: r.get("year")?,
        venue: r.get("venue")?,
        tags: unj(r.get("tags")?),
        topics: unj(r.get("topics")?),
        projects: unj(r.get("projects")?),
        status: r.get("status")?,
        has_pdf: r.get::<_, i64>("has_pdf")? != 0,
        pages: r.get("pages")?,
        ocr_pages: r.get("ocr_pages")?,
        note_path: r.get("note_path")?,
        pdf_path: r.get("pdf_path")?,
        note_mtime: r.get("note_mtime")?,
        note_size: r.get("note_size")?,
        note_sha: r.get("note_sha")?,
        pdf_mtime: r.get("pdf_mtime")?,
        pdf_size: r.get("pdf_size")?,
        pdf_sha: r.get("pdf_sha")?,
    })
}

fn passage_from(r: &rusqlite::Row) -> rusqlite::Result<PassageRow> {
    Ok(PassageRow {
        row: r.get("row")?,
        pid: r.get("pid")?,
        citekey: r.get("citekey")?,
        kind: r.get("kind")?,
        source: r.get("source")?,
        page_start: r.get("page_start")?,
        page_end: r.get("page_end")?,
        text: r.get("text")?,
    })
}

impl Meta {
    pub fn open(path: &Path) -> Result<Meta> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
        conn.execute_batch(SCHEMA)?;
        Ok(Meta { conn })
    }

    /// Pin this connection to the database state as of now: later commits by other
    /// connections stay invisible until the handle is dropped (WAL snapshot isolation).
    pub fn begin_snapshot(&self) -> Result<()> {
        self.conn
            .execute_batch("BEGIN; SELECT count(*) FROM papers;")?;
        Ok(())
    }

    pub fn in_memory() -> Result<Meta> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA)?;
        Ok(Meta { conn })
    }

    pub fn get_paper(&self, key: &str) -> Result<Option<PaperRow>> {
        Ok(self
            .conn
            .query_row("SELECT * FROM papers WHERE key=?1", [key], paper_from)
            .optional()?)
    }

    pub fn all_papers(&self) -> Result<Vec<PaperRow>> {
        let mut st = self.conn.prepare("SELECT * FROM papers ORDER BY key")?;
        let rows = st
            .query_map([], paper_from)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Replace a paper and all its passages. Returns the vector rows of the passages removed.
    pub fn replace_paper(&mut self, p: &PaperRow, passages: &[PassageRow]) -> Result<Vec<i64>> {
        let tx = self.conn.transaction()?;
        let old: Vec<i64> = {
            let mut st = tx.prepare("SELECT row FROM passages WHERE citekey=?1")?;

            st.query_map([&p.key], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<i64>>>()?
        };
        tx.execute("DELETE FROM passages WHERE citekey=?1", [&p.key])?;
        tx.execute(
            "INSERT OR REPLACE INTO papers(key,title,authors,year,venue,tags,topics,projects,status,has_pdf,pages,ocr_pages,note_path,pdf_path,note_mtime,note_size,note_sha,pdf_mtime,pdf_size,pdf_sha)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)",
            params![
                p.key, p.title, j(&p.authors), p.year, p.venue, j(&p.tags), j(&p.topics), j(&p.projects), p.status,
                p.has_pdf as i64, p.pages, p.ocr_pages, p.note_path, p.pdf_path, p.note_mtime, p.note_size, p.note_sha,
                p.pdf_mtime, p.pdf_size, p.pdf_sha
            ],
        )?;
        for q in passages {
            tx.execute(
                "INSERT INTO passages(row,pid,citekey,kind,source,page_start,page_end,text) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![q.row, q.pid, q.citekey, q.kind, q.source, q.page_start, q.page_end, q.text],
            )?;
        }
        tx.commit()?;
        Ok(old)
    }

    /// Delete a paper; returns its passages' vector rows.
    pub fn delete_paper(&mut self, key: &str) -> Result<Vec<i64>> {
        let tx = self.conn.transaction()?;
        let old: Vec<i64> = {
            let mut st = tx.prepare("SELECT row FROM passages WHERE citekey=?1")?;

            st.query_map([key], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<i64>>>()?
        };
        tx.execute("DELETE FROM passages WHERE citekey=?1", [key])?;
        tx.execute("DELETE FROM papers WHERE key=?1", [key])?;
        tx.commit()?;
        Ok(old)
    }

    /// Note file changed on disk but its content did not: just refresh the stamps.
    pub fn touch_note(&self, key: &str, mtime: i64, size: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE papers SET note_mtime=?2, note_size=?3 WHERE key=?1",
            params![key, mtime, size],
        )?;
        Ok(())
    }

    pub fn touch_pdf(&self, key: &str, mtime: i64, size: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE papers SET pdf_mtime=?2, pdf_size=?3 WHERE key=?1",
            params![key, mtime, size],
        )?;
        Ok(())
    }

    pub fn passage_by_pid(&self, pid: &str) -> Result<Option<PassageRow>> {
        Ok(self
            .conn
            .query_row("SELECT * FROM passages WHERE pid=?1", [pid], passage_from)
            .optional()?)
    }

    pub fn passage_by_row(&self, row: i64) -> Result<Option<PassageRow>> {
        Ok(self
            .conn
            .query_row("SELECT * FROM passages WHERE row=?1", [row], passage_from)
            .optional()?)
    }

    pub fn passages_for(&self, key: &str) -> Result<Vec<PassageRow>> {
        let mut st = self
            .conn
            .prepare("SELECT * FROM passages WHERE citekey=?1 ORDER BY row")?;
        let v = st
            .query_map([key], passage_from)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    pub fn passage_count(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT COUNT(*) FROM passages", [], |r| r.get(0))?)
    }

    pub fn paper_count(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT COUNT(*) FROM papers", [], |r| r.get(0))?)
    }

    /// Re-number passage rows after vector compaction. Rows missing from the map are dropped.
    pub fn remap_rows(&mut self, map: &std::collections::HashMap<usize, usize>) -> Result<()> {
        let tx = self.conn.transaction()?;
        let rows: Vec<i64> = {
            let mut st = tx.prepare("SELECT row FROM passages")?;

            st.query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<i64>>>()?
        };
        for r in &rows {
            match map.get(&(*r as usize)) {
                Some(n) => tx.execute(
                    "UPDATE passages SET row=?1 WHERE row=?2",
                    params![-(*n as i64) - 1, r],
                )?,
                None => tx.execute("DELETE FROM passages WHERE row=?1", [r])?,
            };
        }
        tx.execute("UPDATE passages SET row=-row-1 WHERE row<0", [])?;
        tx.commit()?;
        Ok(())
    }

    /// Citekeys matching the filters.
    pub fn filter_keys(&self, f: &Filters) -> Result<HashSet<String>> {
        let mut out = HashSet::new();
        // Tags may arrive as `#topic/x` or `topic/x`; `--topic x` also accepts `topic/x`.
        let want = |have: &[String], needle: &str, prefix: &str| -> bool {
            let n = needle
                .trim()
                .trim_start_matches('#')
                .trim_matches('/')
                .to_lowercase();
            let n = n.strip_prefix(prefix).unwrap_or(&n).to_string();
            have.iter().any(|h| {
                let h = h.trim_start_matches('#').to_lowercase();
                h == n || h.starts_with(&format!("{n}/"))
            })
        };
        for p in self.all_papers()? {
            if let Some(t) = &f.tag
                && !want(&p.tags, t, "")
            {
                continue;
            }
            if let Some(t) = &f.topic
                && !want(&p.topics, t, "topic/")
            {
                continue;
            }
            if let Some(t) = &f.project
                && !want(&p.projects, t, "project/")
            {
                continue;
            }
            if let Some(s) = &f.status {
                let have = if p.status.is_empty() {
                    "unread".to_string()
                } else {
                    p.status.to_lowercase()
                };
                if have != s.to_lowercase() {
                    continue;
                }
            }
            if let Some(y) = f.year_from
                && p.year.is_none_or(|v| v < y)
            {
                continue;
            }
            if let Some(y) = f.year_to
                && p.year.is_none_or(|v| v > y)
            {
                continue;
            }
            if let Some(h) = f.has_pdf
                && p.has_pdf != h
            {
                continue;
            }
            out.insert(p.key);
        }
        Ok(out)
    }

    pub fn rows_for_keys(&self, keys: &HashSet<String>) -> Result<HashSet<usize>> {
        let mut out = HashSet::new();
        let mut st = self
            .conn
            .prepare("SELECT row FROM passages WHERE citekey=?1")?;
        for k in keys {
            for r in st.query_map([k], |r| r.get::<_, i64>(0))? {
                out.insert(r? as usize);
            }
        }
        Ok(out)
    }

    pub fn set_info(&self, k: &str, v: &str) -> Result<()> {
        self.conn
            .execute("INSERT OR REPLACE INTO info(k,v) VALUES(?1,?2)", [k, v])?;
        Ok(())
    }

    pub fn get_info(&self, k: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT v FROM info WHERE k=?1", [k], |r| r.get(0))
            .optional()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paper(key: &str, year: i32, topics: &[&str], status: &str, pdf: bool) -> PaperRow {
        PaperRow {
            key: key.into(),
            title: key.into(),
            year: Some(year),
            tags: topics.iter().map(|t| format!("topic/{t}")).collect(),
            topics: topics.iter().map(|t| t.to_string()).collect(),
            status: status.into(),
            has_pdf: pdf,
            note_path: format!("{key}.md"),
            ..Default::default()
        }
    }

    fn passage(row: i64, key: &str) -> PassageRow {
        PassageRow {
            row,
            pid: format!("{key}:{row}"),
            citekey: key.into(),
            kind: "pdf".into(),
            source: "pdf".into(),
            page_start: Some(1),
            page_end: Some(1),
            text: "t".into(),
        }
    }

    #[test]
    fn replace_delete_filter_remap() {
        let mut m = Meta::in_memory().unwrap();
        assert!(
            m.replace_paper(
                &paper("a", 2020, &["terahertz/eo-comb"], "read", true),
                &[passage(0, "a"), passage(1, "a")]
            )
            .unwrap()
            .is_empty()
        );
        m.replace_paper(
            &paper("b", 2024, &["rydberg-atoms"], "", false),
            &[passage(2, "b")],
        )
        .unwrap();
        assert_eq!(m.paper_count().unwrap(), 2);
        let old = m
            .replace_paper(
                &paper("a", 2020, &["terahertz/eo-comb"], "read", true),
                &[passage(3, "a")],
            )
            .unwrap();
        assert_eq!(old, vec![0, 1]);
        let f = Filters {
            topic: Some("terahertz".into()),
            ..Default::default()
        };
        assert_eq!(m.filter_keys(&f).unwrap(), ["a".to_string()].into());
        let f = Filters {
            status: Some("unread".into()),
            year_from: Some(2023),
            has_pdf: Some(false),
            ..Default::default()
        };
        assert_eq!(m.filter_keys(&f).unwrap(), ["b".to_string()].into());
        assert_eq!(
            m.rows_for_keys(&["a".to_string()].into()).unwrap(),
            [3usize].into()
        );
        // compaction: rows 2->0, 3->1
        m.remap_rows(&[(2usize, 0usize), (3, 1)].into()).unwrap();
        assert_eq!(m.passage_by_row(0).unwrap().unwrap().citekey, "b");
        assert_eq!(m.passage_by_row(1).unwrap().unwrap().citekey, "a");
        assert_eq!(m.delete_paper("a").unwrap(), vec![1]);
        assert_eq!(m.passage_count().unwrap(), 1);
    }
}
