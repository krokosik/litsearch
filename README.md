# litsearch (`lit`)

> **Work in progress.** This is built for the author's own private use for now, with no stability or support promises.

Literature search over an Obsidian vault: PDF to page-marked Markdown (with OCR), hybrid
BM25 + vector search, one CLI. One binary, two roles.

## Roles

- **Server** (`lit serve`, one machine, the one with the GPU): owns the models, the index and a
  watcher on the vault. HTTP/JSON API under `/v1/`.
- **Client** (every host): `search`, `similar`, `status`, `index` go to the server. `read`,
  `get` and `cite` run locally from the synced vault and need no server. `pdf` extracts text
  locally and sends only pages that need OCR to the server.

Exit codes: `0` ok, `1` error, `3` server unreachable (stdout gets
`{"error":"server_unreachable","server":...,"hint":...}`).

## Builds

```
cargo build --no-default-features --features client   # slim: ureq, pdf-inspector (no OCR)
cargo build                                            # default: server (+ client)
```

The client build has no `ort`, `fastembed`, `tantivy`, `rusqlite` or PDFium.
With `server`, `lit index --local [--md-only]` runs the Phase 2 in-process indexer for
maintenance.

## Nix

`nix build .#client` (about 48 MiB closure), `.#server` (CPU onnxruntime, about 412 MiB) and
`.#server-cuda` (CUDA onnxruntime; built from source, so build it on the GPU host). `nix flake check`
runs the tests with the deterministic embedder. `skills` is the `skill/` directory for agent
skill managers. onnxruntime from nixpkgs pulls in openvino (about 220 MiB), so the CUDA variant is built
without it (`openvinoSupport = false`). Doing the same for `.#server` would mean building
onnxruntime locally, which takes a couple of hours, so it is left as an option in `flake.nix`.

## Server

```
lit serve --bind <ip:port> --vault <path> --state <dir> \
          [--device auto|cuda|cpu] [--no-watch] [--no-scan] [--ocr auto|off|force]
```

- Logs go to stderr via `tracing` (`RUST_LOG`, default `info`).
- **No authentication.** Bind to the Tailscale IP only and restrict callers with systemd
  `IPAddressAllow=`. Anyone who can reach the port can search, trigger indexing and run OCR.
- Startup runs an incremental scan (skip with `--no-scan`). The watcher (`notify`, debounced)
  watches `ZETA/PAPERS` and `SYSTEM/BIBLIB` and queues reindexes of the affected keys. It
  ignores `<vault>/.litsearch/` and Syncthing temp files (`.syncthing.*.tmp`, `~syncthing~*`).
- SIGTERM/SIGINT: stop accepting requests, finish in-flight ones, cancel the indexer between
  papers, commit tantivy (vectors are synced on every append).
- `POST /v1/ocr` takes raw PDF bytes (limit 100 MB); one OCR request runs at a time.

### Concurrency

One background thread owns the writer handles and runs index jobs from a queue; requests that
arrive while a job is waiting are merged into it. Searches use a separate read snapshot. It holds a
pinned SQLite WAL snapshot, the vector file's row count and tombstones (copied at open), and a
tantivy reader that is not reloaded. The server swaps in a new snapshot after each job that
changed something. Searches never wait for indexing, embedding or OCR, and never see a half-indexed
paper. Details: `src/server/indexer.rs`.

### Environment

`ORT_DYLIB_PATH` (libonnxruntime.so, CUDA-enabled for GPU), `PDFIUM_LIB_PATH` (dir with
libpdfium.so), `FASTEMBED_CACHE_DIR` (default `~/.cache/lit/models`; the OCR models are
downloaded on first use too).

### State layout

`<state>/meta.sqlite` (+ `-wal`, `-shm`), `<state>/vectors.bin` (+ `.tomb`), `<state>/bm25/`
(tantivy). The vault only gets `<vault>/.litsearch/md/<key>.md`.

## Client configuration

Server: `--server` > `LIT_SERVER` > `server` in `~/.config/lit/config.toml`. Vault for the
local commands: `--vault` > `LIT_VAULT` > `vault` in the config file.

## API (`/v1`)

| method | path               | purpose                                              |
|--------|--------------------|------------------------------------------------------|
| GET    | `/health`          | `server_version`, `api_version`, model, device       |
| POST   | `/search`          | hybrid / semantic / keyword search with filters      |
| GET    | `/get/{key}`       | note metadata, notes, annotations                    |
| POST   | `/similar`         | papers similar to a key                              |
| GET    | `/status`          | counts, stale markdown, indexer queue                |
| POST   | `/index`           | queue a reindex (`full`, `papers`); returns a job id |
| GET    | `/index/status`    | queue and recent jobs; `?job=<id>`                   |
| POST   | `/ocr`             | PDF bytes in, OCR'd pages out (`?pages=3,4&force=1`) |

Types are in `src/api.rs`.
