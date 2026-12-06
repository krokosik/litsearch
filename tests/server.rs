#![cfg(feature = "server")]
//! The HTTP server on 127.0.0.1 with the fixture vault and the hash embedder, driven through
//! the library client.

use litsearch::api::*;
use litsearch::client::{Client, ClientError};
use litsearch::config::Config;
use litsearch::embed::HashEmbedder;
use litsearch::pdf::OcrMode;
use litsearch::server::{self, ServerHandle, ServerOptions};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if src.is_dir() {
            if e.file_name() == ".litsearch" {
                continue;
            }
            copy_dir(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    rt: tokio::runtime::Runtime,
    cfg: Config,
    handle: Option<ServerHandle>,
    client: Client,
}

impl Fixture {
    fn start(watch: bool) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().join("vault");
        copy_dir(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/vault"),
            &vault,
        );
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
        opts.watch = watch;
        opts.scan = false;
        opts.ocr = OcrMode::Off;
        opts.debounce = Duration::from_millis(200);
        let handle = rt
            .block_on(server::start(opts, Arc::new(HashEmbedder::default())))
            .unwrap();
        let client = Client::new(format!("http://{}", handle.addr));
        Fixture {
            _dir: dir,
            rt,
            cfg,
            handle: Some(handle),
            client,
        }
    }

    fn index_and_wait(&self, req: IndexRequest) -> JobInfo {
        let r = self.client.index(&req).unwrap();
        wait_job(&self.client, r.job_id)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            let _ = self.rt.block_on(h.shutdown());
        }
    }
}

