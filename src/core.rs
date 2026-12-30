use crate::config::{Config, Rule};
use crate::http::{Catalog, Item, Playback};
use crate::time::DAY;
use std::collections::{HashMap, HashSet};

pub const BASE_KINDS: [&str; 5] = ["Movie", "Episode", "Video", "Audio", "AudioBook"];

type TriggerRejections = Vec<(String, usize, Vec<(String, String)>)>;

#[derive(Clone, Debug, Default)]
pub struct Evidence {
    pub date_created: Option<i64>,
    pub expiration_cutoff: Option<i64>,
    pub evaluated_at: Option<i64>,
    pub playback_start: Option<i64>,
    pub playback: Vec<(String, Playback)>,
}

#[derive(Clone, Debug)]
pub struct AuditEntry {
    pub stage: String,
    pub outcome: String,
    pub rule_id: String,
    pub rule_name: String,
    pub action: Option<String>,
    pub item_id: String,
    pub item_name: String,
    pub kind: String,
    pub reason: String,
    pub evidence: Option<Evidence>,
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
    pub date_created: Option<i64>,
    pub status: String,
    pub expired_kind: String,
    pub matched_rules: Vec<(String, String)>,
    pub playback: Vec<(String, Playback)>,
    pub mark_unplayed: Vec<String>,
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct DeletionOperation {
    pub item_id: String,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub decisions: Vec<Decision>,
    pub audit: Vec<AuditEntry>,
    pub deletions: Vec<DeletionOperation>,
    pub now: i64,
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

fn delete_depth(kind: &str) -> usize {
    match kind {
        "Episode" => 0,
        "Season" => 1,
        "Series" => 2,
        _ => 3,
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

fn evidence_for(plan: &Plan, rule: &Rule, candidate: &Candidate) -> Evidence {
    let cutoff = plan
        .now
        .saturating_sub((rule.trigger.days as i64).saturating_mul(DAY));
    let playback_start = (rule.trigger.count_as_not_played_after >= 0).then(|| {
        plan.now
            .saturating_sub((rule.trigger.count_as_not_played_after as i64).saturating_mul(DAY))
    });
    Evidence {
        date_created: candidate.date_created,
        expiration_cutoff: Some(cutoff),
        evaluated_at: Some(plan.now),
        playback_start,
        playback: candidate.playback.clone(),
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
    let evidence = evidence_for(plan, rule, candidate);
    plan.audit.push(AuditEntry {
        stage: stage.to_owned(),
        outcome: outcome.to_owned(),
        rule_id: rule.id.clone(),
        rule_name: rule.name.clone(),
        action: Some(rule.actions.kind.clone()),
        item_id: candidate.item_id.clone(),
        item_name: candidate.name.clone(),
        kind: candidate.kind.clone(),
        reason,
        evidence: Some(evidence),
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
        audit_rule_skip(
            plan,
            rule,
            &format!("rule '{}' skipped because days is negative", rule.name),
        );
        return vec![];
    }
    let users = filter_users(
        &catalog.users,
        &rule.filters.user_ids,
        &rule.filters.users_mode,
    );
    if (trigger.kind == "Played" || trigger.kind == "NotPlayed") && users.is_empty() {
        audit_rule_skip(
            plan,
            rule,
            &format!(
                "rule '{}' skipped because no users matched its user filter",
                rule.name
            ),
        );
        return vec![];
    }
    let start_date = (trigger.count_as_not_played_after >= 0).then(|| {
        catalog
            .now
            .saturating_sub((trigger.count_as_not_played_after as i64).saturating_mul(DAY))
    });
    let cutoff = catalog
        .now
        .saturating_sub((trigger.days as i64).saturating_mul(DAY));
    let mut out = Vec::new();
    let mut trigger_rejections: TriggerRejections = Vec::new();
    for kind in BASE_KINDS {
        if !media_kind_matches(&rule.filters, kind) {
            continue;
        }
        for item in catalog.items.values().filter(|i| i.kind == kind) {
            let playback: Vec<(String, Playback)> = users
                .iter()
                .filter_map(|uid| item.playback.get(uid).map(|p| (uid.clone(), p.clone())))
                .collect();
            let candidate = match trigger.kind.as_str() {
                "Played" => {
                    let mut states = pickup_played_states(
                        &playback,
                        start_date,
                        cfg.allow_delete_if_played_before_added,
                        &item.date_created,
                    );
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
                        let reason = match trigger.played_keep_kind.as_str() {
                            "AnyUserRolling" => format!("did not have a most-recent played status at least {} day(s) old, or had active playback", trigger.days),
                            "AllUsers" => format!("did not have played status at least {} day(s) old for every selected user", trigger.days),
                            _ => format!("did not have played status at least {} day(s) old for any selected user", trigger.days),
                        };
                        record_rule_rejection(
                            &mut trigger_rejections,
                            reason,
                            &item.id,
                            &item.full_name(),
                        );
                        continue;
                    }
                    Candidate::from_item(item, states)
                }
                "NotPlayed" => {
                    let played_before_added = playback.iter().find(|(_, p)| {
                        p.played
                            && p.last_played
                                .is_some_and(|ts| item.date_created.is_some_and(|dc| ts < dc))
                            && p.last_played
                                .is_some_and(|ts| start_date.is_none_or(|s| ts >= s))
                    });
                    if let Some((user_id, state)) = played_before_added {
                        if !cfg.allow_delete_if_played_before_added {
                            audit_single_playback_skip(plan, rule, item, user_id, state, "blocked not-played match because Last Played is before Date Added; this usually happens after a file upgrade or re-import");
                            continue;
                        }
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
                                || (cfg.allow_delete_if_played_before_added
                                    && p.last_played.is_some_and(|ts| {
                                        item.date_created.is_some_and(|dc| ts < dc)
                                            && start_date.is_none_or(|s| ts >= s)
                                    }))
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
            audit(
                plan,
                rule,
                &candidate,
                "Trigger",
                "Matched",
                format!("matched {} rule '{}'", trigger.kind, rule.name),
            );
            if !favorite_allowed(catalog, rule, item) {
                audit(
                    plan,
                    rule,
                    &candidate,
                    "FavoriteFilter",
                    "Rejected",
                    format!(
                        "rejected by favorite filter '{}'",
                        rule.filters.favorite_filter
                    ),
                );
                continue;
            }
            if !location_allowed(&rule.filters, &item.path) {
                audit(
                    plan,
                    rule,
                    &candidate,
                    "LocationFilter",
                    "Rejected",
                    format!(
                        "rejected by location filter '{}'",
                        rule.filters.locations_mode
                    ),
                );
                continue;
            }
            if !tag_allowed(&rule.filters, catalog, item) {
                audit(
                    plan,
                    rule,
                    &candidate,
                    "TagFilter",
                    "Rejected",
                    format!("rejected by tag filter '{}'", rule.filters.tag_filter_mode),
                );
                continue;
            }
            out.push(candidate);
        }
    }
    for (reason, count, samples) in trigger_rejections {
        let item_label = if count == 1 { "item" } else { "items" };
        let examples = samples
            .iter()
            .map(|(name, id)| format!("{name} ({id})"))
            .collect::<Vec<_>>()
            .join(", ");
        plan.audit.push(AuditEntry {
            stage: "Trigger".to_owned(),
            outcome: "Rejected".to_owned(),
            rule_id: rule.id.clone(),
            rule_name: rule.name.clone(),
            action: Some(rule.actions.kind.clone()),
            item_id: String::new(),
            item_name: String::new(),
            kind: String::new(),
            reason: format!("{count} {item_label} {reason}. Examples: {examples}"),
            evidence: None,
        });
    }
    out
}

fn pickup_played_states(
    playback: &[(String, Playback)],
    start_date: Option<i64>,
    allow_played_before_added: bool,
    date_created: &Option<i64>,
) -> Vec<(String, Playback)> {
    playback
        .iter()
        .filter(|(_, state)| {
            (state.played || state.is_watching)
                && state
                    .last_played
                    .is_some_and(|ts| start_date.is_none_or(|s| ts >= s))
                && (allow_played_before_added
                    || !date_created.is_some_and(|dc| state.last_played.is_some_and(|lp| lp < dc)))
        })
        .cloned()
        .collect()
}

fn record_rule_rejection(
    rejections: &mut TriggerRejections,
    reason: String,
    item_id: &str,
    item_name: &str,
) {
    if let Some(entry) = rejections.iter_mut().find(|(r, _, _)| *r == reason) {
        entry.1 += 1;
        if entry.2.len() < 3 {
            entry.2.push((item_name.to_owned(), item_id.to_owned()));
        }
    } else {
        rejections.push((reason, 1, vec![(item_name.to_owned(), item_id.to_owned())]));
    }
}

fn audit_single_playback_skip(
    plan: &mut Plan,
    rule: &Rule,
    item: &Item,
    user_id: &str,
    playback: &Playback,
    reason: &str,
) {
    let cutoff = plan
        .now
        .saturating_sub((rule.trigger.days as i64).saturating_mul(DAY));
    let playback_start = (rule.trigger.count_as_not_played_after >= 0).then(|| {
        plan.now
            .saturating_sub((rule.trigger.count_as_not_played_after as i64).saturating_mul(DAY))
    });
    plan.audit.push(AuditEntry {
        stage: "Trigger".to_owned(),
        outcome: "Skipped".to_owned(),
        rule_id: rule.id.clone(),
        rule_name: rule.name.clone(),
        action: Some(rule.actions.kind.clone()),
        item_id: item.id.clone(),
        item_name: item.full_name(),
        kind: item.kind.clone(),
        reason: reason.to_owned(),
        evidence: Some(Evidence {
            date_created: item.date_created,
            expiration_cutoff: Some(cutoff),
            evaluated_at: Some(plan.now),
            playback_start,
            playback: vec![(user_id.to_owned(), playback.clone())],
        }),
    });
}

fn audit_rule_skip(plan: &mut Plan, rule: &Rule, reason: &str) {
    plan.audit.push(AuditEntry {
        stage: "RuleEligibility".to_owned(),
        outcome: "Skipped".to_owned(),
        rule_id: rule.id.clone(),
        rule_name: rule.name.clone(),
        action: Some(rule.actions.kind.clone()),
        item_id: String::new(),
        item_name: String::new(),
        kind: String::new(),
        reason: reason.to_owned(),
        evidence: None,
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

fn build_protection_audits(
    catalog: &Catalog,
    watch_protected: &HashSet<String>,
    external_protected: &HashSet<String>,
    plan: &mut Plan,
) {
    for item in catalog.items.values() {
        if watch_protected.contains(&item.id) {
            plan.audit.push(AuditEntry {
                stage: "Protection".to_owned(),
                outcome: "Protected".to_owned(),
                rule_id: String::new(),
                rule_name: String::new(),
                action: None,
                item_id: item.id.clone(),
                item_name: item.full_name(),
                kind: item.kind.clone(),
                reason: "protected because the item is currently being watched".to_owned(),
                evidence: None,
            });
        }
        if external_protected.contains(&item.id) {
            plan.audit.push(AuditEntry {
                stage: "ExternalProtection".to_owned(),
                outcome: "Protected".to_owned(),
                rule_id: String::new(),
                rule_name: String::new(),
                action: None,
                item_id: item.id.clone(),
                item_name: item.full_name(),
                kind: item.kind.clone(),
                reason: "protected because the item is protected by Leaving Soon".to_owned(),
                evidence: None,
            });
        }
    }
}

fn decision_evidence(plan: &Plan, rule: &Rule, d: &Decision) -> Evidence {
    let cutoff = plan
        .now
        .saturating_sub((rule.trigger.days as i64).saturating_mul(DAY));
    Evidence {
        date_created: d.date_created,
        expiration_cutoff: Some(cutoff),
        evaluated_at: Some(plan.now),
        playback_start: (rule.trigger.count_as_not_played_after >= 0).then(|| {
            plan.now
                .saturating_sub((rule.trigger.count_as_not_played_after as i64).saturating_mul(DAY))
        }),
        playback: d.playback.clone(),
    }
}

pub fn build_plan(catalog: &Catalog, cfg: &Config, external_protected: &HashSet<String>) -> Plan {
    let mut plan = Plan {
        decisions: vec![],
        audit: vec![],
        deletions: vec![],
        now: catalog.now,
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
    build_protection_audits(catalog, &watch_protected, external_protected, &mut plan);
    let mut rule_protected: HashSet<String> = HashSet::new();
    let mut protected_by: HashMap<String, Vec<(String, String)>> = HashMap::new();
    let mut delete_candidates: Vec<(Rule, Candidate)> = Vec::new();
    for rule in enabled {
        let matches = collect_rule_matches(catalog, rule, cfg, &mut plan);
        let matches = apply_series_policy(catalog, rule, matches, &mut plan);
        if rule.actions.kind == "Protect" {
            for c in matches {
                rule_protected.insert(c.item_id.clone());
                let rules = protected_by.entry(c.item_id.clone()).or_default();
                if !rules.iter().any(|(id, _)| *id == rule.id) {
                    rules.push((rule.id.clone(), rule.name.clone()));
                }
                audit(
                    &mut plan,
                    rule,
                    &c,
                    "Protection",
                    "Protected",
                    format!("protected by rule '{}'", rule.name),
                );
            }
        } else {
            for c in matches {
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
                date_created: c.date_created,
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
    let rule_by_id: HashMap<String, Rule> = cfg
        .rules
        .iter()
        .map(|r| (r.id.to_lowercase(), r.clone()))
        .collect();
    let mut suppression_audits: Vec<AuditEntry> = Vec::new();
    for d in &mut decisions {
        let effective_watch = watch_protected.contains(&d.item_id);
        let effective_external = external_protected.contains(&d.item_id);
        let effective_rule = rule_protected.contains(&d.item_id);
        let suppressed = effective_watch || effective_external || effective_rule;
        if suppressed {
            d.status = "Suppressed".to_owned();
            let mut reasons = Vec::new();
            if effective_watch {
                reasons.push("item is currently being watched".to_owned());
            }
            if effective_external {
                reasons.push("it is protected by Leaving Soon".to_owned());
            }
            if effective_rule {
                if let Some(rules) = protected_by.get(&d.item_id) {
                    for (_, name) in rules {
                        reasons.push(format!("matched protection rule '{name}'"));
                    }
                }
            }
            let reason = format!("delete suppressed because {}", reasons.join("; "));
            d.reasons.push(reason.clone());
            if effective_rule {
                if let Some(rules) = protected_by.get(&d.item_id) {
                    for (rule_id, rule_name) in rules {
                        let rule = rule_by_id.get(&rule_id.to_lowercase());
                        suppression_audits.push(AuditEntry {
                            stage: "Protection".to_owned(),
                            outcome: "Suppressed".to_owned(),
                            rule_id: rule_id.clone(),
                            rule_name: rule_name.clone(),
                            action: Some("Protect".to_owned()),
                            item_id: d.item_id.clone(),
                            item_name: d.name.clone(),
                            kind: d.kind.clone(),
                            reason: reason.clone(),
                            evidence: rule.map(|r| decision_evidence(&plan, r, d)),
                        });
                    }
                }
            } else {
                for (rule_id, rule_name) in &d.matched_rules {
                    let rule = rule_by_id.get(&rule_id.to_lowercase());
                    suppression_audits.push(AuditEntry {
                        stage: "Protection".to_owned(),
                        outcome: "Suppressed".to_owned(),
                        rule_id: rule_id.clone(),
                        rule_name: rule_name.clone(),
                        action: Some(
                            rule.map(|r| r.actions.kind.clone())
                                .unwrap_or_else(|| "Delete".to_owned()),
                        ),
                        item_id: d.item_id.clone(),
                        item_name: d.name.clone(),
                        kind: d.kind.clone(),
                        reason: reason.clone(),
                        evidence: rule.map(|r| decision_evidence(&plan, r, d)),
                    });
                }
            }
        } else {
            let mut names: Vec<String> = d.matched_rules.iter().map(|(_, n)| n.clone()).collect();
            names.sort();
            d.reasons.push(format!(
                "planned for deletion by rule(s): {}",
                names.join(", ")
            ));
        }
    }
    plan.audit.extend(suppression_audits);
    decisions.sort_by(|a, b| {
        outcome_rank(&a.status)
            .cmp(&outcome_rank(&b.status))
            .then_with(|| delete_depth(&a.kind).cmp(&delete_depth(&b.kind)))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    let protected_ids: HashSet<String> = watch_protected
        .iter()
        .chain(external_protected.iter())
        .chain(rule_protected.iter())
        .cloned()
        .collect();
    let mut cascade_state = CascadeState::create(catalog);
    let mut deleted: HashSet<String> = HashSet::new();
    let mut deletions = Vec::new();
    for decision in &mut decisions {
        if decision.status != "Planned" {
            continue;
        }
        let item = catalog
            .items
            .get(&decision.item_id)
            .cloned()
            .unwrap_or_else(|| Item {
                id: decision.item_id.clone(),
                kind: decision.kind.clone(),
                name: decision.name.clone(),
                path: decision.path.clone(),
                date_created: decision.date_created,
                ..Default::default()
            });
        let planned = cascade_item(
            catalog,
            &item,
            &protected_ids,
            &mut deleted,
            &mut plan.audit,
            &mut cascade_state,
            &mut deletions,
        );
        if !planned {
            decision.status = "Suppressed".to_owned();
            decision
                .reasons
                .push("deletion blocked by deletion cascade".to_owned());
        }
    }
    plan.decisions = decisions;
    plan.deletions = deletions;
    plan
}

struct CascadeState {
    remaining_episodes: HashMap<String, usize>,
    parents_with_episodes: HashSet<String>,
    parents_by_episode: HashMap<String, Vec<String>>,
}

impl CascadeState {
    fn create(catalog: &Catalog) -> Self {
        let mut state = Self {
            remaining_episodes: HashMap::new(),
            parents_with_episodes: HashSet::new(),
            parents_by_episode: HashMap::new(),
        };
        for item in catalog.items.values() {
            if item.kind != "Season" && item.kind != "Series" {
                continue;
            }
            let unique: HashSet<String> = episode_ids_for_parent(catalog, item)
                .into_iter()
                .map(|episode_id| episode_id.to_lowercase())
                .collect();
            if unique.is_empty() {
                continue;
            }
            let id = item.id.to_lowercase();
            state.parents_with_episodes.insert(id.clone());
            state.remaining_episodes.insert(id.clone(), unique.len());
            for episode_id in unique {
                state
                    .parents_by_episode
                    .entry(episode_id)
                    .or_default()
                    .push(id.clone());
            }
        }
        state
    }

    fn has_episodes(&self, parent_id: &str) -> bool {
        self.parents_with_episodes
            .contains(&parent_id.to_lowercase())
    }

    fn remaining_episodes(&self, parent_id: &str) -> usize {
        self.remaining_episodes
            .get(&parent_id.to_lowercase())
            .copied()
            .unwrap_or(0)
    }

    fn mark_episode_deleted(&mut self, episode_id: &str) {
        let Some(parents) = self.parents_by_episode.get(&episode_id.to_lowercase()) else {
            return;
        };
        for parent in parents {
            if let Some(remaining) = self.remaining_episodes.get_mut(parent) {
                *remaining = remaining.saturating_sub(1);
            }
        }
    }
}

fn push_cascade_blocked(audit: &mut Vec<AuditEntry>, item: &Item, reason: String) {
    audit.push(AuditEntry {
        stage: "DeletionCascade".to_owned(),
        outcome: "Blocked".to_owned(),
        rule_id: String::new(),
        rule_name: String::new(),
        action: Some("Delete".to_owned()),
        item_id: item.id.clone(),
        item_name: item.full_name(),
        kind: item.kind.clone(),
        reason,
        evidence: None,
    });
}

fn add_cascade_deletion(
    item: &Item,
    protected_ids: &HashSet<String>,
    deleted: &mut HashSet<String>,
    audit: &mut Vec<AuditEntry>,
    cascade_state: &mut CascadeState,
    operations: &mut Vec<DeletionOperation>,
) -> bool {
    if protected_ids.contains(&item.id) {
        push_cascade_blocked(
            audit,
            item,
            "delete blocked because item is protected".to_owned(),
        );
        return false;
    }
    if deleted.insert(item.id.to_lowercase()) {
        if item.kind == "Episode" {
            cascade_state.mark_episode_deleted(&item.id);
        }
        audit.push(AuditEntry {
            stage: "DeletionCascade".to_owned(),
            outcome: "Planned".to_owned(),
            rule_id: String::new(),
            rule_name: String::new(),
            action: Some("Delete".to_owned()),
            item_id: item.id.clone(),
            item_name: item.full_name(),
            kind: item.kind.clone(),
            reason: format!("planned deletion for {} '{}'", item.kind, item.full_name()),
            evidence: None,
        });
        operations.push(DeletionOperation {
            item_id: item.id.clone(),
            name: item.full_name(),
        });
    }
    true
}

fn episode_ids_for_parent(catalog: &Catalog, item: &Item) -> Vec<String> {
    let mut ids: Vec<String> = item.episode_ids.clone();
    match item.kind.as_str() {
        "Season" => {
            for child in catalog.items.values() {
                if child.kind == "Episode"
                    && child.season_id.as_deref() == Some(item.id.as_str())
                    && !ids.contains(&child.id)
                {
                    ids.push(child.id.clone());
                }
            }
        }
        "Series" => {
            let mut season_ids: HashSet<&str> = HashSet::new();
            for child in catalog.items.values() {
                if child.kind == "Season" && child.series_id.as_deref() == Some(item.id.as_str()) {
                    season_ids.insert(child.id.as_str());
                    for episode_id in &child.episode_ids {
                        if !ids.contains(episode_id) {
                            ids.push(episode_id.clone());
                        }
                    }
                }
            }
            for child in catalog.items.values() {
                if child.kind == "Episode"
                    && (child.series_id.as_deref() == Some(item.id.as_str())
                        || child
                            .season_id
                            .as_deref()
                            .is_some_and(|season_id| season_ids.contains(season_id)))
                    && !ids.contains(&child.id)
                {
                    ids.push(child.id.clone());
                }
            }
        }
        _ => {}
    }
    ids
}

fn descendant_ids(catalog: &Catalog, item: &Item) -> Vec<String> {
    if item.kind == "Series" {
        let mut ids: Vec<String> = Vec::new();
        for child in catalog.items.values() {
            if child.kind == "Season" && child.series_id.as_deref() == Some(item.id.as_str()) {
                ids.push(child.id.clone());
            }
        }
        ids.extend(episode_ids_for_parent(catalog, item));
        return ids;
    }
    if item.kind == "Season" {
        return episode_ids_for_parent(catalog, item);
    }
    vec![]
}

fn protected_descendant(
    catalog: &Catalog,
    item: &Item,
    protected_ids: &HashSet<String>,
) -> Option<String> {
    descendant_ids(catalog, item)
        .into_iter()
        .find(|id| protected_ids.contains(id))
        .map(|id| {
            catalog
                .items
                .get(&id)
                .map(|child| child.name.clone())
                .unwrap_or(id)
        })
}

fn cascade_item(
    catalog: &Catalog,
    item: &Item,
    protected_ids: &HashSet<String>,
    deleted: &mut HashSet<String>,
    audit: &mut Vec<AuditEntry>,
    cascade_state: &mut CascadeState,
    operations: &mut Vec<DeletionOperation>,
) -> bool {
    let catalog_item = catalog.items.get(&item.id);
    if item.kind == "Series" {
        let series_item = catalog_item.unwrap_or(item);
        if let Some(child) = protected_descendant(catalog, series_item, protected_ids) {
            push_cascade_blocked(
                audit,
                item,
                format!("delete blocked because series contains protected item '{child}'"),
            );
            return false;
        }
    }
    if item.kind == "Season" {
        let season_item = catalog_item.unwrap_or(item);
        if let Some(child) = protected_descendant(catalog, season_item, protected_ids) {
            push_cascade_blocked(
                audit,
                item,
                format!("delete blocked because season contains protected item '{child}'"),
            );
            return false;
        }
        for episode_id in episode_ids_for_parent(catalog, season_item) {
            if let Some(episode) = catalog.items.get(&episode_id) {
                add_cascade_deletion(
                    episode,
                    protected_ids,
                    deleted,
                    audit,
                    cascade_state,
                    operations,
                );
            }
        }
    }
    let own_planned = add_cascade_deletion(
        item,
        protected_ids,
        deleted,
        audit,
        cascade_state,
        operations,
    );
    if !own_planned {
        return false;
    }
    if item.kind == "Episode" {
        let season_id = catalog_item
            .and_then(|ci| ci.season_id.clone())
            .or_else(|| item.season_id.clone());
        if let Some(season_id) = season_id {
            if let Some(season) = catalog.items.get(&season_id) {
                if cascade_state.has_episodes(&season.id)
                    && cascade_state.remaining_episodes(&season.id) == 0
                {
                    if let Some(child) = protected_descendant(catalog, season, protected_ids) {
                        push_cascade_blocked(
                            audit,
                            season,
                            format!(
                                "delete blocked because season contains protected item '{child}'"
                            ),
                        );
                    } else {
                        add_cascade_deletion(
                            season,
                            protected_ids,
                            deleted,
                            audit,
                            cascade_state,
                            operations,
                        );
                    }
                }
            }
        }
    }
    let series_id = if item.kind == "Series" {
        Some(item.id.clone())
    } else {
        catalog_item
            .and_then(|ci| ci.series_id.clone())
            .or_else(|| item.series_id.clone())
    };
    if let Some(series_id) = series_id {
        if let Some(series) = catalog.items.get(&series_id) {
            if cascade_state.has_episodes(&series.id)
                && cascade_state.remaining_episodes(&series.id) == 0
            {
                // shortcut: the host exposes no filesystem, so the upstream extra-file probe cannot run here
                if let Some(child) = protected_descendant(catalog, series, protected_ids) {
                    push_cascade_blocked(
                        audit,
                        series,
                        format!("delete blocked because series contains protected item '{child}'"),
                    );
                } else {
                    add_cascade_deletion(
                        series,
                        protected_ids,
                        deleted,
                        audit,
                        cascade_state,
                        operations,
                    );
                }
            }
        }
    }
    true
}

pub fn apply_plan(client: &crate::http::Client, plan: &Plan) -> (usize, usize, Vec<String>) {
    let mut deleted = 0usize;
    let mut errors = Vec::new();
    for decision in plan.planned() {
        if !plan
            .deletions
            .iter()
            .any(|operation| operation.item_id.eq_ignore_ascii_case(&decision.item_id))
        {
            continue;
        }
        for user_id in &decision.mark_unplayed {
            if let Err(e) = client.mark_unplayed(user_id, &decision.item_id) {
                errors.push(format!(
                    "mark unplayed '{}' for {user_id}: {e}",
                    decision.item_id
                ));
            }
        }
    }
    for operation in &plan.deletions {
        if let Err(e) = client.delete_item(&operation.item_id) {
            errors.push(format!(
                "delete '{}' ({}): {e}",
                operation.name, operation.item_id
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
}

#[cfg(test)]
mod cascade_tests {
    use super::*;

    fn cascade_catalog(episodes: &[(&str, Option<&str>)]) -> Catalog {
        let mut items = HashMap::new();
        let episode_ids: Vec<String> = episodes.iter().map(|(id, _)| (*id).to_owned()).collect();
        for (id, _) in episodes {
            items.insert(
                (*id).to_owned(),
                Item {
                    id: (*id).to_owned(),
                    kind: "Episode".to_owned(),
                    name: (*id).to_owned(),
                    series_id: Some("series".to_owned()),
                    season_id: Some("season".to_owned()),
                    series_name: "Series".to_owned(),
                    ..Default::default()
                },
            );
        }
        items.insert(
            "season".to_owned(),
            Item {
                id: "season".to_owned(),
                kind: "Season".to_owned(),
                name: "Season 1".to_owned(),
                series_id: Some("series".to_owned()),
                series_name: "Series".to_owned(),
                episode_ids: episode_ids.clone(),
                ..Default::default()
            },
        );
        items.insert(
            "series".to_owned(),
            Item {
                id: "series".to_owned(),
                kind: "Series".to_owned(),
                name: "Series".to_owned(),
                episode_ids,
                ..Default::default()
            },
        );
        Catalog {
            users: vec![],
            items,
            now: 0,
            series_cache: HashMap::new(),
        }
    }

    #[test]
    fn deleting_every_episode_cascades_to_season_and_series() {
        let catalog = cascade_catalog(&[("e1", None), ("e2", None)]);
        let protected = HashSet::new();
        let mut deleted = HashSet::new();
        let mut audit = Vec::new();
        let mut state = CascadeState::create(&catalog);
        let mut operations = Vec::new();
        for id in ["e1", "e2"] {
            cascade_item(
                &catalog,
                &catalog.items[id],
                &protected,
                &mut deleted,
                &mut audit,
                &mut state,
                &mut operations,
            );
        }
        let ids: Vec<&str> = operations.iter().map(|o| o.item_id.as_str()).collect();
        assert_eq!(ids, vec!["e1", "e2", "season", "series"]);
        let planned: Vec<&AuditEntry> = audit
            .iter()
            .filter(|e| e.stage == "DeletionCascade" && e.outcome == "Planned")
            .collect();
        assert_eq!(planned.len(), 4);
        assert!(audit.iter().all(|e| e.outcome == "Planned"));
    }

    #[test]
    fn protected_child_blocks_parent_cascade() {
        let catalog = cascade_catalog(&[("e1", None), ("e2", None)]);
        let protected: HashSet<String> = ["e2".to_owned()].into_iter().collect();
        let mut deleted = HashSet::new();
        let mut audit = Vec::new();
        let mut state = CascadeState::create(&catalog);
        let mut operations = Vec::new();
        for id in ["e1", "e2"] {
            cascade_item(
                &catalog,
                &catalog.items[id],
                &protected,
                &mut deleted,
                &mut audit,
                &mut state,
                &mut operations,
            );
        }
        let ids: Vec<&str> = operations.iter().map(|o| o.item_id.as_str()).collect();
        assert_eq!(ids, vec!["e1"]);
        assert!(audit
            .iter()
            .any(|e| e.outcome == "Blocked" && e.item_id == "e2"));
        assert!(!operations
            .iter()
            .any(|o| o.item_id == "season" || o.item_id == "series"));
    }

    #[test]
    fn season_decision_expands_episodes_before_season() {
        let catalog = cascade_catalog(&[("e1", None), ("e2", None)]);
        let protected = HashSet::new();
        let mut deleted = HashSet::new();
        let mut audit = Vec::new();
        let mut state = CascadeState::create(&catalog);
        let mut operations = Vec::new();
        cascade_item(
            &catalog,
            &catalog.items["season"],
            &protected,
            &mut deleted,
            &mut audit,
            &mut state,
            &mut operations,
        );
        let ids: Vec<&str> = operations.iter().map(|o| o.item_id.as_str()).collect();
        assert_eq!(ids, vec!["e1", "e2", "season", "series"]);
    }

    #[test]
    fn planned_cascade_is_blocked_when_descendant_is_protected() {
        let catalog = cascade_catalog(&[("e1", None), ("e2", None)]);
        let protected: HashSet<String> = ["e2".to_owned()].into_iter().collect();
        let mut deleted = HashSet::new();
        let mut audit = Vec::new();
        let mut state = CascadeState::create(&catalog);
        let mut operations = Vec::new();
        let planned = cascade_item(
            &catalog,
            &catalog.items["season"],
            &protected,
            &mut deleted,
            &mut audit,
            &mut state,
            &mut operations,
        );
        assert!(!planned);
        assert!(operations.is_empty());
        assert!(audit
            .iter()
            .any(|e| e.outcome == "Blocked" && e.item_id == "season"));
    }

    #[test]
    fn protection_check_uses_catalog_links_when_episode_ids_are_missing() {
        let mut catalog = cascade_catalog(&[("e1", None), ("e2", None)]);
        catalog.items.get_mut("season").unwrap().episode_ids.clear();
        catalog.items.get_mut("series").unwrap().episode_ids.clear();
        let protected: HashSet<String> = ["e2".to_owned()].into_iter().collect();
        let mut deleted = HashSet::new();
        let mut audit = Vec::new();
        let mut state = CascadeState::create(&catalog);
        let mut operations = Vec::new();
        let planned = cascade_item(
            &catalog,
            &catalog.items["season"],
            &protected,
            &mut deleted,
            &mut audit,
            &mut state,
            &mut operations,
        );
        assert!(!planned);
        assert!(operations.is_empty());
        assert_eq!(state.remaining_episodes("season"), 2);
    }

    #[test]
    fn existing_plan_does_not_duplicate_cascade_operations() {
        let catalog = cascade_catalog(&[("e1", None), ("e2", None)]);
        let protected = HashSet::new();
        let mut deleted = HashSet::new();
        let mut audit = Vec::new();
        let mut state = CascadeState::create(&catalog);
        let mut operations = Vec::new();
        cascade_item(
            &catalog,
            &catalog.items["season"],
            &protected,
            &mut deleted,
            &mut audit,
            &mut state,
            &mut operations,
        );
        cascade_item(
            &catalog,
            &catalog.items["e1"],
            &protected,
            &mut deleted,
            &mut audit,
            &mut state,
            &mut operations,
        );
        assert_eq!(operations.len(), 4);
    }
}
