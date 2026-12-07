//! `lit`: one binary, two roles.
//!
//! * Every build is a client: `search`, `similar`, `status` and `index` talk to the server;
//!   `read`, `get` and `cite` run locally from the synced vault; `pdf` extracts locally and
//!   sends only the pages that need OCR to the server.
//! * Builds with the `server` feature add `lit serve` and `lit index --local`.
//!
//! Exit codes: 0 ok, 1 error, 3 server unreachable (JSON `{"error":"server_unreachable",...}`).

#[cfg(feature = "server")]
use anyhow::bail;
use anyhow::{Result, anyhow};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use std::io::IsTerminal;
use std::path::PathBuf;

use litsearch::api::{Filters, Hit, IndexRequest, JobState, Mode, SearchRequest, SimilarRequest};
use litsearch::client::{self, Client, ClientError};
use litsearch::config::Config;
use litsearch::local::{self, ReadError};
use litsearch::pdf::OcrMode;
use litsearch::vault;

#[derive(Parser)]
#[command(
    name = "lit",
    version,
    about = "Literature search over an Obsidian vault"
)]
struct Cli {
    /// Vault root (default: $LIT_VAULT or ~/.config/lit/config.toml)
    #[arg(long, global = true)]
    vault: Option<PathBuf>,
    /// State directory for the index (default: $LIT_STATE_DIR or ~/.cache/lit/state)
    #[arg(long, global = true, alias = "state")]
    state_dir: Option<PathBuf>,
    /// Server URL (default: $LIT_SERVER or `server` in ~/.config/lit/config.toml)
    #[arg(long, global = true)]
    server: Option<String>,
    /// Force JSON output (default when stdout is not a terminal)
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[cfg(feature = "server")]
#[derive(clap::Args, Clone)]
struct ModelArgs {
    /// Execution device for models
    #[arg(long, default_value = "auto")]
    device: litsearch::embed::Device,
    /// Embedding batch size
    #[arg(long, default_value_t = 16)]
    batch: usize,
    /// Reranker batch size (query/passage pairs per GPU run); attention memory scales with it
    #[arg(long, default_value_t = 8, env = "LIT_RERANK_BATCH")]
    rerank_batch: usize,
    /// CUDA memory cap in MiB for each model session, weights included (0 = unlimited)
    #[arg(
        long,
        default_value_t = litsearch::embed::DEFAULT_GPU_MEM_MIB,
        env = "LIT_GPU_MEM_LIMIT_MIB"
    )]
    gpu_mem_limit_mib: usize,
    /// Embedder: bge-m3 (fastembed) or hash (deterministic, for tests)
    #[arg(long, default_value = "bge-m3")]
    embedder: String,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the server (on the machine with the GPU): index, watcher and HTTP API
    #[cfg(feature = "server")]
    Serve {
        /// Address to bind, e.g. the Tailscale IP: 100.64.0.1:18090
        #[arg(long)]
        bind: std::net::SocketAddr,
        /// Do not watch the vault for changes
        #[arg(long)]
        no_watch: bool,
        /// Skip the incremental scan at startup
        #[arg(long)]
        no_scan: bool,
        /// OCR mode for watcher and startup indexing (auto|off|force)
        #[arg(long, default_value = "auto")]
        ocr: OcrMode,
        /// Watcher debounce in milliseconds
        #[arg(long, default_value_t = 1500, hide = true)]
        debounce_ms: u64,
        /// Unload the reranker after this many idle seconds, freeing its GPU memory (0 = never)
        #[arg(long, default_value_t = 600, env = "LIT_RERANK_IDLE_SECS")]
        rerank_idle_secs: u64,
        #[command(flatten)]
        model: ModelArgs,
    },
    /// Ask the server to (re)index; `--local` indexes in this process (maintenance)
    Index {
        #[arg(long)]
        full: bool,
        /// Comma-separated citekeys
        #[arg(long, value_delimiter = ',')]
        papers: Option<Vec<String>>,
        /// Block until the job has finished
        #[arg(long)]
        wait: bool,
        #[arg(long, default_value = "auto")]
        ocr: OcrMode,
        /// Index in this process instead of asking the server
        #[cfg(feature = "server")]
        #[arg(long)]
        local: bool,
        /// With --local: only write the markdown cache; no models, no database
        #[cfg(feature = "server")]
        #[arg(long)]
        md_only: bool,
        #[cfg(feature = "server")]
        #[command(flatten)]
        model: ModelArgs,
    },
    /// Hybrid / semantic / keyword search (server)
    Search {
        query: String,
        #[arg(long, default_value = "hybrid")]
        mode: Mode,
        #[arg(long, default_value_t = 10)]
        limit: usize,
        #[arg(long, default_value_t = 2)]
        per_paper: usize,
        #[arg(long)]
        tag: Option<String>,
        #[arg(long)]
        topic: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        year_from: Option<i32>,
        #[arg(long)]
        year_to: Option<i32>,
        /// Only papers with (true) or without (false) a PDF; bare `--has-pdf` means true
        #[arg(long, num_args = 0..=1, default_missing_value = "true")]
        has_pdf: Option<bool>,
        /// Re-score the top max(30, 3*limit) passages with the bge-reranker-v2-m3
        /// cross-encoder (server-side; slower, more precise)
        #[arg(long)]
        rerank: bool,
    },
    /// Papers similar to one in the library (server)
    Similar {
        key: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Read page-marked markdown from the local cache
    Read {
        key: String,
        #[arg(long)]
        pages: Option<String>,
        #[arg(long, default_value_t = 20000)]
        max_chars: usize,
    },
    /// Metadata, notes and annotations for one paper (local)
    Get { key: String },
    /// Citation for one paper (local, from refs.bib)
    Cite {
        key: String,
        #[arg(long, default_value = "bibtex")]
        format: String,
    },
    /// PDF to markdown for any PDF; `lit pdf info <path>` for a quick triage
    Pdf {
        /// `<path-or-url>` or `info <path-or-url>`
        args: Vec<String>,
        /// Write markdown here (default: ~/.cache/lit/pdf/<sha256>.md)
        #[arg(long)]
        out: Option<PathBuf>,
        /// Print markdown to stdout instead of writing a file
        #[arg(long)]
        stdout: bool,
        #[arg(long, default_value = "auto")]
        ocr: OcrMode,
        /// Skip normalisation (dehyphenation, header stripping, table flattening)
        #[arg(long)]
        raw: bool,
        /// Restrict output to these pages, e.g. 2-3
        #[arg(long)]
        pages: Option<String>,
    },
    /// Server health, index counts and indexer queue (server)
    Status,
}

