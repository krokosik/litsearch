# litsearch Phase 1 spike findings

Host: a laptop with an RTX 3060 (16 threads). Dev shell: `flake.nix` (nixos-unstable; rustc 1.99.1).
Reproduce: `nix develop --command cargo run --release -p spike-pdf -- <pdf-dir> census|extract <keys>` and `-p spike-ort -- embed|ocr`.
The raw per-paper data came from a private library and is not published. Outputs in `spikes/out/` are gitignored.

## nixpkgs attributes that worked
- `pkgs.onnxruntime` (1.27.1 in this nixpkgs; `libonnxruntime.so` -> `ORT_DYLIB_PATH`). Works with `ort =2.0.0-rc.13`.
  This pkgs is non-CUDA by default: `cudaSupport` defaults to true only when `config.cudaSupport` is set, so embedding ran on CPU.
- `pkgs.pdfium` (8110; `pdfium-binaries` is a deprecated alias for it; `lib/libpdfium.so` -> `PDFIUM_LIB_PATH`).
- OCR needs rustc >= 1.95 (oar-ocr MSRV); nixpkgs rustc 1.99 is fine.

## Q1 Extraction quality (10 PDFs, 225-corpus run on same code)
Ten PDFs from a private physics library: a 71-page review, several two-column journal papers, math-heavy papers,
an old (1990s) letter and a scanned 1950s paper.

| | pdf-inspector 1.27.2 | pdf_oxide 0.3.78 |
|---|---|---|
| Speed (release, ms/page) | 3.7-12 typical (one outlier 35-42 on 6-7 page docs, startup cost); the 71-page review = 266 ms | 5.7-14 typical; 71-page review 407 ms |
| Ligatures | decoded to plain letters (0 ligature glyphs) | leaves U+FB01 etc. in output (590 in the 71-page review); need NFKC |
| Super/subscripts | kept inline (`⁸⁵Rb`, `<sub>3/2</sub>`) | split onto stray lines (`1 2 3 2` debris) |
| Headers/footers | kept, inline at page start/mid-flow (both) | kept as separate paragraph |
| Hyphenation | not rejoined (`Doppler- broadened`) | not rejoined (`impos-sible`, `polar-izer`) |
| Equations | mangled; matrix-heavy page became a bogus 9-column table | flat inline text, no structure but readable |
| Tables | detects (`\|` rows; 148 rows in mamisnew); sometimes false-positive | none emitted |
| Figure text | interleaved into one run | interleaved in lines |
| Scanned/invisible-layer pages | returns empty, flags `needs_ocr` | returns the publisher OCR layer, garbage (`:3escription o1 States in :Density 'V.:atrix`) with no flag |

Reading order, two-column (a two-column PRApplied paper, p2): both read left column then right column correctly; the running
header lands mid-flow in both.
- inspector: `...perpendicular to\n\n## <u>PHYS. REV. APPLIED 5, 034003 (2016)</u>\n\nthe propagation direction...`
- oxide: `...5S¹ ²ðF ¼ 3Þ 5P3 2 transition ...\n\n3 2 laser results in ... 5S 5P Rydberg double-resonance\n\n1 2 3 2 condition is met`
  (subscripts shredded into separate paragraphs).

Recommendation: **pdf-inspector**. Cleaner prose, ligatures decoded, scripts preserved, explicit per-page `needs_ocr`
and `ocr_reason`, and it is the only one wired to OCR fusion. Post-process ourselves: dehyphenate `[a-z]-\s+[a-z]`
(careful with real compounds), strip running headers/footers (repeat detection across pages), and treat
table output with suspicion on math pages.
Page provenance: **reliable**. `extract_pages_markdown_mem` returns one `PageMarkdown` per page, `page` 0-indexed
(`pages_needing_ocr` / `ocr_reasons_by_page` / `pages_with_*` are 1-indexed: easy off-by-one). Page counts matched
`classify_pdf_mem` for all 225. Equations are not recoverable as LaTeX in either tool, so math-heavy search leans on
the abstract/notes.

