//! `lit`: a small local tool for a literature vault. Everything runs offline in this process.
//!
//! * `read`, `get`, `cite` read the vault and the Markdown cache.
//! * `convert` (only with the `convert` feature: the library host) turns paper PDFs into page-marked Markdown under `<vault>/.litsearch/md`
//!   (on demand, with local CPU OCR for scanned pages); `status` reports what is stale.
//! * `pdf` converts any PDF (path or URL).
//!
//! Search is left to `rg` over the paper notes and the Markdown cache.
//! Exit codes: 0 ok, 1 error (JSON `{"error": ...}` when stdout is not a terminal).

use anyhow::{Result, anyhow};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use std::io::IsTerminal;
use std::path::PathBuf;

use litsearch::config::Config;
#[cfg(feature = "convert")]
use litsearch::convert::{self, ConvertOptions};
use litsearch::local::{self, ReadError};
use litsearch::pdf::OcrMode;
use litsearch::{pdfcmd, status, vault};

#[derive(Parser)]
#[command(
    name = "lit",
    version,
    about = "Read and convert papers in an Obsidian literature vault (search with rg)"
)]
struct Cli {
    /// Vault root (default: $LIT_VAULT or `vault` in ~/.config/lit/config.toml)
    #[arg(long, global = true)]
    vault: Option<PathBuf>,
    /// Force JSON output (default when stdout is not a terminal)
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Convert paper PDFs to page-marked Markdown in <vault>/.litsearch/md (library host only)
    #[cfg(feature = "convert")]
    Convert {
        /// Convert again even when the Markdown is current
        #[arg(long)]
        full: bool,
        /// Comma-separated citekeys (default: every paper with a PDF)
        #[arg(long, value_delimiter = ',')]
        papers: Option<Vec<String>>,
        /// OCR mode: auto (flagged pages), off, or force (all pages; implies --full)
        #[arg(long, default_value = "auto")]
        ocr: OcrMode,
        /// Defer PDFs modified less than this many seconds ago (maybe still being written)
        #[arg(long, default_value_t = convert::DEFAULT_SETTLE_SECS)]
        settle_secs: u64,
        /// Keep going until the vault is quiet: re-scan when a note or PDF changed during the
        /// run, and wait for deferred PDFs to settle (for the systemd service)
        #[arg(long)]
        follow: bool,
    },
    /// Vault and Markdown paths, missing or stale Markdown, OCR counts
    Status {
        /// Hash every PDF instead of trusting mtime and size
        #[arg(long)]
        deep: bool,
    },
    /// Read page-marked Markdown from the cache
    Read {
        key: String,
        #[arg(long)]
        pages: Option<String>,
        #[arg(long, default_value_t = 20000)]
        max_chars: usize,
    },
    /// Metadata, notes and annotations for one paper
    Get { key: String },
    /// Citation for one paper (from refs.bib)
    Cite {
        key: String,
        #[arg(long, default_value = "bibtex")]
        format: String,
    },
    /// Render PDF pages to PNG (cache dir, never the vault) to look at figures or equations
    #[cfg(feature = "ocr")]
    Render {
        /// Citekey (its vault PDF) or a PDF path
        input: String,
        /// Pages, e.g. 3 or 2,5-6
        #[arg(long)]
        pages: String,
        #[arg(long, default_value_t = litsearch::render::DEFAULT_DPI)]
        dpi: f32,
        /// Longest edge in pixels; the DPI is lowered to fit
        #[arg(long, default_value_t = litsearch::render::DEFAULT_MAX_PX)]
        max_px: u32,
        /// Directory for p<N>.png (default: ~/.cache/lit/render/<key-or-sha>)
        #[arg(long)]
        out: Option<PathBuf>,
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
}

/// How a command failed, and what to print.
enum Failure {
    /// A structured error for agents (`{"error": code, ...}`).
    Structured(Value),
    /// Already reported on stdout (e.g. the `errors` of a convert summary); only set the exit code.
    #[cfg(feature = "convert")]
    Reported,
    Other(anyhow::Error),
}

impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        Failure::Other(e)
    }
}
impl From<serde_json::Error> for Failure {
    fn from(e: serde_json::Error) -> Self {
        Failure::Other(e.into())
    }
}

fn print_json(v: &Value) {
    println!("{}", serde_json::to_string_pretty(v).unwrap());
}

/// `lit ... | head` must end quietly. Rust ignores SIGPIPE, so `println!` would panic on
/// EPIPE; restore the default action (the process is killed, exit status 141 in a shell).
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
    restore_sigpipe();
    let json_out = cli.json || !std::io::stdout().is_terminal();
    let code = match run(cli, json_out) {
        Ok(()) => 0,
        Err(f) => report(f, json_out),
    };
    std::process::exit(code);
}

fn report(f: Failure, json_out: bool) -> i32 {
    let value = match f {
        #[cfg(feature = "convert")]
        Failure::Reported => return 1,
        Failure::Structured(v) => v,
        Failure::Other(e) => json!({"error": "error", "message": format!("{e:#}")}),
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
        if let Some(h) = s("hint") {
            eprintln!("hint: {h}");
        }
    }
    1
}

/// What to do about a paper without Markdown: convert it here, or wait for the library host.
fn md_missing_hint(key: &str) -> String {
    if cfg!(feature = "convert") {
        format!("lit convert --papers {key}")
    } else {
        "not converted yet; conversion runs automatically on the library host".into()
    }
}