/// How a command failed, and what to print.
enum Failure {
    Client(ClientError),
    /// A structured error for agents (`{"error": code, ...}`).
    Structured {
        value: Value,
        exit: i32,
    },
    Other(anyhow::Error),
}

impl From<ClientError> for Failure {
    fn from(e: ClientError) -> Self {
        Failure::Client(e)
    }
}
impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        Failure::Other(e)
    }
}

fn print_json(v: &Value) {
    println!("{}", serde_json::to_string_pretty(v).unwrap());
}

/// `lit ... | head` must end quietly. Rust ignores SIGPIPE, so `println!` would panic on
/// EPIPE; restore the default action (the process is killed, exit status 141 in a shell).
/// Not done for `lit serve`, where a closed client socket must never kill the server.
#[cfg(unix)]
fn restore_sigpipe() {
    unsafe extern "C" {
        fn signal(signum: i32, handler: usize) -> usize;
    }
    const SIGPIPE: i32 = 13;
    const SIG_DFL: usize = 0;
    // SAFETY: plain libc call at startup, before any threads exist.
    unsafe {
        signal(SIGPIPE, SIG_DFL);
    }
}

fn main() {
    let cli = Cli::parse();
    #[cfg(unix)]
    {
        #[cfg(feature = "server")]
        let serving = matches!(cli.cmd, Cmd::Serve { .. });
        #[cfg(not(feature = "server"))]
        let serving = false;
        if !serving {
            restore_sigpipe();
        }
    }
    let json_out = cli.json || !std::io::stdout().is_terminal();
    let code = match run(cli, json_out) {
        Ok(()) => 0,
        Err(f) => report(f, json_out),
    };
    std::process::exit(code);
}

