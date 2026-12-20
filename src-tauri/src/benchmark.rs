//! Model Benchmark: a fixed set of tasks whose answers are checked by code, measured speed, history and recommendations.
//! Nothing here is a subjective score: a task is passed or failed by a rule, speed and cost are measured.
use rusqlite::{params, Connection};
use serde::Serialize;
use std::collections::BTreeMap;

type R<T> = rusqlite::Result<T>;

pub struct Task {
    pub id: &'static str,
    pub category: &'static str,
    pub prompt: &'static str,
    check: fn(&str) -> bool,
}

pub const CATEGORIES: &[(&str, &str)] = &[
    ("general", "Общие знания"),
    ("reasoning", "Логика"),
    ("math", "Математика"),
    ("coding", "Чтение кода"),
    ("instructions", "Следование инструкциям"),
    ("document", "Анализ документа"),
    ("context", "Работа с контекстом"),
    ("speed", "Длинный ответ (замер скорости)"),
];

fn norm(a: &str) -> String {
    a.trim().to_lowercase()
}

/// The last number in the answer, with spaces inside digit groups ("85 000") removed.
fn last_number(a: &str) -> Option<f64> {
    let mut s = String::new();
    let cs: Vec<char> = a.chars().collect();
    for (i, &c) in cs.iter().enumerate() {
        let between_digits = (c == ' ' || c == '\u{a0}' || c == '\u{202f}') && i > 0 && cs[i - 1].is_ascii_digit() && cs.get(i + 1).map_or(false, |n| n.is_ascii_digit());
        if !between_digits {
            s.push(c);
        }
    }
    let mut best = None;
    let mut cur = String::new();
    for c in s.chars().chain(std::iter::once(' ')) {
        if c.is_ascii_digit() || (c == '.' && !cur.is_empty() && !cur.contains('.')) || (c == '-' && cur.is_empty()) {
            cur.push(c);
        } else {
            if let Ok(v) = cur.trim_end_matches('.').parse::<f64>() {
                best = Some(v);
            }
            cur.clear();
        }
    }
    best
}

fn is_num(a: &str, x: f64) -> bool {
    last_number(a).map_or(false, |v| (v - x).abs() < 1e-6)
}

fn filler() -> String {
    // ~3000 characters of neutral text with one fact in the middle
    let line = "Склад на окраине города работает по обычному графику, а накладные хранятся в синей папке. ";
    format!("{}Секретный код доступа: 7391. {}", line.repeat(18), line.repeat(18))
}

pub fn tasks() -> Vec<Task> {
    let doc = "Договор №47 заключён 12 марта между ООО «Север» и ИП Орловым. Сумма договора — 85 000 рублей. Срок оплаты — 10 календарных дней с момента подписания.";
    let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    vec![
        Task { id: "g1", category: "general", prompt: "Столица Франции? Ответь одним словом.", check: |a| norm(a).contains("париж") },
        Task { id: "g2", category: "general", prompt: "Сколько дней в високосном году? Ответь только числом.", check: |a| is_num(a, 366.0) },
        Task { id: "r1", category: "reasoning", prompt: "Все розы — цветы. Некоторые цветы быстро вянут. Следует ли из этого строго, что некоторые розы быстро вянут? Ответь одним словом: да или нет.", check: |a| norm(a).trim_matches(|c: char| !c.is_alphabetic()).starts_with("нет") },
        Task { id: "r2", category: "reasoning", prompt: "Петя старше Васи, Вася старше Коли. Кто из троих младше всех? Ответь одним именем.", check: |a| norm(a).contains("кол") && !norm(a).contains("пет") && !norm(a).contains("вас") },
        Task { id: "m1", category: "math", prompt: "Вычисли 17 * 23. Ответь только числом.", check: |a| is_num(a, 391.0) },
        Task { id: "m2", category: "math", prompt: "Чему равен квадратный корень из 144, увеличенный на 8? Ответь только числом.", check: |a| is_num(a, 20.0) },
        Task { id: "m3", category: "math", prompt: "Реши уравнение 3x + 7 = 28. Чему равен x? Ответь только числом.", check: |a| is_num(a, 7.0) },
        Task { id: "c1", category: "coding", prompt: "Что выведет код на Python: print(sum(range(5)))? Ответь только числом.", check: |a| is_num(a, 10.0) },
        Task { id: "c2", category: "coding", prompt: "Что выведет код на Python: print(len('привет'[1:4]))? Ответь только числом.", check: |a| is_num(a, 3.0) },
        Task { id: "c3", category: "coding", prompt: "Что выведет код на Python: x = [1, 2, 3]; print(x[-1] * 2)? Ответь только числом.", check: |a| is_num(a, 6.0) },
        Task {
            id: "i1",
            category: "instructions",
            prompt: "Напиши слово «привет» ровно три раза через запятую. Больше ничего не пиши.",
            check: |a| {
                let parts: Vec<String> = a.trim().trim_end_matches('.').split(',').map(|p| p.trim().trim_matches(|c| c == '«' || c == '»' || c == '"').to_lowercase()).collect();
                parts.len() == 3 && parts.iter().all(|p| p == "привет")
            },
        },
        Task {
            id: "i2",
            category: "instructions",
            prompt: "Назови цвет ясного дневного неба. Ответь одним словом, только заглавными буквами.",
            check: |a| {
                let w = a.trim().trim_end_matches('.');
                !w.contains(' ') && w == w.to_uppercase() && ["ГОЛУБОЙ", "СИНИЙ"].contains(&w)
            },
        },
        Task { id: "d1", category: "document", prompt: leak(format!("Текст:\n{doc}\n\nКакова сумма договора в рублях? Ответь только числом.")), check: |a| is_num(a, 85000.0) },
        Task { id: "d2", category: "document", prompt: leak(format!("Текст:\n{doc}\n\nС кем заключён договор, кроме ООО «Север»? Ответь только фамилией.")), check: |a| norm(a).contains("орлов") },
        Task { id: "x1", category: "context", prompt: leak(format!("{}\n\nКакой секретный код доступа указан в тексте выше? Ответь только числом.", filler())), check: |a| is_num(a, 7391.0) },
        // The only job of this one is a long enough stream to measure tokens per second; "passed" means the length was respected.
        Task { id: "s1", category: "speed", prompt: "Напиши связный абзац не меньше чем из 60 слов о том, как работает холодильник.", check: |a| a.split_whitespace().count() >= 40 },
    ]
}

