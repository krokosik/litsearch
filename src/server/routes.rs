//! HTTP routes (`/v1/...`). Blocking work (embedding, SQLite, tantivy, OCR) runs on tokio's
//! blocking pool; handlers only await it.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;

use super::AppState;
use crate::api::*;
use crate::search::{self, SearchOptions};
use crate::{local, mdcache, ocr, pdf, vault};

type S = State<Arc<AppState>>;

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/v1/health", get(health))
        .route("/v1/search", post(search_route))
        .route("/v1/get/{key}", get(get_paper))
        .route("/v1/similar", post(similar))
        .route("/v1/status", get(status))
        .route("/v1/index", post(index))
        .route("/v1/index/status", get(index_status))
        .route(
            "/v1/ocr",
            post(ocr_route).layer(DefaultBodyLimit::max(OCR_BODY_LIMIT)),
        )
        .with_state(state)
}

pub struct ApiError {
    status: StatusCode,
    error: &'static str,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, error: &'static str, message: impl Into<String>) -> Self {
        ApiError {
            status,
            error,
            message: message.into(),
        }
    }
    fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }
    fn internal(e: impl std::fmt::Display) -> Self {
        tracing::error!("internal error: {e}");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(ErrorBody {
                error: self.error.into(),
                message: self.message,
            }),
        )
            .into_response()
    }
}

/// Run blocking work; flatten join errors and anyhow errors into a 500.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(ApiError::internal)?
        .map_err(|e| ApiError::internal(format!("{e:#}")))
}

async fn health(State(s): S) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".into(),
        server_version: SERVER_VERSION.into(),
        api_version: API_VERSION,
        model: s.embedder.id().into(),
        device: s.device.clone(),
        ocr_available: ocr::AVAILABLE,
        indexing: s.queue.is_busy(),
        uptime_s: s.started.elapsed().as_secs(),
    })
}

async fn search_route(
    State(s): S,
    Json(req): Json<SearchRequest>,
) -> Result<Json<SearchResponse>, ApiError> {
    if req.query.trim().is_empty() {
        return Err(ApiError::bad("empty query"));
    }
    if req.rerank && s.reranker.is_none() {
        return Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "rerank_unavailable",
            "this server has no reranker configured",
        ));
    }
    let snap = s.snapshot.get();
    let emb = s.embedder.clone();
    let state = s.clone();
    let r = blocking(move || {
        let t = Instant::now();
        let mut o = SearchOptions::new(&req.query);
        o.mode = req.mode;
        o.limit = req.limit.clamp(1, 100);
        o.per_paper = req.per_paper.clamp(1, 20);
        o.filters = req.filters;
        let hits = if req.rerank {
            // Load first (slow, once), retrieve under the store lock, score without it.
            let lazy = state.reranker.as_ref().expect("checked above");
            let rr = lazy.get()?;
            let cands = {
                let st = snap.lock();
                search::search_candidates(&st.meta, &st.vectors, &st.bm25, emb.as_ref(), &o)?
            };
            match search::rerank(cands, &req.query, rr.as_ref(), o.per_paper, o.limit) {
                Ok(h) => {
                    lazy.touch();
                    h
                }
                Err(e) => {
                    // E.g. a GPU out-of-memory error: free the session, reload on next use.
                    lazy.invalidate(&rr);
                    return Err(e.context(
                        "reranking failed (the reranker was unloaded and reloads on the next rerank search)",
                    ));
                }
            }
        } else {
            let st = snap.lock();
            search::search(&st.meta, &st.vectors, &st.bm25, emb.as_ref(), &o)?
        };
        Ok(SearchResponse {
            hits,
            took_ms: t.elapsed().as_secs_f64() * 1000.0,
            generation: snap.generation,
        })
    })
    .await?;
    Ok(Json(r))
}

async fn get_paper(State(s): S, Path(key): Path<String>) -> Result<Json<GetResponse>, ApiError> {
    let cfg = s.cfg.clone();
    let k = key.clone();
    match blocking(move || local::get(&cfg, &k)).await? {
        Some(g) => Ok(Json(g)),
        None => Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("no note for `{key}`"),
        )),
    }
}

async fn similar(
    State(s): S,
    Json(req): Json<SimilarRequest>,
) -> Result<Json<SimilarResponse>, ApiError> {
    let snap = s.snapshot.get();
    let key = req.key.clone();
    let r = blocking(move || {
        let t = Instant::now();
        let st = snap.lock();
        let hits = search::similar(
            &st.meta,
            &st.vectors,
            &req.key,
            req.limit.clamp(1, 100),
            200,
        )?;
        Ok(hits.map(|hits| SimilarResponse {
            key: req.key.clone(),
            hits,
            took_ms: t.elapsed().as_secs_f64() * 1000.0,
            generation: snap.generation,
        }))
    })
    .await?;
    r.map(Json).ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "not_indexed",
            format!("`{key}` is not in the index"),
        )
    })
}

