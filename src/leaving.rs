use crate::config::Config;
use crate::core::{filter_users, BASE_KINDS};
use crate::http::{Catalog, Client, Item};
use crate::time::{self, DAY};
use crate::host;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

const STATE_KEY: &str = "leaving_soon_state";

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct Warning {
    pub item_id: String,
    pub kind: String,
    pub name: String,
    pub path: String,
    pub identity_hash: String,
    pub not_before_delete_utc: i64,
    pub first_published_utc: Option<i64>,
    pub notice_days: i32,
    pub rule_ids: Vec<String>,
    pub notice_generation: String,
    pub configuration_fingerprint: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct Protection {
    pub protection_id: String,
    pub item_id: String,
    pub notice_item_id: String,
    pub notice_item_name: String,
    pub item_name: String,
    pub item_kind: String,
    pub user_id: String,
    pub user_name: String,
    pub created_at_utc: i64,
    pub item_identity_hash: String,
    pub affected_item_ids: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct State {
    pub revision: u64,
    pub warnings: Vec<Warning>,
    pub protections: Vec<Protection>,
    pub collection_id: Option<String>,
    pub last_refresh_utc: Option<i64>,
    pub last_refresh_error: Option<String>,
    pub configuration_fingerprint: String,
    pub initialized: bool,
}

pub fn load_state() -> State {
    host::get_state(STATE_KEY)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn save_state(state: &State) -> Result<(), String> {
    let bytes = serde_json::to_vec(state).map_err(|e| e.to_string())?;
    host::set_state(STATE_KEY, Some(&bytes))
}

fn identity_hash(item: &Item) -> String {
    let key = if item.path.is_empty() { &item.id } else { &item.path };
    let mut h: u64 = 1469598103934665603;
    for b in key.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    format!("{h:016x}")
}

fn new_id(rev: u64, idx: usize) -> String {
    format!("{:08x}-{:04x}-{:04x}-{:04x}-{:012x}", rev as u32, (idx >> 16) as u16, (idx & 0xffff) as u16, 0, idx as u64 + 1)
}

pub fn disabled_error(cfg: &Config) -> Option<&'static str> {
    if cfg.leaving_soon.enabled { None } else { Some("Leaving Soon is disabled") }
}

pub fn protected_ids(state: &State) -> HashSet<String> {
    let mut out = HashSet::new();
    for p in &state.protections {
        out.insert(p.item_id.clone());
        out.insert(p.notice_item_id.clone());
        for id in &p.affected_item_ids {
            out.insert(id.clone());
        }
    }
    out
}

fn base_playback_latest(item: &Item, users: &[String]) -> Option<i64> {
    users
        .iter()
        .filter_map(|u| item.playback.get(u))
        .filter(|p| p.played || p.is_watching)
        .filter_map(|p| p.last_played)
        .max()
}

fn candidate_warnings(catalog: &Catalog, cfg: &Config, state: &State) -> Vec<Warning> {
    let protected = protected_ids(state);
    let mut by_item: HashMap<String, Warning> = HashMap::new();
    let fingerprint = crate::config::leaving_soon_fingerprint(cfg);
    for rule in cfg.rules.iter().filter(|r| r.enabled && !r.id.is_empty() && r.actions.kind != "Protect") {
        if rule.trigger.days < 0 {
            continue;
        }
        let notice_override = rule.actions.notice_days_override;
        let users = filter_users(&catalog.users, &rule.filters.user_ids, &rule.filters.users_mode);
        let kinds: Vec<&str> = BASE_KINDS
            .iter()
            .copied()
            .filter(|k| {
                rule.filters.media_kinds.is_empty()
                    || rule.filters.media_kinds.iter().any(|m| m == "All" || m == k)
            })
            .collect();
        for item in catalog.items.values() {
            if !kinds.contains(&item.kind.as_str()) {
                continue;
            }
            let notice_days = notice_override.unwrap_or(cfg.leaving_soon.notice_days).max(0);
            let due = match rule.trigger.kind.as_str() {
                "Played" => {
                    let latest = if users.is_empty() {
                        base_playback_latest(item, &catalog.users.iter().map(|u| u.id.clone()).collect::<Vec<_>>())
                    } else {
                        base_playback_latest(item, &users)
                    };
                    latest.map(|ts| ts + rule.trigger.days as i64 * DAY)
                }
                "NotPlayed" | "AddedAge" => item.date_created.map(|ts| ts + rule.trigger.days as i64 * DAY),
                _ => None,
            };
            let Some(due) = due else { continue };
            if due > catalog.now + notice_days as i64 * DAY {
                continue;
            }
            if let Some(existing) = by_item.get_mut(&item.id) {
                if due < existing.not_before_delete_utc {
                    existing.not_before_delete_utc = due;
                }
                if !existing.rule_ids.contains(&rule.id) {
                    existing.rule_ids.push(rule.id.clone());
                }
                existing.notice_days = existing.notice_days.max(notice_days);
                continue;
            }
            if protected.contains(&item.id) {
                continue;
            }
            by_item.insert(
                item.id.clone(),
                Warning {
                    item_id: item.id.clone(),
                    kind: item.kind.clone(),
                    name: item.full_name(),
                    path: item.path.clone(),
                    identity_hash: identity_hash(item),
                    not_before_delete_utc: due,
                    first_published_utc: None,
                    notice_days,
                    rule_ids: vec![rule.id.clone()],
                    notice_generation: cfg.leaving_soon.notice_generation.clone(),
                    configuration_fingerprint: fingerprint.clone(),
                },
            );
        }
    }
    let mut warnings: Vec<Warning> = by_item.into_values().collect();
    for w in &mut warnings {
        if let Some(prev) = state.warnings.iter().find(|p| {
            p.item_id == w.item_id
                && p.notice_generation == w.notice_generation
                && p.configuration_fingerprint == w.configuration_fingerprint
                && p.not_before_delete_utc == w.not_before_delete_utc
                && p.first_published_utc.is_some()
        }) {
            w.first_published_utc = prev.first_published_utc;
        }
        if w.first_published_utc.is_none() {
            w.first_published_utc = Some(catalog.now);
        }
    }
    warnings.sort_by(|a, b| a.not_before_delete_utc.cmp(&b.not_before_delete_utc).then_with(|| a.name.cmp(&b.name)));
    warnings
}

pub fn refresh() -> Result<State, String> {
    let cfg = crate::config::load();
    let client = Client::new(&cfg);
    let mut state = load_state();
    if !cfg.leaving_soon.enabled {
        if let Some(cid) = state.collection_id.clone() {
            let previous: Vec<String> = state.warnings.iter().map(|w| w.item_id.clone()).collect();
            if !previous.is_empty() {
                let _ = host::update_collection(&cid, &[], &previous);
            }
        }
        state.warnings.clear();
        state.protections.clear();
        state.last_refresh_utc = Some(client.ensure_now());
        state.last_refresh_error = None;
        state.configuration_fingerprint = crate::config::leaving_soon_fingerprint(&cfg);
        state.revision += 1;
        save_state(&state)?;
        return Ok(state);
    }
    let result = client.catalog();
    let catalog = match result {
        Ok(c) => c,
        Err(e) => {
            state.last_refresh_error = Some(e.clone());
            state.revision += 1;
            save_state(&state)?;
            return Err(e);
        }
    };
    let now = catalog.now;
    state.protections.retain(|p| {
        if let Some(item) = catalog.items.get(&p.item_id) {
            let played_after = item
                .playback
                .get(&p.user_id)
                .and_then(|pb| pb.last_played)
                .is_some_and(|ts| ts >= p.created_at_utc);
            !played_after
        } else {
            false
        }
    });
    let warnings = candidate_warnings(&catalog, &cfg, &state);
    let mut ids: Vec<String> = warnings.iter().map(|w| w.item_id.clone()).collect();
    ids.sort();
    ids.dedup();
    let collection_result = if ids.is_empty() {
        if let Some(cid) = state.collection_id.clone() {
            let existing: Vec<String> = state.warnings.iter().map(|w| w.item_id.clone()).collect();
            host::update_collection(&cid, &[], &existing).map(|_| cid)
        } else {
            Ok(String::new())
        }
    } else if let Some(cid) = state.collection_id.clone() {
        let previous: Vec<String> = state.warnings.iter().map(|w| w.item_id.clone()).collect();
        let add: Vec<String> = ids.iter().filter(|id| !previous.contains(id)).cloned().collect();
        let remove: Vec<String> = previous.iter().filter(|id| !ids.contains(id)).cloned().collect();
        host::update_collection(&cid, &add, &remove).map(|_| cid)
    } else {
        host::create_collection(&cfg.leaving_soon.collection_name, &ids)
    };
    match collection_result {
        Ok(cid) => {
            if !cid.is_empty() {
                state.collection_id = Some(cid);
            }
        }
        Err(e) => {
            state.last_refresh_error = Some(format!("collection update failed: {e}"));
        }
    }
    state.warnings = warnings;
    if state.last_refresh_error.is_none() || !state.initialized {
        state.last_refresh_utc = Some(now);
    }
    state.configuration_fingerprint = crate::config::leaving_soon_fingerprint(&cfg);
    state.initialized = true;
    state.revision += 1;
    save_state(&state)?;
    Ok(state)
}

fn protection_targets(catalog: &Catalog, item: &Item) -> Vec<String> {
    let mut targets = Vec::new();
    match item.kind.as_str() {
        "Season" => {
            for id in &item.episode_ids {
                if let Some(e) = catalog.items.get(id) {
                    let played = e.playback.get(&catalog.users.first().map(|u| u.id.clone()).unwrap_or_default()).is_some_and(|p| p.played);
                    if !played {
                        targets.push(id.clone());
                    }
                }
            }
        }
        "Series" => {
            for id in &item.episode_ids {
                if catalog.items.contains_key(id) {
                    targets.push(id.clone());
                }
            }
        }
        _ => targets.push(item.id.clone()),
    }
    targets.sort();
    targets.dedup();
    targets
}

fn target_ids_with_parents(catalog: &Catalog, item_id: &str, notice_id: &str) -> Vec<String> {
    let mut ids = vec![item_id.to_owned(), notice_id.to_owned()];
    if let Some(item) = catalog.items.get(item_id) {
        if let Some(season) = &item.season_id {
            ids.push(season.clone());
        }
        if let Some(series) = &item.series_id {
            ids.push(series.clone());
        }
    }
    if let Some(notice) = catalog.items.get(notice_id) {
        if let Some(series) = &notice.series_id {
            ids.push(series.clone());
        }
    }
    ids.sort();
    ids.dedup();
    ids
}

pub fn protect(cfg: &Config, user_id: &str, user_name: &str, item_id: &str) -> Result<usize, (u16, String)> {
    if let Some(err) = disabled_error(cfg) {
        return Err((409, err.to_owned()));
    }
    let client = Client::new(cfg);
    let catalog = client.catalog().map_err(|e| (502, e))?;
    let Some(item) = catalog.items.get(item_id) else {
        return Err((404, "item not found".to_owned()));
    };
    let mut targets = protection_targets(&catalog, item);
    if item.kind == "Series" || item.kind == "Season" {
        targets.retain(|id| {
            catalog
                .items
                .get(id)
                .is_none_or(|e| !e.playback.get(user_id).is_some_and(|p| p.played))
        });
    }
    if targets.is_empty() {
        return Err((409, "no unprotected playback targets".to_owned()));
    }
    if item.playback.get(user_id).is_some_and(|p| p.played) {
        return Err((409, "item is already played".to_owned()));
    }
    let mut state = load_state();
    let now = catalog.now;
    let mut created = 0usize;
    for target in targets {
        if state.protections.iter().any(|p| p.user_id == user_id && p.item_id == target && p.notice_item_id == item_id) {
            continue;
        }
        let idx = state.protections.len();
        state.protections.push(Protection {
            protection_id: new_id(state.revision + 1, idx),
            item_id: target.clone(),
            notice_item_id: item_id.to_owned(),
            notice_item_name: item.full_name(),
            item_name: catalog.items.get(&target).map(Item::full_name).unwrap_or_default(),
            item_kind: catalog.items.get(&target).map(|i| i.kind.clone()).unwrap_or_else(|| item.kind.clone()),
            user_id: user_id.to_owned(),
            user_name: user_name.to_owned(),
            created_at_utc: now,
            item_identity_hash: catalog.items.get(&target).map(identity_hash).unwrap_or_default(),
            affected_item_ids: target_ids_with_parents(&catalog, &target, item_id),
        });
        created += 1;
    }
    state.revision += 1;
    save_state(&state).map_err(|e| (500, e))?;
    Ok(created)
}

pub fn unprotect_own(user_id: &str, item_id: &str) -> Result<(), (u16, String)> {
    let mut state = load_state();
    let before = state.protections.len();
    state.protections.retain(|p| !(p.user_id == user_id && (p.notice_item_id == item_id || p.item_id == item_id || p.protection_id == item_id)));
    if state.protections.len() == before {
        return Err((404, "protection not found".to_owned()));
    }
    state.revision += 1;
    save_state(&state).map_err(|e| (500, e))?;
    Ok(())
}

pub fn unprotect_by_id(id: &str) -> bool {
    let mut state = load_state();
    let before = state.protections.len();
    state.protections.retain(|p| p.protection_id != id);
    if state.protections.len() == before {
        return false;
    }
    state.revision += 1;
    let _ = save_state(&state);
    true
}

pub fn unprotect_admin_item(item_id: &str) -> bool {
    let mut state = load_state();
    let before = state.protections.len();
    state.protections.retain(|p| p.notice_item_id != item_id && p.item_id != item_id);
    if state.protections.len() == before {
        return false;
    }
    state.revision += 1;
    let _ = save_state(&state);
    true
}

pub fn protection_count(state: &State) -> usize {
    state.protections.len()
}

pub fn last_refresh_display(state: &State) -> Option<String> {
    state.last_refresh_utc.map(time::format_rfc3339)
}

pub fn warning_count(state: &State) -> usize {
    state.warnings.len()
}

pub fn collection_cards(state: &State, collection_id: &str) -> Vec<serde_json::Value> {
    let cfg = crate::config::load();
    let client = Client::new(&cfg);
    let catalog = client.catalog();
    if state.collection_id.as_deref() != Some(collection_id) {
        return vec![];
    }
    let Ok(catalog) = catalog else {
        return state
            .warnings
            .iter()
            .map(|w| serde_json::json!({"ItemId": w.item_id, "Status": "NoticeActive", "NotBeforeDeleteUtc": time::format_rfc3339(w.not_before_delete_utc)}))
            .collect();
    };
    state
        .warnings
        .iter()
        .map(|w| {
            let status = if w.not_before_delete_utc > catalog.now { "NoticeActive" } else { "Ready" };
            serde_json::json!({"ItemId": w.item_id, "Status": status, "NotBeforeDeleteUtc": time::format_rfc3339(w.not_before_delete_utc)})
        })
        .collect()
}
