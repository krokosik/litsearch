//! BM25 over passages with tantivy. Fields: pid, citekey, kind, text, title (boosted), tags, year.

use anyhow::Result;
use std::path::Path;
use tantivy::collector::TopDocs;
use tantivy::query::{BooleanQuery, Occur, Query, QueryParser, TermSetQuery};
use tantivy::schema::{
    FAST, Field, INDEXED, IndexRecordOption, OwnedValue, STORED, STRING, Schema, TextFieldIndexing,
    TextOptions,
};
use tantivy::{Index, IndexReader, IndexWriter, ReloadPolicy, TantivyDocument, Term, doc};

pub struct DocIn<'a> {
    pub pid: &'a str,
    pub citekey: &'a str,
    pub kind: &'a str,
    pub text: &'a str,
    pub title: &'a str,
    pub tags: &'a str,
    pub year: Option<i32>,
}

pub struct Bm25 {
    index: Index,
    reader: IndexReader,
    writer: Option<IndexWriter>,
    f_pid: Field,
    f_citekey: Field,
    f_kind: Field,
    f_text: Field,
    f_title: Field,
    f_tags: Field,
    f_year: Field,
}

fn schema() -> Schema {
    let mut b = Schema::builder();
    let text = TextOptions::default().set_indexing_options(
        TextFieldIndexing::default()
            .set_tokenizer("default")
            .set_index_option(IndexRecordOption::WithFreqsAndPositions),
    );
    b.add_text_field("pid", STRING | STORED);
    b.add_text_field("citekey", STRING | STORED);
    b.add_text_field("kind", STRING | STORED);
    b.add_text_field("text", text.clone());
    b.add_text_field("title", text.clone());
    b.add_text_field("tags", text);
    b.add_i64_field("year", INDEXED | STORED | FAST);
    b.build()
}

impl Bm25 {
    pub fn open(dir: &Path) -> Result<Bm25> {
        std::fs::create_dir_all(dir)?;
        let index = if dir.join("meta.json").exists() {
            Index::open_in_dir(dir)?
        } else {
            Index::create_in_dir(dir, schema())?
        };
        Self::from_index(index)
    }

    pub fn in_ram() -> Result<Bm25> {
        Self::from_index(Index::create_in_ram(schema()))
    }

    fn from_index(index: Index) -> Result<Bm25> {
        let s = index.schema();
        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()?;
        Ok(Bm25 {
            f_pid: s.get_field("pid")?,
            f_citekey: s.get_field("citekey")?,
            f_kind: s.get_field("kind")?,
            f_text: s.get_field("text")?,
            f_title: s.get_field("title")?,
            f_tags: s.get_field("tags")?,
            f_year: s.get_field("year")?,
            index,
            reader,
            writer: None,
        })
    }

    fn writer(&mut self) -> Result<&mut IndexWriter> {
        if self.writer.is_none() {
            self.writer = Some(self.index.writer(50_000_000)?);
        }
        Ok(self.writer.as_mut().unwrap())
    }

    pub fn delete_paper(&mut self, citekey: &str) -> Result<()> {
        let t = Term::from_field_text(self.f_citekey, citekey);
        self.writer()?.delete_term(t);
        Ok(())
    }

    pub fn add(&mut self, d: &DocIn) -> Result<()> {
        let mut doc: TantivyDocument = doc!(
            self.f_pid => d.pid,
            self.f_citekey => d.citekey,
            self.f_kind => d.kind,
            self.f_text => d.text,
            self.f_title => d.title,
            self.f_tags => d.tags,
        );
        if let Some(y) = d.year {
            doc.add_i64(self.f_year, y as i64);
        }
        self.writer()?.add_document(doc)?;
        Ok(())
    }

    pub fn commit(&mut self) -> Result<()> {
        if let Some(w) = self.writer.as_mut() {
            w.commit()?;
        }
        self.reader.reload()?;
        Ok(())
    }

    pub fn num_docs(&self) -> u64 {
        self.reader.searcher().num_docs()
    }

    /// Top-`n` `(pid, score)`. `allowed_keys` restricts to those citekeys.
    pub fn search(
        &self,
        query: &str,
        n: usize,
        allowed_keys: Option<&[String]>,
    ) -> Result<Vec<(String, f32)>> {
        let mut qp =
            QueryParser::for_index(&self.index, vec![self.f_text, self.f_title, self.f_tags]);
        qp.set_field_boost(self.f_title, 2.0);
        qp.set_field_boost(self.f_tags, 0.5);
        let (parsed, _errs) = qp.parse_query_lenient(query);
        let q: Box<dyn Query> = match allowed_keys {
            Some(keys) => {
                if keys.is_empty() {
                    return Ok(vec![]);
                }
                let terms = keys
                    .iter()
                    .map(|k| Term::from_field_text(self.f_citekey, k));
                Box::new(BooleanQuery::new(vec![
                    (Occur::Must, parsed),
                    (Occur::Must, Box::new(TermSetQuery::new(terms))),
                ]))
            }
            None => parsed,
        };
        let searcher = self.reader.searcher();
        let top = searcher.search(&q, &TopDocs::with_limit(n.max(1)).order_by_score())?;
        let mut out = Vec::with_capacity(top.len());
        for (score, addr) in top {
            let d: TantivyDocument = searcher.doc(addr)?;
            if let Some(OwnedValue::Str(pid)) = d.get_first(self.f_pid).map(OwnedValue::from) {
                out.push((pid, score));
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_search_delete_filter() {
        let mut b = Bm25::in_ram().unwrap();
        let add = |b: &mut Bm25, pid: &str, key: &str, text: &str, title: &str| {
            b.add(&DocIn {
                pid,
                citekey: key,
                kind: "pdf",
                text,
                title,
                tags: "topic/x",
                year: Some(2020),
            })
            .unwrap()
        };
        add(
            &mut b,
            "a:0",
            "a",
            "Rydberg atoms measure microwave electric fields",
            "Electrometry",
        );
        add(
            &mut b,
            "b:0",
            "b",
            "frequency comb generation with phase modulators",
            "Comb paper",
        );
        b.commit().unwrap();
        let r = b.search("rydberg electric", 5, None).unwrap();
        assert_eq!(r[0].0, "a:0");
        assert_eq!(b.search("comb", 5, None).unwrap()[0].0, "b:0");
        // title matches count
        assert_eq!(b.search("electrometry", 5, None).unwrap()[0].0, "a:0");
        assert!(
            b.search("rydberg", 5, Some(&["b".to_string()]))
                .unwrap()
                .is_empty()
        );
        b.delete_paper("a").unwrap();
        b.commit().unwrap();
        assert!(b.search("rydberg", 5, None).unwrap().is_empty());
        assert_eq!(b.num_docs(), 1);
    }
}