async fn status(State(s): S) -> Result<Json<StatusResponse>, ApiError> {
    let snap = s.snapshot.get();
    let cfg = s.cfg.clone();
    let model = s.embedder.id().to_string();
    let device = s.device.clone();
    let watcher = s.watching.load(Ordering::Relaxed);
    let indexer = s.queue.status(None);
    let r = blocking(move || {
        let md_files = std::fs::read_dir(cfg.md_dir())
            .map(|d| {
                d.filter_map(|e| e.ok())
                    .filter(|e| e.path().extension().is_some_and(|x| x == "md"))
                    .count()
            })
            .unwrap_or(0);
        let notes = vault::scan(&cfg).map(|v| v.len()).unwrap_or(0);
        let st = snap.lock();
        let papers = st.meta.all_papers()?;
        let stale_md: Vec<String> = papers
            .iter()
            .filter(|p| {
                p.has_pdf
                    && mdcache::needs_regen(
                        &cfg.md_path(&p.key),
                        p.pdf_sha.as_deref().unwrap_or(""),
                        false,
                    )
            })
            .map(|p| p.key.clone())
            .collect();
        Ok(StatusResponse {
            server_version: SERVER_VERSION.into(),
            api_version: API_VERSION,
            vault: cfg.vault.display().to_string(),
            state_dir: cfg.state_dir.display().to_string(),
            model,
            device,
            ocr_available: ocr::AVAILABLE,
            notes,
            md_files,
            papers_indexed: papers.len() as i64,
            passages: st.meta.passage_count()?,
            ocr_pages: papers.iter().map(|p| p.ocr_pages).sum(),
            stale_md,
            last_index: st.meta.get_info("last_index")?,
            vector_rows: st.vectors.count(),
            vector_tombstones: st.vectors.tombstones(),
            vector_file_bytes: std::fs::metadata(cfg.vectors_path())
                .map(|m| m.len())
                .unwrap_or(0),
            generation: snap.generation,
            watcher,
            indexer,
        })
    })
    .await?;
    Ok(Json(r))
}

async fn index(
    State(s): S,
    Json(req): Json<IndexRequest>,
) -> Result<Json<IndexResponse>, ApiError> {
    if req.papers.as_ref().is_some_and(|p| p.is_empty()) {
        return Err(ApiError::bad(
            "`papers` is empty; omit it to index everything",
        ));
    }
    Ok(Json(s.queue.enqueue(req, "api")))
}

#[derive(Deserialize)]
struct JobQuery {
    job: Option<u64>,
}

async fn index_status(State(s): S, Query(q): Query<JobQuery>) -> Json<IndexStatusResponse> {
    Json(s.queue.status(q.job))
}

#[derive(Deserialize)]
struct OcrQuery {
    /// Comma-separated 1-based pages; default: the pages the extractor flags.
    pages: Option<String>,
    #[serde(default)]
    force: Option<String>,
}

async fn ocr_route(
    State(s): S,
    Query(q): Query<OcrQuery>,
    body: Bytes,
) -> Result<Json<OcrResponse>, ApiError> {
    if !body.starts_with(b"%PDF") {
        return Err(ApiError::bad("body is not a PDF"));
    }
    if s.ocr_fn.is_none() && !ocr::AVAILABLE {
        return Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "ocr_unavailable",
            "this server was built without OCR",
        ));
    }
    let pages: Vec<u32> = match &q.pages {
        Some(p) => p
            .split(',')
            .filter(|x| !x.trim().is_empty())
            .map(|x| x.trim().parse::<u32>())
            .collect::<Result<_, _>>()
            .map_err(|_| ApiError::bad("`pages` must be a comma-separated list of page numbers"))?,
        None => vec![],
    };
    let force = q
        .force
        .as_deref()
        .is_some_and(|f| matches!(f, "1" | "true" | "yes"));
    let ocr_fn = s.ocr_fn.clone();
    let permit = s.ocr_slots.acquire().await.map_err(ApiError::internal)?;
    // The permit is held across the blocking call below by keeping it alive in this scope.
    let r = blocking(move || {
        let t = Instant::now();
        let pages = if pages.is_empty() {
            pdf::extract_native(&body)?.pages_needing_ocr
        } else {
            pages
        };
        if pages.is_empty() {
            return Ok(OcrResponse {
                pages: vec![],
                markdown: String::new(),
                elapsed_s: t.elapsed().as_secs_f64(),
            });
        }
        let res = match &ocr_fn {
            Some(f) => f(&body, &pages, force)?,
            None => ocr::ocr_pages(&body, &pages, force)?,
        };
        let mut markdown = String::new();
        let out: Vec<OcrPageOut> = res
            .into_iter()
            .map(|(page, p)| {
                if p.from_ocr {
                    match p.confidence {
                        Some(c) => markdown
                            .push_str(&format!("<!-- page {page} (ocr, conf {c:.2}) -->\n\n")),
                        None => markdown.push_str(&format!("<!-- page {page} (ocr) -->\n\n")),
                    }
                    markdown.push_str(p.text.trim());
                    markdown.push_str("\n\n");
                }
                OcrPageOut {
                    page,
                    text: p.text,
                    confidence: p.confidence,
                    from_ocr: p.from_ocr,
                }
            })
            .collect();
        Ok(OcrResponse {
            pages: out,
            markdown,
            elapsed_s: t.elapsed().as_secs_f64(),
        })
    })
    .await;
    drop(permit);
    Ok(Json(r?))
}
