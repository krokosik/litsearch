//! A flat f32 vector file with a header, memory-mapped rows, appends, tombstones and
//! compaction. It also runs rayon brute-force cosine search over an optional allow-set.
//!
//! Layout: 128-byte header (`LITVEC01`, dim u32, count u64, model id padded to 64 bytes),
//! then `count * dim` little-endian f32. Tombstones live in a sidecar `<file>.tomb`
//! (one byte per row, 1 = dead) so the vector file itself is append-only.

use anyhow::{Context, Result, bail};
use memmap2::Mmap;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"LITVEC01";
const HEADER: usize = 128;
const MODEL_LEN: usize = 64;

pub struct VectorStore {
    path: PathBuf,
    dim: usize,
    model: String,
    count: usize,
    mmap: Option<Mmap>,
    dead: Vec<bool>,
}

fn tomb_path(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".tomb");
    PathBuf::from(s)
}

fn header_bytes(dim: usize, count: usize, model: &str) -> [u8; HEADER] {
    let mut h = [0u8; HEADER];
    h[..8].copy_from_slice(MAGIC);
    h[8..12].copy_from_slice(&(dim as u32).to_le_bytes());
    h[12..20].copy_from_slice(&(count as u64).to_le_bytes());
    let m = model.as_bytes();
    let n = m.len().min(MODEL_LEN);
    h[20..20 + n].copy_from_slice(&m[..n]);
    h
}

