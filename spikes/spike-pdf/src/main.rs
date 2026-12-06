//! Phase 1 spike: compares pdf-inspector and pdf_oxide extraction quality, and runs an OCR classification census.
use std::{fs, panic, path::PathBuf, time::Instant};

/// Directory holding `<key>/<key>.pdf` folders (first CLI argument).
static PDF_DIR: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn pdf_dir() -> &'static str {
    PDF_DIR.get().expect("pdf dir not set")
}

fn pdf_path(key: &str) -> PathBuf {
    PathBuf::from(format!("{}/{key}/{key}.pdf", pdf_dir()))
}

fn extract_inspector(key: &str, out: &str) {
    let bytes = fs::read(pdf_path(key)).unwrap();
    let t = Instant::now();
    match pdf_inspector::extract_pages_markdown_mem(&bytes, None) {
        Ok(r) => {
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            let n = r.pages.len();
            let mut s = String::new();
            for p in &r.pages {
                s.push_str(&format!("<!-- page {} -->\n{}\n\n", p.page + 1, p.markdown));
            }
            fs::write(format!("{out}/{key}.md"), &s).unwrap();
            println!("inspector\t{key}\tpages={n}\tms={ms:.0}\tms/page={:.1}\tchars={}\tocr_pages={:?}\tcols={:?}", ms / n as f64, s.len(), r.pages_needing_ocr, r.pages_with_columns.len());
        }
        Err(e) => println!("inspector\t{key}\tERROR {e}"),
    }
}

fn extract_oxide(key: &str, out: &str) {
    let path = pdf_path(key);
    let res = panic::catch_unwind(|| {
        let t = Instant::now();
        let doc = pdf_oxide::PdfDocument::open(&path)?;
        let n = doc.page_count()?;
        let opts = pdf_oxide::converters::ConversionOptions::default();
        let mut s = String::new();
        for i in 0..n {
            let md = doc
                .to_markdown(i, &opts)
                .unwrap_or_else(|e| format!("[ERROR: {e}]"));
            s.push_str(&format!("<!-- page {} -->\n{}\n\n", i + 1, md));
        }
        Ok::<_, pdf_oxide::error::Error>((s, n, t.elapsed().as_secs_f64() * 1000.0))
    });
    match res {
        Ok(Ok((s, n, ms))) => {
            fs::write(format!("{out}/{key}.md"), &s).unwrap();
            println!(
                "oxide\t{key}\tpages={n}\tms={ms:.0}\tms/page={:.1}\tchars={}",
                ms / n as f64,
                s.len()
            );
        }
        Ok(Err(e)) => println!("oxide\t{key}\tERROR {e}"),
        Err(_) => println!("oxide\t{key}\tPANIC"),
    }
}

/// Census over every PDF: classify_pdf_mem + extract_pages_markdown_mem reasons.
fn census() {
    let mut keys: Vec<String> = fs::read_dir(pdf_dir())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into())
        .collect();
    keys.sort();
    let (mut total, mut flagged_docs, mut flagged_pages, mut total_pages) = (0, 0, 0, 0u32);
    for k in keys {
        let p = pdf_path(&k);
        let Ok(bytes) = fs::read(&p) else { continue };
        total += 1;
        let cls = panic::catch_unwind(|| pdf_inspector::classify_pdf_mem(&bytes));
        let ext = panic::catch_unwind(|| pdf_inspector::extract_pages_markdown_mem(&bytes, None));
        match (cls, ext) {
            (Ok(Ok(c)), Ok(Ok(e))) => {
                total_pages += c.page_count;
                let reasons: Vec<String> = e
                    .ocr_reasons_by_page
                    .iter()
                    .map(|r| format!("p{}:{}", r.page, r.reasons.join("+")))
                    .collect();
                let empty = e
                    .pages
                    .iter()
                    .filter(|p| p.markdown.trim().len() < 20)
                    .count();
                if !c.pages_needing_ocr.is_empty() || !e.pages_needing_ocr.is_empty() {
                    flagged_docs += 1;
                    flagged_pages += e.pages_needing_ocr.len();
                }
                println!("{k}\t{:?}\tpages={}\tclassify_ocr={}\textract_ocr={}\tempty_pages={empty}\treasons=[{}]", c.pdf_type, c.page_count, c.pages_needing_ocr.len(), e.pages_needing_ocr.len(), reasons.join(","));
            }
            (c, e) => println!(
                "{k}\tFAIL classify_ok={} extract_ok={}",
                matches!(c, Ok(Ok(_))),
                matches!(e, Ok(Ok(_)))
            ),
        }
    }
    println!("SUMMARY total={total} total_pages={total_pages} flagged_docs={flagged_docs} flagged_pages={flagged_pages}");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (Some(dir), Some(cmd)) = (args.get(1), args.get(2)) else {
        eprintln!("usage: spike-pdf <pdf-dir> census | extract <key>...");
        return;
    };
    PDF_DIR.set(dir.clone()).unwrap();
    match Some(cmd.as_str()) {
        Some("census") => census(),
        Some("extract") => {
            let (insp, oxide) = ("spikes/out/pdf-inspector", "spikes/out/pdf_oxide");
            fs::create_dir_all(insp).unwrap();
            fs::create_dir_all(oxide).unwrap();
            for k in &args[3..] {
                extract_inspector(k, insp);
                extract_oxide(k, oxide);
            }
        }
        _ => eprintln!("usage: spike-pdf <pdf-dir> census | extract <key>..."),
    }
}