fn report(f: Failure, json_out: bool) -> i32 {
    let (value, exit) = match f {
        Failure::Client(e) => (e.to_json(), e.exit_code()),
        Failure::Structured { value, exit } => (value, exit),
        Failure::Other(e) => (json!({"error": "error", "message": format!("{e:#}")}), 1),
    };
    if json_out {
        print_json(&value);
    } else {
        let s = |k: &str| value.get(k).and_then(Value::as_str).map(str::to_string);
        let head = s("message")
            .or_else(|| s("detail"))
            .map(|m| format!("{}: {m}", s("error").unwrap_or_default()))
            .unwrap_or_else(|| s("error").unwrap_or_default());
        eprintln!("error: {head}");
        if let Some(srv) = s("server") {
            eprintln!("server: {srv}");
        }
        if let Some(h) = s("hint") {
            eprintln!("hint: {h}");
        }
    }
    exit
}

fn client(cli: &Cli) -> Result<Client, ClientError> {
    Client::resolve(cli.server.as_deref())
}

fn local_cfg(cli: &Cli) -> Result<Config> {
    let c = Config::resolve(cli.vault.clone(), cli.state_dir.clone())?;
    c.export_env();
    Ok(c)
}

fn print_hits(hits: &[Hit]) {
    for (i, h) in hits.iter().enumerate() {
        let pages = h
            .pages
            .as_ref()
            .map(|p| format!(" p.{p}"))
            .unwrap_or_default();
        let authors = match h.authors.len() {
            0 => String::new(),
            1 => h.authors[0].clone(),
            _ => format!("{} et al.", h.authors[0]),
        };
        let snippet: String = h.passage.replace('\n', " ").chars().take(240).collect();
        println!(
            "{:>2}. {} {} ({}) {:.4} [{}{}]\n    {}\n    {}",
            i + 1,
            h.wikilink,
            h.title,
            authors,
            h.score,
            h.source,
            pages,
            h.year.map(|y| y.to_string()).unwrap_or_default(),
            snippet
        );
    }
}