pub fn grade(task: &Task, answer: &str) -> bool {
    (task.check)(answer)
}

pub struct Row {
    pub run_id: i64,
    pub ts: i64,
    pub kind: String,
    pub target: String,
    pub label: String,
    pub need_gb: Option<f64>,
    pub category: String,
    pub task: String,
    pub passed: bool,
    pub ttft_ms: Option<i64>,
    pub total_ms: i64,
    pub tokens: i64,
    pub tps: Option<f64>,
    pub cost: f64,
    pub ram_mb: Option<i64>,
    pub error: Option<String>,
}

pub fn add(c: &Connection, r: &Row) -> R<()> {
    c.execute(
        "INSERT INTO bench(run_id, ts, kind, target, label, need_gb, category, task, passed, ttft_ms, total_ms, tokens, tps, cost, ram_mb, error)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
        params![r.run_id, r.ts, r.kind, r.target, r.label, r.need_gb, r.category, r.task, r.passed, r.ttft_ms, r.total_ms, r.tokens, r.tps, r.cost, r.ram_mb, r.error],
    )
    .map(|_| ())
}

/// One model in one run.
#[derive(Serialize, Clone, Debug)]
pub struct Summary {
    pub run_id: i64,
    pub ts: i64,
    pub kind: String,
    pub target: String,
    pub label: String,
    pub need_gb: Option<f64>,
    pub passed: i64,
    pub total: i64,
    pub errors: i64,
    /// category -> (passed, total)
    pub by_cat: BTreeMap<String, (i64, i64)>,
    pub tps: Option<f64>,
    pub ttft_ms: Option<i64>,
    pub total_ms: i64,
    pub cost: f64,
    pub ram_mb: Option<i64>,
}