fn wait_job(c: &Client, id: u64) -> JobInfo {
    let t = Instant::now();
    loop {
        let st = c.index_status(Some(id)).unwrap();
        if let Some(j) = st.job
            && matches!(
                j.state,
                JobState::Done | JobState::Failed | JobState::Cancelled
            )
        {
            return j;
        }
        assert!(
            t.elapsed() < Duration::from_secs(60),
            "job {id} did not finish"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn keyword(q: &str) -> SearchRequest {
    let mut r = SearchRequest::new(q);
    r.mode = Mode::Keyword;
    r
}

#[test]
fn search_status_index_over_http() {
    let f = Fixture::start(false);
    let c = &f.client;

    let h = c.health().unwrap();
    assert_eq!(h.status, "ok");
    assert_eq!(h.api_version, API_VERSION);
    assert_eq!(h.server_version, SERVER_VERSION);
    assert!(h.model.starts_with("hash"));

    // empty index: no hits, status reports zero papers
    assert!(c.search(&keyword("comb")).unwrap().hits.is_empty());
    let st = c.status().unwrap();
    assert_eq!((st.papers_indexed, st.notes), (0, 3));
    assert_eq!(st.generation, 1);

    // bad requests
    match c.search(&SearchRequest::new("  ")) {
        Err(ClientError::Api { status: 400, .. }) => {}
        other => panic!("expected 400, got {other:?}"),
    }
    match c.index(&IndexRequest {
        papers: Some(vec![]),
        ..Default::default()
    }) {
        Err(ClientError::Api { status: 400, .. }) => {}
        other => panic!("expected 400, got {other:?}"),
    }

    // index everything and wait
    let j = f.index_and_wait(IndexRequest::default());
    assert_eq!(j.state, JobState::Done, "{j:?}");
    let sum = j.summary.unwrap();
    assert_eq!((sum.added, sum.errors.len()), (3, 0), "{sum:?}");

    let st = c.status().unwrap();
    assert_eq!(st.papers_indexed, 3);
    assert!(st.passages > 0 && st.generation > 1);
    assert!(st.last_index.is_some());
    assert!(!st.indexer.recent.is_empty());

    // search sees the new snapshot
    let r = c.search(&keyword("fiber loop comb generator")).unwrap();
    assert_eq!(r.hits[0].citekey, "doe1999combloop");
    assert_eq!(r.hits[0].wikilink, "[[@doe1999combloop]]");
    assert_eq!(r.generation, st.generation);
    let mut req = SearchRequest::new("matrix congruence");
    req.filters.has_pdf = Some(false);
    let r = c.search(&req).unwrap();
    assert!(!r.hits.is_empty() && r.hits.iter().all(|h| h.citekey == "poe2025matrices"));
    // hybrid works too
    assert!(
        !c.search(&SearchRequest::new("comb generation"))
            .unwrap()
            .hits
            .is_empty()
    );

    // get / similar
    let g = c.get_paper("doe1999combloop").unwrap();
    assert_eq!(g.citekey, "doe1999combloop");
    assert!(g.has_pdf && g.pages.is_some());
    match c.get_paper("nope") {
        Err(ClientError::Api { status: 404, .. }) => {}
        other => panic!("expected 404, got {other:?}"),
    }
    let s = c
        .similar(&SimilarRequest {
            key: "doe1999combloop".into(),
            limit: 5,
        })
        .unwrap();
    assert!(s.hits.iter().all(|h| h.citekey != "doe1999combloop"));
    match c.similar(&SimilarRequest {
        key: "nope".into(),
        limit: 5,
    }) {
        Err(ClientError::Api { status: 404, .. }) => {}
        other => panic!("expected 404, got {other:?}"),
    }

    // an unchanged re-run publishes nothing
    let gen_before = c.status().unwrap().generation;
    let j = f.index_and_wait(IndexRequest::default());
    assert_eq!(j.summary.unwrap().unchanged, 3);
    assert_eq!(c.status().unwrap().generation, gen_before);

    // ocr endpoint validates its body (a real OCR run needs the models)
    match c.ocr(b"not a pdf", &[], false) {
        Err(ClientError::Api { status: 400, .. }) => {}
        other => panic!("expected 400, got {other:?}"),
    }
}

#[test]
fn search_works_while_indexing_runs() {
    let f = Fixture::start(false);
    f.index_and_wait(IndexRequest::default());
    let addr = f.handle.as_ref().unwrap().addr;
    let searcher = std::thread::spawn(move || {
        let c = Client::new(format!("http://{addr}"));
        let mut n = 0;
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(1500) {
            let r = c.search(&keyword("fiber loop comb generator")).unwrap();
            assert_eq!(r.hits[0].citekey, "doe1999combloop");
            n += 1;
        }
        n
    });
    // two full re-indexes back to back while the searcher hammers the server
    for _ in 0..2 {
        let j = f.index_and_wait(IndexRequest {
            full: true,
            ..Default::default()
        });
        assert_eq!(j.state, JobState::Done, "{j:?}");
    }
    assert!(searcher.join().unwrap() > 0);
}

#[test]
fn watcher_reindexes_touched_note_and_ignores_syncthing_temp_files() {
    let f = Fixture::start(true);
    let c = &f.client;
    f.index_and_wait(IndexRequest::default());
    assert!(c.search(&keyword("zebra quokka")).unwrap().hits.is_empty());
    assert!(c.status().unwrap().watcher);
    let jobs_before = c.index_status(None).unwrap().recent.len();

    // Syncthing temp files and our own cache writes must not queue anything.
    let papers = f.cfg.papers_dir();
    std::fs::write(papers.join(".syncthing.@poe2025matrices.md.tmp"), "x").unwrap();
    std::fs::write(papers.join("~syncthing~@poe2025matrices.md.tmp"), "x").unwrap();
    std::fs::create_dir_all(f.cfg.md_dir()).unwrap();
    std::fs::write(f.cfg.md_dir().join("touch.md"), "x").unwrap();
    std::thread::sleep(Duration::from_millis(800));
    let st = c.index_status(None).unwrap();
    assert_eq!(st.recent.len(), jobs_before, "{st:?}");
    assert!(st.running.is_none() && st.pending.is_none());

    // Edit a note: the watcher queues a reindex of just that paper.
    let p = litsearch::vault::note_path_for(&f.cfg, "poe2025matrices");
    let text = std::fs::read_to_string(&p).unwrap();
    std::fs::write(
        &p,
        text.replacen(
            "## Key points\n",
            "## Key points\n- uses zebra quokka congruence trick\n",
            1,
        ),
    )
    .unwrap();

    let t = Instant::now();
    loop {
        let r = c.search(&keyword("zebra quokka")).unwrap();
        if r.hits
            .first()
            .is_some_and(|h| h.citekey == "poe2025matrices")
        {
            break;
        }
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "watcher never reindexed the note"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let st = c.index_status(None).unwrap();
    let job = st.recent.first().expect("a finished job");
    assert_eq!(job.sources, vec!["watch"]);
    assert_eq!(
        job.papers.as_deref(),
        Some(&["poe2025matrices".to_string()][..])
    );
    let sum = job.summary.as_ref().unwrap();
    assert_eq!((sum.scanned, sum.updated), (1, 1), "{sum:?}");
}
