//! Shared request/response types for the HTTP API (`/v1/...`), used by the server and the client.
//!
//! Endpoints (all JSON unless noted):
//!
//! | method | path                | request                                   | response               |
//! |--------|---------------------|-------------------------------------------|------------------------|
//! | GET    | `/v1/health`        |                                           | [`HealthResponse`]     |
//! | POST   | `/v1/search`        | [`SearchRequest`]                         | [`SearchResponse`]     |
//! | GET    | `/v1/get/{key}`     |                                           | [`GetResponse`]        |
//! | POST   | `/v1/similar`       | [`SimilarRequest`]                        | [`SimilarResponse`]    |
//! | GET    | `/v1/status`        |                                           | [`StatusResponse`]     |
//! | POST   | `/v1/index`         | [`IndexRequest`]                          | [`IndexResponse`]      |
//! | GET    | `/v1/index/status`  | query `?job=<id>` (optional)              | [`IndexStatusResponse`]|
//! | POST   | `/v1/ocr`           | raw PDF bytes, query `?pages=3,4&force=1` | [`OcrResponse`]        |
//!
//! Errors are `{"error": "<code>", "message": "..."}` with a matching HTTP status.

use serde::{Deserialize, Serialize};

pub const API_VERSION: u32 = 1;
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Largest accepted `/v1/ocr` body.
pub const OCR_BODY_LIMIT: usize = 100 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Hybrid,
    Semantic,
    Keyword,
}

impl std::str::FromStr for Mode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "hybrid" => Ok(Mode::Hybrid),
            "semantic" => Ok(Mode::Semantic),
            "keyword" => Ok(Mode::Keyword),
            o => Err(format!("unknown mode `{o}` (hybrid|semantic|keyword)")),
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Filters {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year_from: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year_to: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_pdf: Option<bool>,
}

impl Filters {
    pub fn is_empty(&self) -> bool {
        self.tag.is_none()
            && self.topic.is_none()
            && self.project.is_none()
            && self.status.is_none()
            && self.year_from.is_none()
            && self.year_to.is_none()
            && self.has_pdf.is_none()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hit {
    pub citekey: String,
    pub title: String,
    pub authors: Vec<String>,
    pub year: Option<i32>,
    pub score: f32,
    /// pdf | ocr | abstract | notes
    pub source: String,
    /// `3` or `3-4`; absent for abstract/notes passages without pages.
    pub pages: Option<String>,
    pub passage: String,
    pub note_path: String,
    pub wikilink: String,
}

fn d_limit() -> usize {
    10
}
fn d_per_paper() -> usize {
    2
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchRequest {
    pub query: String,
    #[serde(default)]
    pub mode: Mode,
    #[serde(default = "d_limit")]
    pub limit: usize,
    #[serde(default = "d_per_paper")]
    pub per_paper: usize,
    #[serde(default)]
    pub filters: Filters,
    /// Re-score the hybrid top `max(30, limit * 3)` passages with the bge-reranker-v2-m3
    /// cross-encoder (server-side, loaded on first use; slower, more precise).
    #[serde(default)]
    pub rerank: bool,
}

impl SearchRequest {
    pub fn new(query: &str) -> Self {
        SearchRequest {
            query: query.into(),
            mode: Mode::Hybrid,
            limit: d_limit(),
            per_paper: d_per_paper(),
            filters: Filters::default(),
            rerank: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResponse {
    pub hits: Vec<Hit>,
    pub took_ms: f64,
    /// Index snapshot the query ran against (increases after each published index run).
    pub generation: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimilarRequest {
    pub key: String,
    #[serde(default = "d_limit")]
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimilarResponse {
    pub key: String,
    pub hits: Vec<Hit>,
    pub took_ms: f64,
    pub generation: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GetResponse {
    pub citekey: String,
    pub title: String,
    pub authors: Vec<String>,
    pub year: Option<i32>,
    pub venue: Option<String>,
    pub doi: Option<String>,
    #[serde(rename = "abstract")]
    pub abstract_text: Option<String>,
    pub tags: Vec<String>,
    pub status: String,
    pub notes: String,
    pub key_points: String,
    pub annotations: Vec<crate::vault::Annotation>,
    pub has_pdf: bool,
    pub pages: Option<usize>,
    pub ocr_pages: Option<Vec<u32>>,
    pub note_path: String,
    pub wikilink: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub server_version: String,
    pub api_version: u32,
    pub model: String,
    pub device: String,
    pub ocr_available: bool,
    pub indexing: bool,
    pub uptime_s: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IndexRequest {
    /// Re-extract and re-embed everything selected, ignoring change detection.
    #[serde(default)]
    pub full: bool,
    /// Citekeys to (re)index; `None` means the whole vault.
    #[serde(default)]
    pub papers: Option<Vec<String>>,
    /// `auto` (default), `off` or `force`.
    #[serde(default)]
    pub ocr: Option<crate::pdf::OcrMode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexResponse {
    pub job_id: u64,
    /// True when the request was merged into a job that was already waiting in the queue.
    pub coalesced: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobState {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct IndexSummary {
    pub scanned: usize,
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub md_written: usize,
    pub md_reused: usize,
    pub passages_added: usize,
    pub ocr_pages: usize,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    pub elapsed_s: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobInfo {
    pub id: u64,
    pub state: JobState,
    /// api | watch | startup
    pub sources: Vec<String>,
    pub full: bool,
    /// `None` means the whole vault.
    pub papers: Option<Vec<String>>,
    pub queued_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub summary: Option<IndexSummary>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexStatusResponse {
    pub running: Option<JobInfo>,
    pub pending: Option<JobInfo>,
    /// The job asked for with `?job=`.
    pub job: Option<JobInfo>,
    /// Most recent finished jobs, newest first.
    pub recent: Vec<JobInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusResponse {
    pub server_version: String,
    pub api_version: u32,
    pub vault: String,
    pub state_dir: String,
    pub model: String,
    pub device: String,
    pub ocr_available: bool,
    pub notes: usize,
    pub md_files: usize,
    pub papers_indexed: i64,
    pub passages: i64,
    pub ocr_pages: i64,
    /// Papers whose markdown cache is missing or older than their PDF.
    pub stale_md: Vec<String>,
    pub last_index: Option<String>,
    pub vector_rows: usize,
    pub vector_tombstones: usize,
    pub vector_file_bytes: u64,
    pub generation: u64,
    pub watcher: bool,
    pub indexer: IndexStatusResponse,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrPageOut {
    pub page: u32,
    pub text: String,
    pub confidence: Option<f32>,
    /// False when the page kept its native text (the pipeline did not OCR it).
    pub from_ocr: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrResponse {
    pub pages: Vec<OcrPageOut>,
    /// The pages that were actually OCR'd, as page-marked markdown.
    pub markdown: String,
    pub elapsed_s: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
    pub message: String,
}
