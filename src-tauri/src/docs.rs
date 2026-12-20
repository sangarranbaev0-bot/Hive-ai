//! File Intelligence: reading documents (PDF, DOCX, XLSX, PPTX and text formats), a local search index (RAG without a model)
//! and re-indexing of changed files. The index is SQLite FTS5 with BM25 ranking; there are no embeddings, so search is by words.
use rusqlite::{params, Connection};
use serde::Serialize;
use std::path::Path;

const MAX_FILE: u64 = 50_000_000;
const MAX_TEXT: usize = 5_000_000;
const MAX_FILES: usize = 1000;
const TEXT_EXT: &[&str] = &[
    "txt", "md", "markdown", "json", "csv", "tsv", "xml", "html", "htm", "log", "yaml", "yml", "toml", "ini", "py", "js", "ts", "tsx", "jsx", "rs", "c", "h", "cpp", "cs", "java", "go", "php", "sql", "swift", "kt", "dart", "sh", "ps1", "bat", "css",
];
const SKIP: &[&str] = &[".git", "node_modules", "target", "dist", "__pycache__", ".venv", ".nexus-trash"];

pub fn supported(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).map_or(false, |e| {
        let e = e.to_lowercase();
        TEXT_EXT.contains(&e.as_str()) || ["pdf", "docx", "xlsx", "pptx"].contains(&e.as_str())
    })
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        match rest.find(';').filter(|&j| j <= 8) {
            Some(j) => {
                let ent = &rest[1..j];
                match ent {
                    "amp" => out.push('&'),
                    "lt" => out.push('<'),
                    "gt" => out.push('>'),
                    "quot" => out.push('"'),
                    "apos" => out.push('\''),
                    _ => match ent.strip_prefix('#').and_then(|n| if let Some(h) = n.strip_prefix('x') { u32::from_str_radix(h, 16).ok() } else { n.parse().ok() }).and_then(char::from_u32) {
                        Some(c) => out.push(c),
                        None => out.push_str(&rest[..=j]),
                    },
                }
                rest = &rest[j + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Text of an Office XML part: contents of `<text_tag>` elements, a new line at each `</para_tag>`, tabs and breaks kept.
fn xml_text(xml: &str, text_tag: &str, para_tag: &str) -> String {
    let (open, close, pclose) = (format!("<{text_tag}"), format!("</{text_tag}>"), format!("</{para_tag}>"));
    let mut out = String::new();
    let mut i = 0;
    while i < xml.len() {
        let rest = &xml[i..];
        let next_t = rest.find(&open);
        let next_p = rest.find(&pclose);
        match (next_t, next_p) {
            (Some(t), p) if p.map_or(true, |p| t < p) => {
                let after = &rest[t + open.len()..];
                // `<w:t>` or `<w:t xml:space="preserve">`, but not `<w:tab/>` or `<w:tbl>`
                if after.starts_with(|c: char| c == '>' || c == ' ') {
                    let gt = after.find('>').unwrap_or(0);
                    if !after[..gt].ends_with('/') {
                        let body = &after[gt + 1..];
                        let end = body.find(&close).unwrap_or(body.len());
                        out.push_str(&unescape(&body[..end]));
                        i += t + open.len() + gt + 1 + end;
                        continue;
                    }
                }
                i += t + open.len();
            }
            (_, Some(p)) => {
                out.push('\n');
                i += p + pclose.len();
            }
            _ => break,
        }
    }
    out
}

fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let k = format!("{name}=\"");
    let s = tag.find(&k)? + k.len();
    Some(&tag[s..s + tag[s..].find('"')?])
}

fn zip_part(z: &mut zip::ZipArchive<std::fs::File>, name: &str) -> Option<String> {
    use std::io::Read;
    let mut s = String::new();
    z.by_name(name).ok()?.read_to_string(&mut s).ok()?;
    Some(s)
}

fn docx(path: &Path) -> Result<String, String> {
    let mut z = zip::ZipArchive::new(std::fs::File::open(path).map_err(|e| e.to_string())?).map_err(|_| "Не похоже на файл DOCX")?;
    Ok(xml_text(&zip_part(&mut z, "word/document.xml").ok_or("В DOCX нет текста")?, "w:t", "w:p"))
}

fn pptx(path: &Path) -> Result<String, String> {
    let mut z = zip::ZipArchive::new(std::fs::File::open(path).map_err(|e| e.to_string())?).map_err(|_| "Не похоже на файл PPTX")?;
    let mut names: Vec<String> = z.file_names().filter_map(|n| n.ok()).filter(|n| n.starts_with("ppt/slides/slide") && n.ends_with(".xml")).map(|n| n.into_owned()).collect();
    names.sort_by_key(|n| n.trim_start_matches("ppt/slides/slide").trim_end_matches(".xml").parse::<u32>().unwrap_or(0));
    let mut out = String::new();
    for (i, n) in names.iter().enumerate() {
        out.push_str(&format!("Слайд {}\n{}\n", i + 1, xml_text(&zip_part(&mut z, n).unwrap_or_default(), "a:t", "a:p")));
    }
    Ok(out)
}

/// Sheets as lines "A1=значение; B1=значение": cells are named so a question about a cell can be answered. Formulas show their last value.
fn xlsx(path: &Path) -> Result<String, String> {
    let mut z = zip::ZipArchive::new(std::fs::File::open(path).map_err(|e| e.to_string())?).map_err(|_| "Не похоже на файл XLSX")?;
    let shared: Vec<String> = zip_part(&mut z, "xl/sharedStrings.xml").map_or(vec![], |x| x.split("<si>").skip(1).map(|si| xml_text(si, "t", "si")).map(|t| t.trim_end_matches('\n').to_string()).collect());
    let names: Vec<String> = zip_part(&mut z, "xl/workbook.xml").map_or(vec![], |w| w.split("<sheet ").skip(1).filter_map(|t| attr(t, "name").map(unescape)).collect());
    let mut parts: Vec<String> = z.file_names().filter_map(|n| n.ok()).filter(|n| n.starts_with("xl/worksheets/sheet") && n.ends_with(".xml")).map(|n| n.into_owned()).collect();
    parts.sort_by_key(|n| n.trim_start_matches("xl/worksheets/sheet").trim_end_matches(".xml").parse::<u32>().unwrap_or(0));
    let mut out = String::new();
    for (si, part) in parts.iter().enumerate() {
        out.push_str(&format!("Лист «{}»\n", names.get(si).cloned().unwrap_or_else(|| format!("{}", si + 1))));
        let xml = zip_part(&mut z, part).unwrap_or_default();
        for row in xml.split("<row ").skip(1) {
            let cells: Vec<String> = row
                .split("<c ")
                .skip(1)
                .filter_map(|c| {
                    let (head, body) = c.split_once('>')?;
                    let r = attr(head, "r")?;
                    let v = body.split_once("<v>").and_then(|x| x.1.split_once("</v>")).map(|x| x.0);
                    let val = match (attr(head, "t"), v) {
                        (Some("s"), Some(i)) => shared.get(i.parse::<usize>().ok()?)?.clone(),
                        (Some("inlineStr"), _) => xml_text(body, "t", "is"),
                        (_, Some(v)) => unescape(v),
                        _ => return None,
                    };
                    (!val.trim().is_empty()).then(|| format!("{r}={}", val.trim()))
                })
                .collect();
            if !cells.is_empty() {
                out.push_str(&cells.join("; "));
                out.push('\n');
            }
        }
    }
    Ok(out)
}

fn strip_tags(h: &str) -> String {
    let (mut out, mut in_tag) = (String::new(), false);
    for c in h.chars() {
        match c {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    unescape(&out)
}

pub fn extract(path: &Path) -> Result<String, String> {
    let md = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if md.len() > MAX_FILE {
        return Err("Файл больше 50 МБ".into());
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    let text = match ext.as_str() {
        "pdf" => {
            let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
            // the PDF parser may panic on broken files
            std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(&bytes))
                .map_err(|_| "Не удалось разобрать PDF".to_string())?
                .map_err(|e| format!("Не удалось прочитать PDF: {e}"))?
        }
        "docx" => docx(path)?,
        "xlsx" => xlsx(path)?,
        "pptx" => pptx(path)?,
        "html" | "htm" | "xml" => strip_tags(&String::from_utf8_lossy(&std::fs::read(path).map_err(|e| e.to_string())?)),
        _ if TEXT_EXT.contains(&ext.as_str()) => String::from_utf8(std::fs::read(path).map_err(|e| e.to_string())?).map_err(|_| "Файл не в кодировке UTF-8")?,
        _ => return Err("Формат не поддерживается (нужны PDF, DOCX, XLSX, PPTX или текстовый файл; DOC, XLS и сканы не читаются)".into()),
    };
    let text: String = text.chars().take(MAX_TEXT).collect();
    if text.trim().is_empty() {
        return Err("В файле нет текста (возможно, это скан: распознавание OCR появится позже)".into());
    }
    Ok(text)
}

/// Pieces of about 900 characters along paragraph borders, each starting with the tail of the previous one.
pub fn chunk(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for para in text.split('\n').map(str::trim).filter(|p| !p.is_empty()) {
        // very long paragraphs are cut by characters
        let chars: Vec<char> = para.chars().collect();
        for piece in chars.chunks(900) {
            let piece: String = piece.iter().collect();
            if cur.chars().count() + piece.chars().count() > 900 && !cur.is_empty() {
                let tail: String = cur.chars().rev().take(120).collect::<Vec<_>>().into_iter().rev().collect();
                out.push(std::mem::take(&mut cur));
                cur = tail;
            }
            if !cur.is_empty() {
                cur.push('\n');
            }
            cur.push_str(&piece);
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

fn mtime(p: &Path) -> i64 {
    std::fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64)
}

#[derive(Serialize, Debug)]
pub struct Doc {
    pub id: i64,
    pub path: String,
    pub name: String,
    pub chunks: i64,
    pub indexed: i64,
    pub error: Option<String>,
}

fn put_chunks(c: &Connection, id: i64, text: &str) -> Result<i64, String> {
    drop_chunks(c, id).map_err(|e| e.to_string())?;
    let ch = chunk(text);
    for (n, t) in ch.iter().enumerate() {
        c.execute("INSERT INTO chunks(text, doc_id, n) VALUES (?1, ?2, ?3)", params![t, id, n as i64 + 1]).map_err(|e| e.to_string())?;
    }
    Ok(ch.len() as i64)
}

/// Indexes one file (again, if it is already known). A file that cannot be read stays in the list with its error.
pub fn index_file(c: &Connection, path: &Path, project: Option<i64>) -> Result<Doc, String> {
    let real = path.canonicalize().map_err(|_| "Файла нет".to_string())?;
    let p = real.to_string_lossy().trim_start_matches(r"\\?\").to_string();
    let name = real.file_name().map_or(p.clone(), |n| n.to_string_lossy().to_string());
    let existing: Option<i64> = c.query_row("SELECT id FROM docs WHERE path = ?1 AND project_id IS ?2", params![p, project], |r| r.get(0)).ok();
    let (text, size) = (extract(&real), std::fs::metadata(&real).map_or(0, |m| m.len() as i64));
    let id = match existing {
        Some(id) => id,
        None => {
            c.execute("INSERT INTO docs(project_id, path, name, mtime, size, indexed) VALUES (?1,?2,?3,0,0,0)", params![project, p, name]).map_err(|e| e.to_string())?;
            c.last_insert_rowid()
        }
    };
    let (n, err) = match &text {
        Ok(t) => (put_chunks(c, id, t)?, None),
        Err(e) => {
            drop_chunks(c, id).map_err(|e| e.to_string())?;
            (0, Some(e.clone()))
        }
    };
    c.execute("UPDATE docs SET mtime=?1, size=?2, n_chunks=?3, indexed=?4, error=?5 WHERE id=?6", params![mtime(&real), size, n, crate::code::now(), err, id]).map_err(|e| e.to_string())?;
    Ok(Doc { id, path: p, name, chunks: n, indexed: crate::code::now(), error: err })
}

/// A file or a folder (recursively, supported formats only, up to 1000 files). Returns how many files were indexed.
pub fn index_path(c: &Connection, path: &Path, project: Option<i64>) -> Result<(usize, Vec<String>), String> {
    if path.is_file() {
        let d = index_file(c, path, project)?;
        return Ok((usize::from(d.error.is_none()), d.error.into_iter().collect()));
    }
    if !path.is_dir() {
        return Err("Такого файла или папки нет".into());
    }
    let (mut ok, mut errs, mut seen, mut stack) = (0, vec![], 0, vec![path.to_path_buf()]);
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).map_err(|e| e.to_string())?.filter_map(|e| e.ok()) {
            let name = e.file_name().to_string_lossy().to_string();
            let Ok(t) = e.file_type() else { continue };
            if t.is_symlink() || name.starts_with('.') && t.is_dir() || SKIP.contains(&name.as_str()) {
                continue;
            }
            if t.is_dir() {
                stack.push(e.path());
            } else if supported(&e.path()) {
                seen += 1;
                if seen > MAX_FILES {
                    errs.push(format!("Проиндексировано первых {MAX_FILES} файлов, остальные пропущены"));
                    return Ok((ok, errs));
                }
                match index_file(c, &e.path(), project) {
                    Ok(d) if d.error.is_none() => ok += 1,
                    Ok(d) => errs.push(format!("{name}: {}", d.error.unwrap_or_default())),
                    Err(e) => errs.push(format!("{name}: {e}")),
                }
            }
        }
    }
    Ok((ok, errs))
}

pub fn list(c: &Connection, project: Option<i64>) -> rusqlite::Result<Vec<Doc>> {
    let mut s = c.prepare("SELECT id, path, name, n_chunks, indexed, error FROM docs WHERE project_id IS ?1 ORDER BY name")?;
    let v = s.query_map([project], |r| Ok(Doc { id: r.get(0)?, path: r.get(1)?, name: r.get(2)?, chunks: r.get(3)?, indexed: r.get(4)?, error: r.get(5)? }))?.collect();
    v
}

fn drop_chunks(c: &Connection, id: i64) -> rusqlite::Result<()> {
    c.execute("DELETE FROM chunk_vec WHERE cid IN (SELECT rowid FROM chunks WHERE doc_id = ?1)", [id])?;
    c.execute("DELETE FROM chunks WHERE doc_id = ?1", [id]).map(|_| ())
}

pub fn remove(c: &Connection, id: i64) -> rusqlite::Result<()> {
    drop_chunks(c, id)?;
    c.execute("DELETE FROM docs WHERE id = ?1", [id]).map(|_| ())
}

/// Re-reads files that changed (time or size) and drops entries whose file is gone. Returns (updated, removed).
pub fn refresh(c: &Connection, project: Option<i64>) -> Result<(usize, usize), String> {
    let rows: Vec<(i64, String, i64, i64)> = c
        .prepare("SELECT id, path, mtime, size FROM docs WHERE project_id IS ?1")
        .and_then(|mut s| s.query_map([project], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).and_then(|r| r.collect()))
        .map_err(|e| e.to_string())?;
    let (mut upd, mut gone) = (0, 0);
    for (id, path, mt, size) in rows {
        let p = Path::new(&path);
        match std::fs::metadata(p) {
            Err(_) => {
                remove(c, id).map_err(|e| e.to_string())?;
                gone += 1;
            }
            Ok(md) if mtime(p) != mt || md.len() as i64 != size => {
                index_file(c, p, project)?;
                upd += 1;
            }
            _ => {}
        }
    }
    Ok((upd, gone))
}

/// FTS5 query: words of 6+ letters are cut to their stem ("договора" → "догов*") so that Russian word forms match.
pub fn fts_query(q: &str) -> Option<String> {
    let toks: Vec<String> = q
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.chars().count() >= 2)
        .map(|t| {
            let t = t.to_lowercase();
            let n = t.chars().count();
            if n >= 6 { format!("\"{}\"*", t.chars().take(n - 2).collect::<String>()) } else { format!("\"{t}\"") }
        })
        .collect();
    (!toks.is_empty()).then(|| toks.join(" OR "))
}

#[derive(Serialize, Debug, Clone)]
pub struct Hit {
    pub doc_id: i64,
    pub name: String,
    pub path: String,
    pub n: i64,
    pub text: String,
}

pub fn search(c: &Connection, q: &str, project: Option<i64>, limit: i64) -> Result<Vec<Hit>, String> {
    let Some(fq) = fts_query(q) else { return Ok(vec![]) };
    let mut s = c
        .prepare("SELECT d.id, d.name, d.path, chunks.n, chunks.text FROM chunks JOIN docs d ON d.id = chunks.doc_id WHERE chunks MATCH ?1 AND d.project_id IS ?2 ORDER BY bm25(chunks) LIMIT ?3")
        .map_err(|e| e.to_string())?;
    let v = s.query_map(params![fq, project, limit], |r| Ok(Hit { doc_id: r.get(0)?, name: r.get(1)?, path: r.get(2)?, n: r.get(3)?, text: r.get(4)? })).map_err(|e| e.to_string())?.collect::<Result<_, _>>().map_err(|e| e.to_string());
    v
}

/// Whole text of an indexed document (re-read from the file), capped.
pub fn text_of(c: &Connection, id: i64) -> Result<String, String> {
    let path: String = c.query_row("SELECT path FROM docs WHERE id = ?1", [id], |r| r.get(0)).map_err(|e| e.to_string())?;
    extract(Path::new(&path)).map(|t| t.chars().take(200_000).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fx(n: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(n)
    }
    fn db(n: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("nexus-docs-{n}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = std::fs::remove_file(dir.join("t.db"));
        crate::db::open(&dir.join("t.db")).unwrap()
    }

    #[test]
    fn reads_office_and_pdf_files() {
        let pdf = extract(&fx("sample.pdf")).unwrap();
        assert!(pdf.contains("Договор поставки") && pdf.contains("двенадцать месяцев"), "{pdf:?}");
        let d = extract(&fx("sample.docx")).unwrap();
        assert!(d.contains("Отчёт по продажам") && d.contains("15 процентов & прибыль") && d.contains("Астана"), "{d:?}");
        let x = extract(&fx("sample.xlsx")).unwrap();
        assert!(x.contains("Лист «Продажи»") && x.contains("A2=Песок кварцевый") && x.contains("B2=600") && x.contains("C2=12.5"), "{x:?}");
        let p = extract(&fx("sample.pptx")).unwrap();
        assert!(p.contains("Слайд 1") && p.contains("План запуска") && p.contains("гаражных бокса"), "{p:?}");
        assert!(extract(&fx("nonexistent.doc")).is_err());
    }

    #[test]
    fn chunking_overlaps_and_covers_everything() {
        let text: String = (0..60).map(|i| format!("Абзац номер {i} про песок и гравий, достаточно длинный, чтобы заполнить кусок текста.\n")).collect();
        let ch = chunk(&text);
        assert!(ch.len() > 3 && ch.iter().all(|c| c.chars().count() <= 1100));
        assert!(ch[0].contains("номер 0 ") && ch.last().unwrap().contains("номер 59 "));
        // each chunk starts with the end of the previous one
        let tail: String = ch[0].chars().rev().take(30).collect::<Vec<_>>().into_iter().rev().collect();
        assert!(ch[1].contains(tail.trim()));
        assert!(chunk("   \n  ").is_empty());
    }

    #[test]
    fn index_search_projects_refresh() {
        let c = db("rag");
        c.execute("INSERT INTO projects(id, name, created) VALUES (1,'A',0)", []).unwrap();
        let dir = std::env::temp_dir().join(format!("nexus-docs-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        for f in ["sample.pdf", "sample.docx", "sample.xlsx"] {
            std::fs::copy(fx(f), dir.join(f)).unwrap();
        }
        std::fs::write(dir.join("sub/notes.txt"), "Заметка про кварцевый песок.\n").unwrap();
        std::fs::write(dir.join("sub/scan.bin"), "x").unwrap(); // unsupported format is skipped silently
        std::fs::write(dir.join("empty.txt"), "  ").unwrap();
        let (ok, errs) = index_path(&c, &dir, None).unwrap();
        assert_eq!(ok, 4);
        assert!(errs.iter().any(|e| e.contains("empty.txt") && e.contains("нет текста")), "{errs:?}");
        // word forms match: "договора" finds "Договор поставки"; the source is named
        let h = search(&c, "условия договора", None, 5).unwrap();
        assert_eq!(h[0].name, "sample.pdf");
        assert!(search(&c, "гарантия оборудования", None, 5).unwrap()[0].text.contains("двенадцать"));
        assert_eq!(search(&c, "песок", None, 5).unwrap().len(), 2, "the spreadsheet and the note");
        // another project sees nothing
        assert!(search(&c, "договор", Some(1), 5).unwrap().is_empty());
        assert!(list(&c, Some(1)).unwrap().is_empty());
        // a changed file is re-indexed, a deleted one is dropped
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(dir.join("sub/notes.txt"), "Теперь здесь про мрамор и щебень, коротко.\n").unwrap();
        std::fs::remove_file(dir.join("sample.xlsx")).unwrap();
        assert_eq!(refresh(&c, None).unwrap(), (1, 1));
        assert!(search(&c, "мрамор", None, 5).unwrap().len() == 1);
        assert!(search(&c, "кварцевый", None, 5).unwrap().is_empty());
        assert!(search(&c, "Песок кварцевый", None, 5).unwrap().is_empty(), "xlsx gone");
        let id = list(&c, None).unwrap()[0].id;
        remove(&c, id).unwrap();
        assert_eq!(fts_query("Договора!"), Some("\"догово\"*".into()));
        assert_eq!(fts_query("а"), None);
    }
}
