# litsearch (`lit`)

> **Work in progress.** This is built for the author's own private use for now, with no stability or support promises.

A small local tool for an Obsidian literature vault (BibLib). It turns the paper PDFs into
page-marked Markdown, with CPU OCR for scanned pages, and reads paper notes and citations.
There are no vectors, no index and no server: agents and people search with `rg` over the
notes and the Markdown, then read with `lit`. The agent skill in `skill/` describes that
workflow.

## Commands

All commands run offline in the calling process. Output is JSON when stdout is piped, or with `--json`.

| Command | What |
| --- | --- |
| `lit convert [--papers a,b] [--full] [--ocr auto\|off\|force]` | PDFs to `<vault>/.litsearch/md/<citekey>.md`, on demand; prints a JSON summary |
| `lit status [--deep]` | vault and Markdown paths, papers with missing or stale Markdown, OCR page counts |
| `lit read <key> [--pages 2-4] [--max-chars N]` | page-sliced Markdown from the cache |
| `lit get <key>` | metadata, abstract, tags, notes and annotations from the paper note |
| `lit cite <key> [--format bibtex\|wikilink\|json]` | citation from `refs.bib` |
| `lit pdf [info] <path-or-url> [--out f] [--stdout] [--ocr ...] [--raw] [--pages N-M]` | any PDF to Markdown; `info` is a quick triage |

Global flag: `--vault <dir>`. The vault comes from `--vault`, then `$LIT_VAULT`, then `vault`
in `~/.config/lit/config.toml`; other keys in that file (such as an old `server`) are ignored.
Exit codes: `0` ok, `1` error.

### `lit convert` is on demand

Nothing runs in the background: no daemon, no watcher, no timer. Run `lit convert` (or
`lit convert --papers key`) after adding or replacing a PDF. A PDF whose mtime and size match
the `source_mtime`/`source_size` recorded in the Markdown frontmatter is skipped without being
read; if they differ it is hashed once (`source_sha256`), and only changed bytes are converted
again. A new extractor version, or pages that were flagged for OCR but not OCR'd, also trigger
a conversion. `--full` converts everything selected again; `--ocr force` OCRs every page and
implies `--full`.

OCR (PaddleOCR through `pdf-inspector`) runs on the CPU, a few seconds per page. The models are
downloaded on first use.

### Searching

```sh
rg -l -i 'rydberg' ZETA/PAPERS/               # candidate notes
rg -n -i 'brillouin' .litsearch/md/           # full text; pages are `<!-- page N -->` markers
lit read doe1999combloop --pages 2-3
```

## Build

```
cargo build                       # default feature `ocr`
cargo build --no-default-features # no OCR: flagged pages keep their native text (`ocr_pending`)
```

OCR needs `libonnxruntime.so` (`ORT_DYLIB_PATH`) and `libpdfium.so` (`PDFIUM_LIB_PATH`, the
directory) at runtime. `nix develop` sets both.

## Nix

Outputs (x86_64-linux):

| Output | What |
| --- | --- |
| `packages.<system>.litsearch` (= `default`) | `bin/lit`, wrapped with `ORT_DYLIB_PATH` and `PDFIUM_LIB_PATH` pointing at stock nixpkgs `onnxruntime` (CPU) and `pdfium` |
| `packages.<system>.skill` | the `skill/` directory for agent skill managers |
| `overlays.default` | adds `pkgs.litsearch` |
| `checks.<system>` | tests, clippy (`-D warnings`), rustfmt and the package |

```nix
inputs.litsearch.url = "github:krokosik/litsearch";
inputs.litsearch.inputs.nixpkgs.follows = "nixpkgs";
# ...
nixpkgs.overlays = [ inputs.litsearch.overlays.default ];
# then: pkgs.litsearch
```

The overlay builds against the consumer's own `onnxruntime` and `pdfium`. Do not
`.override` them: the stock packages are cached, an override triggers a local build.

## Layout

The vault is read-only except for `<vault>/.litsearch/md/`. `lit pdf` caches its output in
`~/.cache/lit/pdf/`. Notes on extraction quality and OCR are in `docs/extraction-findings.md`.
