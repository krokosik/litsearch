//! Paths and configuration.
//!
//! Precedence for every setting: CLI flag, environment, `~/.config/lit/config.toml`, default.

use anyhow::{Result, bail};
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Deserialize)]
pub struct FileConfig {
    pub vault: Option<PathBuf>,
    pub state_dir: Option<PathBuf>,
    pub model_cache: Option<PathBuf>,
    pub server: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub vault: PathBuf,
    pub state_dir: PathBuf,
    pub model_cache: PathBuf,
    pub server: Option<String>,
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_file_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"));
    base.join("lit").join("config.toml")
}

fn load_file(path: &Path) -> FileConfig {
    match std::fs::read_to_string(path) {
        Ok(s) => toml::from_str(&s).unwrap_or_else(|e| {
            eprintln!("warning: ignoring {}: {e}", path.display());
            FileConfig::default()
        }),
        Err(_) => FileConfig::default(),
    }
}

/// Environment lookup, injectable so tests need not mutate the process environment.
type Env<'a> = &'a dyn Fn(&str) -> Option<std::ffi::OsString>;

fn env_path(env: Env, name: &str) -> Option<PathBuf> {
    env(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Server endpoint: `--server` flag, then `LIT_SERVER`, then `server` in the config file.
/// A bare `host:port` gets `http://`; trailing slashes are dropped.
pub fn resolve_server(cli: Option<&str>) -> Option<String> {
    resolve_server_with(cli, &config_file_path())
}

pub fn resolve_server_with(cli: Option<&str>, file: &Path) -> Option<String> {
    let raw = cli
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("LIT_SERVER").ok().filter(|s| !s.is_empty()))
        .or_else(|| load_file(file).server)?;
    let raw = raw.trim().trim_end_matches('/').to_string();
    Some(if raw.contains("://") {
        raw
    } else {
        format!("http://{raw}")
    })
}

impl Config {
    pub fn resolve(vault: Option<PathBuf>, state_dir: Option<PathBuf>) -> Result<Config> {
        Self::resolve_with(vault, state_dir, &config_file_path())
    }

    pub fn resolve_with(
        vault: Option<PathBuf>,
        state_dir: Option<PathBuf>,
        file: &Path,
    ) -> Result<Config> {
        Self::resolve_with_env(vault, state_dir, file, &|n| std::env::var_os(n))
    }

    pub fn resolve_with_env(
        vault: Option<PathBuf>,
        state_dir: Option<PathBuf>,
        file: &Path,
        env: Env,
    ) -> Result<Config> {
        let f = load_file(file);
        let Some(vault) = vault.or_else(|| env_path(env, "LIT_VAULT")).or(f.vault) else {
            bail!(
                "no vault: pass --vault, set LIT_VAULT, or set `vault` in {}",
                file.display()
            );
        };
        let cache_root = home().join(".cache").join("lit");
        let state_dir = state_dir
            .or_else(|| env_path(env, "LIT_STATE_DIR"))
            .or(f.state_dir)
            .unwrap_or_else(|| cache_root.join("state"));
        let model_cache = env_path(env, "FASTEMBED_CACHE_DIR")
            .or(f.model_cache)
            .unwrap_or_else(|| cache_root.join("models"));
        let server = env("LIT_SERVER")
            .and_then(|s| s.into_string().ok())
            .filter(|s| !s.is_empty())
            .or(f.server);
        Ok(Config {
            vault,
            state_dir,
            model_cache,
            server,
        })
    }

    /// Make fastembed (and anything else reading it) use our model cache.
    pub fn export_env(&self) {
        if std::env::var_os("FASTEMBED_CACHE_DIR").is_none() {
            // SAFETY: called from `main` before any other thread (tokio runtime, watcher,
            // indexer) is started, so nothing reads the environment concurrently.
            unsafe { std::env::set_var("FASTEMBED_CACHE_DIR", &self.model_cache) };
        }
    }

    pub fn papers_dir(&self) -> PathBuf {
        self.vault.join("ZETA").join("PAPERS")
    }
    pub fn biblib_dir(&self) -> PathBuf {
        self.vault.join("SYSTEM").join("BIBLIB")
    }
    pub fn refs_bib(&self) -> PathBuf {
        self.biblib_dir().join("refs.bib")
    }
    /// `<vault>/.litsearch/md`
    pub fn md_dir(&self) -> PathBuf {
        self.vault.join(".litsearch").join("md")
    }
    pub fn md_path(&self, key: &str) -> PathBuf {
        self.md_dir().join(format!("{key}.md"))
    }
    pub fn db_path(&self) -> PathBuf {
        self.state_dir.join("meta.sqlite")
    }
    pub fn vectors_path(&self) -> PathBuf {
        self.state_dir.join("vectors.bin")
    }
    pub fn bm25_dir(&self) -> PathBuf {
        self.state_dir.join("bm25")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_derive_from_vault() {
        let c = Config {
            vault: "/v".into(),
            state_dir: "/s".into(),
            model_cache: "/m".into(),
            server: None,
        };
        assert_eq!(c.md_path("k"), PathBuf::from("/v/.litsearch/md/k.md"));
        assert_eq!(c.refs_bib(), PathBuf::from("/v/SYSTEM/BIBLIB/refs.bib"));
        assert_eq!(c.db_path(), PathBuf::from("/s/meta.sqlite"));
    }

    #[test]
    fn missing_vault_is_an_error() {
        let r =
            Config::resolve_with_env(None, None, Path::new("/nonexistent/config.toml"), &|_| None);
        assert!(r.is_err());
    }
}