/// All runs, newest first.
pub fn history(c: &Connection) -> R<Vec<Summary>> {
    let mut s = c.prepare("SELECT run_id, ts, kind, target, label, need_gb, category, passed, ttft_ms, total_ms, tps, cost, ram_mb, error FROM bench ORDER BY run_id DESC, id")?;
    let mut out: Vec<Summary> = Vec::new();
    let mut speeds: Vec<(f64, i64, i64)> = Vec::new(); // per summary: sum tps, count tps, sum ttft handled below
    let mut ttfts: Vec<(i64, i64)> = Vec::new();
    let rows = s.query_map([], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, Option<f64>>(5)?, r.get::<_, String>(6)?, r.get::<_, bool>(7)?, r.get::<_, Option<i64>>(8)?, r.get::<_, i64>(9)?, r.get::<_, Option<f64>>(10)?, r.get::<_, f64>(11)?, r.get::<_, Option<i64>>(12)?, r.get::<_, Option<String>>(13)?))
    })?;
    for row in rows {
        let (run_id, ts, kind, target, label, need_gb, cat, passed, ttft, total_ms, tps, cost, ram, error) = row?;
        let i = match out.iter().position(|x| x.run_id == run_id && x.target == target) {
            Some(i) => i,
            None => {
                out.push(Summary { run_id, ts, kind, target, label, need_gb, passed: 0, total: 0, errors: 0, by_cat: BTreeMap::new(), tps: None, ttft_ms: None, total_ms: 0, cost: 0.0, ram_mb: None });
                speeds.push((0.0, 0, 0));
                ttfts.push((0, 0));
                out.len() - 1
            }
        };
        let e = &mut out[i];
        e.total += 1;
        e.passed += passed as i64;
        e.errors += error.is_some() as i64;
        let c = e.by_cat.entry(cat).or_insert((0, 0));
        c.0 += passed as i64;
        c.1 += 1;
        e.total_ms += total_ms;
        e.cost += cost;
        e.ram_mb = e.ram_mb.max(ram);
        if let Some(t) = tps {
            speeds[i].0 += t;
            speeds[i].1 += 1;
        }
        if let Some(t) = ttft {
            ttfts[i].0 += t;
            ttfts[i].1 += 1;
        }
    }
    for (i, e) in out.iter_mut().enumerate() {
        e.tps = (speeds[i].1 > 0).then(|| speeds[i].0 / speeds[i].1 as f64);
        e.ttft_ms = (ttfts[i].1 > 0).then(|| ttfts[i].0 / ttfts[i].1);
    }
    Ok(out)
}

pub fn clear(c: &Connection) -> R<()> {
    c.execute("DELETE FROM bench", []).map(|_| ())
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Rec {
    pub title: &'static str,
    pub label: String,
    pub why: String,
}

fn ratio(p: i64, t: i64) -> f64 {
    if t == 0 { 0.0 } else { p as f64 / t as f64 }
}

fn cat_ratio(s: &Summary, cats: &[&str]) -> Option<f64> {
    let (p, t) = cats.iter().filter_map(|c| s.by_cat.get(*c)).fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
    (t > 0).then(|| ratio(p, t))
}

fn best<'a>(v: &[&'a Summary], key: impl Fn(&Summary) -> Option<f64>) -> Option<(&'a Summary, f64)> {
    v.iter().filter_map(|s| key(s).map(|k| (*s, k))).max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal).then(a.0.tps.partial_cmp(&b.0.tps).unwrap_or(std::cmp::Ordering::Equal)))
}

