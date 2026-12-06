//! Spike: runs fastembed (bge-m3) and pdf-inspector OCR in one binary that shares a single `ort`.
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("embed") => {
            let t = Instant::now();
            let mut m = fastembed::TextEmbedding::try_new(
                fastembed::InitOptions::new(fastembed::EmbeddingModel::BGEM3)
                    .with_show_download_progress(true),
            )
            .expect("load bge-m3");
            println!("load: {:.1}s", t.elapsed().as_secs_f64());
            let docs = vec![
                "Rydberg atoms are sensitive electrometers for microwave fields.",
                "Atomy Rydberga służą jako czułe czujniki pola elektrycznego mikrofal.",
                "The cosquare A^{-*}A of a nonsingular unitoid is similar to a diagonal matrix.",
            ];
            let t = Instant::now();
            let e = m.embed(docs, None).expect("embed");
            println!(
                "embed 3 sentences: {:.0} ms, n={}, dim={}",
                t.elapsed().as_secs_f64() * 1000.0,
                e.len(),
                e[0].len()
            );
            let cos = |a: &[f32], b: &[f32]| {
                let d: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
                let na: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
                let nb: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
                d / (na * nb)
            };
            println!(
                "cos(en,pl)={:.3} cos(en,math)={:.3}",
                cos(&e[0], &e[1]),
                cos(&e[0], &e[2])
            );
        }
        Some("ocr") => {
            // ocr <pdf> [pages comma-separated, 1-indexed] [auto|force]
            use pdf_inspector::vision::{process_pdf_with_ocr, OcrPdfOptions};
            let path = &args[2];
            let mut opts = if args.get(4).map(String::as_str) == Some("force") {
                OcrPdfOptions::new().mode(pdf_inspector::vision::OcrMode::Force)
            } else {
                OcrPdfOptions::auto()
            };
            if let Some(p) = args.get(3).filter(|s| *s != "all") {
                opts = opts.page_numbers(p.split(',').map(|x| x.parse::<u32>().unwrap()));
            }
            let t = Instant::now();
            match process_pdf_with_ocr(path, opts) {
                Ok(r) => {
                    eprintln!(
                        "total {:.1}s; routed_to_ocr={:?}; hosted_recommended={:?}",
                        t.elapsed().as_secs_f64(),
                        r.pages_routed_to_ocr,
                        r.pages_recommending_hosted
                    );
                    println!("{}", r.markdown);
                }
                Err(e) => eprintln!("OCR ERROR: {e:#?}"),
            }
        }
        _ => eprintln!("usage: spike-ort embed | ocr <pdf> [pages|all] [auto|force]"),
    }
}
