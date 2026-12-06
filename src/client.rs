//! Slim HTTP client (ureq) for the `lit` server, plus the client-side `lit pdf` flow.
//!
//! Endpoint resolution lives in [`crate::config::resolve_server`]: `--server`, then
//! `LIT_SERVER`, then `server` in `~/.config/lit/config.toml`.

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::api::*;
use crate::ocr::OcrPage;
use crate::pdf::{self, OcrMode};
use crate::{mdcache, vault};

/// Exit code used when the server cannot be reached (or none is configured).
pub const EXIT_UNREACHABLE: i32 = 3;

#[derive(Debug)]
pub enum ClientError {
    /// Transport-level failure: refused, DNS, timeout, reset.
    Unreachable {
        server: String,
        detail: String,
    },
    /// No server configured at all.
    NoServer,
    /// The server answered with an error status.
    Api {
        status: u16,
        error: String,
        message: String,
    },
    Other(anyhow::Error),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::Unreachable { server, detail } => {
                write!(f, "server {server} is unreachable: {detail}")
            }
            ClientError::NoServer => write!(f, "no server configured"),
            ClientError::Api {
                status,
                error,
                message,
            } => write!(f, "server error {status} {error}: {message}"),
            ClientError::Other(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for ClientError {}

impl From<anyhow::Error> for ClientError {
    fn from(e: anyhow::Error) -> Self {
        ClientError::Other(e)
    }
}

impl ClientError {
    pub fn exit_code(&self) -> i32 {
        match self {
            ClientError::Unreachable { .. } | ClientError::NoServer => EXIT_UNREACHABLE,
            _ => 1,
        }
    }

    /// The JSON error object printed for agents.
    pub fn to_json(&self) -> Value {
        match self {
            ClientError::Unreachable { server, detail } => json!({
                "error": "server_unreachable",
                "server": server,
                "detail": detail,
                "hint": "the lit server runs on another machine (`lit serve`): check that it is powered on and \
                         Tailscale is up. `lit read`, `lit get` and `lit cite` still work offline.",
            }),
            ClientError::NoServer => json!({
                "error": "server_unreachable",
                "server": Value::Null,
                "hint": "no server configured: pass --server, set LIT_SERVER, or set `server` \
                         in ~/.config/lit/config.toml",
            }),
            ClientError::Api {
                status,
                error,
                message,
            } => json!({"error": error, "status": status, "message": message}),
            ClientError::Other(e) => json!({"error": "error", "message": format!("{e:#}")}),
        }
    }
}

pub struct Client {
    server: String,
    agent: ureq::Agent,
}

impl Client {
    pub fn new(server: impl Into<String>) -> Client {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(3))
            .timeout(Duration::from_secs(120))
            .user_agent(concat!("lit/", env!("CARGO_PKG_VERSION")))
            .build();
        Client {
            server: server.into().trim_end_matches('/').to_string(),
            agent,
        }
    }

    /// From `--server`, `LIT_SERVER` or the config file.
    pub fn resolve(cli: Option<&str>) -> Result<Client, ClientError> {
        crate::config::resolve_server(cli)
            .map(Client::new)
            .ok_or(ClientError::NoServer)
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.server)
    }

    fn map_err(&self, e: ureq::Error) -> ClientError {
        match e {
            ureq::Error::Status(status, resp) => {
                let body = resp.into_string().unwrap_or_default();
                match serde_json::from_str::<ErrorBody>(&body) {
                    Ok(b) => ClientError::Api {
                        status,
                        error: b.error,
                        message: b.message,
                    },
                    Err(_) => ClientError::Api {
                        status,
                        error: "http_error".into(),
                        message: body.chars().take(300).collect(),
                    },
                }
            }
            ureq::Error::Transport(t) => ClientError::Unreachable {
                server: self.server.clone(),
                detail: t.to_string(),
            },
        }
    }

    fn finish<T: DeserializeOwned>(
        &self,
        r: Result<ureq::Response, ureq::Error>,
    ) -> Result<T, ClientError> {
        let resp = r.map_err(|e| self.map_err(e))?;
        resp.into_json::<T>()
            .map_err(|e| ClientError::Other(anyhow!("bad response from server: {e}")))
    }

    fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        self.finish(self.agent.get(&self.url(path)).call())
    }

    fn post<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, ClientError> {
        self.finish(self.agent.post(&self.url(path)).send_json(body))
    }

    pub fn health(&self) -> Result<HealthResponse, ClientError> {
        self.get("/v1/health")
    }
    pub fn search(&self, req: &SearchRequest) -> Result<SearchResponse, ClientError> {
        self.post("/v1/search", req)
    }
    pub fn similar(&self, req: &SimilarRequest) -> Result<SimilarResponse, ClientError> {
        self.post("/v1/similar", req)
    }
    pub fn status(&self) -> Result<StatusResponse, ClientError> {
        self.get("/v1/status")
    }
    pub fn get_paper(&self, key: &str) -> Result<GetResponse, ClientError> {
        self.get(&format!("/v1/get/{key}"))
    }
    pub fn index(&self, req: &IndexRequest) -> Result<IndexResponse, ClientError> {
        self.post("/v1/index", req)
    }
    pub fn index_status(&self, job: Option<u64>) -> Result<IndexStatusResponse, ClientError> {
        match job {
            Some(j) => self.get(&format!("/v1/index/status?job={j}")),
            None => self.get("/v1/index/status"),
        }
    }

    /// Ask the server to OCR `pages` (1-based; empty = the pages it finds flagged).
    pub fn ocr(&self, pdf: &[u8], pages: &[u32], force: bool) -> Result<OcrResponse, ClientError> {
        let mut req = self
            .agent
            .post(&self.url("/v1/ocr"))
            .timeout(Duration::from_secs(900))
            .set("Content-Type", "application/pdf");
        if !pages.is_empty() {
            let list: Vec<String> = pages.iter().map(|p| p.to_string()).collect();
            req = req.query("pages", &list.join(","));
        }
        if force {
            req = req.query("force", "1");
        }
        self.finish(req.send_bytes(pdf))
    }
}

// ---------------------------------------------------------------------------
// lit pdf
// ---------------------------------------------------------------------------

pub struct PdfOptions<'a> {
    pub out: Option<&'a Path>,
    pub to_stdout: bool,
    pub ocr: OcrMode,
    pub raw: bool,
    pub pages: Option<&'a str>,
    pub json: bool,
    /// Run OCR in this process when the build has it (server builds). Clients without OCR,
    /// or with this set to `false`, send OCR pages to the server's `/v1/ocr`.
    pub local_ocr: bool,
}

pub fn pdf_cache_dir() -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("HOME unset"))?;
    Ok(home.join(".cache/lit/pdf"))
}

fn is_url(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://")
}

