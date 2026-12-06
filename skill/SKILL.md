---
name: litsearch
description: Search, find and read papers in the user's literature library (BibLib notes and PDFs in the Obsidian vault), answer "what does the literature say about X", and read, understand or extract text from ANY PDF, using the `lit` CLI. Use for finding papers, reading or quoting a paper, checking what a paper says on a page, or converting a PDF to text. For creating, editing, merging, splitting or form-filling PDFs, use the separate pdf skill instead.
---

# litsearch (`lit`)

`lit` searches and reads the user's paper library. The library is BibLib: one note per
paper at `ZETA/PAPERS/@key.md` in the Obsidian vault, the PDFs at
`SYSTEM/BIBLIB/<key>/<key>.pdf`, and `refs.bib` with the short citekeys. Run `lit` from a
shell. Its JSON output is the default when stdout is piped; add `--json` to force it.

## Library workflow

1. **Search.** Use hybrid mode by default. Add `--rerank` for precise questions.
   ```sh
   lit search "Rydberg atom electrometry sensitivity" --limit 8
   lit search "Rydberg" --mode keyword --per-paper 1   # hybrid (default) | semantic | keyword
   lit search "electro-optic comb" --topic rydberg-atoms --year-from 2020 --rerank
   lit search "frequency comb" --project rydar --status read --has-pdf true
   ```
   Hits carry `citekey`, `title`, `authors`, `year`, `score`, `source` (pdf | ocr | abstract
   | notes), `pages` (`"3"` or `"3-4"`, `null` for abstract/notes hits), `passage`,
   `note_path` and `wikilink`.
2. **Get the paper.** `lit get <key>` returns metadata, abstract, tags, status, notes, key
   points, annotations, `has_pdf`, `pages`, and `ocr_pages`.
3. **Read the hit pages.** Read 2 to 5 pages at a time around the hit, never the whole paper.
   ```sh
   lit read smith2021 --pages 4-6      # also accepts 3, 2,4-6 and 7- (to the end)
   ```
   `--max-chars` (default 20000) caps the output. When it truncates, stderr says
   `[truncated after page N; continue with --pages X]` (with `--json`: `truncated` and
   `next_pages`). Continue with that `--pages` value.

Use `lit similar <key>` to find related papers, and `lit status` for server health and
index state.

## Citing

- In vault notes, link with a wikilink: `[[@smith2021]]`. Take the value from `wikilink`.
- In prose, give the short key and page: `smith2021, p. 4`.
- For a bibliography entry, run `lit cite smith2021` (BibTeX). Use `--format wikilink` for
  the wikilink, or `--format json` for the structured entry.

Quote only text that `lit read` actually returned, and cite its page.

## Offline behaviour

`search`, `similar`, `status` and `index` talk to the server (the machine running `lit serve`). When it is
unreachable, they exit with code `3` and print `{"error":"server_unreachable",...}`.
`read`, `get` and `cite` read the synced vault and keep working.

Tell the user: "The literature server is unreachable, so I can't search right
now. I can still read and cite papers you name by key." Then carry on with the offline
commands, and say which answers are limited to papers the user names.

## Re-indexing

`read` fails with `md_missing` when a paper has no cached Markdown, and `status` lists
`stale_md` papers whose Markdown is missing or older than the PDF. Fix either with:
```sh
lit index --papers smith2021 --wait
```
Run it after a PDF is added or replaced. `index` needs the server, so it fails offline.

## Any other PDF

For a PDF that is not in the library, or any PDF you need to read or extract from, follow
`references/pdf-workflow.md`. Field names for every output are in
`references/json-schema.md`.
