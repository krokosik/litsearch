//! litsearch: literature search over an Obsidian vault.
pub mod api;
pub mod chunk;
pub mod config;
pub mod embed;
pub mod local;
pub mod mdcache;
pub mod normalize;
pub mod ocr;
pub mod pdf;
pub mod vault;

#[cfg(feature = "client")]
pub mod client;

#[cfg(feature = "server")]
pub mod index;
#[cfg(feature = "server")]
pub mod search;
#[cfg(feature = "server")]
pub mod server;
#[cfg(feature = "server")]
pub mod store;