/// Download to a temp file, read it back, delete the file.
fn download(url: &str) -> Result<Vec<u8>> {
    const MAX: u64 = 500 * 1024 * 1024;
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout(Duration::from_secs(300))
        .redirects(8)
        .user_agent(concat!("lit/", env!("CARGO_PKG_VERSION")))
        .build();
    let resp = agent
        .get(url)
        .call()
        .map_err(|e| anyhow!("download {url}: {e}"))?;
    let tmp = std::env::temp_dir().join(format!(
        "lit-dl-{}-{}.pdf",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let result = (|| -> Result<Vec<u8>> {
        let mut f = std::fs::File::create(&tmp)?;
        let n = std::io::copy(&mut resp.into_reader().take(MAX), &mut f)?;
        if n == 0 {
            bail!("empty response from {url}");
        }
        Ok(std::fs::read(&tmp)?)
    })();
    let _ = std::fs::remove_file(&tmp);
    let bytes = result?;
    if !bytes.starts_with(b"%PDF") {
        bail!("{url} did not return a PDF");
    }
    Ok(bytes)
}

fn load_input(input: &str) -> Result<(Vec<u8>, String)> {
    if is_url(input) {
        let stem = input
            .split(['?', '#'])
            .next()
            .unwrap_or(input)
            .rsplit('/')
            .next()
            .map(|s| s.trim_end_matches(".pdf").to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "download".into());
        Ok((download(input)?, stem))
    } else {
        let bytes = std::fs::read(input).with_context(|| format!("read {input}"))?;
        let stem = Path::new(input)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("document")
            .to_string();
        Ok((bytes, stem))
    }
}

fn ocr_via_server(
    client: &Client,
) -> impl Fn(&[u8], &[u32], bool) -> Result<BTreeMap<u32, OcrPage>> + '_ {
    move |bytes, pages, force| {
        let r = client
            .ocr(bytes, pages, force)
            .map_err(|e| anyhow!("{e}"))?;
        Ok(r.pages
            .into_iter()
            .map(|p| {
                (
                    p.page,
                    OcrPage {
                        text: p.text,
                        confidence: p.confidence,
                        from_ocr: p.from_ocr,
                    },
                )
            })
            .collect())
    }
}

/// `lit pdf <path-or-url>` and `lit pdf info <path-or-url>`. Prints to stdout.
///
/// Text is extracted locally. Pages that need OCR go to the server's `/v1/ocr`, except in
/// builds that include OCR (the `server` feature, the machine running `lit serve`). Those run
/// OCR in process and never contact the server for `lit pdf` (`PdfOptions::local_ocr`). Slim
/// client builds have no OCR at all. Without either, the page keeps its native text and the
/// output carries `ocr_pending`.
pub fn pdf_command(args: &[String], server: Option<&str>, o: &PdfOptions) -> Result<()> {
    let (info_mode, input) = match args {
        [i, p] if i == "info" => (true, p),
        [p] => (false, p),
        _ => bail!("usage: lit pdf <path-or-url> | lit pdf info <path-or-url>"),
    };
    let (bytes, stem) = load_input(input)?;
    if info_mode {
        let info = pdf::info(&bytes)?;
        if o.json {
            println!("{}", serde_json::to_string_pretty(&info)?);
        } else {
            println!(
                "pages: {}  kind: {}  text pages: {}  chars: {}",
                info.pages, info.kind, info.text_pages, info.chars
            );
            println!(
                "needs OCR: {:?}  (OCR in this binary: {})",
                info.pages_needing_ocr, info.ocr_available
            );
            if let Some(t) = &info.title {
                println!("title: {t}");
            }
        }
        return Ok(());
    }

    let sha = vault::sha256_hex(&bytes);
    let client = crate::config::resolve_server(server).map(Client::new);
    let in_process = o.local_ocr && crate::ocr::AVAILABLE;
    let can_ocr = in_process || client.is_some();
    let default_dest = pdf_cache_dir()?.join(format!("{sha}.md"));

    // Cache hit: same bytes, default settings, and nothing left to retry.
    if o.out.is_none()
        && o.ocr == OcrMode::Auto
        && !o.raw
        && let Some(fm) = mdcache::read_frontmatter(&default_dest)
        && fm.extractor == pdf::extractor_id()
        && (fm.ocr_pending.is_empty() || !can_ocr)
    {
        let text = std::fs::read_to_string(&default_dest)?;
        return emit(o, &default_dest, &text, &fm, None, true);
    }

    let remote;
    let local = |b: &[u8], p: &[u32], f: bool| crate::ocr::ocr_pages(b, p, f);
    let no_server = |_: &[u8], _: &[u32], _: bool| -> Result<BTreeMap<u32, OcrPage>> {
        bail!("no OCR available here and no server configured (set LIT_SERVER)")
    };
    let ex = if in_process {
        pdf::extract_with(&bytes, o.ocr, !o.raw, &local)?
    } else if let Some(c) = &client {
        remote = ocr_via_server(c);
        pdf::extract_with(&bytes, o.ocr, !o.raw, &remote)?
    } else {
        pdf::extract_with(&bytes, o.ocr, !o.raw, &no_server)?
    };

    let fm = mdcache::MdFrontmatter {
        citekey: stem,
        source_pdf: input.clone(),
        source_sha256: sha.clone(),
        pages: ex.pages.len(),
        ocr_pages: ex.ocr_pages(),
        ocr_pending: ex.unresolved_ocr_pages.clone(),
        extractor: pdf::extractor_id(),
        generated: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
    };
    let text = mdcache::render(&fm, &ex)?;
    let dest = o
        .out
        .map(Path::to_path_buf)
        .unwrap_or_else(|| default_dest.clone());
    // `--stdout`/`--raw` without `--out` print only; everything else is written (and cached).
    let print_only = o.to_stdout || (o.raw && o.out.is_none());
    if !print_only {
        mdcache::atomic_write(&dest, &text)?;
    }
    emit(o, &dest, &text, &fm, Some(&ex), false)
}

fn emit(
    o: &PdfOptions,
    dest: &Path,
    text: &str,
    fm: &mdcache::MdFrontmatter,
    ex: Option<&pdf::Extraction>,
    cached: bool,
) -> Result<()> {
    let mut body = text.to_string();
    if let Some(spec) = o.pages {
        let parsed = mdcache::parse_pages(text);
        body = mdcache::slice(fm, &parsed, Some(spec), usize::MAX)?.text;
    }
    let mut warnings: Vec<String> = ex.map(|e| e.warnings.clone()).unwrap_or_default();
    if !fm.ocr_pending.is_empty() {
        warnings.push(format!(
            "ocr_pending: pages {:?} need OCR and were left with native text; rerun when the \
             server is reachable",
            fm.ocr_pending
        ));
    }
    let print_only = o.to_stdout || (o.raw && o.out.is_none());
    let mut summary = json!({
        "out": if print_only { Value::Null } else { json!(dest) },
        "cached": cached,
        "pages": fm.pages,
        "ocr_pages": fm.ocr_pages,
        "ocr_pending": fm.ocr_pending,
        "warnings": warnings,
    });
    if let Some(e) = ex {
        summary["norm"] = serde_json::to_value(&e.norm)?;
    }
    if print_only {
        print!("{body}");
        eprintln!("{}", serde_json::to_string(&summary)?);
        return Ok(());
    }
    if o.json {
        println!("{}", serde_json::to_string_pretty(&summary)?);
    } else {
        println!(
            "{} {} ({} pages, {} OCR{})",
            if cached { "cached" } else { "wrote" },
            dest.display(),
            fm.pages,
            fm.ocr_pages.len(),
            if fm.ocr_pending.is_empty() {
                String::new()
            } else {
                format!(", WARNING ocr_pending {:?}", fm.ocr_pending)
            }
        );
    }
    Ok(())
}