fn cfg(cli: &Cli) -> Result<Config> {
    Config::resolve(cli.vault.clone())
}

fn run(cli: Cli, json_out: bool) -> Result<(), Failure> {
    match &cli.cmd {
        #[cfg(feature = "convert")]
        Cmd::Convert {
            full,
            papers,
            ocr,
            settle_secs,
            follow,
        } => {
            let cfg = cfg(&cli)?;
            // One convert per host at a time; a second run waits here.
            let _lock =
                convert::acquire_lock(&litsearch::config::cache_dir().join("convert.lock"))?;
            let sum = convert::run(
                &cfg,
                &ConvertOptions {
                    full: *full,
                    papers: papers.clone(),
                    ocr: *ocr,
                    progress: true,
                    settle_secs: *settle_secs,
                    follow: *follow,
                },
            )?;
            print_json(&serde_json::to_value(&sum)?);
            if !sum.errors.is_empty() {
                eprintln!("error: {} paper(s) failed (see `errors`)", sum.errors.len());
                return Err(Failure::Reported);
            }
        }
        Cmd::Status { deep } => {
            let cfg = cfg(&cli)?;
            print_json(&serde_json::to_value(status::report(&cfg, *deep)?)?);
        }
        Cmd::Read {
            key,
            pages,
            max_chars,
        } => {
            let cfg = cfg(&cli)?;
            match local::read(&cfg, key, pages.as_deref(), *max_chars) {
                Ok(r) => {
                    if json_out {
                        print_json(&serde_json::to_value(&r)?);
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
                    return Err(Failure::Structured(json!({
                        "error": "md_missing",
                        "citekey": key,
                        "hint": md_missing_hint(&key),
                    })));
                }
                Err(ReadError::Other(e)) => return Err(e.into()),
            }
        }
        Cmd::Get { key } => {
            let cfg = cfg(&cli)?;
            let Some(g) = local::get(&cfg, key)? else {
                return Err(Failure::Structured(json!({
                    "error": "not_found",
                    "message": format!("no note for `{key}` at {}", vault::note_path_for(&cfg, key).display()),
                })));
            };
            let v = serde_json::to_value(&g)?;
            if json_out {
                print_json(&v);
            } else {
                println!(
                    "{} {}\n{}",
                    g.wikilink,
                    g.title,
                    serde_json::to_string_pretty(&v)?
                );
            }
        }
        Cmd::Cite { key, format } => {
            let cfg = cfg(&cli)?;
            let e = vault::bib_entry(&cfg, key)?;
            match format.as_str() {
                "bibtex" => println!("{}", e.raw),
                "wikilink" => println!("[[@{key}]]"),
                "json" => print_json(&serde_json::to_value(&e)?),
                o => return Err(anyhow!("unknown format `{o}` (bibtex|wikilink|json)").into()),
            }
        }
        #[cfg(feature = "ocr")]
        Cmd::Render {
            input,
            pages,
            dpi,
            max_px,
            out,
        } => {
            let (bytes, name) = if std::path::Path::new(input).is_file() {
                let bytes = std::fs::read(input).map_err(anyhow::Error::from)?;
                let sha = vault::sha256_hex(&bytes);
                (bytes, sha[..16].to_string())
            } else {
                let cfg = cfg(&cli)?;
                let note = vault::note_path_for(&cfg, input);
                let pdf = note
                    .is_file()
                    .then(|| vault::parse_note(&cfg, &note))
                    .transpose()?
                    .and_then(|n| n.resolve_pdf(&cfg))
                    .ok_or_else(|| {
                        Failure::Structured(json!({
                            "error": "not_found",
                            "message": format!("`{input}` is neither a file nor a paper with a PDF"),
                        }))
                    })?;
                (
                    std::fs::read(&pdf).map_err(anyhow::Error::from)?,
                    input.clone(),
                )
            };
            let dir = out
                .clone()
                .unwrap_or_else(|| litsearch::config::cache_dir().join("render").join(&name));
            // Never write into the vault.
            if let Ok(cfg) = cfg(&cli) {
                let abs = std::path::absolute(&dir).map_err(anyhow::Error::from)?;
                if abs.starts_with(std::path::absolute(&cfg.vault).unwrap_or(cfg.vault)) {
                    return Err(anyhow!("--out must not be inside the vault").into());
                }
            }
            let done = litsearch::render::render(
                &bytes,
                &litsearch::render::Options {
                    pages,
                    dpi: *dpi,
                    max_px: *max_px,
                    out_dir: &dir,
                },
            )?;
            if json_out {
                let pages: Vec<_> = done
                    .iter()
                    .map(|(p, f)| json!({"page": p, "path": f.display().to_string()}))
                    .collect();
                print_json(&json!({ "pages": pages }));
            } else {
                for (_, f) in &done {
                    println!("{}", f.display());
                }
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
            pdfcmd::pdf_command(
                args,
                &pdfcmd::PdfOptions {
                    out: out.as_deref(),
                    to_stdout: *stdout,
                    ocr: *ocr,
                    raw: *raw,
                    pages: pages.as_deref(),
                    json: json_out,
                },
            )?;
        }
    }
    Ok(())
}
