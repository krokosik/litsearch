//! Shared helpers: the fixture vault copied to a temp dir, the in-process server with the
//! hash embedder, and the `lit` binary pointed at it.
#![allow(dead_code)]

use litsearch::api::*;
use litsearch::client::Client;
use litsearch::config::Config;
use litsearch::embed::{HashEmbedder, Reranker};
use litsearch::pdf::OcrMode;
use litsearch::server::{self, OcrFn, RerankLoader, ServerHandle, ServerOptions};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if src.is_dir() {
            if e.file_name() != ".litsearch" {
                copy_dir(&src, &dst);
            }
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

pub fn fixture_vault() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/vault")
}

#[derive(Default)]
pub struct Extra {
    pub reranker: Option<RerankLoader>,
    pub ocr_fn: Option<OcrFn>,
    /// Extra `@key.md` notes written into `ZETA/PAPERS` before the server starts.
    pub notes: Vec<(&'static str, String)>,
}

pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub rt: tokio::runtime::Runtime,
    pub cfg: Config,
    pub handle: Option<ServerHandle>,
    pub client: Client,
}

impl Fixture {
    pub fn start(extra: Extra) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().join("vault");
        copy_dir(&fixture_vault(), &vault);
        for (key, text) in &extra.notes {
            std::fs::write(vault.join(format!("ZETA/PAPERS/@{key}.md")), text).unwrap();
        }
        std::fs::create_dir_all(dir.path().join("home")).unwrap();
        let cfg = Config {
            vault,
            state_dir: dir.path().join("state"),
            model_cache: dir.path().join("models"),
            server: None,
        };
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let mut opts = ServerOptions::new(cfg.clone(), "127.0.0.1:0".parse().unwrap());
        opts.watch = false;
        opts.scan = false;
        opts.ocr = OcrMode::Off;
        opts.reranker = extra.reranker;
        opts.ocr_fn = extra.ocr_fn;
        let handle = rt
            .block_on(server::start(opts, Arc::new(HashEmbedder::default())))
            .unwrap();
        let client = Client::new(format!("http://{}", handle.addr));
        Fixture {
            dir,
            rt,
            cfg,
            handle: Some(handle),
            client,
        }
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.handle.as_ref().unwrap().addr)
    }

    pub fn index(&self) -> JobInfo {
        let r = self.client.index(&IndexRequest::default()).unwrap();
        let t = Instant::now();
        loop {
            let st = self.client.index_status(Some(r.job_id)).unwrap();
            if let Some(j) = st.job
                && matches!(
                    j.state,
                    JobState::Done | JobState::Failed | JobState::Cancelled
                )
            {
                assert_eq!(j.state, JobState::Done, "{j:?}");
                return j;
            }
            assert!(t.elapsed() < Duration::from_secs(60), "index timed out");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Run `lit --json --server <this server> <args>` with an empty HOME.
    pub fn lit(&self, args: &[&str]) -> Output {
        self.lit_at(&self.url(), args)
    }

    pub fn lit_at(&self, server: &str, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_lit"))
            .arg("--json")
            .args(args)
            .env("HOME", self.dir.path().join("home"))
            .env("XDG_CONFIG_HOME", self.dir.path().join("home/.config"))
            .env("LIT_VAULT", &self.cfg.vault)
            .env("LIT_SERVER", server)
            .output()
            .unwrap()
    }

    /// Stdout as JSON, with the temp dir replaced by `[TMP]` so paths are stable.
    pub fn json(&self, o: &Output) -> Value {
        let text =
            String::from_utf8_lossy(&o.stdout).replace(self.dir.path().to_str().unwrap(), "[TMP]");
        serde_json::from_str(&text).unwrap_or_else(|e| {
            panic!(
                "stdout is not JSON ({e}): {text}\nstderr: {}",
                String::from_utf8_lossy(&o.stderr)
            )
        })
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            let _ = self.rt.block_on(h.shutdown());
        }
    }
}

/// A reranker that scores each passage with `f` and counts how often it was built.
pub struct FnReranker(pub Box<dyn Fn(&str) -> f32 + Send + Sync>);

impl Reranker for FnReranker {
    fn score(&self, _query: &str, docs: &[String]) -> anyhow::Result<Vec<f32>> {
        Ok(docs.iter().map(|d| (self.0)(d)).collect())
    }
}

/// A note with no PDF, for filter tests.
pub fn note(
    key: &str,
    title: &str,
    year: u32,
    tags: &[&str],
    status: &str,
    abstract_text: &str,
) -> (&'static str, String) {
    let tags: String = tags.iter().map(|t| format!("  - \"{t}\"\n")).collect();
    let key_static: &'static str = Box::leak(key.to_string().into_boxed_str());
    (
        key_static,
        format!(
            "---\nid: {key}\ntitle: \"{title}\"\nabstract: {abstract_text}\ntags:\n  - literature_note\n{tags}author:\n  - family: Doe\n    given: J.\nyear: \"{year}\"\nreading-status: \"{status}\"\n---\n\n# {title}\n\n## Notes\n\n## Key points\n"
        ),
    )
}
