use crate::config::Config;
use crate::core;
use crate::host;
use crate::http::{Catalog, Client, Item};
use crate::time::{self, DAY};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

const STATE_KEY: &str = "leaving_soon_state";
static STATE_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();

fn state_lock() -> std::sync::MutexGuard<'static, ()> {
    STATE_LOCK
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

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

pub fn normalize_user_id(id: &str) -> String {
    id.chars()
        .filter(|c| *c != '-')
        .flat_map(|c| c.to_lowercase())
        .collect()
}

pub fn load_state() -> State {
    let mut state: State = host::get_state(STATE_KEY)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    for protection in &mut state.protections {
        protection.user_id = normalize_user_id(&protection.user_id);
    }
    state
}

pub fn save_state(state: &State) -> Result<(), String> {
    let bytes = serde_json::to_vec(state).map_err(|e| e.to_string())?;
    host::set_state(STATE_KEY, Some(&bytes))
}

fn identity_hash(item: &Item) -> String {
    let key = if item.path.is_empty() {
        &item.id
    } else {
        &item.path
    };
    let mut h: u64 = 1469598103934665603;
    for b in key.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    format!("{h:016x}")
}

fn new_id(rev: u64, idx: usize) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        rev as u32,
        (idx >> 16) as u16,
        (idx & 0xffff) as u16,
        0,
        idx as u64 + 1
    )
}

