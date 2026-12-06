# JSON output reference

Output is JSON when stdout is not a terminal, or with `--json`. `lit status` and `lit index`
always print JSON. Field names below come from `src/api.rs`, `src/mdcache.rs` and
`src/pdf.rs`. Optional fields are `null`, not omitted, unless noted.

## `lit search` and `lit similar`: array of hits

Each element is a `Hit`:

| field | type | notes |
|---|---|---|
| `citekey` | string | short key, e.g. `smith2021` |
| `title` | string | |
| `authors` | string[] | |
| `year` | int or null | |
| `score` | float | RRF-merged score; higher is better |
| `source` | string | `pdf`, `ocr`, `abstract` or `notes` |
| `pages` | string or null | `"3"` or `"3-4"`; null for abstract/notes hits |
| `passage` | string | matched text |
| `note_path` | string | vault-relative, e.g. `ZETA/PAPERS/@smith2021.md` |
| `wikilink` | string | `[[@smith2021]]` |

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
| `ocr_pending` | int[] | pages that still need OCR (server unreachable or OCR off) |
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
| `ocr_available` | bool (this binary can OCR in-process) |

## `lit cite <key>`

`--format bibtex` (default) prints the raw BibTeX entry. `--format wikilink` prints
`[[@key]]`. `--format json` prints `{key, entry_type, fields}`, where `fields` maps BibTeX
field names (`author`, `title`, `year`, `doi`, ...) to strings.

## `lit status`

`StatusResponse`: `server_version`, `api_version`, `vault`, `state_dir`, `model`, `device`,
`ocr_available`, `notes`, `md_files`, `papers_indexed`, `passages`, `ocr_pages` (int, a count),
`stale_md` (string[] of citekeys), `last_index` (string or null), `vector_rows`,
`vector_tombstones`, `vector_file_bytes`, `generation`, `watcher` (bool), and `indexer`
(`running`, `pending`, `job`, `recent`; each job has `id`, `state` (`queued`, `running`, `done`,
`failed`, `cancelled`), `sources`, `full`,
`papers`, `queued_at`, `started_at`, `finished_at`, `summary`, `error`).

## `lit index`

Without `--wait`: `{"job_id": int, "coalesced": bool}`. `coalesced` is true when the request
merged into a job already queued. With `--wait`, it prints the finished job object (`state`
is `done`, `failed` or `cancelled`) and exits 1 when the job failed. `summary` has `scanned`,
`added`, `updated`, `unchanged`, `removed`, `md_written`, `md_reused`, `passages_added`,
`ocr_pages`, `warnings`, `errors` and `elapsed_s`.

## Errors

Errors print to stdout as JSON, and a short message goes to stderr when not piped.

| `error` | exit | fields | meaning and action |
|---|---|---|---|
| `server_unreachable` | 3 | `server` (URL or null), `detail`, `hint` | Server is down or no `LIT_SERVER` is set. Use only `read`, `get`, `cite` and `pdf` (text). |
| `md_missing` | 1 | `citekey`, `hint` | No cached Markdown. Run `lit index --papers <key>`. |
| `not_found` | 1 | `message` | `lit get`: no note for the key. Check the key with `lit search`. |
| `<code>` from the server | 1 | `status`, `message` | Server returned an error. `error` holds the server's code, e.g. `bad_request` (400, empty query), `not_indexed` (404, `similar` on an unindexed key), `rerank_unavailable` (501). |
| `http_error` | 1 | `status`, `message` | Server error without the JSON body. |
| `error` | 1 | `message` | Anything else: bad page spec (`no pages in `99` (document has 3)`), unknown `--format`, `cite` key missing from `refs.bib`, unreadable PDF path. |