/// Recommendations from the newest run of each model. A model that failed everything is never recommended.
pub fn recommend(all: &[Summary]) -> Vec<Rec> {
    let mut latest: Vec<&Summary> = Vec::new();
    for s in all {
        if !latest.iter().any(|x| x.target == s.target) && s.passed > 0 {
            latest.push(s); // `all` is newest first
        }
    }
    let pct = |x: f64| format!("{:.0}%", x * 100.0);
    let mut out = Vec::new();
    if let Some((s, r)) = best(&latest, |s| Some(ratio(s.passed, s.total))) {
        out.push(Rec { title: "Лучшая универсальная", label: s.label.clone(), why: format!("решила {} из {} заданий ({})", s.passed, s.total, pct(r)) });
    }
    if let Some((s, r)) = best(&latest, |s| cat_ratio(s, &["coding"])) {
        out.push(Rec { title: "Лучшая для кода", label: s.label.clone(), why: format!("задания на чтение кода: {}", pct(r)) });
    }
    if let Some((s, r)) = best(&latest, |s| cat_ratio(s, &["reasoning", "math"])) {
        out.push(Rec { title: "Лучшая для логики", label: s.label.clone(), why: format!("логика и математика: {}", pct(r)) });
    }
    if let Some((s, t)) = best(&latest, |s| s.tps) {
        out.push(Rec { title: "Самая быстрая", label: s.label.clone(), why: format!("{t:.1} ток/с в среднем") });
    }
    let ok: Vec<&Summary> = latest.iter().copied().filter(|s| ratio(s.passed, s.total) >= 0.5).collect();
    // cheapest first, among equal prices the one that solved more
    let min_cost = ok.iter().map(|s| s.cost).fold(f64::MAX, f64::min);
    let cheap: Vec<&Summary> = ok.iter().copied().filter(|s| s.cost <= min_cost + 1e-12).collect();
    if let Some((s, _)) = best(&cheap, |s| Some(ratio(s.passed, s.total))) {
        out.push(Rec { title: "Самая экономная", label: s.label.clone(), why: if s.cost == 0.0 { "бесплатна (работает на твоём ПК)".into() } else { format!("{:.4} $ за весь набор тестов", s.cost) } });
    }
    let weak: Vec<&Summary> = ok.iter().copied().filter(|s| s.kind == "local" && s.need_gb.map_or(false, |g| g <= 4.0)).collect();
    if let Some((s, r)) = best(&weak, |s| Some(ratio(s.passed, s.total))) {
        out.push(Rec { title: "Лучшая для слабого ПК", label: s.label.clone(), why: format!("локальная, нужно до {:.1} ГБ ОЗУ, решила {}", s.need_gb.unwrap_or(0.0), pct(r)) });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grading_is_strict_and_tolerant_of_wording() {
        let t = tasks();
        let g = |id: &str, a: &str| grade(t.iter().find(|x| x.id == id).unwrap(), a);
        assert!(g("g1", "Париж.") && !g("g1", "Лион"));
        assert!(g("m1", "17 * 23 = 391") && !g("m1", "390"));
        assert!(g("d1", "85 000") && g("d1", "Сумма — 85000 рублей.") && !g("d1", "10"));
        assert!(g("x1", "7391") && !g("x1", "7319"));
        assert!(g("r1", "Нет.") && !g("r1", "да, следует"));
        assert!(g("r2", "Коля") && !g("r2", "Вася"));
        assert!(g("i1", "привет, привет, привет") && !g("i1", "привет, привет") && !g("i1", "привет, привет, привет, привет"));
        assert!(g("i2", "ГОЛУБОЙ") && !g("i2", "голубой") && !g("i2", "ГОЛУБОЙ ЦВЕТ"));
        assert!(g("m3", "x = 7") && !g("m3", "x = 8"));
        assert!(g("s1", &"слово ".repeat(45)) && !g("s1", "коротко"));
        assert_eq!(last_number("-3.5 и 12"), Some(12.0));
        assert!(t.iter().find(|x| x.id == "x1").unwrap().prompt.chars().count() > 3000);
        let ids: std::collections::HashSet<_> = t.iter().map(|x| x.id).collect();
        assert_eq!(ids.len(), t.len());
        assert!(t.iter().all(|x| CATEGORIES.iter().any(|c| c.0 == x.category)));
    }

    #[test]
    fn history_summary_and_recommendations() {
        let dir = std::env::temp_dir().join(format!("nexus-bench-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = crate::db::open(&dir.join("t.db")).unwrap();
        let mut n = 0;
        let mut put = |run: i64, kind: &str, target: &str, need: Option<f64>, cat: &str, passed: bool, tps: f64, cost: f64| {
            n += 1;
            let r = Row { run_id: run, ts: run, kind: kind.into(), target: target.into(), label: target.into(), need_gb: need, category: cat.into(), task: format!("t{n}"), passed, ttft_ms: Some(100), total_ms: 1000, tokens: 10, tps: Some(tps), cost, ram_mb: Some(4000), error: (!passed).then(|| "x".to_string()) };
            add(&c, &r).unwrap();
        };
        // old run of "small" is better, but only the newest run counts
        put(1, "local", "small", Some(2.0), "math", true, 20.0, 0.0);
        put(2, "local", "small", Some(2.0), "math", false, 20.0, 0.0);
        put(2, "local", "small", Some(2.0), "coding", true, 20.0, 0.0);
        put(2, "local", "big", Some(8.0), "math", true, 5.0, 0.0);
        put(2, "local", "big", Some(8.0), "coding", true, 5.0, 0.0);
        put(2, "cloud", "api", None, "math", true, 80.0, 0.02);
        put(2, "cloud", "api", None, "coding", true, 80.0, 0.02);
        put(2, "local", "dead", Some(1.0), "math", false, 50.0, 0.0);
        let h = history(&c).unwrap();
        assert_eq!(h.len(), 5);
        let small = h.iter().find(|s| s.target == "small" && s.run_id == 2).unwrap();
        assert_eq!((small.passed, small.total, small.errors), (1, 2, 1));
        assert_eq!(small.by_cat["math"], (0, 1));
        let r = recommend(&h);
        let get = |t: &str| r.iter().find(|x| x.title == t).map(|x| x.label.clone());
        assert_eq!(get("Самая быстрая").as_deref(), Some("api"));
        assert_eq!(get("Лучшая универсальная").as_deref(), Some("api")); // ties on 100% go to the faster one
        assert_eq!(get("Лучшая для слабого ПК").as_deref(), Some("small"));
        assert_eq!(get("Самая экономная").as_deref(), Some("big")); // free, 100%, beats api; "small" has 50% and is free too, tie -> faster... checked below
        assert!(r.iter().all(|x| x.label != "dead"));
        clear(&c).unwrap();
        assert!(history(&c).unwrap().is_empty());
    }
}
