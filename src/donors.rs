//! 只读的捐赠榜。进入支持作者或关于页时取新数据，联网前或失败时用最近一份完整名单。
use crate::{dist, people, store};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

const SEED: &[u8] = include_bytes!("../data/donors.json");
const LIMIT: usize = 1 << 20;
const FILE: &str = "donors.json";
const GITHUB: &str = "https://raw.githubusercontent.com/perfree/deskglaze/main/data/donors.json";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    updated_at: String,
    donations: Vec<Gift>,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gift {
    id: u32,
    donor_id: Option<String>,
    pub name: Option<String>,
    pub github: Option<String>,
    pub message: Option<String>,
    pub date: String,
    pub amount: u64, // 分
    #[serde(skip)]
    pub count: usize,
}
impl Gift {
    pub fn price(&self) -> String { format!("¥{}.{:02}", self.amount / 100, self.amount % 100) }
}

#[derive(Default)]
pub struct Board {
    pub updated: String,
    pub recent: Vec<Gift>,
    pub ranked: Vec<Gift>,
}

fn date(s: &str) -> bool {
    if s.len() != 10 || !s.is_ascii() || &s[4..5] != "-" || &s[7..8] != "-" { return false; }
    let num = |v: &str| if v.bytes().all(|b| b.is_ascii_digit()) { v.parse::<i32>().unwrap_or(0) } else { 0 };
    let (y, m, d) = (num(&s[..4]), num(&s[5..7]), num(&s[8..]));
    y >= 1000 && (1..=12).contains(&m) && (1..=crate::popup::days(y, m)).contains(&d)
}
fn text(s: &Option<String>, max: usize) -> bool {
    s.as_ref().is_none_or(|s| !s.trim().is_empty() && !s.contains(char::is_control) && s.chars().count() <= max)
}
fn parse(b: &[u8]) -> Option<Board> {
    if b.len() > LIMIT { return None; }
    let Document { version, updated_at, mut donations } = serde_json::from_slice(b).ok()?;
    if version != 1 || !date(&updated_at) { return None; }
    let mut ids = HashSet::new();
    for d in &mut donations {
        if d.id == 0 || !ids.insert(d.id) || !(1..=u32::MAX as u64).contains(&d.amount)
            || !date(&d.date) || d.date > updated_at || !text(&d.name, 48)
            || !text(&d.message, 160) || !text(&d.donor_id, 64)
            || d.github.as_ref().is_some_and(|n| !people::plain(n))
            || d.name.is_none() && (d.donor_id.is_some() || d.github.is_some()) { return None; }
        d.count = 1;
    }
    // 日期相同时，编号大的在前。只有显式指定了同一个 donor_id 才合并，昵称可能重名或已脱敏。
    donations.sort_unstable_by(|a, b| (&b.date, b.id).cmp(&(&a.date, a.id)));
    let mut ranked: Vec<Gift> = Vec::new();
    let mut indices = HashMap::<&str, usize>::new();
    for d in &donations {
        if let Some(key) = d.donor_id.as_deref() {
            let i = *indices.entry(key).or_insert(ranked.len());
            if let Some(row) = ranked.get_mut(i) {
                row.amount += d.amount;
                row.count += 1;
                continue;
            }
        }
        ranked.push(d.clone());
    }
    // 同额保留最近捐赠在前的顺序
    ranked.sort_by_key(|d| std::cmp::Reverse(d.amount));
    Some(Board { updated: updated_at, recent: donations, ranked })
}

fn dir() -> PathBuf { crate::config::dir().join("donors") }

#[derive(Clone)]
pub struct State {
    pub board: Arc<Board>,
    pub loading: bool,
    pub failed: bool,
}
static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    let seed = parse(SEED).unwrap_or_default();
    let path = dir().join(FILE);
    let board = std::fs::metadata(&path).ok().filter(|m| m.len() <= LIMIT as u64)
        .and_then(|_| std::fs::read(&path).ok()).and_then(|b| parse(&b))
        .filter(|v| v.updated >= seed.updated).unwrap_or(seed);
    Mutex::new(State { board: Arc::new(board), loading: false, failed: false })
});
pub fn get() -> State { STATE.lock().unwrap().clone() }

fn fetch(updated: &str, mut pull: impl FnMut(&str) -> Option<Vec<u8>>) -> Option<(Board, Vec<u8>)> {
    let tag = dist::now();
    let cnb = dist::mirror(dist::Role::App, "donors-v1", FILE);
    for url in [cnb.as_str(), GITHUB] {
        let Some(b) = pull(&format!("{url}?t={tag}")) else { continue };
        if let Some(v) = parse(&b).filter(|v| v.updated.as_str() >= updated) { return Some((v, b)); }
    }
    None
}

/// 与贡献者拉取各自独立，只有尚未结束的请求合并，不用本地缓存的年龄决定是否联网。
pub fn refresh(ui: isize) {
    let updated = {
        let mut state = STATE.lock().unwrap();
        if state.loading { return; }
        state.loading = true;
        state.failed = false;
        state.board.updated.clone()
    };
    let job = std::thread::Builder::new().name("donors".into()).spawn(move || {
        let result = fetch(&updated, |url| dist::pull(url, LIMIT, 6, "application/json", "").ok());
        if let Some((_, b)) = &result { let _ = dist::write(&dir().join(FILE), b); }
        let mut state = STATE.lock().unwrap();
        state.loading = false;
        state.failed = result.is_none();
        if let Some((board, _)) = result { state.board = Arc::new(board); }
        drop(state);
        store::tell(ui, crate::NOTE_PICS);
    });
    if job.is_err() {
        let mut state = STATE.lock().unwrap();
        state.loading = false;
        state.failed = true;
    }
}

