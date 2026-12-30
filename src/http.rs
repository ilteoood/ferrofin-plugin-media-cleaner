use crate::config::Config;
use crate::host;
use crate::time;
use crate::{HttpRequest, LogLevel};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

type HttpResult = Result<(u16, Vec<(String, String)>, Vec<u8>), String>;

#[derive(Clone, Debug, Default)]
pub struct Playback {
    pub played: bool,
    pub is_watching: bool,
    pub last_played: Option<i64>,
    pub is_favorite: bool,
}

#[derive(Clone, Debug)]
pub struct User {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default)]
pub struct Item {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub path: String,
    pub date_created: Option<i64>,
    pub tags: Vec<String>,
    pub series_id: Option<String>,
    pub season_id: Option<String>,
    pub series_name: String,
    pub index: Option<i64>,
    pub parent_index: Option<i64>,
    pub status: Option<String>,
    pub episode_ids: Vec<String>,
    pub first_season_id: Option<String>,
    pub last_season_id: Option<String>,
    pub playback: HashMap<String, Playback>,
}

impl Item {
    pub fn full_name(&self) -> String {
        if self.kind == "Episode" {
            format!(
                "{} | S{:02}E{:02} | {}",
                self.series_name,
                self.parent_index.unwrap_or(0),
                self.index.unwrap_or(0),
                self.name
            )
        } else if self.kind == "Season" {
            format!(
                "{} | S{:02} | {}",
                self.series_name,
                self.parent_index.unwrap_or_else(|| self.index.unwrap_or(0)),
                self.name
            )
        } else {
            self.name.clone()
        }
    }
}

pub struct Catalog {
    pub users: Vec<User>,
    pub items: HashMap<String, Item>,
    pub now: i64,
    pub series_cache: HashMap<String, Vec<String>>,
}

pub struct Client<'a> {
    cfg: &'a Config,
    now: Cell<Option<i64>>,
    version: RefCell<Option<String>>,
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn query_get(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k.eq_ignore_ascii_case(key) {
            let mut out = Vec::with_capacity(v.len());
            let bytes = v.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b'%' && i + 2 < bytes.len() {
                    if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                        if let Ok(val) = u8::from_str_radix(hex, 16) {
                            out.push(val);
                            i += 3;
                            continue;
                        }
                    }
                }
                out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
                i += 1;
            }
            return Some(String::from_utf8_lossy(&out).into_owned());
        }
    }
    None
}

impl<'a> Client<'a> {
    pub fn new(cfg: &'a Config) -> Self {
        Self {
            cfg,
            now: Cell::new(None),
            version: RefCell::new(None),
        }
    }

    fn base(&self) -> String {
        self.cfg.server_url.trim_end_matches('/').to_owned()
    }

    pub fn raw(
        &self,
        method: &str,
        path: &str,
        body: Option<String>,
        content_type: &str,
    ) -> HttpResult {
        let base = self.base();
        if base.is_empty() {
            return Err("ServerUrl is not configured".to_owned());
        }
        let url = if path.starts_with("http://") || path.starts_with("https://") {
            path.to_owned()
        } else if path.starts_with('/') {
            format!("{base}{path}")
        } else {
            format!("{base}/{path}")
        };
        let mut headers = vec![
            ("accept".to_owned(), "application/json".to_owned()),
            (
                "authorization".to_owned(),
                format!("MediaBrowser Token=\"{}\"", self.cfg.api_key),
            ),
            ("x-emby-token".to_owned(), self.cfg.api_key.clone()),
            ("x-mediabrowser-token".to_owned(), self.cfg.api_key.clone()),
        ];
        if body.is_some() {
            headers.push(("content-type".to_owned(), content_type.to_owned()));
        }
        let resp = host::http_fetch(&HttpRequest {
            method: method.to_owned(),
            url,
            headers,
            body: body.map(|b| b.into_bytes()),
        })?;
        for (k, v) in &resp.headers {
            if k.eq_ignore_ascii_case("date") {
                if let Some(ts) = time::parse_http_date(v) {
                    self.now.set(Some(ts));
                }
            }
        }
        Ok((resp.status, resp.headers, resp.body))
    }

