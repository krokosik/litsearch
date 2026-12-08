# PDF workflow

Use this for any PDF: downloads, attachments, datasheets, theses. For a paper in the library,
use `lit read <key>` (and, on the library host, `lit convert --papers <key>` if its Markdown is missing) instead. Creating, editing, merging, splitting or form-filling
PDFs is out of scope; use the pdf skill for that.

## Steps

1. **Triage.** Check size and kind before converting:
   ```sh
   lit pdf info ~/Downloads/datasheet.pdf
   ```
   It prints (JSON with `--json` or when piped) `pages`, `kind`, `text_pages`, `chars`,
   `pages_needing_ocr`, `ocr_reasons`, `ocr_available` and `title` (null if absent). The path
   can also be a URL. `ocr_available` is true when this build can OCR (it runs locally on the
   CPU).
2. **Convert once.** Convert with `lit pdf`, then work from the Markdown, not the binary:
   ```sh
   lit pdf ~/Downloads/datasheet.pdf
   ```
   The full Markdown goes to `~/.cache/lit/pdf/<sha256>.md`, so repeated reads are free. The
   summary (JSON when piped, else one text line) gives `out` (the file), `cached`, `pages`,
   `ocr_pages`, `ocr_pending`, `warnings` and `norm`. Use `--out file.md` for a chosen path,
   `--ocr off` to skip OCR, `--ocr force` to OCR every page, and `--raw` to skip
   normalisation (dehyphenation, header stripping; prints to stdout instead of writing).
3. **Navigate.** Each page starts with a `<!-- page N -->` marker. Grep for terms and jump
   to the matching page:
   ```sh
   grep -n -i "supply voltage" ~/.cache/lit/pdf/<sha>.md
   grep -n "^#" ~/.cache/lit/pdf/<sha>.md   # outline
   ```
   Read the outline, the abstract and the conclusion first. Then read the pages the question
   needs.
4. **Read long documents in windows.** Use `lit pdf <path> --pages 3-5 --stdout`, which prints
   only those pages (the summary then goes to stderr). Without `--stdout`, `--pages` does not
   print anything; read the cache file with a line range instead. Keep short notes as you go,
   each with its page number. Never paste the whole document into the context.
5. **Quote with pages.** Give the page for every quoted value or claim, for example "p. 12".
   OCR'd pages carry a marker like `<!-- page 7 (ocr, conf 0.93) -->`. Treat OCR text with
   caution: check numbers, units and equations against the page image before relying on
   them, and say when you have not. The `conf` value is the OCR engine's confidence; a low
   value is a reason to check the page.
6. **Figures and tables.** Report the caption and the page number. Text extraction does not
   reliably recover figure content or table alignment, so say when a value from a table is
   uncertain.
7. **Hand-off.** If the PDF belongs in the user's library, tell the user to add it with
   BibLib's "Literature: New paper" command, using its DOI. Never write into
   `ZETA/PAPERS` directly.

## Worked examples

**Find a value in a datasheet**
```sh
lit pdf info ~/Downloads/adc-datasheet.pdf          # 48 pages, 0 need OCR
lit pdf ~/Downloads/adc-datasheet.pdf               # writes the cache file
grep -n -i "sampling rate" ~/.cache/lit/pdf/<sha>.md
lit pdf ~/Downloads/adc-datasheet.pdf --pages 22-23 --stdout   # read the matching pages
```
Then answer: "The maximum sampling rate is 1 GS/s (p. 22, Table 6)." If the table text is
garbled, say that and quote only what is legible.

**Read a scanned thesis chapter**
```sh
lit pdf info ~/Downloads/thesis.pdf                 # 2 of 180 pages need OCR
lit pdf ~/Downloads/thesis.pdf
```
If the summary's `ocr_pending` is not empty, those pages were not OCR'd (`--ocr off`, a build
without OCR, or an OCR failure; see `warnings`). Say that the listed pages still have only
their native text, and rerun with OCR on. For OCR'd pages, check the numbers against the
image. The first OCR run downloads the models, then runs a few seconds per page on the CPU.

**Summarise a long paper without the library**
```sh
lit pdf info ~/Downloads/review.pdf                 # 71 pages
grep -n "^#" ~/.cache/lit/pdf/<sha>.md              # outline, with page markers nearby
lit pdf ~/Downloads/review.pdf --pages 1-2 --stdout   # abstract and introduction
lit pdf ~/Downloads/review.pdf --pages 68-71 --stdout # conclusion
```
Read the middle sections in 3-page windows that match the outline. Keep notes with page
numbers, then write the summary from the notes.