impl VectorStore {
    /// Open or create. Fails when an existing file was built with a different dim or model.
    pub fn open(path: &Path, dim: usize, model: &str) -> Result<VectorStore> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        if !path.exists() {
            std::fs::write(path, header_bytes(dim, 0, model))?;
            std::fs::write(tomb_path(path), [])?;
        }
        let f = File::open(path)?;
        let mut h = [0u8; HEADER];
        f.read_exact_at(&mut h, 0).context("vector file header")?;
        if &h[..8] != MAGIC {
            bail!("{} is not a litsearch vector file", path.display());
        }
        let fdim = u32::from_le_bytes(h[8..12].try_into().unwrap()) as usize;
        let count = u64::from_le_bytes(h[12..20].try_into().unwrap()) as usize;
        let fmodel = String::from_utf8_lossy(&h[20..20 + MODEL_LEN])
            .trim_end_matches('\0')
            .to_string();
        let want = &model[..model.len().min(MODEL_LEN)];
        if fdim != dim || fmodel != want {
            bail!(
                "vector file was built with model `{fmodel}` dim {fdim}, but the embedder is `{model}` dim {dim}; reindex with --full after removing {}",
                path.display()
            );
        }
        let mut dead = std::fs::read(tomb_path(path))
            .unwrap_or_default()
            .into_iter()
            .map(|b| b != 0)
            .collect::<Vec<_>>();
        dead.resize(count, false);
        let mut s = VectorStore {
            path: path.to_path_buf(),
            dim,
            model: model.to_string(),
            count,
            mmap: None,
            dead,
        };
        s.remap()?;
        Ok(s)
    }

    fn remap(&mut self) -> Result<()> {
        self.mmap = if self.count == 0 {
            None
        } else {
            let f = File::open(&self.path)?;
            // SAFETY: the file is only appended to by this process and remapped afterwards;
            // readers never see rows beyond `count`.
            Some(unsafe { Mmap::map(&f)? })
        };
        Ok(())
    }

    pub fn dim(&self) -> usize {
        self.dim
    }
    pub fn model(&self) -> &str {
        &self.model
    }
    /// Total rows, including tombstoned ones.
    pub fn count(&self) -> usize {
        self.count
    }
    pub fn tombstones(&self) -> usize {
        self.dead.iter().filter(|d| **d).count()
    }
    pub fn live(&self) -> usize {
        self.count - self.tombstones()
    }

    fn row(&self, i: usize) -> &[f32] {
        let m = self.mmap.as_ref().expect("row() on empty store");
        let bytes = &m[HEADER + i * self.dim * 4..HEADER + (i + 1) * self.dim * 4];
        // SAFETY: file offset is 4-aligned (128 + multiples of 4) and mmap is page aligned;
        // f32 has no invalid bit patterns; little-endian host assumed (x86_64/aarch64).
        unsafe { std::slice::from_raw_parts(bytes.as_ptr() as *const f32, self.dim) }
    }

    pub fn get(&self, row: usize) -> Option<&[f32]> {
        (row < self.count && self.mmap.is_some()).then(|| self.row(row))
    }

    /// Append vectors; returns the first assigned row.
    pub fn append(&mut self, vecs: &[Vec<f32>]) -> Result<usize> {
        let first = self.count;
        if vecs.is_empty() {
            return Ok(first);
        }
        let mut buf = Vec::with_capacity(vecs.len() * self.dim * 4);
        for v in vecs {
            if v.len() != self.dim {
                bail!("vector has dim {}, store has {}", v.len(), self.dim);
            }
            for x in v {
                buf.extend_from_slice(&x.to_le_bytes());
            }
        }
        let mut f = OpenOptions::new().append(true).open(&self.path)?;
        f.write_all(&buf)?;
        f.sync_data()?;
        self.count += vecs.len();
        let f = OpenOptions::new().write(true).open(&self.path)?;
        f.write_all_at(&header_bytes(self.dim, self.count, &self.model), 0)?;
        self.dead.resize(self.count, false);
        self.remap()?;
        self.save_tombstones()?;
        Ok(first)
    }

    pub fn tombstone(&mut self, rows: &[usize]) -> Result<()> {
        for &r in rows {
            if r < self.dead.len() {
                self.dead[r] = true;
            }
        }
        self.save_tombstones()
    }

    fn save_tombstones(&self) -> Result<()> {
        let bytes: Vec<u8> = self.dead.iter().map(|d| *d as u8).collect();
        std::fs::write(tomb_path(&self.path), bytes)?;
        Ok(())
    }

    /// Rewrite the file without tombstoned rows. Returns old row -> new row for survivors.
    pub fn compact(&mut self) -> Result<HashMap<usize, usize>> {
        let tmp = self.path.with_extension("compact.tmp");
        let mut map = HashMap::new();
        {
            let mut f = File::create(&tmp)?;
            let live: usize = self.live();
            f.write_all(&header_bytes(self.dim, live, &self.model))?;
            for i in 0..self.count {
                if self.dead[i] {
                    continue;
                }
                map.insert(i, map.len());
                let r = self.row(i);
                let mut b = Vec::with_capacity(self.dim * 4);
                r.iter().for_each(|x| b.extend_from_slice(&x.to_le_bytes()));
                f.write_all(&b)?;
            }
            f.sync_data()?;
        }
        self.mmap = None;
        std::fs::rename(&tmp, &self.path)?;
        self.count = map.len();
        self.dead = vec![false; self.count];
        self.save_tombstones()?;
        self.remap()?;
        Ok(map)
    }

    /// Brute-force cosine search (rows are expected L2-normalised; the query is normalised here).
    /// `allow` restricts candidates to those rows; tombstoned rows never match.
    pub fn search(
        &self,
        query: &[f32],
        k: usize,
        allow: Option<&HashSet<usize>>,
    ) -> Vec<(usize, f32)> {
        if self.mmap.is_none() || k == 0 || query.len() != self.dim {
            return vec![];
        }
        let mut q = query.to_vec();
        crate::embed::l2_normalize(&mut q);
        let score = |i: usize| -> f32 { self.row(i).iter().zip(&q).map(|(a, b)| a * b).sum() };
        let mut all: Vec<(usize, f32)> = match allow {
            Some(set) => set
                .par_iter()
                .copied()
                .filter(|&i| i < self.count && !self.dead[i])
                .map(|i| (i, score(i)))
                .collect(),
            None => (0..self.count)
                .into_par_iter()
                .filter(|&i| !self.dead[i])
                .map(|i| (i, score(i)))
                .collect(),
        };
        all.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.0.cmp(&b.0))
        });
        all.truncate(k);
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(dim: usize, i: usize) -> Vec<f32> {
        let mut v = vec![0.0; dim];
        v[i] = 1.0;
        v
    }

    #[test]
    fn append_search_allow_tombstone_compact_reopen() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("v.bin");
        let mut s = VectorStore::open(&p, 4, "m").unwrap();
        assert_eq!(s.append(&[unit(4, 0), unit(4, 1)]).unwrap(), 0);
        assert_eq!(
            s.append(&[unit(4, 2), vec![0.9, 0.1, 0.0, 0.0]]).unwrap(),
            2
        );
        let r = s.search(&[1.0, 0.0, 0.0, 0.0], 2, None);
        assert_eq!(r[0].0, 0);
        assert_eq!(r[1].0, 3);
        // allow-set
        let allow: HashSet<usize> = [1, 2, 3].into();
        assert_eq!(s.search(&[1.0, 0.0, 0.0, 0.0], 1, Some(&allow))[0].0, 3);
        // tombstone survives reopen
        s.tombstone(&[0]).unwrap();
        drop(s);
        let mut s = VectorStore::open(&p, 4, "m").unwrap();
        assert_eq!((s.count(), s.tombstones(), s.live()), (4, 1, 3));
        assert_eq!(s.search(&[1.0, 0.0, 0.0, 0.0], 1, None)[0].0, 3);
        let map = s.compact().unwrap();
        assert_eq!(map[&3], 2);
        assert_eq!(s.count(), 3);
        assert_eq!(s.search(&[1.0, 0.0, 0.0, 0.0], 1, None)[0].0, 2);
        // wrong model rejected
        assert!(VectorStore::open(&p, 4, "other").is_err());
        assert!(VectorStore::open(&p, 8, "m").is_err());
    }
}