pub fn disabled_error(cfg: &Config) -> Option<&'static str> {
    if cfg.leaving_soon.enabled {
        None
    } else {
        Some("Leaving Soon is disabled")
    }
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
    let fingerprint = crate::config::leaving_soon_fingerprint(cfg);
    let external = protected_ids(state);
    let plan = core::build_plan(catalog, cfg, &external);
    let rules: HashMap<&str, &crate::config::Rule> = cfg
        .rules
        .iter()
        .filter(|r| r.enabled && !r.id.is_empty())
        .map(|r| (r.id.as_str(), r))
        .collect();
    let mut by_item: HashMap<String, Warning> = HashMap::new();
    for decision in plan.decisions.iter().filter(|d| d.status == "Planned") {
        let Some(item) = catalog.items.get(&decision.item_id) else {
            continue;
        };
        let mut due: Option<i64> = None;
        let mut notice_days = 0i32;
        let mut rule_ids = Vec::new();
        for (rule_id, _) in &decision.matched_rules {
            let Some(rule) = rules.get(rule_id.as_str()) else {
                continue;
            };
            let users = core::filter_users(
                &catalog.users,
                &rule.filters.user_ids,
                &rule.filters.users_mode,
            );
            let all_user_ids: Vec<String> = catalog.users.iter().map(|u| u.id.clone()).collect();
            let candidate_due = match rule.trigger.kind.as_str() {
                "Played" => base_playback_latest(
                    item,
                    if users.is_empty() {
                        &all_user_ids
                    } else {
                        &users
                    },
                )
                .map(|ts| ts + rule.trigger.days as i64 * DAY),
                "NotPlayed" | "AddedAge" => item
                    .date_created
                    .map(|ts| ts + rule.trigger.days as i64 * DAY),
                _ => None,
            };
            if let Some(cd) = candidate_due {
                due = Some(due.map_or(cd, |d| d.min(cd)));
            }
            notice_days = notice_days.max(
                rule.actions
                    .notice_days_override
                    .unwrap_or(cfg.leaving_soon.notice_days)
                    .max(0),
            );
            rule_ids.push(rule.id.clone());
        }
        let Some(due) = due else { continue };
        if due > catalog.now + notice_days as i64 * DAY {
            continue;
        }
        let warning = Warning {
            item_id: item.id.clone(),
            kind: item.kind.clone(),
            name: item.full_name(),
            path: item.path.clone(),
            identity_hash: identity_hash(item),
            not_before_delete_utc: due,
            first_published_utc: None,
            notice_days,
            rule_ids,
            notice_generation: cfg.leaving_soon.notice_generation.clone(),
            configuration_fingerprint: fingerprint.clone(),
        };
        by_item.insert(item.id.clone(), warning);
    }
    let mut warnings: Vec<Warning> = by_item.into_values().collect();
    for w in &mut warnings {
        if let Some(prev) = state.warnings.iter().find(|p| {
            p.item_id == w.item_id
                && p.identity_hash == w.identity_hash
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
    warnings.sort_by(|a, b| {
        a.not_before_delete_utc
            .cmp(&b.not_before_delete_utc)
            .then_with(|| a.name.cmp(&b.name))
    });
    warnings
}

fn update_collection_chunked(
    collection_id: &str,
    add: &[String],
    remove: &[String],
) -> Result<(), String> {
    for chunk in add.chunks(100) {
        host::update_collection(collection_id, chunk, &[])?;
    }
    for chunk in remove.chunks(100) {
        host::update_collection(collection_id, &[], chunk)?;
    }
    Ok(())
}

fn create_collection_chunked(name: &str, ids: &[String]) -> Result<String, String> {
    if ids.is_empty() {
        return Ok(String::new());
    }
    let collection_id = host::create_collection(name, &ids[..ids.len().min(100)])?;
    for chunk in ids.chunks(100).skip(1) {
        host::update_collection(&collection_id, chunk, &[])?;
    }
    Ok(collection_id)
}

pub fn refresh() -> Result<State, String> {
    let _guard = state_lock();
    let cfg = crate::config::load();
    let client = Client::new(&cfg);
    let mut state = load_state();
    if !cfg.leaving_soon.enabled {
        let mut update_error = None;
        if let Some(cid) = state.collection_id.clone() {
            let previous: Vec<String> = state.warnings.iter().map(|w| w.item_id.clone()).collect();
            if !previous.is_empty() {
                if let Err(e) = update_collection_chunked(&cid, &[], &previous) {
                    update_error = Some(format!("collection update failed: {e}"));
                }
            }
        }
        if update_error.is_none() {
            state.warnings.clear();
            state.collection_id = None;
        }
        state.last_refresh_utc = Some(client.ensure_now()?);
        state.last_refresh_error = update_error.clone();
        state.configuration_fingerprint = crate::config::leaving_soon_fingerprint(&cfg);
        state.revision += 1;
        save_state(&state)?;
        if let Some(e) = update_error {
            return Err(e);
        }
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
            !played_after && identity_hash(item) == p.item_identity_hash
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
            update_collection_chunked(&cid, &[], &existing).map(|_| cid)
        } else {
            Ok(String::new())
        }
    } else if let Some(cid) = state.collection_id.clone() {
        let previous: Vec<String> = state.warnings.iter().map(|w| w.item_id.clone()).collect();
        let add: Vec<String> = ids
            .iter()
            .filter(|id| !previous.contains(id))
            .cloned()
            .collect();
        let remove: Vec<String> = previous
            .iter()
            .filter(|id| !ids.contains(id))
            .cloned()
            .collect();
        update_collection_chunked(&cid, &add, &remove).map(|_| cid)
    } else {
        create_collection_chunked(&cfg.leaving_soon.collection_name, &ids)
    };
    match collection_result {
        Ok(cid) => {
            if !cid.is_empty() {
                state.collection_id = Some(cid);
            }
            state.warnings = warnings;
            state.last_refresh_error = None;
        }
        Err(e) => {
            state.collection_id = None;
            state.last_refresh_error = Some(format!("collection update failed: {e}"));
            state.revision += 1;
            save_state(&state)?;
            return Err(e);
        }
    }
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
                if catalog.items.contains_key(id) {
                    targets.push(id.clone());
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

pub fn protect(
    cfg: &Config,
    user_id: &str,
    user_name: &str,
    item_id: &str,
) -> Result<usize, (u16, String)> {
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
    let _guard = state_lock();
    let mut state = load_state();
    let has_warning = state.warnings.iter().any(|w| {
        w.item_id == item_id
            || catalog.items.get(&w.item_id).is_some_and(|wi| {
                wi.episode_ids.contains(&item_id.to_owned())
                    || wi.season_id.as_deref() == Some(item_id)
                    || wi.series_id.as_deref() == Some(item_id)
            })
            || catalog.items.get(item_id).is_some_and(|i| {
                i.episode_ids.contains(&w.item_id)
                    || i.season_id.as_deref() == Some(w.item_id.as_str())
                    || i.series_id.as_deref() == Some(w.item_id.as_str())
            })
            || item.series_id.as_deref() == Some(w.item_id.as_str())
            || item.season_id.as_deref() == Some(w.item_id.as_str())
    });
    if !has_warning {
        return Err((409, "item is not currently leaving soon".to_owned()));
    }
    if state.protections.len() >= 5000
        || state
            .protections
            .iter()
            .filter(|p| p.user_id == user_id)
            .count()
            >= 1000
    {
        return Err((409, "protection limit reached".to_owned()));
    }
    let now = catalog.now;
    let mut created = 0usize;
    for target in targets {
        if state
            .protections
            .iter()
            .any(|p| p.user_id == user_id && p.item_id == target && p.notice_item_id == item_id)
        {
            continue;
        }
        let idx = state.protections.len();
        state.protections.push(Protection {
            protection_id: new_id(state.revision + 1, idx),
            item_id: target.clone(),
            notice_item_id: item_id.to_owned(),
            notice_item_name: item.full_name(),
            item_name: catalog
                .items
                .get(&target)
                .map(Item::full_name)
                .unwrap_or_default(),
            item_kind: catalog
                .items
                .get(&target)
                .map(|i| i.kind.clone())
                .unwrap_or_else(|| item.kind.clone()),
            user_id: user_id.to_owned(),
            user_name: user_name.to_owned(),
            created_at_utc: now,
            item_identity_hash: catalog
                .items
                .get(&target)
                .map(identity_hash)
                .unwrap_or_default(),
            affected_item_ids: target_ids_with_parents(&catalog, &target, item_id),
        });
        created += 1;
    }
    state.revision += 1;
    save_state(&state).map_err(|e| (500, e))?;
    Ok(created)
}

pub fn unprotect_own(user_id: &str, item_id: &str) -> Result<(), (u16, String)> {
    let _guard = state_lock();
    let mut state = load_state();
    let before = state.protections.len();
    state.protections.retain(|p| {
        !(p.user_id == user_id
            && (p.notice_item_id == item_id || p.item_id == item_id || p.protection_id == item_id))
    });
    if state.protections.len() == before {
        return Err((404, "protection not found".to_owned()));
    }
    state.revision += 1;
    save_state(&state).map_err(|e| (500, e))?;
    Ok(())
}

pub fn unprotect_by_id(id: &str) -> Result<bool, String> {
    let _guard = state_lock();
    let mut state = load_state();
    let before = state.protections.len();
    state.protections.retain(|p| p.protection_id != id);
    if state.protections.len() == before {
        return Ok(false);
    }
    state.revision += 1;
    save_state(&state)?;
    Ok(true)
}

pub fn unprotect_admin_item(item_id: &str) -> Result<bool, String> {
    let _guard = state_lock();
    let mut state = load_state();
    let before = state.protections.len();
    state
        .protections
        .retain(|p| p.notice_item_id != item_id && p.item_id != item_id);
    if state.protections.len() == before {
        return Ok(false);
    }
    state.revision += 1;
    save_state(&state)?;
    Ok(true)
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
