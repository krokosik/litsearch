//! Embedding and reranking.

use anyhow::Result;

/// Cross-encoder relevance scoring (used by `--rerank`).
pub trait Reranker: Send + Sync {
    /// Relevance score for each document, in input order (higher is better).
    fn score(&self, query: &str, docs: &[String]) -> Result<Vec<f32>>;
}

pub trait Embedder: Send + Sync {
    /// Identifies model + settings; stored in the vector file header.
    fn id(&self) -> &str;
    fn dim(&self) -> usize;
    /// L2-normalised embeddings, one per input.
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>>;
}

pub fn l2_normalize(v: &mut [f32]) {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        v.iter_mut().for_each(|x| *x /= n);
    }
}

/// Deterministic bag-of-words hashing embedder for tests and offline use.
pub struct HashEmbedder {
    dim: usize,
    id: String,
}

impl HashEmbedder {
    pub fn new(dim: usize) -> Self {
        HashEmbedder {
            dim,
            id: format!("hash-{dim}"),
        }
    }
}

impl Default for HashEmbedder {
    fn default() -> Self {
        Self::new(256)
    }
}

fn fnv1a(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

impl Embedder for HashEmbedder {
    fn id(&self) -> &str {
        &self.id
    }
    fn dim(&self) -> usize {
        self.dim
    }
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        Ok(texts
            .iter()
            .map(|t| {
                let mut v = vec![0f32; self.dim];
                for w in t
                    .to_lowercase()
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|w| w.len() > 1)
                {
                    let h = fnv1a(w);
                    let sign = if (h >> 63) & 1 == 0 { 1.0 } else { -1.0 };
                    v[(h as usize) % self.dim] += sign;
                }
                l2_normalize(&mut v);
                v
            })
            .collect())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Device {
    #[default]
    Auto,
    Cpu,
    Cuda,
}

impl std::str::FromStr for Device {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "auto" => Ok(Device::Auto),
            "cpu" => Ok(Device::Cpu),
            "cuda" => Ok(Device::Cuda),
            o => Err(format!("unknown device `{o}` (auto|cpu|cuda)")),
        }
    }
}

#[cfg(feature = "server")]
pub use fast::{DEFAULT_GPU_MEM_MIB, FastEmbedder, FastReranker, device_label};

#[cfg(feature = "server")]
mod fast {
    use super::*;
    use fastembed::{
        EmbeddingModel, ExecutionProviderDispatch, RerankInitOptions, RerankerModel, TextEmbedding,
        TextInitOptions, TextRerank,
    };
    use ort::ep::{ArenaExtendStrategy, CUDA, ExecutionProvider};
    use std::sync::Mutex;

    pub const MODEL_ID: &str = "BAAI/bge-m3";

    /// Default per-session CUDA arena cap (MiB); see [`providers`].
    pub const DEFAULT_GPU_MEM_MIB: usize = 3072;
    /// Tokens per passage fed to either model. Attention memory grows with its square.
    pub const MAX_TOKENS: usize = 512;

    /// CUDA provider for one ONNX session.
    ///
    /// Memory budget: ORT's CUDA EP allocates the weights (initializers) through the same
    /// arena as the activations, so `gpu_mem_limit` caps weights + activations + workspace of
    /// this one session, not just scratch space. Both XLM-R-large models hold about 2.1 GiB of
    /// fp32 weights, so the default of 3 GiB leaves roughly 0.9 GiB for activations (embedder
    /// at batch 16 and reranker at batch 8 both stay well below that at 512 tokens). The limit
    /// applies per session, so with both models loaded the arenas can reach twice the limit,
    /// plus about 0.3-0.5 GiB of CUDA context, cuBLAS and cuDNN handles per process.
    /// `mem_limit_mib == 0` removes the cap. Going over the cap makes the run fail with a clean
    /// allocation error instead of taking memory from other GPU users.
    ///
    /// `SameAsRequested` makes the arena grow by what is asked for instead of doubling.
    fn providers(device: Device, mem_limit_mib: usize) -> Vec<ExecutionProviderDispatch> {
        let want_cuda = match device {
            Device::Cpu => false,
            Device::Cuda => true,
            Device::Auto => CUDA::default().is_available().unwrap_or(false),
        };
        if want_cuda {
            let mut ep =
                CUDA::default().with_arena_extend_strategy(ArenaExtendStrategy::SameAsRequested);
            if mem_limit_mib > 0 {
                ep = ep.with_memory_limit(mem_limit_mib.saturating_mul(1024 * 1024));
            }
            let ep = ep.build();
            // An explicit `--device cuda` must never fall back to CPU silently; `auto`
            // keeps the lenient behaviour.
            vec![if device == Device::Cuda {
                ep.error_on_failure()
            } else {
                ep
            }]
        } else {
            vec![]
        }
    }

