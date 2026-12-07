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

Outputs (x86_64-linux):

| Output | What | Closure (approx.) |
| --- | --- | --- |
| `.#client` | thin CLI, no ORT/PDFium, size-optimised `client` profile | 48 MiB |
| `.#server` (default) | `lit serve` with stock nixpkgs onnxruntime (CPU) | 412 MiB |
| `.#server-cuda` | same, with CUDA onnxruntime from a `cudaSupport = true` nixpkgs | about 6 GiB |
| `.#skill` | the `skill/` directory for agent skill managers (`skills` is an alias) | tiny |

`nix flake check` runs the tests (with the deterministic embedder), clippy (`-D warnings`) and rustfmt.

### Use as an overlay

```nix
inputs.litsearch.url = "github:krokosik/litsearch";
inputs.litsearch.inputs.nixpkgs.follows = "nixpkgs";
# ...
nixpkgs.overlays = [ inputs.litsearch.overlays.default ];
# then: pkgs.litsearch-client, pkgs.litsearch-server
```

The overlay builds against the consumer's own `onnxruntime` and `pdfium`.

### CUDA

`.#server-cuda` is `litsearch-server` from a nixpkgs instance with `config.cudaSupport = true`, so
onnxruntime comes pre-built from the nixpkgs CUDA cache instead of compiling for hours. Add the cache
to the consumer's Nix config (the `extra-` forms keep cache.nixos.org):

```
extra-substituters = https://cache.nixos-cuda.org
extra-trusted-public-keys = cache.nixos-cuda.org:74DUi4Ye579gUqzH4ziL9IyiJBlDpMRn9MBN8oNan9M=
```

The flake itself sets no `nixConfig`. Never write `onnxruntime.override { cudaSupport = true; }` (or
override other onnxruntime inputs): that gives a derivation hash that no cache has, and triggers a
local multi-hour build. The cached CUDA onnxruntime closure is large (about 6 GiB: TensorRT, cuDNN,
cuBLAS, openvino); it cannot be slimmed without a cache miss. The CUDA packages are unfree, so the
consumer must allow the CUDA/cuDNN/cuSPARSELt/cuTENSOR/NCCL/TensorRT EULA licences (see `cudaPkgs` in
`flake.nix` for a scoped predicate).

At runtime the CUDA provider needs `libcuda.so.1` from the driver (on NixOS,
`LD_LIBRARY_PATH=/run/opengl-driver/lib`). With `--device cuda` the server fails to start if the CUDA
provider cannot be registered; `--device auto` falls back to CPU.

## Server

```
lit serve --bind <ip:port> --vault <path> --state-dir <dir> \
          [--device auto|cuda|cpu] [--no-watch] [--no-scan] [--ocr auto|off|force] \
          [--gpu-mem-limit-mib 3072] [--rerank-batch 8] [--rerank-idle-secs 600]
```

GPU memory (env vars in brackets):

- `--gpu-mem-limit-mib` [`LIT_GPU_MEM_LIMIT_MIB`], default 3072, 0 = unlimited. Caps the CUDA
  arena of each model session. ORT allocates the weights from the same arena (about 2.1 GiB of
  fp32 for each of bge-m3 and bge-reranker-v2-m3), so the default leaves about 0.9 GiB for
  activations. An overrun fails that request with an allocation error instead of taking memory
  from other GPU users. Add about 0.4 GiB of CUDA context per process.
- `--rerank-batch` [`LIT_RERANK_BATCH`], default 8. Query/passage pairs per reranker run; the
  attention buffer is `batch x 16 heads x 512^2 x 4` bytes (134 MB at 8). Passages are cut to
  512 tokens for both models.
- `--rerank-idle-secs` [`LIT_RERANK_IDLE_SECS`], default 600, 0 = never. The reranker loads on
  the first `--rerank` search and is dropped after this much idle time, which frees its arena
  (the next rerank reloads it, a few seconds). A failed rerank also drops it.
- Expected VRAM: embedder only about 3 GiB at most; while reranking about 6 GiB at most (two
  sessions at their cap, plus context); back to the embedder-only level after the idle timeout.

- Logs go to stderr via `tracing` (`RUST_LOG`, default `info,ort=warn,lopdf=error`).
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