    pub fn json(&self, method: &str, path: &str, body: Option<String>) -> Result<Value, String> {
        let (status, _, bytes) = self.raw(method, path, body, "application/json")?;
        if status >= 400 {
            let text = String::from_utf8_lossy(&bytes);
            return Err(format!(
                "HTTP {status}: {}",
                text.chars().take(300).collect::<String>()
            ));
        }
        if bytes.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&bytes).map_err(|e| format!("invalid JSON: {e}"))
    }

    pub fn ensure_now(&self) -> Result<i64, String> {
        if let Some(n) = self.now.get() {
            return Ok(n);
        }
        let value = self.json("GET", "/System/Info/Public", None)?;
        if let Some(version) = value.get("Version").and_then(Value::as_str) {
            *self.version.borrow_mut() = Some(version.to_owned());
        }
        self.now
            .get()
            .ok_or_else(|| "server did not return a Date header".to_owned())
    }

    pub fn server_version(&self) -> String {
        if let Some(version) = self.version.borrow().clone() {
            return version;
        }
        let found = self
            .json("GET", "/System/Info/Public", None)
            .ok()
            .and_then(|value| {
                value
                    .get("Version")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
        if let Some(version) = found {
            *self.version.borrow_mut() = Some(version.clone());
            return version;
        }
        "Unknown".to_owned()
    }

    pub fn users(&self) -> Result<Vec<User>, String> {
        let v = self.json("GET", "/Users", None)?;
        let arr = v.as_array().cloned().unwrap_or_default();
        let mut users = Vec::new();
        for u in arr {
            let id = u
                .get("Id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if id.is_empty() {
                continue;
            }
            let name = u
                .get("Name")
                .or_else(|| u.get("Username"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            users.push(User { id, name });
        }
        Ok(users)
    }

    pub fn fetch_items(&self, user_id: &str) -> Result<Vec<Value>, String> {
        let kinds = "Movie,Series,Season,Episode,Video,Audio,AudioBook";
        let fields = "DateCreated,Tags,Path,Status,SeriesName,SeriesId,SeasonId,SeasonName,IndexNumber,ParentIndexNumber,UserData";
        let mut out = Vec::new();
        let mut start = 0usize;
        loop {
            let path = format!(
                "/Items?userId={}&recursive=true&includeItemTypes={}&fields={}&enableImages=false&startIndex={}&limit=1000",
                url_encode(user_id),
                url_encode(kinds),
                url_encode(fields),
                start
            );
            let v = self.json("GET", &path, None)?;
            let (arr, total) = if let Some(a) = v.as_array() {
                (a.clone(), None)
            } else {
                (
                    v.get("Items")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default(),
                    v.get("TotalRecordCount")
                        .and_then(Value::as_u64)
                        .map(|x| x as usize),
                )
            };
            let count = arr.len();
            out.extend(arr);
            if count == 0 {
                break;
            }
            start += count;
            match total {
                Some(t) if start >= t => break,
                None if count < 1000 => break,
                _ => {}
            }
        }
        Ok(out)
    }

    pub fn catalog(&self) -> Result<Catalog, String> {
        let users = self.users()?;
        let now = self.ensure_now()?;
        if now == 0 {
            return Err("could not determine server time".to_owned());
        }
        let mut items: HashMap<String, Item> = HashMap::new();
        for user in &users {
            for raw in self.fetch_items(&user.id)? {
                let id = raw
                    .get("Id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if id.is_empty() {
                    continue;
                }
                let item = items
                    .entry(id.clone())
                    .or_insert_with(|| parse_item(&raw, &id));
                if let Some(playback) = parse_playback(&raw) {
                    item.playback.insert(user.id.clone(), playback);
                }
            }
        }
        let mut cat = Catalog {
            users,
            items,
            now,
            series_cache: HashMap::new(),
        };
        cat.build_hierarchy();
        Ok(cat)
    }

    pub fn delete_item(&self, id: &str) -> Result<(), String> {
        let (status, _, body) = self.raw(
            "DELETE",
            &format!("/Items/{}", url_encode(id)),
            None,
            "application/json",
        )?;
        if status >= 400 {
            return Err(format!(
                "DELETE /Items/{id} failed: HTTP {status} {}",
                String::from_utf8_lossy(&body)
                    .chars()
                    .take(200)
                    .collect::<String>()
            ));
        }
        Ok(())
    }

    pub fn mark_unplayed(&self, user_id: &str, item_id: &str) -> Result<(), String> {
        let (status, _, _) = self.raw(
            "DELETE",
            &format!(
                "/Users/{}/PlayedItems/{}",
                url_encode(user_id),
                url_encode(item_id)
            ),
            None,
            "application/json",
        )?;
        if status >= 400 {
            return Err(format!("mark unplayed failed: HTTP {status}"));
        }
        Ok(())
    }

    pub fn update_tags(&self, item_id: &str, tags: &[String]) -> Result<(), String> {
        let body = serde_json::json!({ "Tags": tags }).to_string();
        let (status, _, bytes) = self.raw(
            "POST",
            &format!("/Items/{}", url_encode(item_id)),
            Some(body),
            "application/json",
        )?;
        if status >= 400 {
            return Err(format!(
                "update tags failed: HTTP {status} {}",
                String::from_utf8_lossy(&bytes)
                    .chars()
                    .take(200)
                    .collect::<String>()
            ));
        }
        Ok(())
    }

    pub fn log(&self, level: LogLevel, msg: &str) {
        host::log(level, msg);
    }
}

fn parse_playback(raw: &Value) -> Option<Playback> {
    let ud = raw.get("UserData")?;
    let played = ud.get("Played").and_then(Value::as_bool).unwrap_or(false);
    let position = ud
        .get("PlaybackPositionTicks")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let last_played = ud
        .get("LastPlayedDate")
        .and_then(Value::as_str)
        .and_then(time::parse_rfc3339);
    let is_favorite = ud
        .get("IsFavorite")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(Playback {
        played,
        is_watching: !played && position > 0,
        last_played,
        is_favorite,
    })
}

fn str_field(raw: &Value, key: &str) -> Option<String> {
    raw.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn opt_num(raw: &Value, key: &str) -> Option<i64> {
    raw.get(key).and_then(Value::as_i64)
}

fn parse_item(raw: &Value, id: &str) -> Item {
    let tags = raw
        .get("Tags")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let series_id = str_field(raw, "SeriesId");
    let season_id = str_field(raw, "SeasonId");
    Item {
        id: id.to_owned(),
        kind: str_field(raw, "Type").unwrap_or_default(),
        name: str_field(raw, "Name").unwrap_or_default(),
        path: str_field(raw, "Path").unwrap_or_default(),
        date_created: raw
            .get("DateCreated")
            .and_then(Value::as_str)
            .and_then(time::parse_rfc3339),
        tags,
        series_id: series_id.clone(),
        season_id: season_id.clone(),
        series_name: str_field(raw, "SeriesName").unwrap_or_default(),
        index: opt_num(raw, "IndexNumber"),
        parent_index: opt_num(raw, "ParentIndexNumber"),
        status: str_field(raw, "Status"),
        episode_ids: vec![],
        first_season_id: None,
        last_season_id: None,
        playback: HashMap::new(),
    }
}

impl Catalog {
    fn build_hierarchy(&mut self) {
        let mut by_series: HashMap<String, Vec<String>> = HashMap::new();
        let mut by_season: HashMap<String, Vec<String>> = HashMap::new();
        let mut seasons_by_series: HashMap<String, Vec<String>> = HashMap::new();
        for item in self.items.values() {
            match item.kind.as_str() {
                "Episode" => {
                    if let Some(sid) = &item.series_id {
                        by_series
                            .entry(sid.clone())
                            .or_default()
                            .push(item.id.clone());
                    }
                    if let Some(sid) = &item.season_id {
                        by_season
                            .entry(sid.clone())
                            .or_default()
                            .push(item.id.clone());
                    }
                }
                "Season" => {
                    if let Some(sid) = &item.series_id {
                        seasons_by_series
                            .entry(sid.clone())
                            .or_default()
                            .push(item.id.clone());
                    }
                }
                _ => {}
            }
        }
        for (sid, ids) in by_series {
            let ordered = self.ordered_episode_ids(&ids);
            let mut first_season = self.first_last_season(&sid, &seasons_by_series, true);
            let mut last_season = self.first_last_season(&sid, &seasons_by_series, false);
            if let Some(first) = ordered.first() {
                if let Some(f) = self.items.get(first).and_then(|e| e.season_id.clone()) {
                    first_season = Some(f);
                }
            }
            if let Some(last) = ordered.last() {
                if let Some(l) = self.items.get(last).and_then(|e| e.season_id.clone()) {
                    last_season = Some(l);
                }
            }
            if let Some(series) = self.items.get_mut(&sid) {
                series.first_season_id = first_season;
                series.last_season_id = last_season;
                series.episode_ids = ordered;
            }
            self.series_cache.insert(sid, ids);
        }
        for (season_id, ids) in by_season {
            let ordered = self.ordered_episode_ids(&ids);
            if let Some(season) = self.items.get_mut(&season_id) {
                season.episode_ids = ordered;
            }
        }
    }

    fn ordered_episode_ids(&self, ids: &[String]) -> Vec<String> {
        let mut rows: Vec<(i64, i64, String, String)> = Vec::new();
        let mut complete = true;
        for id in ids {
            if let Some(e) = self.items.get(id) {
                match (e.parent_index, e.index) {
                    (Some(pi), Some(idx)) => rows.push((pi, idx, e.name.clone(), e.id.clone())),
                    _ => complete = false,
                }
            }
        }
        if !complete {
            return vec![];
        }
        rows.sort();
        for w in rows.windows(2) {
            if w[0].0 == w[1].0 && w[0].1 == w[1].1 {
                return vec![];
            }
        }
        rows.into_iter().map(|r| r.3).collect()
    }

    fn first_last_season(
        &self,
        series_id: &str,
        seasons: &HashMap<String, Vec<String>>,
        first: bool,
    ) -> Option<String> {
        let ids = seasons.get(series_id)?;
        let mut rows: Vec<(i64, String, String)> = Vec::new();
        for id in ids {
            let s = self.items.get(id)?;
            let idx = s.index?;
            rows.push((idx, s.name.clone(), s.id.clone()));
        }
        rows.sort();
        for w in rows.windows(2) {
            if w[0].0 == w[1].0 {
                return None;
            }
        }
        rows.first()
            .or(rows.last())
            .map(|r| r.2.clone())
            .filter(|_| first || rows.len() <= 1)
            .or_else(|| rows.last().map(|r| r.2.clone()))
    }

    pub fn tags_for(&self, item: &Item) -> Vec<String> {
        let mut tags = item.tags.clone();
        if item.kind == "Episode" {
            if let Some(season_id) = &item.season_id {
                if let Some(season) = self.items.get(season_id) {
                    tags.extend(season.tags.clone());
                }
            }
        }
        if let Some(series_id) = &item.series_id {
            if let Some(series) = self.items.get(series_id) {
                tags.extend(series.tags.clone());
            }
        }
        tags
    }

    pub fn latest_watched_episodes(&self, series_id: &str, user_ids: &[String]) -> Vec<String> {
        let Some(ids) = self.series_cache.get(series_id) else {
            return vec![];
        };
        let mut out = Vec::new();
        let users: Vec<String> = if user_ids.is_empty() {
            self.users.iter().map(|u| u.id.clone()).collect()
        } else {
            user_ids.to_vec()
        };
        for user_id in users {
            let mut best: Option<(i64, String)> = None;
            for id in ids {
                if let Some(e) = self.items.get(id) {
                    if let Some(p) = e.playback.get(&user_id) {
                        if p.played {
                            if let Some(ts) = p.last_played {
                                if best.as_ref().is_none_or(|b| ts > b.0) {
                                    best = Some((ts, id.clone()));
                                }
                            }
                        }
                    }
                }
            }
            if let Some((_, id)) = best {
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        }
        out
    }
}
