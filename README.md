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
| `lit convert [--papers a,b] [--full] [--ocr auto\|off\|force] [--settle-secs N] [--follow]` | library host only (feature `convert`): PDFs to `<vault>/.litsearch/md/<citekey>.md`; prints a JSON summary |
| `lit status [--deep]` | vault and Markdown paths, papers with missing or stale Markdown, OCR page counts |
| `lit read <key> [--pages 2-4] [--max-chars N]` | page-sliced Markdown from the cache |
| `lit get <key>` | metadata, abstract, tags, notes and annotations from the paper note |
| `lit cite <key> [--format bibtex\|wikilink\|json]` | citation from `refs.bib` |
| `lit render <key\|path> --pages 3[,5-6] [--dpi 150] [--max-px 2000] [--out dir]` | pages to PNG with PDFium (needs `ocr`), in `~/.cache/lit/render/<key-or-sha>/p<N>.png`, never in the vault; prints the paths (JSON: `{"pages":[{"page","path"}]}`) |
| `lit pdf [info] <path-or-url> [--out f] [--stdout] [--ocr ...] [--raw] [--pages N-M]` | any PDF to Markdown; `info` is a quick triage |

Global flag: `--vault <dir>`. The vault comes from `--vault`, then `$LIT_VAULT`, then `vault`
in `~/.config/lit/config.toml`; other keys in that file (such as an old `server`) are ignored.
Exit codes: `0` ok, `1` error.

### `lit convert` runs on one host

The vault is synced between machines, so only one of them (the library host) converts; the
others would write the same files and cause sync conflicts. `convert` is a cargo feature
(default on). Without it (`--no-default-features --features ocr`, the Nix package `litsearch-client`) the
binary is a read-only client: `read`, `get`, `cite`, `status` and `pdf` work, `pdf` with OCR
on any host, and nothing writes into the vault. In that build `lit status` says conversion happens on the library host, and a missing
Markdown (`md_missing`) hints that it will appear after the next conversion there.

The library host triggers `lit convert` itself (a systemd path unit on `SYSTEM/BIBLIB` and
`ZETA/PAPERS`, declared in the NixOS config, runs `lit convert --follow`); by hand, run `lit convert` or `lit convert --papers key`.

- **Lock.** One `lit convert` per host at a time: an exclusive `flock` on
  `$XDG_CACHE_HOME/lit/convert.lock` (default `~/.cache/lit/`, never synced). A second run
  waits and says so on stderr; afterwards it finds most papers current.
- **Settle window.** A PDF modified less than `--settle-secs` (default 30, 0 disables) ago may
  still be getting written. It is skipped and listed under `deferred` in the summary; the next
  run converts it. Syncthing temp files (`.syncthing.*.tmp`, `~syncthing~*.tmp`) are never
  converted.
- **Follow.** `--follow` keeps going until the vault is quiet: it re-scans when a note or PDF
  changed while a pass was running (a path unit does not restart a service that is already
  running, so that change would otherwise be missed), and waits for deferred PDFs to settle
  (up to `--settle-secs` plus 30 s, at most 10 passes). Written papers and OCR'd pages add up
  over the passes.
- **Where the PDF is.** From the note's `attachment` link, else `SYSTEM/BIBLIB/<key>.pdf`, else
  `SYSTEM/BIBLIB/<key>/<key>.pdf`. When the PDF moves (same size and mtime) the Markdown is not
  extracted again; only `source_pdf` in its frontmatter is rewritten, and `status` does not
  call it stale.

A PDF whose mtime and size match
the `source_mtime`/`source_size` recorded in the Markdown frontmatter is skipped without being
read; if they differ it is hashed once (`source_sha256`), and only changed bytes are converted
again. A new extractor version, or pages that were flagged for OCR but not OCR'd, also trigger
a conversion. `--full` converts everything selected again; `--ocr force` OCRs every page and
implies `--full`.

OCR (PaddleOCR through `pdf-inspector`) runs on the CPU, a few seconds per page. The models are
downloaded on first use.

### Figures

The Markdown has captions but not the figures. To look at one, find the page (`rg -n -i 'fig. 3'
.litsearch/md/<key>.md`, then the nearest `<!-- page N -->` above) and run
`lit render <key> --pages N`; open the PNG with an image-reading tool. The long edge is capped at
2000 px (`--max-px`; the DPI is lowered to fit), and a page out of range is an error.

### Searching

```sh
rg -l -i 'rydberg' ZETA/PAPERS/               # candidate notes
rg -n -i 'brillouin' .litsearch/md/           # full text; pages are `<!-- page N -->` markers
lit read doe1999combloop --pages 2-3
```

## Build

```
cargo build                       # default features: `convert` and `ocr` (the library host)
cargo build --no-default-features --features ocr  # read-only client: OCR, no `convert`
cargo build --no-default-features                 # no OCR either: flagged pages keep native text (`ocr_pending`)
```

`ocr` and `convert` are independent features; `lit render` comes with `ocr` (it needs PDFium).

OCR needs `libonnxruntime.so` (`ORT_DYLIB_PATH`) and `libpdfium.so` (`PDFIUM_LIB_PATH`, the
directory) at runtime. `nix develop` sets both.

## Nix

Outputs (x86_64-linux):

| Output | What |
| --- | --- |
| `packages.<system>.litsearch` (= `default`) | `bin/lit`, wrapped with `ORT_DYLIB_PATH` and `PDFIUM_LIB_PATH` pointing at stock nixpkgs `onnxruntime` (CPU) and `pdfium` |
| `packages.<system>.litsearch-client` | `--no-default-features --features ocr`, wrapped like `litsearch`: read, get, cite, status, pdf with OCR. No `convert`, no vault writes |
| `packages.<system>.skill` | the `skill/` directory for agent skill managers |
| `overlays.default` | adds `pkgs.litsearch` and `pkgs.litsearch-client` |
| `checks.<system>` | tests and clippy (`-D warnings`) for both builds, rustfmt and both packages |

```nix
inputs.litsearch.url = "github:krokosik/litsearch";
inputs.litsearch.inputs.nixpkgs.follows = "nixpkgs";
# ...
nixpkgs.overlays = [ inputs.litsearch.overlays.default ];
# then: pkgs.litsearch (library host) or pkgs.litsearch-client (everywhere else)
```

The overlay builds against the consumer's own `onnxruntime` and `pdfium`. Do not
`.override` them: the stock packages are cached, an override triggers a local build.

## Layout

The vault is read-only except for `<vault>/.litsearch/md/`, and only a build with `convert` writes there. `lit pdf` caches its output in
`~/.cache/lit/pdf/`. Notes on extraction quality and OCR are in `docs/extraction-findings.md`.
