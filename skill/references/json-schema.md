# JSON output reference

Output is JSON when stdout is not a terminal, or with `--json`. `lit status` and `lit convert`
always print JSON. Field names below come from `src/api.rs`, `src/mdcache.rs` and
`src/pdf.rs`. Optional fields are `null`, not omitted, unless noted.

## `lit get <key>`

| field | type |
|---|---|
| `citekey`, `title` | string |
| `authors` | string[] |
| `year` | int or null |
| `venue`, `doi` | string or null |
| `abstract` | string or null (the JSON key is `abstract`) |
| `tags` | string[] |
| `status` | string (e.g. `read`) |
| `notes`, `key_points` | string |
| `annotations` | array of annotation objects (fields as in `vault::Annotation`) |
| `has_pdf` | bool |
| `pages` | int or null (PDF page count) |
| `ocr_pages` | int[] or null |
| `note_path`, `wikilink` | string |

## `lit read <key> [--pages SPEC] [--max-chars N]`

Read from `.litsearch/md/<key>.md`. `SPEC` is `3`, `2-5`, `2,4-6` or `7-`. With `--json` the
object is:

| field | type | notes |
|---|---|---|
| `citekey` | string | |
| `pages_total` | int | pages in the document |
| `pages_returned` | string | range actually included, e.g. `"2-3"` |
| `truncated` | bool | output hit `--max-chars` |
| `next_pages` | string or null | `--pages` value to continue with, when truncated |
| `ocr_pages` | int[] | pages of the document that were OCR'd |
| `text` | string | page-marked Markdown (`<!-- page N -->`) |

Without `--json` on a terminal, only `text` goes to stdout and the truncation note to stderr.

## `lit pdf`

Summary printed to stdout (JSON) or as a line of text, with the Markdown going to the cache
file (or to stdout with `--stdout`, in which case the summary goes to stderr):

| field | type | notes |
|---|---|---|
| `out` | string or null | file written; null when printed only |
| `cached` | bool | true when a cache hit was used |
| `pages` | int | page count |
| `ocr_pages` | int[] | pages that were OCR'd |
| `ocr_pending` | int[] | pages that still need OCR (OCR off, no OCR in the build, or OCR failed) |
| `warnings` | string[] | includes an `ocr_pending` warning |
| `norm` | object | normalisation counts; absent for cache hits |

`--stdout` (or `--raw` without `--out`) prints the Markdown and sends the summary to stderr
as one JSON line, with `out` null. `--pages` slices only what is printed; the cache file
always holds the whole document.

`lit pdf info <path-or-url>`:

| field | type |
|---|---|
| `pages`, `text_pages`, `chars` | int |
| `kind` | string (pdf-inspector classification) |
| `pages_needing_ocr` | int[] |
| `ocr_reasons` | array of `[page, [reason, ...]]` |
| `title` | string or null |
| `ocr_available` | bool (this binary can OCR, locally on the CPU) |

## `lit render <key|path> --pages N[,M-K] [--dpi 150] [--max-px 2000] [--out DIR]`

Writes `p<N>.png` for each page into `--out`, default `~/.cache/lit/render/<key-or-sha>/`; never
into the vault. JSON: `{"pages":[{"page":N,"path":"..."}]}`; on a terminal, one path per line.
Pages outside the document give an error (`no pages in ...`); an unknown key gives `not_found`.

## `lit cite <key>`

`--format bibtex` (default) prints the raw BibTeX entry. `--format wikilink` prints
`[[@key]]`. `--format json` prints `{key, entry_type, fields}`, where `fields` maps BibTeX
field names (`author`, `title`, `year`, `doi`, ...) to strings.

## `lit status [--deep]`

Always JSON. Reads no PDF unless `--deep` (then every PDF is hashed).

| field | type | notes |
|---|---|---|
| `vault`, `md_dir` | string | absolute paths; `md_dir` is `<vault>/.litsearch/md` |
| `ocr_available` | bool | |
| `convert_available` | bool | false in the client build (non-library hosts); `note` then says conversion runs on the library host |
| `notes` | int | paper notes in `ZETA/PAPERS` |
| `with_pdf` | int | notes whose PDF resolves |
| `md_files` | int | Markdown files in `md_dir` |
| `ocr_pages` | int | OCR'd pages over all files |
| `ocr_pending_pages` | int | flagged pages still on native text, over all files |
| `missing_md` | string[] | citekeys with a PDF and no Markdown |
| `stale_md` | `{citekey, reason}`[] | `reason`: `extractor` (older version), `ocr_pending` (retry OCR), `pdf_changed` |
| `unverified_md` | int | files from an older version without a PDF stamp; `convert` or `--deep` settles them |
| `orphan_md` | string[] | Markdown files whose paper note is gone |
| `deep` | bool | |

## `lit convert [--papers a,b] [--full] [--ocr auto|off|force] [--settle-secs N] [--follow]`

Library host only. `--follow` re-scans until nothing changes and deferred PDFs have settled. Writes `.litsearch/md/<key>.md` (creating the directory) and prints a JSON summary on stdout;
progress lines go to stderr. `--full` converts again even when current; `--ocr force` OCRs
every page and implies `--full`. An unchanged PDF is skipped by mtime and size, without
hashing. Exit 1 when any paper failed (the summary is still printed).

| field | type | notes |
|---|---|---|
| `scanned` | int | notes considered |
| `no_pdf` | int | notes without a PDF |
| `md_written` | int | converted this run |
| `md_current` | int | skipped, already current |
| `deferred` | string[] | citekeys whose PDF changed less than `--settle-secs` (default 30) ago; a later run converts them |
| `ocr_pages` | int | pages OCR'd in files written this run |
| `md_dir` | string | |
| `warnings` | string[] | e.g. flagged pages left without OCR |
| `errors` | string[] | `"<key>: <message>"`, including `no paper note` for an unknown key |
| `elapsed_s` | float | |

## Errors

Errors print to stdout as JSON, and a short message goes to stderr when not piped. The exit
code is 1.

| `error` | fields | meaning and action |
|---|---|---|
| `md_missing` | `citekey`, `hint` | No Markdown for the paper. Run `lit convert --papers <key>` on the library host; elsewhere the hint says conversion runs automatically on the library host. |
| `not_found` | `message` | `lit get`: no note for the key. Check the key with `rg -l`. |
| `error` | `message` | Anything else: bad page spec (`no pages in `99` (document has 3)`), unknown `--format`, `cite` key missing from `refs.bib`, unreadable PDF path, no vault configured. |

`lit convert` prints its own summary (with `errors`) instead of an error object.
