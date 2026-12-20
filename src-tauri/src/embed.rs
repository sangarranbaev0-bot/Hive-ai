//! Semantic search over document fragments: multilingual-e5-small (GGUF) run by llama-server,
//! vectors stored in SQLite, merged with the word search by reciprocal rank fusion.
use crate::docs::Hit;
use rusqlite::{params, Connection};

pub const FILE: &str = "multilingual-e5-small-q8_0.gguf";
pub const URL: &str = "https://huggingface.co/TwinSunsLLC/multilingual-e5-small-gguf/resolve/main/multilingual-e5-small-q8_0.gguf";

#[derive(Default)]
pub struct Embedder {
    pub srv: crate::runtime::Server,
}

pub fn to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

pub fn from_blob(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

pub fn normalize(mut v: Vec<f32>) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        v.iter_mut().for_each(|x| *x /= n);
    }
    v
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// E5 wants "query: " / "passage: " in front of the text; the text is capped to stay inside the 1024-token window.
pub async fn embed(port: u16, text: &str, prefix: &str) -> Result<Vec<f32>, String> {
    let input = format!("{prefix}{}", text.chars().take(1500).collect::<String>());
    let r = crate::runtime::local()
        .post(format!("http://127.0.0.1:{port}/v1/embeddings"))
        .timeout(std::time::Duration::from_secs(60))
        .json(&serde_json::json!({ "input": input }))
        .send()
        .await
        .map_err(crate::runtime::err)?;
    let v: serde_json::Value = r.json().await.map_err(crate::runtime::err)?;
    let a = v["data"][0]["embedding"].as_array().ok_or_else(|| format!("Сервер эмбеддингов не вернул вектор: {}", v.to_string().chars().take(200).collect::<String>()))?;
    Ok(normalize(a.iter().filter_map(|x| x.as_f64().map(|f| f as f32)).collect()))
}

/// Chunks that have no vector yet: (chunk rowid, text).
pub fn missing(c: &Connection, limit: i64) -> rusqlite::Result<Vec<(i64, String)>> {
    c.prepare("SELECT c.rowid, c.text FROM chunks c LEFT JOIN chunk_vec v ON v.cid = c.rowid WHERE v.cid IS NULL LIMIT ?1")?
        .query_map([limit], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

pub fn store(c: &Connection, cid: i64, v: &[f32]) -> rusqlite::Result<()> {
    c.execute("INSERT OR REPLACE INTO chunk_vec(cid, v) VALUES (?1, ?2)", params![cid, to_blob(v)]).map(|_| ())
}

/// (chunks, chunks with a vector)
pub fn counts(c: &Connection) -> (i64, i64) {
    let n = |q: &str| c.query_row(q, [], |r| r.get(0)).unwrap_or(0);
    (n("SELECT count(*) FROM chunks"), n("SELECT count(*) FROM chunk_vec"))
}

/// Nearest fragments to the query vector, brute force (fine for tens of thousands of fragments).
pub fn vector_rank(c: &Connection, q: &[f32], project: Option<i64>, k: usize) -> Result<Vec<Hit>, String> {
    let mut s = c
        .prepare("SELECT v.cid, v.v FROM chunk_vec v JOIN chunks ON chunks.rowid = v.cid JOIN docs d ON d.id = chunks.doc_id WHERE d.project_id IS ?1")
        .map_err(|e| e.to_string())?;
    let mut scored: Vec<(f32, i64)> = s
        .query_map([project], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)))
        .map_err(|e| e.to_string())?
        .filter_map(|r| r.ok())
        .map(|(cid, b)| (dot(q, &from_blob(&b)), cid))
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.truncate(k);
    scored
        .into_iter()
        .filter(|(sc, _)| *sc > 0.3)
        .map(|(_, cid)| {
            c.query_row("SELECT d.id, d.name, d.path, chunks.n, chunks.text FROM chunks JOIN docs d ON d.id = chunks.doc_id WHERE chunks.rowid = ?1", [cid], |r| {
                Ok(Hit { doc_id: r.get(0)?, name: r.get(1)?, path: r.get(2)?, n: r.get(3)?, text: r.get(4)? })
            })
            .map_err(|e| e.to_string())
        })
        .collect()
}

/// Reciprocal rank fusion of the word ranking and the vector ranking.
pub fn fuse(words: Vec<Hit>, vectors: Vec<Hit>, limit: usize) -> Vec<Hit> {
    let mut score: Vec<((i64, i64), f64, Hit)> = Vec::new();
    for list in [words, vectors] {
        for (rank, h) in list.into_iter().enumerate() {
            let w = 1.0 / (60.0 + rank as f64);
            match score.iter_mut().find(|s| s.0 == (h.doc_id, h.n)) {
                Some(s) => s.1 += w,
                None => score.push(((h.doc_id, h.n), w, h)),
            }
        }
    }
    score.sort_by(|a, b| b.1.total_cmp(&a.1));
    score.into_iter().take(limit).map(|s| s.2).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(d: i64, n: i64) -> Hit {
        Hit { doc_id: d, name: format!("d{d}"), path: String::new(), n, text: format!("t{d}-{n}") }
    }

    #[test]
    fn blob_round_trip_and_normalize() {
        let v = normalize(vec![3.0, 4.0]);
        assert!((v[0] - 0.6).abs() < 1e-6 && (v[1] - 0.8).abs() < 1e-6);
        assert_eq!(from_blob(&to_blob(&v)), v);
        assert_eq!(normalize(vec![0.0, 0.0]), vec![0.0, 0.0]);
    }

    #[test]
    fn fusion_prefers_hits_found_by_both() {
        let f = fuse(vec![hit(1, 1), hit(2, 1), hit(3, 1)], vec![hit(4, 1), hit(3, 1)], 3);
        assert_eq!(f[0].doc_id, 3, "found by both lists");
        assert_eq!(f.len(), 3);
    }

    #[test]
    fn vectors_are_stored_ranked_and_cleaned_with_the_document() {
        let dir = std::env::temp_dir().join(format!("nexus-embed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = std::fs::remove_file(dir.join("t.db"));
        let c = crate::db::open(&dir.join("t.db")).unwrap();
        let f = dir.join("a.txt");
        std::fs::write(&f, "Про кварцевый песок.\n").unwrap();
        let g = dir.join("b.txt");
        std::fs::write(&g, "Про цветы в саду.\n").unwrap();
        crate::docs::index_file(&c, &f, None).unwrap();
        crate::docs::index_file(&c, &g, None).unwrap();
        let todo = missing(&c, 10).unwrap();
        assert_eq!(todo.len(), 2);
        for (cid, t) in &todo {
            store(&c, *cid, &normalize(if t.contains("песок") { vec![1.0, 0.1] } else { vec![0.1, 1.0] })).unwrap();
        }
        assert!(missing(&c, 10).unwrap().is_empty());
        assert_eq!(counts(&c), (2, 2));
        let r = vector_rank(&c, &normalize(vec![1.0, 0.0]), None, 1).unwrap();
        assert_eq!(r.len(), 1);
        assert!(r[0].text.contains("песок"));
        // re-indexing and removing a document drops its vectors
        let id = crate::docs::list(&c, None).unwrap().iter().find(|d| d.name == "a.txt").unwrap().id;
        crate::docs::remove(&c, id).unwrap();
        assert_eq!(counts(&c), (1, 1));
        crate::docs::index_file(&c, &g, None).unwrap();
        assert_eq!(counts(&c), (1, 0), "new chunk, no vector yet");
    }
}
