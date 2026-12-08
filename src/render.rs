//! `lit render`: PDF pages to PNG, so an agent can look at a figure or an equation.
//! Needs the `ocr` feature (PDFium, found through `PDFIUM_LIB_PATH` like for OCR).
//! Images go to the cache dir (`~/.cache/lit/render/<key-or-sha>/p<N>.png`), never the vault.

use anyhow::{Context, Result, anyhow, bail};
use pdf_inspector::vision::{PdfiumRenderer, RenderOptions, RenderPixelFormat};
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use crate::{mdcache, pdf};

/// Longest edge of a rendered page, in pixels, unless `--max-px` says otherwise.
pub const DEFAULT_MAX_PX: u32 = 2000;
pub const DEFAULT_DPI: f32 = 150.0;

pub struct Options<'a> {
    /// Page spec as for `lit read --pages`, e.g. `3` or `2,5-6`.
    pub pages: &'a str,
    pub dpi: f32,
    pub max_px: u32,
    pub out_dir: &'a Path,
}

/// Render the selected pages; returns `(page, png path)` in page order. The DPI is lowered
/// for a page whose long edge would exceed `max_px`.
pub fn render(bytes: &[u8], o: &Options) -> Result<Vec<(u32, PathBuf)>> {
    if !(o.dpi.is_finite() && o.dpi >= 10.0 && o.dpi <= 1200.0) {
        bail!("--dpi must be between 10 and 1200");
    }
    let total = pdf::info(bytes)?.pages as u32;
    let pages = mdcache::parse_page_spec(o.pages, total)?;
    let renderer = PdfiumRenderer::load().map_err(|e| anyhow!("{e}"))?;
    std::fs::create_dir_all(o.out_dir)
        .with_context(|| format!("create {}", o.out_dir.display()))?;
    let mut out = vec![];
    for page in pages {
        let at = |dpi: f32| -> Result<_> {
            let opts = RenderOptions::new()
                .dpi(dpi)
                .pixel_format(RenderPixelFormat::Rgb8);
            let mut r = renderer
                .render_pages(bytes, &[page], None, &opts)
                .map_err(|e| anyhow!("render page {page}: {e}"))?;
            r.pop()
                .ok_or_else(|| anyhow!("render page {page}: no image"))
        };
        let mut img = at(o.dpi)?;
        let long = img.width().max(img.height());
        if long > o.max_px {
            img = at(o.dpi * o.max_px as f32 / long as f32)?;
        }
        let path = o.out_dir.join(format!("p{page}.png"));
        write_png(&path, img.width(), img.height(), img.stride(), img.pixels())?;
        out.push((page, path));
    }
    Ok(out)
}

fn write_png(path: &Path, w: u32, h: u32, stride: usize, pixels: &[u8]) -> Result<()> {
    let row = w as usize * 3;
    let mut data = Vec::with_capacity(row * h as usize);
    for r in pixels.chunks_exact(stride) {
        data.extend_from_slice(&r[..row]);
    }
    let f = std::fs::File::create(path).with_context(|| format!("write {}", path.display()))?;
    let mut enc = png::Encoder::new(BufWriter::new(f), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&data)?;
    Ok(())
}