fn run(cli: Cli, json_out: bool) -> Result<(), Failure> {
    match &cli.cmd {
        #[cfg(feature = "server")]
        Cmd::Serve {
            bind,
            no_watch,
            no_scan,
            debounce_ms,
            ocr,
            rerank_idle_secs,
            model,
        } => {
            cmd_serve(
                &cli,
                *bind,
                *no_watch,
                *no_scan,
                *debounce_ms,
                *ocr,
                *rerank_idle_secs,
                model,
            )?;
        }
        Cmd::Index {
            full,
            papers,
            wait,
            ocr,
            #[cfg(feature = "server")]
            local,
            #[cfg(feature = "server")]
            md_only,
            #[cfg(feature = "server")]
            model,
        } => {
            #[cfg(feature = "server")]
            if *local || *md_only {
                return Ok(cmd_index_local(
                    &cli,
                    *full,
                    papers.clone(),
                    *md_only,
                    *ocr,
                    model,
                )?);
            }
            let c = client(&cli)?;
            let r = c.index(&IndexRequest {
                full: *full,
                papers: papers.clone(),
                ocr: Some(*ocr),
            })?;
            if !*wait {
                print_json(&serde_json::to_value(&r).map_err(anyhow::Error::from)?);
                return Ok(());
            }
            loop {
                std::thread::sleep(std::time::Duration::from_millis(1000));
                let st = c.index_status(Some(r.job_id))?;
                if let Some(j) = st.job
                    && matches!(
                        j.state,
                        JobState::Done | JobState::Failed | JobState::Cancelled
                    )
                {
                    print_json(&serde_json::to_value(&j).map_err(anyhow::Error::from)?);
                    if j.state == JobState::Failed {
                        return Err(Failure::Other(anyhow!(
                            "index job failed: {}",
                            j.error.unwrap_or_default()
                        )));
                    }
                    return Ok(());
                }
            }
        }
        Cmd::Search {
            query,
            mode,
            limit,
            per_paper,
            tag,
            topic,
            project,
            status,
            year_from,
            year_to,
            has_pdf,
            rerank,
        } => {
            let c = client(&cli)?;
            let r = c.search(&SearchRequest {
                query: query.clone(),
                mode: *mode,
                limit: *limit,
                per_paper: *per_paper,
                filters: Filters {
                    tag: tag.clone(),
                    topic: topic.clone(),
                    project: project.clone(),
                    status: status.clone(),
                    year_from: *year_from,
                    year_to: *year_to,
                    has_pdf: *has_pdf,
                },
                rerank: *rerank,
            })?;
            if json_out {
                print_json(&serde_json::to_value(&r.hits).map_err(anyhow::Error::from)?);
            } else {
                print_hits(&r.hits);
                eprintln!("{} hits in {:.0} ms", r.hits.len(), r.took_ms);
            }
        }
        Cmd::Similar { key, limit } => {
            let c = client(&cli)?;
            let r = c.similar(&SimilarRequest {
                key: key.clone(),
                limit: *limit,
            })?;
            if json_out {
                print_json(&serde_json::to_value(&r.hits).map_err(anyhow::Error::from)?);
            } else {
                print_hits(&r.hits);
            }
        }
        Cmd::Status => {
            let c = client(&cli)?;
            let r = c.status()?;
            print_json(&serde_json::to_value(&r).map_err(anyhow::Error::from)?);
        }
        Cmd::Read {
            key,
            pages,
            max_chars,
        } => {
            let cfg = local_cfg(&cli)?;
            match local::read(&cfg, key, pages.as_deref(), *max_chars) {
                Ok(r) => {
                    if json_out {
                        print_json(&serde_json::to_value(&r).map_err(anyhow::Error::from)?);
                    } else {
                        print!("{}", r.text);
                        if r.truncated {
                            eprintln!(
                                "[truncated after page {}; continue with --pages {}]",
                                r.pages_returned,
                                r.next_pages.clone().unwrap_or_default()
                            );
                        }
                    }
                }
                Err(ReadError::MdMissing { key }) => {
                    return Err(Failure::Structured {
                        value: json!({
                            "error": "md_missing",
                            "citekey": key,
                            "hint": format!("lit index --papers {key}"),
                        }),
                        exit: 1,
                    });
                }
                Err(ReadError::Other(e)) => return Err(e.into()),
            }
        }
        Cmd::Get { key } => {
            let cfg = local_cfg(&cli)?;
            let Some(g) = local::get(&cfg, key)? else {
                return Err(Failure::Structured {
                    value: json!({
                        "error": "not_found",
                        "message": format!("no note for `{key}` at {}", vault::note_path_for(&cfg, key).display()),
                    }),
                    exit: 1,
                });
            };
            let v = serde_json::to_value(&g).map_err(anyhow::Error::from)?;
            if json_out {
                print_json(&v);
            } else {
                println!(
                    "{} {}\n{}",
                    g.wikilink,
                    g.title,
                    serde_json::to_string_pretty(&v).map_err(anyhow::Error::from)?
                );
            }
        }
        Cmd::Cite { key, format } => {
            let cfg = local_cfg(&cli)?;
            let e = vault::bib_entry(&cfg, key)?;
            match format.as_str() {
                "bibtex" => println!("{}", e.raw),
                "wikilink" => println!("[[@{key}]]"),
                "json" => print_json(&serde_json::to_value(&e).map_err(anyhow::Error::from)?),
                o => return Err(anyhow!("unknown format `{o}` (bibtex|wikilink|json)").into()),
            }
        }
        Cmd::Pdf {
            args,
            out,
            stdout,
            ocr,
            raw,
            pages,
        } => {
            client::pdf_command(
                args,
                cli.server.as_deref(),
                &client::PdfOptions {
                    out: out.as_deref(),
                    to_stdout: *stdout,
                    ocr: *ocr,
                    raw: *raw,
                    pages: pages.as_deref(),
                    json: json_out,
                    local_ocr: litsearch::ocr::AVAILABLE,
                },
            )?;
        }
    }
    Ok(())
}

