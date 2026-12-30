use crate::config::{Config, Rule};
use crate::http::{Catalog, Item, Playback};
use crate::time::DAY;
use std::collections::{HashMap, HashSet};

pub const BASE_KINDS: [&str; 5] = ["Movie", "Episode", "Video", "Audio", "AudioBook"];

#[derive(Clone, Debug)]
pub struct AuditEntry {
    pub stage: String,
    pub outcome: String,
    pub rule_id: String,
    pub rule_name: String,
    pub item_id: String,
    pub item_name: String,
    pub kind: String,
    pub reason: String,
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub item_id: String,
    pub kind: String,
    pub name: String,
    pub path: String,
    pub date_created: Option<i64>,
    pub playback: Vec<(String, Playback)>,
}

impl Candidate {
    fn from_item(item: &Item, playback: Vec<(String, Playback)>) -> Self {
        Self {
            item_id: item.id.clone(),
            kind: item.kind.clone(),
            name: item.full_name(),
            path: item.path.clone(),
            date_created: item.date_created,
            playback,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Decision {
    pub item_id: String,
    pub kind: String,
    pub name: String,
    pub path: String,
    pub status: String,
    pub expired_kind: String,
    pub matched_rules: Vec<(String, String)>,
    pub playback: Vec<(String, Playback)>,
    pub mark_unplayed: Vec<String>,
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub decisions: Vec<Decision>,
    pub audit: Vec<AuditEntry>,
}

impl Plan {
    pub fn planned(&self) -> Vec<&Decision> {
        self.decisions
            .iter()
            .filter(|d| d.status == "Planned")
            .collect()
    }
}

fn outcome_rank(s: &str) -> u8 {
    match s {
        "Blocked" => 0,
        "Suppressed" => 1,
        "Planned" => 2,
        "Protected" => 3,
        "Rejected" => 4,
        "Skipped" => 5,
        "Matched" => 6,
        _ => 7,
    }
}

fn expired_rank(kind: &str) -> u8 {
    match kind {
        "Played" => 0,
        "NotPlayed" => 1,
        _ => 2,
    }
}

pub fn filter_users(users: &[crate::http::User], ids: &[String], mode: &str) -> Vec<String> {
    let selected: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let acknowledge = mode == "Acknowledge";
    users
        .iter()
        .filter(|u| {
            let listed = selected.contains(u.id.as_str());
            if acknowledge {
                listed
            } else {
                !listed
            }
        })
        .map(|u| u.id.clone())
        .collect()
}

fn media_kind_matches(filters: &crate::config::Filters, kind: &str) -> bool {
    if filters.media_kinds.is_empty() || filters.media_kinds.iter().any(|k| k == "All") {
        return BASE_KINDS.contains(&kind);
    }
    filters.media_kinds.iter().any(|k| k == kind)
}

fn normalize_path(p: &str) -> String {
    p.replace('\\', "/").trim_end_matches('/').to_lowercase()
}

fn location_allowed(filters: &crate::config::Filters, path: &str) -> bool {
    if filters.locations.is_empty() {
        return true;
    }
    if path.is_empty() {
        return filters.locations_mode == "Exclude";
    }
    let p = normalize_path(path);
    let matched = filters.locations.iter().any(|loc| {
        let l = normalize_path(loc);
        !l.is_empty() && (p == l || p.starts_with(&format!("{l}/")))
    });
    if filters.locations_mode == "Include" {
        matched
    } else {
        !matched
    }
}

fn tag_allowed(filters: &crate::config::Filters, catalog: &Catalog, item: &Item) -> bool {
    if !filters.enable_tag_filter {
        return true;
    }
    let tags = catalog.tags_for(item);
    let has = filters.tags.iter().any(|t| tags.iter().any(|x| x == t));
    if filters.tags.is_empty() {
        return filters.tag_filter_mode != "Inclusion";
    }
    if filters.tag_filter_mode == "Inclusion" {
        has
    } else {
        !has
    }
}

fn favorite_of(catalog: &Catalog, item: &Item, user_id: &str) -> bool {
    let mut ids = vec![item.id.clone()];
    if let Some(sid) = &item.season_id {
        ids.push(sid.clone());
    }
    if let Some(series_id) = &item.series_id {
        ids.push(series_id.clone());
    }
    ids.iter().any(|id| {
        catalog
            .items
            .get(id)
            .and_then(|i| i.playback.get(user_id))
            .is_some_and(|p| p.is_favorite)
    })
}

fn favorite_allowed(catalog: &Catalog, rule: &Rule, item: &Item) -> bool {
    let filter = rule.filters.favorite_filter.as_str();
    if filter == "Ignore" {
        return true;
    }
    let users = filter_users(
        &catalog.users,
        &rule.filters.favorite_user_ids,
        &rule.filters.favorite_users_mode,
    );
    let flags: Vec<bool> = users
        .iter()
        .map(|u| favorite_of(catalog, item, u))
        .collect();
    match filter {
        "FavoriteByAnyUser" => flags.iter().any(|b| *b),
        "FavoriteByAllUsers" => !flags.is_empty() && flags.iter().all(|b| *b),
        "NotFavoriteByAnyUser" => !flags.iter().any(|b| *b),
        "NotFavoriteByAllUsers" => !(!flags.is_empty() && flags.iter().all(|b| *b)),
        _ => true,
    }
}

fn audit(
    plan: &mut Plan,
    rule: &Rule,
    candidate: &Candidate,
    stage: &str,
    outcome: &str,
    reason: String,
) {
    plan.audit.push(AuditEntry {
        stage: stage.to_owned(),
        outcome: outcome.to_owned(),
        rule_id: rule.id.clone(),
        rule_name: rule.name.clone(),
        item_id: candidate.item_id.clone(),
        item_name: candidate.name.clone(),
        kind: candidate.kind.clone(),
        reason,
    });
}

fn collect_rule_matches(
    catalog: &Catalog,
    rule: &Rule,
    cfg: &Config,
    plan: &mut Plan,
) -> Vec<Candidate> {
    let trigger = &rule.trigger;
    if trigger.days < 0 {
        audit_rule_skip(plan, rule, "rule trigger days is negative");
        return vec![];
    }
    let users = filter_users(
        &catalog.users,
        &rule.filters.user_ids,
        &rule.filters.users_mode,
    );
    if (trigger.kind == "Played" || trigger.kind == "NotPlayed") && users.is_empty() {
        audit_rule_skip(plan, rule, "rule skipped because no users match");
        return vec![];
    }
    let start_date = if trigger.count_as_not_played_after >= 0 {
        Some(catalog.now - trigger.count_as_not_played_after as i64 * DAY)
    } else {
        None
    };
    let cutoff = catalog.now - trigger.days as i64 * DAY;
    let mut out = Vec::new();
    for kind in BASE_KINDS {
        if !media_kind_matches(&rule.filters, kind) {
            continue;
        }
        for item in catalog.items.values().filter(|i| i.kind == kind) {
            if !favorite_allowed(catalog, rule, item)
                || !location_allowed(&rule.filters, &item.path)
                || !tag_allowed(&rule.filters, catalog, item)
            {
                continue;
            }
            let playback: Vec<(String, Playback)> = users
                .iter()
                .filter_map(|uid| item.playback.get(uid).map(|p| (uid.clone(), p.clone())))
                .collect();
            let candidate = match trigger.kind.as_str() {
                "Played" => {
                    let mut states: Vec<(String, Playback)> = playback
                        .iter()
                        .filter(|(_, p)| {
                            (p.played || p.is_watching)
                                && p.last_played
                                    .is_some_and(|ts| start_date.is_none_or(|s| ts >= s))
                        })
                        .cloned()
                        .collect();
                    states.retain(|(_, p)| {
                        cfg.allow_delete_if_played_before_added
                            || item
                                .date_created
                                .is_none_or(|dc| p.last_played.is_some_and(|lp| lp >= dc))
                    });
                    states.sort_by_key(|a| std::cmp::Reverse(a.1.last_played));
                    if states.is_empty() {
                        continue;
                    }
                    let expired = match trigger.played_keep_kind.as_str() {
                        "AnyUserRolling" => {
                            !states.iter().any(|(_, p)| p.is_watching)
                                && states[0].1.last_played.is_some_and(|ts| ts <= cutoff)
                        }
                        "AllUsers" => {
                            let count = states
                                .iter()
                                .filter(|(_, p)| {
                                    p.played && p.last_played.is_some_and(|ts| ts <= cutoff)
                                })
                                .count();
                            count >= users.len()
                        }
                        _ => states
                            .iter()
                            .any(|(_, p)| p.played && p.last_played.is_some_and(|ts| ts <= cutoff)),
                    };
                    if !expired {
                        continue;
                    }
                    let mut c = Candidate::from_item(item, states);
                    c.name = item.full_name();
                    c
                }
                "NotPlayed" => {
                    let played_before_added = playback.iter().any(|(_, p)| {
                        p.played
                            && p.last_played
                                .is_some_and(|ts| item.date_created.is_some_and(|dc| ts < dc))
                            && p.last_played
                                .is_some_and(|ts| start_date.is_none_or(|s| ts >= s))
                    });
                    if played_before_added && !cfg.allow_delete_if_played_before_added {
                        audit_rule_item_skip(
                            plan,
                            rule,
                            item,
                            "item was played before it was added",
                        );
                        continue;
                    }
                    let has_watch_after_add = playback.iter().any(|(_, p)| {
                        p.is_watching
                            || (p.played
                                && p.last_played.is_some_and(|ts| {
                                    start_date.is_none_or(|s| ts >= s)
                                        && item.date_created.is_none_or(|dc| ts >= dc)
                                }))
                    });
                    if has_watch_after_add {
                        continue;
                    }
                    let count = playback
                        .iter()
                        .filter(|(_, p)| {
                            !p.played
                                || start_date.is_some_and(|s| p.last_played.is_none_or(|ts| ts < s))
                        })
                        .count();
                    if count < users.len() {
                        continue;
                    }
                    if !item.date_created.is_some_and(|dc| dc <= cutoff) {
                        continue;
                    }
                    Candidate::from_item(item, playback)
                }
                "AddedAge" => {
                    if !item.date_created.is_some_and(|dc| dc <= cutoff) {
                        continue;
                    }
                    let context_set: HashSet<&str> = users.iter().map(String::as_str).collect();
                    let states = playback
                        .into_iter()
                        .filter(|(uid, _)| users.is_empty() || context_set.contains(uid.as_str()))
                        .collect::<Vec<_>>();
                    Candidate::from_item(item, states)
                }
                _ => continue,
            };
            out.push(candidate);
        }
    }
    out
}

fn audit_rule_item_skip(plan: &mut Plan, rule: &Rule, item: &Item, reason: &str) {
    plan.audit.push(AuditEntry {
        stage: "RuleEligibility".to_owned(),
        outcome: "Blocked".to_owned(),
        rule_id: rule.id.clone(),
        rule_name: rule.name.clone(),
        item_id: item.id.clone(),
        item_name: item.full_name(),
        kind: item.kind.clone(),
        reason: reason.to_owned(),
    });
}

fn audit_rule_skip(plan: &mut Plan, rule: &Rule, reason: &str) {
    plan.audit.push(AuditEntry {
        stage: "RuleEligibility".to_owned(),
        outcome: "Skipped".to_owned(),
        rule_id: rule.id.clone(),
        rule_name: rule.name.clone(),
        item_id: String::new(),
        item_name: String::new(),
        kind: String::new(),
        reason: reason.to_owned(),
    });
}

fn apply_series_policy(
    catalog: &Catalog,
    rule: &Rule,
    candidates: Vec<Candidate>,
    plan: &mut Plan,
) -> Vec<Candidate> {
    let mut episodes = Vec::new();
    let mut out = Vec::new();
    for c in candidates {
        if c.kind == "Episode" {
            episodes.push(c);
        } else {
            out.push(c);
        }
    }
    if episodes.is_empty() {
        return out;
    }
    let keep = rule.filters.keep_series_kind.as_str();
    let delete_kind = rule.filters.delete_episodes.as_str();
    if keep == "LatestWatched" && delete_kind != "Episode" {
        for c in &episodes {
            audit(plan, rule, c, "SeriesPolicy", "Blocked", "delete blocked because the latest watched exception is only valid for individual episode deletion".to_owned());
        }
        return out;
    }
    if delete_kind == "Episode" {
        if keep == "None" {
            out.extend(episodes);
            return out;
        }
        let mut groups: HashMap<String, Vec<Candidate>> = HashMap::new();
        for c in episodes {
            let key = catalog
                .items
                .get(&c.item_id)
                .and_then(|i| i.series_id.clone())
                .unwrap_or_else(|| c.item_id.clone());
            groups.entry(key).or_default().push(c);
        }
        for (series_id, group) in groups {
            if keep == "LatestWatched" {
                let Some(series) = catalog.items.get(&series_id) else {
                    for c in &group {
                        audit(
                            plan,
                            rule,
                            c,
                            "SeriesPolicy",
                            "Blocked",
                            "delete blocked because the series playback summary is unavailable"
                                .to_owned(),
                        );
                    }
                    continue;
                };
                if series.kind != "Series" {
                    for c in &group {
                        audit(
                            plan,
                            rule,
                            c,
                            "SeriesPolicy",
                            "Blocked",
                            "delete blocked because the series playback summary is unavailable"
                                .to_owned(),
                        );
                    }
                    continue;
                }
                let playback_users: Vec<String> = group
                    .iter()
                    .flat_map(|c| c.playback.iter().map(|(u, _)| u.clone()))
                    .collect();
                let anchors = catalog.latest_watched_episodes(&series_id, &playback_users);
                let latest_ts = catalog
                    .items
                    .get(&series_id)
                    .and_then(|s| catalog.series_cache.get(&s.id))
                    .and_then(|ids| {
                        playback_users
                            .iter()
                            .flat_map(|u| {
                                ids.iter().filter_map(move |id| {
                                    let e = catalog.items.get(id)?;
                                    let p = e.playback.get(u)?;
                                    if p.played {
                                        p.last_played
                                    } else {
                                        None
                                    }
                                })
                            })
                            .max()
                    });
                let mut latest_ids = anchors;
                if let Some(ts) = latest_ts {
                    let mut anchors = Vec::new();
                    for id in catalog
                        .series_cache
                        .get(&series_id)
                        .cloned()
                        .unwrap_or_default()
                    {
                        if let Some(e) = catalog.items.get(&id) {
                            for u in &playback_users {
                                if let Some(p) = e.playback.get(u) {
                                    if p.played && p.last_played == Some(ts) {
                                        anchors.push(e.clone());
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    if !anchors.is_empty()
                        && anchors
                            .iter()
                            .all(|e| e.parent_index.is_some() && e.index.is_some())
                    {
                        let max_season = anchors
                            .iter()
                            .filter_map(|e| e.parent_index)
                            .max()
                            .unwrap_or(0);
                        let max_ep = anchors
                            .iter()
                            .filter(|e| e.parent_index == Some(max_season))
                            .filter_map(|e| e.index)
                            .max()
                            .unwrap_or(0);
                        latest_ids = anchors
                            .iter()
                            .filter(|e| {
                                e.parent_index == Some(max_season) && e.index == Some(max_ep)
                            })
                            .map(|e| e.id.clone())
                            .collect();
                    } else {
                        latest_ids = anchors.iter().map(|e| e.id.clone()).collect();
                    }
                }
                if latest_ids.is_empty() {
                    for c in &group {
                        audit(
                            plan,
                            rule,
                            c,
                            "SeriesPolicy",
                            "Blocked",
                            "none of the included users has playback history".to_owned(),
                        );
                    }
                    continue;
                }
                for c in group {
                    if latest_ids.contains(&c.item_id) {
                        audit(plan, rule, &c, "SeriesPolicy", "Rejected", format!("rejected by series policy because episode '{}' is the latest watched episode", c.item_id));
                    } else {
                        out.push(c);
                    }
                }
                continue;
            }
            let boundary_name = if keep == "First" { "first" } else { "latest" };
            let series_eps = catalog
                .items
                .get(&series_id)
                .map(|s| s.episode_ids.clone())
                .unwrap_or_default();
            let boundary = if keep == "First" {
                series_eps.first().cloned()
            } else {
                series_eps.last().cloned()
            };
            let Some(boundary) = boundary.filter(|_| !series_eps.is_empty()) else {
                for c in &group {
                    audit(plan, rule, c, "SeriesPolicy", "Blocked", format!("delete blocked by series policy because the {boundary_name} episode could not be determined consistently"));
                }
                continue;
            };
            for c in group {
                if c.item_id == boundary {
                    audit(plan, rule, &c, "SeriesPolicy", "Rejected", format!("rejected by series policy because the {boundary_name} episode '{boundary}' is kept"));
                } else {
                    out.push(c);
                }
            }
        }
        return out;
    }
    if delete_kind == "Season" {
        if keep != "None" && keep != "First" && keep != "Last" {
            for c in &episodes {
                audit(
                    plan,
                    rule,
                    c,
                    "SeriesPolicy",
                    "Blocked",
                    "unsupported series keep kind".to_owned(),
                );
            }
            return out;
        }
        let mut groups: HashMap<String, Vec<Candidate>> = HashMap::new();
        for c in episodes {
            let key = catalog
                .items
                .get(&c.item_id)
                .and_then(|i| i.season_id.clone())
                .unwrap_or_default();
            groups.entry(key).or_default().push(c);
        }
        for (season_id, group) in groups {
            let first = group
                .iter()
                .max_by_key(|c| {
                    c.playback
                        .first()
                        .and_then(|(_, p)| p.last_played)
                        .or(c.date_created)
                })
                .cloned();
            let Some(first) = first else { continue };
            if season_id.is_empty() {
                audit(
                    plan,
                    rule,
                    &first,
                    "SeriesPolicy",
                    "Rejected",
                    "rejected by series policy because season id is missing".to_owned(),
                );
                continue;
            }
            let Some(season) = catalog.items.get(&season_id) else {
                audit(
                    plan,
                    rule,
                    &first,
                    "SeriesPolicy",
                    "Rejected",
                    "rejected by series policy because season is missing".to_owned(),
                );
                continue;
            };
            let matched: HashSet<&str> = group.iter().map(|c| c.item_id.as_str()).collect();
            let all = !season.episode_ids.is_empty()
                && season
                    .episode_ids
                    .iter()
                    .all(|id| matched.contains(id.as_str()));
            if !all {
                audit(
                    plan,
                    rule,
                    &first,
                    "SeriesPolicy",
                    "Rejected",
                    "rejected by series policy because not every season episode matched".to_owned(),
                );
                continue;
            }
            if keep != "None" {
                let series_id = first_series(catalog, &first);
                let series = series_id.as_ref().and_then(|id| catalog.items.get(id));
                let boundary = match keep {
                    "First" => series.and_then(|s| s.first_season_id.clone()),
                    _ => series.and_then(|s| s.last_season_id.clone()),
                };
                let Some(boundary) = boundary else {
                    audit(plan, rule, &first, "SeriesPolicy", "Blocked", "delete blocked by series policy because the boundary season could not be determined consistently".to_owned());
                    continue;
                };
                if boundary == season_id {
                    audit(plan, rule, &first, "SeriesPolicy", "Rejected", format!("rejected by series policy because the boundary season '{boundary}' is kept"));
                    continue;
                }
            }
            let candidate = Candidate {
                item_id: season.id.clone(),
                kind: "Season".to_owned(),
                name: season.full_name(),
                path: season.path.clone(),
                date_created: season.date_created,
                playback: first.playback.clone(),
            };
            audit(
                plan,
                rule,
                &candidate,
                "SeriesPolicy",
                "Matched",
                "matched season series policy because every season episode matched".to_owned(),
            );
            out.push(candidate);
        }
        return out;
    }
    if delete_kind == "Series" || delete_kind == "SeriesEnded" {
        let require_ended = delete_kind == "SeriesEnded";
        let mut groups: HashMap<String, Vec<Candidate>> = HashMap::new();
        for c in episodes {
            let key = catalog
                .items
                .get(&c.item_id)
                .and_then(|i| i.series_id.clone())
                .unwrap_or_default();
            groups.entry(key).or_default().push(c);
        }
        for (series_id, group) in groups {
            let first = group
                .iter()
                .max_by_key(|c| {
                    c.playback
                        .first()
                        .and_then(|(_, p)| p.last_played)
                        .or(c.date_created)
                })
                .cloned();
            let Some(first) = first else { continue };
            if series_id.is_empty() {
                audit(
                    plan,
                    rule,
                    &first,
                    "SeriesPolicy",
                    "Rejected",
                    "rejected by series policy because series id is missing".to_owned(),
                );
                continue;
            }
            let Some(series) = catalog.items.get(&series_id) else {
                audit(
                    plan,
                    rule,
                    &first,
                    "SeriesPolicy",
                    "Rejected",
                    "rejected by series policy because series is missing".to_owned(),
                );
                continue;
            };
            let matched: HashSet<&str> = group.iter().map(|c| c.item_id.as_str()).collect();
            let all = !series.episode_ids.is_empty()
                && series
                    .episode_ids
                    .iter()
                    .all(|id| matched.contains(id.as_str()));
            if !all {
                audit(
                    plan,
                    rule,
                    &first,
                    "SeriesPolicy",
                    "Rejected",
                    "rejected by series policy because not every series episode matched".to_owned(),
                );
                continue;
            }
            if require_ended {
                let status = series.status.as_deref().unwrap_or("");
                if !status.is_empty()
                    && !status.eq_ignore_ascii_case("Ended")
                    && !status.eq_ignore_ascii_case("Unknown")
                {
                    audit(
                        plan,
                        rule,
                        &first,
                        "SeriesPolicy",
                        "Rejected",
                        "rejected by series policy because series is continuing".to_owned(),
                    );
                    continue;
                }
            }
            let candidate = Candidate {
                item_id: series.id.clone(),
                kind: "Series".to_owned(),
                name: series.full_name(),
                path: series.path.clone(),
                date_created: series.date_created,
                playback: first.playback.clone(),
            };
            audit(
                plan,
                rule,
                &candidate,
                "SeriesPolicy",
                "Matched",
                "matched series policy because every series episode matched".to_owned(),
            );
            out.push(candidate);
        }
        return out;
    }
    out.extend(episodes);
    out
}

fn first_series(catalog: &Catalog, c: &Candidate) -> Option<String> {
    catalog
        .items
        .get(&c.item_id)
        .and_then(|i| i.series_id.clone())
}

fn protection_hit(catalog: &Catalog, id: &str, protected: &HashSet<String>) -> bool {
    if protected.contains(id) {
        return true;
    }
    catalog
        .items
        .get(id)
        .is_some_and(|item| item.episode_ids.iter().any(|eid| protected.contains(eid)))
}

fn has_planned_ancestor(catalog: &Catalog, id: &str, planned: &HashSet<String>) -> bool {
    let Some(mut current) = catalog.items.get(id) else {
        return false;
    };
    loop {
        let parent = current
            .season_id
            .clone()
            .or_else(|| current.series_id.clone());
        let Some(pid) = parent else {
            return false;
        };
        if planned.contains(&pid) {
            return true;
        }
        let Some(next) = catalog.items.get(&pid) else {
            return false;
        };
        current = next;
    }
}

pub fn build_plan(catalog: &Catalog, cfg: &Config, external_protected: &HashSet<String>) -> Plan {
    let mut plan = Plan {
        decisions: vec![],
        audit: vec![],
    };
    let enabled: Vec<&Rule> = cfg
        .rules
        .iter()
        .filter(|r| r.enabled && !r.id.is_empty())
        .collect();
    let mut watch_protected: HashSet<String> = HashSet::new();
    for item in catalog.items.values() {
        if item.playback.values().any(|p| p.is_watching) {
            watch_protected.insert(item.id.clone());
        }
    }
    let mut rule_protected: HashSet<String> = HashSet::new();
    let mut delete_candidates: Vec<(Rule, Candidate)> = Vec::new();
    for rule in enabled {
        let matches = collect_rule_matches(catalog, rule, cfg, &mut plan);
        let matches = apply_series_policy(catalog, rule, matches, &mut plan);
        if rule.actions.kind == "Protect" {
            for c in matches {
                rule_protected.insert(c.item_id.clone());
                audit(
                    &mut plan,
                    rule,
                    &c,
                    "RuleMatch",
                    "Matched",
                    "protected by rule".to_owned(),
                );
            }
        } else {
            for c in matches {
                audit(
                    &mut plan,
                    rule,
                    &c,
                    "RuleMatch",
                    "Matched",
                    format!("matched rule '{}'", rule.name),
                );
                delete_candidates.push((rule.clone(), c));
            }
        }
    }
    let mut grouped: HashMap<String, Decision> = HashMap::new();
    for (rule, c) in delete_candidates {
        let mark_users: Vec<String> =
            if rule.trigger.kind == "Played" && rule.actions.mark_as_unplayed {
                c.playback
                    .iter()
                    .filter(|(_, p)| p.played)
                    .map(|(u, _)| u.clone())
                    .collect()
            } else {
                vec![]
            };
        let entry = grouped
            .entry(c.item_id.clone())
            .or_insert_with(|| Decision {
                item_id: c.item_id.clone(),
                kind: c.kind.clone(),
                name: c.name.clone(),
                path: c.path.clone(),
                status: "Planned".to_owned(),
                expired_kind: rule.trigger.kind.clone(),
                matched_rules: vec![],
                playback: vec![],
                mark_unplayed: vec![],
                reasons: vec![],
            });
        if expired_rank(&rule.trigger.kind) < expired_rank(&entry.expired_kind) {
            entry.expired_kind = rule.trigger.kind.clone();
        }
        if !entry.matched_rules.iter().any(|(id, _)| *id == rule.id) {
            entry
                .matched_rules
                .push((rule.id.clone(), rule.name.clone()));
        }
        for (uid, p) in c.playback {
            if let Some(existing) = entry.playback.iter_mut().find(|(id, _)| *id == uid) {
                if p.last_played > existing.1.last_played {
                    existing.1 = p;
                }
            } else {
                entry.playback.push((uid, p));
            }
        }
        for u in mark_users {
            if !entry.mark_unplayed.contains(&u) {
                entry.mark_unplayed.push(u);
            }
        }
    }
    let mut decisions: Vec<Decision> = grouped.into_values().collect();
    for d in &mut decisions {
        let effective_watch = protection_hit(catalog, &d.item_id, &watch_protected);
        let effective_external = protection_hit(catalog, &d.item_id, external_protected);
        let effective_rule = protection_hit(catalog, &d.item_id, &rule_protected);
        let suppressed = effective_watch || effective_external || effective_rule;
        if suppressed {
            d.status = "Suppressed".to_owned();
            let reason = if effective_watch {
                "suppressed because the item is being watched"
            } else if effective_external {
                "suppressed because the item is protected by Leaving Soon"
            } else {
                "suppressed because a protection rule matched"
            };
            d.reasons.push(reason.to_owned());
        } else {
            let mut names: Vec<String> = d.matched_rules.iter().map(|(_, n)| n.clone()).collect();
            names.sort();
            d.reasons.push(format!(
                "planned for deletion by rule(s): {}",
                names.join(", ")
            ));
        }
    }
    let mut planned_all: HashSet<String> = decisions
        .iter()
        .filter(|d| d.status == "Planned")
        .map(|d| d.item_id.clone())
        .collect();
    let nested: Vec<String> = decisions
        .iter()
        .filter(|d| {
            d.status == "Planned" && has_planned_ancestor(catalog, &d.item_id, &planned_all)
        })
        .map(|d| d.item_id.clone())
        .collect();
    planned_all.clear();
    for d in &mut decisions {
        if nested.contains(&d.item_id) {
            d.status = "Skipped".to_owned();
            d.reasons
                .push("skipped because a parent item is also planned for deletion".to_owned());
        }
    }
    decisions.sort_by(|a, b| {
        outcome_rank(&a.status)
            .cmp(&outcome_rank(&b.status))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    plan.decisions = decisions;
    for d in &plan.decisions {
        let outcome = if d.status == "Planned" {
            "Planned"
        } else {
            &d.status
        };
        plan.audit.push(AuditEntry {
            stage: "CleanupDecision".to_owned(),
            outcome: outcome.to_owned(),
            rule_id: d
                .matched_rules
                .first()
                .map(|(id, _)| id.clone())
                .unwrap_or_default(),
            rule_name: d
                .matched_rules
                .iter()
                .map(|(_, n)| n.clone())
                .collect::<Vec<_>>()
                .join(", "),
            item_id: d.item_id.clone(),
            item_name: d.name.clone(),
            kind: d.kind.clone(),
            reason: d.reasons.join("; "),
        });
    }
    plan
}

pub fn apply_plan(client: &crate::http::Client, plan: &Plan) -> (usize, usize, Vec<String>) {
    let mut deleted = 0usize;
    let mut errors = Vec::new();
    for decision in plan.planned() {
        for user_id in &decision.mark_unplayed {
            if let Err(e) = client.mark_unplayed(user_id, &decision.item_id) {
                errors.push(format!(
                    "mark unplayed '{}' for {user_id}: {e}",
                    decision.item_id
                ));
            }
        }
        if let Err(e) = client.delete_item(&decision.item_id) {
            errors.push(format!(
                "delete '{}' ({}): {e}",
                decision.name, decision.item_id
            ));
            continue;
        }
        deleted += 1;
    }
    (deleted, errors.len(), errors)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn location_filter_matches_path_segments_only() {
        let filters = crate::config::Filters {
            locations: vec!["/media/movies".to_owned()],
            locations_mode: "Include".to_owned(),
            ..Default::default()
        };
        assert!(location_allowed(&filters, "/media/movies/a.mkv"));
        assert!(location_allowed(&filters, "/media/movies"));
        assert!(!location_allowed(&filters, "/media/movies-old/a.mkv"));
    }

    #[test]
    fn series_protection_covers_episode_protection() {
        let mut catalog = Catalog {
            users: vec![],
            items: HashMap::new(),
            now: 0,
            series_cache: HashMap::new(),
        };
        let episode = crate::http::Item {
            id: "ep".to_owned(),
            kind: "Episode".to_owned(),
            series_id: Some("series".to_owned()),
            ..Default::default()
        };
        let series = crate::http::Item {
            id: "series".to_owned(),
            kind: "Series".to_owned(),
            episode_ids: vec!["ep".to_owned()],
            ..Default::default()
        };
        catalog.items.insert(episode.id.clone(), episode);
        catalog.items.insert(series.id.clone(), series);
        let protected: HashSet<String> = ["ep".to_owned()].into_iter().collect();
        assert!(protection_hit(&catalog, "series", &protected));
        assert!(protection_hit(&catalog, "ep", &protected));
        assert!(!protection_hit(&catalog, "other", &protected));
    }
}
