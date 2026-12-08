//! Paths and configuration.
//!
//! Vault precedence: `--vault`, `$LIT_VAULT`, then `vault` in `~/.config/lit/config.toml`.

use anyhow::{Result, bail};
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// `~/.config/lit/config.toml`. Unknown keys (e.g. an old `server = ...`) are ignored.
#[derive(Debug, Default, Deserialize)]
pub struct FileConfig {
    pub vault: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub vault: PathBuf,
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

/// `$XDG_CACHE_HOME/lit` (default `~/.cache/lit`): host-local, never synced with the vault.
pub fn cache_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".cache"))
        .join("lit")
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

impl Config {
    pub fn resolve(vault: Option<PathBuf>) -> Result<Config> {
        Self::resolve_with(vault, &config_file_path())
    }

    pub fn resolve_with(vault: Option<PathBuf>, file: &Path) -> Result<Config> {
        Self::resolve_with_env(vault, file, &|n| std::env::var_os(n))
    }

    pub fn resolve_with_env(vault: Option<PathBuf>, file: &Path, env: Env) -> Result<Config> {
        let f = load_file(file);
        let Some(vault) = vault.or_else(|| env_path(env, "LIT_VAULT")).or(f.vault) else {
            bail!(
                "no vault: pass --vault, set LIT_VAULT, or set `vault` in {}",
                file.display()
            );
        };
        Ok(Config { vault })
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_derive_from_vault() {
        let c = Config { vault: "/v".into() };
        assert_eq!(c.md_path("k"), PathBuf::from("/v/.litsearch/md/k.md"));
        assert_eq!(c.refs_bib(), PathBuf::from("/v/SYSTEM/BIBLIB/refs.bib"));
    }

    #[test]
    fn missing_vault_is_an_error() {
        let r = Config::resolve_with_env(None, Path::new("/nonexistent/config.toml"), &|_| None);
        assert!(r.is_err());
    }

    #[test]
    fn stale_keys_in_config_file_are_ignored() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("config.toml");
        std::fs::write(
            &f,
            "vault = \"/v\"\nserver = \"http://x:1\"\nstate_dir = \"/s\"\n",
        )
        .unwrap();
        let c = Config::resolve_with_env(None, &f, &|_| None).unwrap();
        assert_eq!(c.vault, PathBuf::from("/v"));
    }
}