#[cfg(feature = "server")]
fn make_embedder(
    m: &ModelArgs,
) -> Result<(std::sync::Arc<dyn litsearch::embed::Embedder>, String)> {
    use litsearch::embed::{FastEmbedder, HashEmbedder, device_label};
    match m.embedder.as_str() {
        "hash" => Ok((std::sync::Arc::new(HashEmbedder::default()), "cpu".into())),
        "bge-m3" => Ok((
            std::sync::Arc::new(FastEmbedder::new(m.device, m.batch, m.gpu_mem_limit_mib)?),
            device_label(m.device).into(),
        )),
        o => bail!("unknown embedder `{o}`"),
    }
}

#[cfg(feature = "server")]
fn cmd_index_local(
    cli: &Cli,
    full: bool,
    papers: Option<Vec<String>>,
    md_only: bool,
    ocr: OcrMode,
    model: &ModelArgs,
) -> Result<()> {
    let cfg = local_cfg(cli)?;
    let opts = litsearch::index::IndexOptions {
        full,
        papers,
        md_only,
        ocr,
        progress: true,
        cancel: None,
    };
    let sum = if md_only {
        litsearch::index::run_md_only(&cfg, &opts)?
    } else {
        let (emb, _) = make_embedder(model)?;
        let mut stores = litsearch::index::Stores::open(&cfg, emb.as_ref())?;
        litsearch::index::run(&cfg, &mut stores, emb.as_ref(), &opts)?
    };
    print_json(&serde_json::to_value(&sum)?);
    Ok(())
}

#[cfg(feature = "server")]
#[allow(clippy::too_many_arguments)]
fn cmd_serve(
    cli: &Cli,
    bind: std::net::SocketAddr,
    no_watch: bool,
    no_scan: bool,
    debounce_ms: u64,
    ocr: OcrMode,
    rerank_idle_secs: u64,
    model: &ModelArgs,
) -> Result<()> {
    // Under systemd the journal adds timestamps itself.
    let under_journal = std::env::var_os("JOURNAL_STREAM").is_some();
    let builder = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                tracing_subscriber::EnvFilter::new("info,ort=warn,lopdf=error")
            }),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal());
    if under_journal {
        builder.without_time().init();
    } else {
        builder.init();
    }

    let cfg = local_cfg(cli)?;
    tracing::info!(vault = %cfg.vault.display(), state = %cfg.state_dir.display(), "starting lit serve");
    let (emb, device) = make_embedder(model)?;
    tracing::info!(model = emb.id(), %device, ocr = litsearch::ocr::AVAILABLE, "model loaded");
    let mut opts = litsearch::server::ServerOptions::new(cfg, bind);
    opts.watch = !no_watch;
    opts.scan = !no_scan;
    opts.device = device;
    opts.ocr = ocr;
    let (rr_device, rr_batch, rr_mem) = (model.device, model.rerank_batch, model.gpu_mem_limit_mib);
    opts.reranker = Some(Box::new(move || {
        Ok(std::sync::Arc::new(litsearch::embed::FastReranker::new(
            rr_device, rr_batch, rr_mem,
        )?)
            as std::sync::Arc<dyn litsearch::embed::Reranker>)
    }));
    opts.rerank_idle = std::time::Duration::from_secs(rerank_idle_secs);
    opts.debounce = std::time::Duration::from_millis(debounce_ms);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(litsearch::server::run(opts, emb))
}
