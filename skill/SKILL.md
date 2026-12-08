---
name: litsearch
description: Find and read papers in the user's literature library (BibLib notes and PDFs in the Obsidian vault) with `rg` over the notes and the converted Markdown, then `lit get`, `lit read` and `lit cite`; answer "what does the literature say about X"; read, understand or extract text from ANY PDF with `lit pdf`. Use for finding papers, reading or quoting a paper, checking what a paper says on a page, or converting a PDF to text. For creating, editing, merging, splitting or form-filling PDFs, use the separate pdf skill instead.
---

# litsearch (`lit`)

The library is BibLib in the user's Obsidian vault: one note per paper at
`ZETA/PAPERS/@<citekey>.md`, the PDFs at `SYSTEM/BIBLIB/<citekey>/<citekey>.pdf`, the short
citekeys in `SYSTEM/BIBLIB/refs.bib`, and the full text of each PDF as Markdown at
`.litsearch/md/<citekey>.md`. There is no search engine and no server: you search with `rg`,
then read with `lit`. Everything is local and offline.

All paths below are vault-relative. The vault is `~/docs/vault` by default, or the one that is
configured; `lit status` prints it as `vault`. Run the commands from the vault root
(`cd ~/docs/vault`), or prefix the paths.

`lit` prints JSON when stdout is piped; add `--json` to force it.

## 1. Find candidate papers in the notes

A note has frontmatter (`id`, `title`, `author`, `year`, `tags` including `topic/...`,
`reading-status`, `abstract`) and the user's `## Notes` and `## Key points`. Search them first:

```sh
rg -i 'electrometry' ZETA/PAPERS/            # matching lines, with file names
rg -l -i 'rydberg' ZETA/PAPERS/              # just the candidate files (@key.md)
rg -l -i 'rydberg' ZETA/PAPERS/ | sort       # citekey = file name without `@` and `.md`
rg -i '^tags:|topic/' -A3 ZETA/PAPERS/@smith2021.md
rg -l 'reading-status: "?read"?' ZETA/PAPERS/   # filter by status, year, or tag
rg -l '^year: "?20(2[0-4])"?' ZETA/PAPERS/
```

Combine filters by intersecting file lists, for example
`comm -12 <(rg -l -i 'rydberg' ZETA/PAPERS/ | sort) <(rg -l 'topic/thz' ZETA/PAPERS/ | sort)`
(in fish: `comm -12 (rg -l ... | sort | psub) (rg -l ... | sort | psub)`).

## 2. Search the full text

```sh
rg -n -i 'brillouin' .litsearch/md/                 # all papers, with line numbers
rg -n -i -C3 'linewidth' .litsearch/md/doe1999combloop.md   # context around hits
rg -c -i 'rydberg' .litsearch/md/ | sort -t: -k2 -nr | head   # which papers mention it most
```

Each page starts with a marker `<!-- page N -->`; OCR'd pages say `<!-- page N (ocr, conf 0.93) -->`.
Treat OCR text with caution and check numbers and equations on the page.

**Find the page of a hit.** The page is the nearest marker above the hit. Two robust ways:

```sh
# 1. Print markers and hits together, in file order; read the marker just above each hit.
rg -n -i -e '^<!-- page ' -e 'brillouin' .litsearch/md/doe1999combloop.md

# 2. One line per hit with its page, over all papers.
awk -v pat='brillouin' '
  FNR == 1 { pg = "?" }
  /^<!-- page [0-9]+/ { pg = $3 }
  tolower($0) ~ tolower(pat) { print FILENAME ": p." pg ": " $0 }
' .litsearch/md/*.md
```

Use `-U` for a phrase that may break across a line: `rg -U -i 'comb\s+generator' .litsearch/md/`.

There is no semantic search, so try several variants before concluding that a topic is absent:

- Synonyms and related terms: `'linewidth|line width|spectral width'`, `'comb|frequency comb|optical comb'`.
- Word forms and spelling: `'electro-?optic'`, `'modulat(e|ion|or)'`, `'behaviou?r'`.
- Acronyms and their expansions: `'EIT|electromagnetically induced transparency'`.
- Symbols: the text is Unicode, equations are often mangled, and LaTeX is rare. Search both
  forms: `'alpha|α'`, `'\\mathrm\{Hz\}|Hz'`, `'10\^\{?-?9\}?|10⁻⁹'`. Ligatures are already plain
  letters; hyphenated line breaks are mostly rejoined, so also try `'Doppler.{0,2}broad'`.
- Start broad (one stem such as `'brillouin'`), then narrow with a second `rg` on the result.

Hidden directories are skipped by `rg` unless you name them, as above. If a search misses
files you expect, add `--no-ignore`.

## 3. Read and cite

```sh
lit get doe1999combloop                  # metadata, abstract, tags, status, notes, key points,
                                         #   annotations, has_pdf, pages, ocr_pages
lit read doe1999combloop --pages 2-3     # also 3, 2,4-6 and 7- (to the end)
lit cite doe1999combloop                 # BibTeX; --format wikilink | json
```

Read 2 to 5 pages around a hit, never the whole paper. `--max-chars` (default 20000) caps the
output; when it truncates, stderr says `[truncated after page N; continue with --pages X]`
(with `--json`: `truncated` and `next_pages`). Quote only text that `lit read` returned, and
give its page.

- In vault notes, link with a wikilink: `[[@smith2021]]`.
- In prose, give the short key and page: `smith2021, p. 4`.

## 4. Missing or stale Markdown

`lit read` fails with `{"error":"md_missing"}` when a paper has no Markdown yet.

`lit convert` exists only on the library host, lindbladian, where a systemd path unit converts
new and changed PDFs automatically. On any other host there is no `lit convert` (check
`convert_available` in `lit status`): tell the user the Markdown will appear after the next
conversion on lindbladian and syncs here; do not try to convert. On lindbladian, convert on demand:

```sh
lit convert --papers smith2021            # comma-separated keys; no flag = every paper with a PDF
lit status                                # overview (every host)
```

`lit status` prints the vault and Markdown paths, papers with a PDF whose Markdown is missing
(`missing_md`) or stale (`stale_md`, with a reason), the number of OCR'd pages and pages still
waiting for OCR (`ocr_pending_pages`). It does not hash PDFs; `--deep` does. A paper that is
missing from `rg` results because it has no Markdown can be fixed the same way. `lit convert`
skips PDFs that have not changed, so re-running it is cheap, and OCR of scanned pages runs
locally on the CPU (a few seconds per page). Do not run a bare `lit convert` over a large
library without telling the user; use `--papers`. PDFs modified in the last 30 s are reported
as `deferred` (maybe still being written); run again later.

## Figures and equations

The Markdown holds captions, not figures. To inspect a figure, or an equation that OCR garbled:

```sh
rg -n -i 'Fig(ure)?\.? *3' .litsearch/md/smith2021.md   # the page is the nearest <!-- page N --> above
lit render smith2021 --pages 5                            # prints the PNG path (cache, not the vault)
```

Then open the PNG with your image-reading tool. `lit render` takes a key or any PDF path, `--dpi`
(default 150) and `--max-px` (default 2000).

## Any other PDF

For a PDF that is not in the library, or any PDF you need to read or extract from, follow
`references/pdf-workflow.md` (`lit pdf info`, `lit pdf`). Field names for every output are in
`references/json-schema.md`. To create, edit, merge, split or fill PDFs, use the pdf skill.