#[derive(Default)]
struct Pictures {
    files: HashMap<String, Option<PathBuf>>,
    busy: usize,
}
static PICTURES: LazyLock<Mutex<Pictures>> = LazyLock::new(Default::default);

/// 只为视口内的 GitHub 用户补头像，限制快速滚动时的并发。文件落盘后才交给图标缓存。
pub fn avatar(login: &str, ui: isize) -> Option<PathBuf> {
    let mut pics = PICTURES.lock().unwrap();
    if let Some(ready) = pics.files.get(login) { return ready.clone(); }
    let file = dir().join(format!("gh-{login}.img"));
    if file.is_file() {
        pics.files.insert(login.into(), Some(file.clone()));
        return Some(file);
    }
    #[cfg(feature = "shot")]
    if dist::fixtures().is_some() { return None; }
    if pics.busy >= 4 { return None; }
    pics.files.insert(login.into(), None);
    pics.busy += 1;
    let login = login.to_owned();
    let job = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || {
        let url = format!("https://avatars.githubusercontent.com/{login}?s=96");
        let req = crate::net::Req { method: "GET", url: &url, headers: &[], body: None, max: 512 << 10, connect_ms: 3000, secs: 8, redirects: 2 };
        let ok = crate::net::send(&req, &|s| s.starts_with("https://avatars.githubusercontent.com/"))
            .is_ok_and(|r| r.status == 200 && people::is_pic(&r.body) && dist::write(&file, &r.body).is_ok());
        let mut pics = PICTURES.lock().unwrap();
        pics.busy -= 1;
        if ok { pics.files.insert(login, Some(file)); }
        drop(pics);
        store::tell(ui, crate::NOTE_PICS);
    });
    if job.is_err() { pics.busy -= 1; }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &[u8] = br#"{
        "version":1, "updated_at":"2026-12-30", "donations":[
            {"id":1,"donor_id":"x","name":"A","amount":100,"date":"2026-12-26"},
            {"id":2,"name":"A","amount":200,"date":"2026-12-27"},
            {"id":3,"name":"A","donor_id":"x","amount":990,"date":"2026-12-28","github":"a-b"},
            {"id":5,"amount":100,"date":"2026-12-29"},
            {"id":4,"amount":100,"date":"2026-12-29"}
        ]}"#;

    #[test]
    fn ranking() {
        assert!(parse(SEED).is_some());
        assert!(parse(br#"{"version":1,"updated_at":"2026-12-30","donations":[]}"#).unwrap().ranked.is_empty());
        let b = parse(SAMPLE).unwrap();
        assert_eq!(b.recent.iter().map(|d| d.id).collect::<Vec<_>>(), [5, 4, 3, 2, 1]);
        assert_eq!(b.ranked.iter().map(|d| d.id).collect::<Vec<_>>(), [3, 2, 5, 4]);
        assert_eq!(b.ranked[0].price(), "¥10.90");
        assert_eq!(b.ranked[0].count, 2);
        assert_eq!(b.recent[2].price(), "¥9.90");
        assert_eq!(b.ranked[0].github.as_deref(), Some("a-b"));
    }

    #[test]
    fn reject_bad_data() {
        assert!(date("2024-02-29") && !date("2026-02-29") && !date("2026-13-01"));
        for (from, to) in [("a-b", "../a"), ("2026-12-26", "2026-12-31"), ("990", "0"), ("990", "1.5"),
            (r#""id":4"#, r#""id":5"#), (r#""version":1"#, r#""version":2"#)] {
            let s = std::str::from_utf8(SAMPLE).unwrap().replace(from, to);
            assert!(parse(s.as_bytes()).is_none(), "{to}");
        }
        assert!(parse(b"<html>").is_none());
        assert!(parse(&vec![b' '; LIMIT + 1]).is_none());
    }

    #[test]
    fn every_visit_prefers_cnb_and_retries_github_on_invalid_or_old_data() {
        let mut calls = vec![];
        for _ in 0..2 {
            assert!(fetch("2026-12-30", |u| {
                calls.push(u.to_owned());
                Some(SAMPLE.to_vec())
            }).is_some());
        }
        assert_eq!(calls.len(), 2);
        assert!(calls[0].starts_with("https://cnb.cool/") && calls[0].contains("/-/releases/download/donors-v1/donors.json"));
        for bad in [None, Some(b"bad".to_vec()), Some(br#"{"version":1,"updated_at":"2026-12-28","donations":[]}"#.to_vec())] {
            let (b, _) = fetch("2026-12-29", |u| if u.starts_with(GITHUB) { Some(SAMPLE.to_vec()) } else { bad.clone() }).unwrap();
            assert_eq!(b.updated, "2026-12-30");
        }
        assert!(fetch("2026-12-31", |_| Some(SAMPLE.to_vec())).is_none());
    }
}