    /// The device that will really be used: `cuda` or `cpu` (resolves `auto`).
    pub fn device_label(device: Device) -> &'static str {
        if providers(device, 0).is_empty() {
            "cpu"
        } else {
            "cuda"
        }
    }

    pub struct FastEmbedder {
        inner: Mutex<TextEmbedding>,
        batch: usize,
        id: String,
    }

    impl FastEmbedder {
        /// `gpu_mem_mib` caps this session's CUDA arena (0 = unlimited).
        pub fn new(device: Device, batch: usize, gpu_mem_mib: usize) -> Result<Self> {
            let opts = TextInitOptions::new(EmbeddingModel::BGEM3)
                .with_show_download_progress(true)
                .with_max_length(MAX_TOKENS)
                .with_execution_providers(providers(device, gpu_mem_mib));
            let inner = TextEmbedding::try_new(opts)?;
            Ok(FastEmbedder {
                inner: Mutex::new(inner),
                batch: batch.max(1),
                id: MODEL_ID.to_string(),
            })
        }
    }

    impl Embedder for FastEmbedder {
        fn id(&self) -> &str {
            &self.id
        }
        fn dim(&self) -> usize {
            1024
        }
        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
            let mut m = self
                .inner
                .lock()
                .map_err(|_| anyhow::anyhow!("embedder lock poisoned"))?;
            let mut out = m.embed(texts, Some(self.batch))?;
            out.iter_mut().for_each(|v| l2_normalize(v));
            Ok(out)
        }
    }

    /// bge-reranker-v2-m3 cross-encoder. The server loads it lazily on the first `rerank` search.
    pub struct FastReranker {
        inner: Mutex<TextRerank>,
        batch: usize,
    }

    impl FastReranker {
        /// `batch` is the number of (query, passage) pairs per ONNX run: the unfused attention
        /// node needs `batch * 16 heads * len^2 * 4` bytes, so keep it small. `gpu_mem_mib`
        /// caps this session's CUDA arena (0 = unlimited).
        pub fn new(device: Device, batch: usize, gpu_mem_mib: usize) -> Result<Self> {
            let opts = RerankInitOptions::new(RerankerModel::BGERerankerV2M3)
                .with_show_download_progress(true)
                .with_max_length(MAX_TOKENS)
                .with_execution_providers(providers(device, gpu_mem_mib));
            Ok(FastReranker {
                inner: Mutex::new(TextRerank::try_new(opts)?),
                batch: batch.max(1),
            })
        }
    }

    impl super::Reranker for FastReranker {
        fn score(&self, query: &str, docs: &[String]) -> Result<Vec<f32>> {
            let mut m = self
                .inner
                .lock()
                .map_err(|_| anyhow::anyhow!("reranker lock poisoned"))?;
            let refs: Vec<&str> = docs.iter().map(String::as_str).collect();
            let res = m.rerank(query, refs, false, Some(self.batch))?;
            let mut scores = vec![0f32; docs.len()];
            for r in res {
                scores[r.index] = r.score;
            }
            Ok(scores)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_embedder_is_deterministic_and_similar() {
        let e = HashEmbedder::new(128);
        let v = e
            .embed(&[
                "Rydberg atom electrometry".into(),
                "Rydberg atom electrometry".into(),
                "polish scan of philosophy".into(),
            ])
            .unwrap();
        assert_eq!(v[0], v[1]);
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
        assert!((dot(&v[0], &v[0]) - 1.0).abs() < 1e-5);
        assert!(dot(&v[0], &v[2]) < 0.5);
    }
}