## Q2 OCR need (all 225 PDFs, 2804 pages)
`classify_pdf_mem` alone under-reports (it returns nothing for partially bad docs). Use
`extract_pages_markdown_mem` (`needs_ocr`, `ocr_reasons_by_page`). Result: **28 docs / 510 pages (18%) flagged**.
- `scanned` (no text at all): 9 docs / 292 p (one in Polish).
- `invisible_text_layer` (image + junk OCR layer): 8 docs / 145 p.
- Partial pages: 11 docs / 73 p (single scanned, garbled or `vector_text` pages; one doc had 53 of 107 pages flagged).
  Some partial pages carry no reason string.
Reasons seen: `scanned`, `invisible_text_layer`, `suspected_garbled_text`, `vector_text`.

OCR works: `ocr` feature, PDFium + ORT from nixpkgs, PP-OCRv6 Small models auto-downloaded on first call. Zero config beyond the two env vars.
Speed on CPU: ~2.4 s/page (2 pages in 4.7-5.0 s incl. model load).
- Polish scan, 2 pages: excellent, diacritics intact (`WSTRONĘ OPATRZNOŚCI`, `epistemicznej dezorientacji`);
  glitches: `filozofi` for `filozofii`, rejoined hyphen splits as `po- szerzonemu`.
- Math paper, 1957 scan, 2 pages: very good prose; inline math as Unicode (`ψ=∑n cnun`, `ρnn′=∑i p(i)...`);
  errors: `〈Q〉` read as `<Q>`, some `Q’n` / `(3.2)` slips. Usable for search, not for quoting numbers/equations.
- `hosted_recommended` was empty for both. Auto mode only OCRs flagged pages.

## Q3 `ort` compatibility
- `fastembed 7.8.0` (also 7.1.6 to 7.7.1) pins `ort =2.0.0-rc.15`; pdf-inspector 1.27.2 pins `=2.0.0-rc.13`.
  Cargo refuses to resolve: "all possible versions conflict".
- **(a) works: `fastembed = "=7.0.0"`** pins `ort =2.0.0-rc.13`. `cargo tree -i ort` = single `ort v2.0.0-rc.13`
  (fastembed 7.0.0, oar-ocr-core 0.9.2, pdf-inspector). Features `ort-load-dynamic` + `hf-hub-rustls-tls` exist there.
  Both compile and run in ONE binary (`spike-ort`). 7.0.0 has dense `EmbeddingModel::BGEM3` (fp32, 1024d) and
  `RerankerModel::BGERerankerV2M3`.
  Not tried (b): `[patch]` cannot make two `=` pins agree without forking; (c) separate OCR helper binary is the fallback if
  fastembed 7.0.0 later becomes a problem, but is not needed now.
- Bonus: bge-m3 on CPU via nixpkgs ORT 1.27.1: load 21.7 s (cached, 2.2 GB under `$FASTEMBED_CACHE_DIR`),
  3 sentences in 305 ms, dim 1024; cos(EN,PL translation)=0.85, cos(EN, matrix text)=0.29.
- Caveat: nixpkgs `onnxruntime` here is CPU-only. The GPU host needs the CUDA variant (`onnxruntime.override { cudaSupport = true; }`
  via `cudaPkgs`) and the CUDA EP registered in fastembed (7.0.0 has `with_execution_providers`); untested on this host.

## Decisions
1. Use pdf-inspector, with own dehyphenation, header/footer stripping and NFKC; page provenance is trustworthy.
2. OCR is required for ~28 docs / 18% of pages; enable `ocr` on the server, route by `needs_ocr`, not `classify_pdf_mem`.
3. Pin `fastembed =7.0.0` + `pdf-inspector 1.27.2 (ocr)`; revisit when either bumps `ort`. Fallback (c) stays documented.
