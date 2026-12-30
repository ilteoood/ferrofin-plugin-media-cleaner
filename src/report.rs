use crate::config::{Config, Rule};
use crate::core::{AuditEntry, Evidence, Plan};
use crate::http::{Playback, User};
use crate::time::{format_rfc3339, DAY};
use std::collections::{HashMap, HashSet};

const MAX_DETAILED_REPORT_ITEM_GROUPS: usize = 500;
const FULL_REPORT_ITEM_GROUP_THRESHOLD: usize = 100;
const MAX_ITEM_PAGE_SIZE: usize = 1000;

#[derive(Clone, Debug)]
pub struct RuleDecisionGroup {
    pub rule_id: String,
    pub rule_name: String,
    pub action: String,
    pub matched: bool,
    pub rule: Option<Rule>,
    pub entries: Vec<AuditEntry>,
}

#[derive(Clone, Debug)]
pub struct ItemDecisionGroup {
    pub item_id: String,
    pub item_name: String,
    pub item_kind: String,
    pub final_outcome: String,
    pub rule_groups: Vec<RuleDecisionGroup>,
    pub entries: Vec<AuditEntry>,
}

fn html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn md(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_markdown_fence(value: &str) -> String {
    value.replace("```", "`\u{200b}``")
}

fn outcome_rank(kind: &str) -> u8 {
    match kind {
        "Movie" => 0,
        "Series" => 1,
        "Season" => 2,
        "Episode" => 3,
        "Video" => 4,
        "Audio" => 5,
        "AudioBook" => 6,
        _ => 7,
    }
}

fn user_ids_equal(left: &str, right: &str) -> bool {
    left.trim().eq_ignore_ascii_case(right.trim())
}

pub struct ReportUsers {
    names: HashMap<String, String>,
    aliases: HashMap<String, String>,
}

impl ReportUsers {
    pub fn from_users(users: &[User]) -> Self {
        let mut names = HashMap::new();
        for user in users {
            let key = user.id.trim().to_lowercase();
            names.entry(key).or_insert_with(|| user.name.clone());
        }
        let mut sorted: Vec<&User> = users.iter().collect();
        sorted.sort_by_key(|a| a.id.to_lowercase());
        let mut aliases = HashMap::new();
        let mut seen = HashSet::new();
        let mut index = 0usize;
        for user in sorted {
            let key = user.id.trim().to_lowercase();
            if seen.insert(key.clone()) {
                index += 1;
                aliases.insert(key, format!("User {index}"));
            }
        }
        Self { names, aliases }
    }

    fn resolve_name(&self, user_id: &str) -> Option<String> {
        let key = user_id.trim().to_lowercase();
        self.names.get(&key).cloned()
    }

    fn resolve_user(&self, user_id: &str) -> String {
        self.resolve_name(user_id)
            .unwrap_or_else(|| format!("unknown or deleted user ({})", user_id.trim()))
    }

    fn alias(&self, user_id: &str) -> String {
        self.aliases
            .get(&user_id.trim().to_lowercase())
            .cloned()
            .unwrap_or_else(|| "User".to_owned())
    }
}

fn affected_outcome(entries: &[AuditEntry]) -> String {
    if entries.iter().any(|e| e.outcome == "Blocked") {
        "Blocked".to_owned()
    } else if entries.iter().any(|e| e.outcome == "Suppressed") {
        "Suppressed".to_owned()
    } else if entries.iter().any(|e| e.outcome == "Planned") {
        "Planned".to_owned()
    } else {
        "NoAction".to_owned()
    }
}

pub fn build_item_groups(plan: &Plan, cfg: &Config) -> Vec<ItemDecisionGroup> {
    let rules_by_id: HashMap<String, Rule> = cfg
        .rules
        .iter()
        .map(|r| (r.id.to_lowercase(), r.clone()))
        .collect();
    let mut order: Vec<String> = Vec::new();
    let mut grouped: HashMap<String, Vec<AuditEntry>> = HashMap::new();
    for entry in &plan.audit {
        if entry.item_id.is_empty() {
            continue;
        }
        let key = entry.item_id.to_lowercase();
        if !grouped.contains_key(&key) {
            order.push(key.clone());
        }
        grouped.entry(key).or_default().push(entry.clone());
    }
    let mut groups = Vec::new();
    for key in order {
        let Some(entries) = grouped.remove(&key) else {
            continue;
        };
        let first = &entries[0];
        let mut rule_order: Vec<String> = Vec::new();
        let mut rule_entries: HashMap<String, Vec<AuditEntry>> = HashMap::new();
        for entry in &entries {
            if entry.rule_id.trim().is_empty() && entry.rule_name.trim().is_empty() {
                continue;
            }
            let rkey = if !entry.rule_id.trim().is_empty() {
                entry.rule_id.trim().to_lowercase()
            } else {
                entry.rule_name.trim().to_lowercase()
            };
            if !rule_entries.contains_key(&rkey) {
                rule_order.push(rkey.clone());
            }
            rule_entries.entry(rkey).or_default().push(entry.clone());
        }
        let mut rule_groups = Vec::new();
        for rkey in rule_order {
            let Some(entries) = rule_entries.remove(&rkey) else {
                continue;
            };
            let first_entry = &entries[0];
            let rule = rules_by_id
                .get(&first_entry.rule_id.trim().to_lowercase())
                .cloned();
            let action = rule
                .as_ref()
                .map(|r| r.actions.kind.clone())
                .or_else(|| first_entry.action.clone())
                .unwrap_or_default();
            let matched = entries.iter().any(|e| {
                matches!(
                    e.outcome.as_str(),
                    "Matched" | "Protected" | "Suppressed" | "Planned"
                )
            }) && !entries
                .iter()
                .any(|e| matches!(e.outcome.as_str(), "Rejected" | "Skipped" | "Blocked"));
            let rule_id = first_entry.rule_id.clone();
            let rule_name = rule
                .as_ref()
                .map(|r| r.name.clone())
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| first_entry.rule_name.clone());
            rule_groups.push(RuleDecisionGroup {
                rule_id,
                rule_name,
                action,
                matched,
                rule,
                entries,
            });
        }
        rule_groups.sort_by(|a, b| {
            a.action
                .cmp(&b.action)
                .then_with(|| a.rule_name.cmp(&b.rule_name))
        });
        groups.push(ItemDecisionGroup {
            item_id: first.item_id.clone(),
            item_name: first.item_name.clone(),
            item_kind: first.kind.clone(),
            final_outcome: affected_outcome(&entries),
            rule_groups,
            entries,
        });
    }
    groups.sort_by(|a, b| {
        outcome_rank(&a.item_kind)
            .cmp(&outcome_rank(&b.item_kind))
            .then_with(|| a.item_name.cmp(&b.item_name))
    });
    groups
}

pub fn filter_groups(groups: &[ItemDecisionGroup], search: &str) -> Vec<ItemDecisionGroup> {
    let value = search.trim().to_lowercase();
    if value.is_empty() {
        return groups.to_vec();
    }
    groups
        .iter()
        .filter(|g| {
            g.item_name.to_lowercase().contains(&value)
                || g.item_id.to_lowercase().contains(&value)
                || g.item_kind.to_lowercase().contains(&value)
        })
        .cloned()
        .collect()
}

pub fn label(outcome: &str) -> &'static str {
    match outcome {
        "Planned" => "Planned",
        "Suppressed" => "Suppressed",
        "Blocked" => "Blocked",
        _ => "No action",
    }
}

fn outcome_class(outcome: &str) -> &'static str {
    match outcome {
        "Planned" => "planned",
        "Suppressed" => "suppressed",
        "Blocked" => "blocked",
        _ => "noaction",
    }
}

fn result_badge(builder: &mut String, outcome: &str) {
    builder.push_str("<span class=\"mediaCleanerDecisionBadge mediaCleanerResultBadge-");
    builder.push_str(outcome_class(outcome));
    builder.push_str("\">");
    builder.push_str(&html(label(outcome)));
    builder.push_str("</span>");
}

fn outcome_badge(builder: &mut String, outcome: &str) {
    builder.push_str("<span class=\"mediaCleanerDecisionBadge mediaCleanerDecisionBadge-");
    builder.push_str(outcome_class(outcome));
    builder.push_str("\">");
    builder.push_str(&html(outcome));
    builder.push_str("</span>");
}

fn action_label(action: &str) -> &'static str {
    match action {
        "Delete" => "Cleanup rule",
        "Protect" => "Protection rule",
        _ => "Rule",
    }
}

fn result_description(group: &ItemDecisionGroup) -> &'static str {
    match group.final_outcome.as_str() {
        "Planned" => "Deletion is part of the dry-run plan.",
        "Suppressed" => "A cleanup rule matched, but deletion was suppressed by a protection rule.",
        "Blocked" => "Deletion was stopped by a safety policy.",
        _ if group
            .rule_groups
            .iter()
            .any(|r| r.action == "Protect" && r.matched) =>
        {
            "No cleanup rule matched. A protection rule matched and would suppress a future cleanup match."
        }
        _ => "No cleanup rule matched. No deletion is proposed.",
    }
}

fn last_stage_summary(group: &ItemDecisionGroup) -> String {
    match group.entries.last() {
        Some(entry) => format!("{} -> {}: {}", entry.stage, entry.outcome, entry.reason),
        None => String::new(),
    }
}

fn format_u(epoch: i64) -> String {
    let iso = format_rfc3339(epoch);
    iso.replacen('T', " ", 1)
}

fn append_time_html(builder: &mut String, epoch: i64) {
    builder.push_str("<time data-media-cleaner-utc=\"");
    builder.push_str(&html(&format_rfc3339(epoch)));
    builder.push_str("\">");
    builder.push_str(&html(&format_u(epoch)));
    builder.push_str("</time>");
}

fn append_date_html(builder: &mut String, label: &str, epoch: i64) {
    builder.push_str("<li>");
    builder.push_str(&html(label));
    builder.push_str(": ");
    append_time_html(builder, epoch);
    builder.push_str("</li>\n");
}

fn format_threshold_distance(distance_seconds: i64) -> String {
    let absolute = distance_seconds.abs();
    let text = if absolute >= DAY {
        format!("{:.1} day(s)", absolute as f64 / DAY as f64)
    } else if absolute >= 3600 {
        format!("{:.1} hour(s)", absolute as f64 / 3600.0)
    } else {
        format!("{:.0} minute(s)", absolute as f64 / 60.0)
    };
    if distance_seconds >= 0 {
        format!("{text} past")
    } else {
        format!("{text} remaining")
    }
}

fn evaluated_at(evidence: &Evidence, rule: &Rule) -> Option<i64> {
    evidence.evaluated_at.or_else(|| {
        evidence
            .expiration_cutoff
            .map(|c| c + rule.trigger.days as i64 * DAY)
    })
}

fn threshold_distance(evidence: &Evidence, rule: &Rule, threshold: i64) -> String {
    let evaluated = evaluated_at(evidence, rule).unwrap_or(threshold);
    format_threshold_distance(evaluated - threshold)
}

fn describe_trigger(rule: &Rule, users: &ReportUsers) -> String {
    let trigger = &rule.trigger;
    let connector = if trigger.kind == "NotPlayed" || trigger.played_keep_kind == "AllUsers" {
        " AND "
    } else {
        " OR "
    };
    let scope = resolve_scope(
        &rule.filters.user_ids,
        &rule.filters.users_mode,
        users,
        connector,
    );
    match trigger.kind.as_str() {
        "Played" if trigger.played_keep_kind == "AnyUserRolling" => format!(
            "most recent playback by {scope} is at least {} day(s) old",
            trigger.days
        ),
        "Played" if trigger.played_keep_kind == "AllUsers" => format!(
            "played by every user in {scope} at least {} day(s) ago",
            trigger.days
        ),
        "Played" => format!(
            "played by at least one user in {scope} at least {} day(s) ago",
            trigger.days
        ),
        "NotPlayed" => format!(
            "added at least {} day(s) ago and not played by any user in {scope}",
            trigger.days
        ),
        _ => format!(
            "added at least {} day(s) ago regardless of playback",
            trigger.days
        ),
    }
}

fn describe_filters(rule: &Rule, users: &ReportUsers) -> Vec<String> {
    let filters = &rule.filters;
    let mut out = Vec::new();
    if filters.favorite_filter != "Ignore" {
        let connector = if filters.favorite_filter == "FavoriteByAllUsers"
            || filters.favorite_filter == "NotFavoriteByAnyUser"
        {
            " AND "
        } else {
            " OR "
        };
        let scope = resolve_scope(
            &filters.favorite_user_ids,
            &filters.favorite_users_mode,
            users,
            connector,
        );
        out.push(format!(
            "favorite condition {} for {scope}; episodes inherit favorite from season or series, seasons from series",
            filters.favorite_filter
        ));
    }
    if !filters.locations.is_empty() {
        out.push(format!(
            "locations {}: {}",
            filters.locations_mode,
            filters.locations.join(", ")
        ));
    }
    if filters.enable_tag_filter {
        let tags = if filters.tags.is_empty() {
            "(none)".to_owned()
        } else {
            filters.tags.join(", ")
        };
        out.push(format!("tags {}: {tags}", filters.tag_filter_mode));
    }
    out
}

fn resolve_scope(ids: &[String], mode: &str, users: &ReportUsers, connector: &str) -> String {
    if ids.is_empty() {
        return if mode == "Acknowledge" {
            "no selected users".to_owned()
        } else {
            "all users".to_owned()
        };
    }
    let names: Vec<String> = ids.iter().map(|id| users.resolve_user(id)).collect();
    let joined = names.join(if mode == "Acknowledge" {
        connector
    } else {
        ", "
    });
    if mode == "Acknowledge" {
        joined
    } else {
        format!("all users except {joined}")
    }
}

fn is_user_in_scope(user_id: &str, selected_ids: &[String], mode: &str) -> bool {
    let selected = selected_ids
        .iter()
        .any(|candidate| user_ids_equal(user_id, candidate));
    if mode == "Acknowledge" {
        selected
    } else {
        !selected
    }
}

fn is_favorite_filter_user(rule: Option<&Rule>, user_id: &str) -> bool {
    rule.is_some_and(|r| {
        r.filters.favorite_filter != "Ignore"
            && is_user_in_scope(
                user_id,
                &r.filters.favorite_user_ids,
                &r.filters.favorite_users_mode,
            )
    })
}

fn describe_playback(playback: &Playback) -> &'static str {
    if playback.is_watching {
        "currently watching"
    } else if playback.played {
        "played"
    } else {
        "not played"
    }
}

fn describe_evidence_roles(rule: Option<&Rule>, user_id: &str) -> String {
    let Some(rule) = rule else {
        return String::new();
    };
    let mut roles = Vec::new();
    if rule.trigger.kind != "AddedAge"
        && is_user_in_scope(user_id, &rule.filters.user_ids, &rule.filters.users_mode)
    {
        roles.push("playback trigger");
    }
    if is_favorite_filter_user(Some(rule), user_id) {
        roles.push("favorite filter");
    }
    roles.join(", ")
}

fn append_condition_html(builder: &mut String, label: &str, value: &str) {
    builder.push_str("<div><span>");
    builder.push_str(&html(label));
    builder.push_str("</span><strong>");
    builder.push_str(&html(value));
    builder.push_str("</strong></div>\n");
}

fn append_rule_snapshot_html(builder: &mut String, rule: Option<&Rule>, users: &ReportUsers) {
    let Some(rule) = rule else {
        return;
    };
    builder.push_str("<div class=\"mediaCleanerRuleSnapshot\">\n");
    append_condition_html(builder, "Trigger", &describe_trigger(rule, users));
    let filters = describe_filters(rule, users);
    if !filters.is_empty() {
        append_condition_html(builder, "Filters (AND)", &filters.join("; "));
    }
    builder.push_str("</div>\n");
}

fn append_evidence_html(builder: &mut String, group: &RuleDecisionGroup, users: &ReportUsers) {
    let Some(evidence) = group
        .entries
        .iter()
        .find_map(|entry| entry.evidence.as_ref())
    else {
        return;
    };
    builder.push_str(
        "<div class=\"mediaCleanerRuleEvidence\"><strong>Evidence at dry-run time</strong><ul>",
    );
    if let Some(value) = evidence.date_created {
        append_date_html(builder, "Date added", value);
    }
    if let Some(value) = evidence.expiration_cutoff {
        append_date_html(builder, "Expiration cutoff", value);
    }
    if let Some(rule) = group.rule.as_ref() {
        if let Some(value) = evaluated_at(evidence, rule) {
            append_date_html(builder, "Evaluated at", value);
        }
    }
    if let Some(value) = evidence.playback_start {
        append_date_html(builder, "Playback history starts", value);
    }
    if let Some(rule) = group.rule.as_ref() {
        if rule.trigger.kind != "Played" {
            if let Some(created) = evidence.date_created {
                let eligible_at = created + rule.trigger.days as i64 * DAY;
                append_date_html(builder, "Age threshold reached", eligible_at);
                builder.push_str("<li>Threshold: ");
                builder.push_str(&html(&threshold_distance(evidence, rule, eligible_at)));
                builder.push_str("</li>\n");
            }
        }
    }
    for (user_id, playback) in &evidence.playback {
        let name = users.resolve_user(user_id);
        builder.push_str("<li><strong>");
        builder.push_str(&html(&name));
        builder.push_str("</strong>");
        let roles = describe_evidence_roles(group.rule.as_ref(), user_id);
        if !roles.is_empty() {
            builder.push_str(" <span class=\"mediaCleanerEvidenceRoles\">(");
            builder.push_str(&html(&roles));
            builder.push_str(")</span>");
        }
        builder.push_str(": ");
        builder.push_str(&html(describe_playback(playback)));
        if let Some(last_played) = playback.last_played {
            builder.push_str("; Last played ");
            append_time_html(builder, last_played);
            if let Some(rule) = group.rule.as_ref() {
                if rule.trigger.kind == "Played" {
                    let threshold = last_played + rule.trigger.days as i64 * DAY;
                    builder.push_str("; threshold ");
                    builder.push_str(&html(&threshold_distance(evidence, rule, threshold)));
                }
            }
        }
        if is_favorite_filter_user(group.rule.as_ref(), user_id) {
            if playback.is_favorite {
                builder.push_str("; favorite");
            } else {
                builder.push_str("; not favorite");
            }
        }
        builder.push_str("</li>\n");
    }
    builder.push_str("</ul></div>\n");
}

fn append_technical_entry_html(builder: &mut String, entry: &AuditEntry) {
    builder.push_str(
        "<li class=\"mediaCleanerDecisionEntry\"><span class=\"mediaCleanerDecisionStage\">",
    );
    builder.push_str(&html(&entry.stage));
    builder.push_str("</span><span class=\"mediaCleanerDecisionArrow\">-&gt;</span>");
    outcome_badge(builder, &entry.outcome);
    builder.push_str("<span class=\"mediaCleanerDecisionReason\">");
    builder.push_str(&html(&entry.reason));
    builder.push_str("</span></li>\n");
}

fn append_rule_html(builder: &mut String, group: &RuleDecisionGroup, users: &ReportUsers) {
    builder.push_str("<section class=\"mediaCleanerRuleDecisionCard\">\n");
    builder.push_str("<div class=\"mediaCleanerRuleDecisionHeader\"><strong>");
    builder.push_str(&html(&group.rule_name));
    builder.push_str("</strong><span class=\"mediaCleanerRuleType\">");
    builder.push_str(&html(action_label(&group.action)));
    builder.push_str("</span><span class=\"mediaCleanerRuleMatch ");
    if group.matched {
        builder.push_str("mediaCleanerRuleMatch-matched\">Matched");
    } else {
        builder.push_str("mediaCleanerRuleMatch-rejected\">Did not match");
    }
    builder.push_str("</span></div>\n");
    append_rule_snapshot_html(builder, group.rule.as_ref(), users);
    append_evidence_html(builder, group, users);
    if !group.rule_id.trim().is_empty() {
        builder.push_str("<button type=\"button\" class=\"emby-button raised mediaCleanerViewRuleButton\" is=\"emby-button\" data-view-rule-id=\"");
        builder.push_str(&html(&group.rule_id));
        builder.push_str("\"><span class=\"material-icons launch\" aria-hidden=\"true\"></span>&nbsp;View current rule</button>\n");
    }
    builder.push_str("<details class=\"mediaCleanerTechnicalDetails\"><summary>Technical stages</summary><ol class=\"mediaCleanerDecisionList\">\n");
    for entry in &group.entries {
        append_technical_entry_html(builder, entry);
    }
    builder.push_str("</ol></details></section>\n");
}

fn append_item_html(builder: &mut String, group: &ItemDecisionGroup, users: &ReportUsers) {
    builder
        .push_str("<details class=\"mediaCleanerDecisionGroup mediaCleanerItemDecisionGroup\">\n");
    builder.push_str("<summary><span class=\"mediaCleanerDecisionItemTitle\">");
    builder.push_str(&html(&format!("{}: {}", group.item_kind, group.item_name)));
    builder.push_str("</span> <span class=\"mediaCleanerDecisionItemId\">");
    builder.push_str(&html(&group.item_id));
    builder.push_str("</span> ");
    result_badge(builder, &group.final_outcome);
    builder.push_str("</summary>\n");
    builder.push_str("<p class=\"mediaCleanerDecisionResult\"><strong>Result:</strong> ");
    builder.push_str(&html(result_description(group)));
    builder.push_str("</p>\n");
    builder.push_str("<p class=\"mediaCleanerDecisionLastStage\"><strong>Last stage:</strong> ");
    builder.push_str(&html(&last_stage_summary(group)));
    builder.push_str("</p>\n");
    for rule_group in &group.rule_groups {
        append_rule_html(builder, rule_group, users);
    }
    let unscoped: Vec<&AuditEntry> = group
        .entries
        .iter()
        .filter(|e| e.rule_id.trim().is_empty() && e.rule_name.trim().is_empty())
        .collect();
    if !unscoped.is_empty() {
        builder.push_str("<details class=\"mediaCleanerTechnicalDetails\"><summary>Technical safety details</summary><ol class=\"mediaCleanerDecisionList\">\n");
        for entry in unscoped {
            append_technical_entry_html(builder, entry);
        }
        builder.push_str("</ol></details>\n");
    }
    builder.push_str("</details>\n");
}

fn append_rule_snapshot_markdown(builder: &mut String, rule: Option<&Rule>, users: &ReportUsers) {
    let Some(rule) = rule else {
        return;
    };
    builder.push_str(&format!(
        "- Trigger: {}\n",
        md(&describe_trigger(rule, users))
    ));
    for filter in describe_filters(rule, users) {
        builder.push_str(&format!("- Filter (AND): {}\n", md(&filter)));
    }
}

fn append_evidence_markdown(builder: &mut String, group: &RuleDecisionGroup, users: &ReportUsers) {
    let Some(evidence) = group
        .entries
        .iter()
        .find_map(|entry| entry.evidence.as_ref())
    else {
        return;
    };
    if let Some(value) = evidence.date_created {
        builder.push_str(&format!("- Date added: {}\n", format_rfc3339(value)));
    }
    if let Some(value) = evidence.expiration_cutoff {
        builder.push_str(&format!("- Expiration cutoff: {}\n", format_rfc3339(value)));
    }
    if let Some(rule) = group.rule.as_ref() {
        if let Some(value) = evaluated_at(evidence, rule) {
            builder.push_str(&format!("- Evaluated at: {}\n", format_rfc3339(value)));
        }
    }
    if let Some(value) = evidence.playback_start {
        builder.push_str(&format!(
            "- Playback history starts: {}\n",
            format_rfc3339(value)
        ));
    }
    if let Some(rule) = group.rule.as_ref() {
        if rule.trigger.kind != "Played" {
            if let Some(created) = evidence.date_created {
                let eligible_at = created + rule.trigger.days as i64 * DAY;
                builder.push_str(&format!(
                    "- Age threshold reached: {} ({})\n",
                    format_rfc3339(eligible_at),
                    threshold_distance(evidence, rule, eligible_at)
                ));
            }
        }
    }
    for (user_id, playback) in &evidence.playback {
        let name = users.alias(user_id);
        let roles = describe_evidence_roles(group.rule.as_ref(), user_id);
        let role_suffix = if roles.is_empty() {
            String::new()
        } else {
            format!(" ({roles})")
        };
        let mut line = format!("- {name}{role_suffix}: {}", describe_playback(playback));
        if let Some(last_played) = playback.last_played {
            line.push_str(&format!("; Last played {}", format_rfc3339(last_played)));
            if let Some(rule) = group.rule.as_ref() {
                if rule.trigger.kind == "Played" {
                    let threshold = last_played + rule.trigger.days as i64 * DAY;
                    line.push_str(&format!(
                        "; threshold {}",
                        threshold_distance(evidence, rule, threshold)
                    ));
                }
            }
        }
        if is_favorite_filter_user(group.rule.as_ref(), user_id) {
            if playback.is_favorite {
                line.push_str("; favorite");
            } else {
                line.push_str("; not favorite");
            }
        }
        builder.push_str(&md(&line));
        builder.push('\n');
    }
}

fn append_item_markdown(builder: &mut String, group: &ItemDecisionGroup, users: &ReportUsers) {
    builder.push('\n');
    builder.push_str("<details>\n");
    builder.push_str(&format!(
        "<summary>{}</summary>\n",
        md(&format!(
            "{}: {} ({}) - {}",
            group.item_kind,
            group.item_name,
            group.item_id,
            label(&group.final_outcome)
        ))
    ));
    builder.push('\n');
    builder.push_str(&format!("**Result:** {}\n", md(result_description(group))));
    builder.push_str(&format!(
        "**Last stage:** {}\n",
        md(&last_stage_summary(group))
    ));
    for rule_group in &group.rule_groups {
        builder.push('\n');
        builder.push_str(&format!(
            "#### {} ({})\n",
            md(&rule_group.rule_name),
            action_label(&rule_group.action)
        ));
        builder.push_str(&format!(
            "- Rule result: {}\n",
            if rule_group.matched {
                "matched"
            } else {
                "did not match"
            }
        ));
        append_rule_snapshot_markdown(builder, rule_group.rule.as_ref(), users);
        append_evidence_markdown(builder, rule_group, users);
        builder.push_str("- Technical stages:\n");
        for entry in &rule_group.entries {
            builder.push_str(&format!(
                "  - {}\n",
                md(&format!(
                    "{} -> {}: {}",
                    entry.stage, entry.outcome, entry.reason
                ))
            ));
        }
    }
    builder.push_str("</details>\n");
}

fn append_audit_entry_html(builder: &mut String, entry: &AuditEntry) {
    builder.push_str("<li class=\"mediaCleanerDecisionEntry\">\n");
    builder.push_str("<span class=\"mediaCleanerDecisionStage\">");
    builder.push_str(&html(&entry.stage));
    builder.push_str("</span><span class=\"mediaCleanerDecisionArrow\">-&gt;</span>");
    outcome_badge(builder, &entry.outcome);
    if !entry.rule_name.is_empty() {
        builder.push_str("<span class=\"mediaCleanerDecisionRule\">");
        builder.push_str(&html(&entry.rule_name));
        builder.push_str("</span>");
    }
    builder.push_str("<span class=\"mediaCleanerDecisionReason\">");
    builder.push_str(&html(&entry.reason));
    builder.push_str("</span></li>\n");
}

fn format_plain_text_entry(entry: &AuditEntry) -> String {
    let mut out = format!("{} -> {}", entry.stage, entry.outcome);
    if !entry.rule_name.trim().is_empty() {
        out.push_str(&format!(" [{}]", md(&entry.rule_name)));
    }
    out.push_str(": ");
    out.push_str(&md(&entry.reason));
    out
}

fn rule_level_groups(plan: &Plan) -> Vec<(String, Vec<&AuditEntry>)> {
    let mut order: Vec<String> = Vec::new();
    let mut grouped: HashMap<String, Vec<&AuditEntry>> = HashMap::new();
    for entry in plan.audit.iter().filter(|e| e.item_id.is_empty()) {
        let key = if !entry.rule_id.trim().is_empty() {
            entry.rule_id.trim().to_lowercase()
        } else if !entry.rule_name.trim().is_empty() {
            entry.rule_name.trim().to_lowercase()
        } else {
            String::new()
        };
        if !grouped.contains_key(&key) {
            order.push(key.clone());
        }
        grouped.entry(key).or_default().push(entry);
    }
    let mut groups: Vec<(String, Vec<&AuditEntry>)> = order
        .into_iter()
        .filter_map(|key| grouped.remove(&key).map(|entries| (key, entries)))
        .collect();
    groups.sort_by(|a, b| {
        let left = a.1.first().map(|e| e.rule_name.clone()).unwrap_or_default();
        let right = b.1.first().map(|e| e.rule_name.clone()).unwrap_or_default();
        left.cmp(&right)
    });
    groups
}

fn append_item_decision_report(
    builder: &mut String,
    groups: &[ItemDecisionGroup],
    users: &ReportUsers,
    start: usize,
    limit: usize,
) {
    if groups.is_empty() {
        return;
    }
    let limit = limit.clamp(1, MAX_ITEM_PAGE_SIZE);
    let start = start.min(groups.len());
    let end_exclusive = start.saturating_add(limit).min(groups.len());
    builder.push_str(
        "<section class=\"mediaCleanerDecisionSection\" id=\"MediaCleanerItemDecisionSection\">\n",
    );
    builder.push_str("<h3>Item-level decisions</h3>\n");
    if groups.len() > limit {
        builder.push_str("<p class=\"mediaCleanerDecisionNotice\">");
        builder.push_str(&html(&format!(
            "Showing item-level decision groups {}-{} of {}.",
            if start < groups.len() {
                start.saturating_add(1)
            } else {
                groups.len()
            },
            end_exclusive,
            groups.len()
        )));
        builder.push_str("</p>\n");
    }
    for group in groups.iter().skip(start).take(limit) {
        append_item_html(builder, group, users);
    }
    builder.push_str("</section>\n");
}

pub fn item_decision_report(
    groups: &[ItemDecisionGroup],
    users: &[User],
    start: usize,
    limit: usize,
) -> String {
    let report_users = ReportUsers::from_users(users);
    let mut builder = String::new();
    append_item_decision_report(&mut builder, groups, &report_users, start, limit);
    builder
}

fn outcome_description(outcome: &str) -> &'static str {
    match outcome {
        "Matched" => "The item or aggregate passed this evaluation stage.",
        "Rejected" => "The item matched an earlier stage, but this filter or policy excluded it.",
        "Protected" => "A protection rule matched this item and marked it as protected.",
        "Suppressed" => "A delete rule matched this item, but protection overrode that delete decision.",
        "Planned" => "The item is part of the final deletion plan. In dry-run mode this is only a preview.",
        "Blocked" => {
            "Deletion was stopped by a safety blocker, such as an unresolved series exception, a protected child, or extra files."
        }
        _ => "The rule or stage was not evaluated because its prerequisites were not met.",
    }
}

fn append_outcome_legend(builder: &mut String) {
    builder.push_str("<section class=\"mediaCleanerDecisionSection\">\n");
    builder.push_str("<h3>Outcome legend</h3>\n");
    builder.push_str("<dl class=\"mediaCleanerOutcomeLegend\">\n");
    for outcome in [
        "Matched",
        "Rejected",
        "Protected",
        "Suppressed",
        "Planned",
        "Blocked",
        "Skipped",
    ] {
        builder.push_str("<div class=\"mediaCleanerOutcomeLegendItem\">\n");
        builder.push_str("<dt>");
        outcome_badge(builder, outcome);
        builder.push_str("</dt>\n");
        builder.push_str("<dd>");
        builder.push_str(&html(outcome_description(outcome)));
        builder.push_str("</dd>\n");
        builder.push_str("</div>\n");
    }
    builder.push_str("</dl>\n");
    builder.push_str("</section>\n");
}

fn append_metric(builder: &mut String, label: &str, value: &str) {
    builder.push_str("<div class=\"mediaCleanerDecisionMetric\">\n");
    builder.push_str("<span>");
    builder.push_str(&html(label));
    builder.push_str("</span>\n");
    builder.push_str("<strong>");
    builder.push_str(&html(value));
    builder.push_str("</strong>\n");
    builder.push_str("</div>\n");
}

fn count_planned_deletion_operations(plan: &Plan) -> usize {
    plan.audit
        .iter()
        .filter(|e| e.stage == "DeletionCascade" && e.outcome == "Planned")
        .count()
}

#[allow(clippy::too_many_arguments)]
pub fn formatted_html_page(
    plan: &Plan,
    users: &[User],
    plugin_config: &str,
    jellyfin_version: &str,
    plugin_version: &str,
    groups: &[ItemDecisionGroup],
    start: usize,
    limit: usize,
) -> String {
    let report_users = ReportUsers::from_users(users);
    let mut builder = String::new();
    builder.push_str("<div class=\"mediaCleanerTroubleshootingReport\">\n");
    builder.push_str("<ul class=\"mediaCleanerReportMeta\">\n");
    builder.push_str(&format!(
        "<li><strong>Jellyfin version:</strong> {}</li>\n",
        html(jellyfin_version)
    ));
    builder.push_str(&format!(
        "<li><strong>Plugin version:</strong> {}</li>\n",
        html(plugin_version)
    ));
    builder.push_str("</ul>\n");
    builder.push_str("<details>\n<summary>Configuration</summary>\n<pre>\n");
    builder.push_str(&html(plugin_config));
    builder.push_str("\n</pre>\n</details>\n");
    builder.push_str("<details open>\n<summary>Decision report</summary>\n");
    builder.push_str("<div class=\"mediaCleanerDecisionReport\">\n");
    builder.push_str("<div class=\"mediaCleanerDecisionSummary\">\n");
    append_metric(
        &mut builder,
        "Final delete decisions",
        &plan.decisions.len().to_string(),
    );
    append_metric(
        &mut builder,
        "Planned deletion operations",
        &count_planned_deletion_operations(plan).to_string(),
    );
    append_metric(&mut builder, "Audit entries", &plan.audit.len().to_string());
    builder.push_str("</div>\n");
    builder.push_str("<section class=\"mediaCleanerDecisionSection\">\n");
    builder.push_str("<h3>Item result summary</h3>\n");
    builder.push_str("<div class=\"mediaCleanerOutcomeSummary\">\n");
    for outcome in ["NoAction", "Planned", "Suppressed", "Blocked"] {
        let count = groups.iter().filter(|g| g.final_outcome == outcome).count();
        if count == 0 {
            continue;
        }
        builder.push_str("<span class=\"mediaCleanerDecisionBadge mediaCleanerResultBadge-");
        builder.push_str(outcome_class(outcome));
        builder.push_str("\">");
        builder.push_str(&html(label(outcome)));
        builder.push_str(": ");
        builder.push_str(&count.to_string());
        builder.push_str("</span>\n");
    }
    builder.push_str("</div>\n</section>\n");
    builder.push_str("<details class=\"mediaCleanerTechnicalDetails\"><summary>Technical stage legend</summary>\n");
    append_outcome_legend(&mut builder);
    builder.push_str("</details>\n");
    let rule_groups = rule_level_groups(plan);
    if !rule_groups.is_empty() {
        builder.push_str("<section class=\"mediaCleanerDecisionSection\">\n");
        builder.push_str("<h3>Rule-level decisions</h3>\n");
        for (_, entries) in &rule_groups {
            let first = entries[0];
            let name = if !first.rule_name.trim().is_empty() {
                first.rule_name.clone()
            } else if !first.rule_id.trim().is_empty() {
                first.rule_id.clone()
            } else {
                "Unknown rule".to_owned()
            };
            builder.push_str("<details class=\"mediaCleanerDecisionGroup\" open>\n");
            builder.push_str("<summary>");
            builder.push_str(&html(&name));
            builder.push_str("</summary>\n");
            builder.push_str("<ol class=\"mediaCleanerDecisionList\">\n");
            for entry in entries {
                append_audit_entry_html(&mut builder, entry);
            }
            builder.push_str("</ol>\n</details>\n");
        }
        builder.push_str("</section>\n");
    }
    append_item_decision_report(&mut builder, groups, &report_users, start, limit);
    if plan.audit.is_empty() {
        builder.push_str("<p class=\"mediaCleanerDecisionEmpty\">No audit entries were produced. Check that at least one cleanup or protection rule is enabled.</p>\n");
    }
    builder.push_str("</div>\n</details>\n</div>\n");
    builder
}

fn config_value_masked(cfg: &Config) -> serde_json::Value {
    let mut value = serde_json::to_value(cfg).unwrap_or(serde_json::Value::Null);
    if let Some(obj) = value.as_object_mut() {
        if !cfg.api_key.is_empty() {
            obj.insert(
                "ApiKey".to_owned(),
                serde_json::Value::String("***".to_owned()),
            );
        }
    }
    value
}

pub fn config_xml(cfg: &Config) -> String {
    let value = config_value_masked(cfg);
    crate::to_xml("PluginConfiguration", &value)
}

fn append_issue_rule_decisions(builder: &mut String, plan: &Plan) {
    let groups = rule_level_groups(plan);
    if groups.is_empty() {
        return;
    }
    builder.push('\n');
    builder.push_str("### Rule-level decisions\n");
    for (_, entries) in groups {
        let first = entries[0];
        let name = if !first.rule_name.trim().is_empty() {
            first.rule_name.clone()
        } else if !first.rule_id.trim().is_empty() {
            first.rule_id.clone()
        } else {
            "Unknown rule".to_owned()
        };
        builder.push('\n');
        builder.push_str(&format!("#### {}\n", md(&name)));
        for entry in entries {
            builder.push_str(&format!("- {}\n", format_plain_text_entry(entry)));
        }
    }
}

fn append_issue_item_decisions(
    builder: &mut String,
    groups: &[ItemDecisionGroup],
    users: &ReportUsers,
    max_groups: usize,
) {
    if groups.is_empty() {
        return;
    }
    builder.push('\n');
    builder.push_str("### Item-level decisions\n");
    if groups.len() > max_groups {
        builder.push('\n');
        builder.push_str(&format!(
            "Showing first {max_groups} of {} item-level decision groups to keep the troubleshooting report small.\n",
            groups.len()
        ));
    }
    for group in groups.iter().take(max_groups) {
        append_item_markdown(builder, group, users);
    }
}

#[allow(clippy::too_many_arguments)]
fn append_issue_markdown_core(
    builder: &mut String,
    plan: &Plan,
    plugin_config: &str,
    groups: &[ItemDecisionGroup],
    users: &ReportUsers,
    jellyfin_version: &str,
    plugin_version: &str,
    include_item_details: bool,
) {
    builder.push_str("### Environment\n\n");
    builder.push_str(&format!("- Jellyfin version: {jellyfin_version}\n"));
    builder.push_str(&format!("- Plugin version: {plugin_version}\n\n"));
    builder.push_str("### Dry-run summary\n\n");
    builder.push_str(&format!(
        "- Final delete decisions: {}\n",
        plan.decisions.len()
    ));
    builder.push_str(&format!(
        "- Planned deletion operations: {}\n",
        count_planned_deletion_operations(plan)
    ));
    builder.push_str(&format!("- Audit entries: {}\n", plan.audit.len()));
    let mut outcome_counts: Vec<(String, usize)> = Vec::new();
    for entry in &plan.audit {
        if let Some(found) = outcome_counts
            .iter_mut()
            .find(|(outcome, _)| *outcome == entry.outcome)
        {
            found.1 += 1;
        } else {
            outcome_counts.push((entry.outcome.clone(), 1));
        }
    }
    outcome_counts.sort_by(|a, b| a.0.cmp(&b.0));
    for (outcome, count) in outcome_counts {
        builder.push_str(&format!("- {outcome}: {count}\n"));
    }
    builder.push_str("\n<details>\n<summary>Configuration</summary>\n\n```xml\n");
    builder.push_str(&escape_markdown_fence(plugin_config));
    builder.push_str("\n```\n</details>\n");
    append_issue_rule_decisions(builder, plan);
    if include_item_details {
        append_issue_item_decisions(builder, groups, users, MAX_DETAILED_REPORT_ITEM_GROUPS);
    } else if !groups.is_empty() {
        builder.push_str("\n### Item-level decisions\n\n");
        builder.push_str(&format!(
            "Item-level decision groups are available in the full report. Total groups: {}.\n",
            groups.len()
        ));
    }
    if plan.audit.is_empty() {
        builder.push('\n');
        builder.push_str("No audit entries were produced. Check that at least one cleanup or protection rule is enabled.\n");
    }
}

pub fn full_markdown(
    plan: &Plan,
    users: &[User],
    plugin_config: &str,
    jellyfin_version: &str,
    plugin_version: &str,
    groups: &[ItemDecisionGroup],
) -> String {
    let report_users = ReportUsers::from_users(users);
    let mut builder = String::new();
    append_issue_markdown_core(
        &mut builder,
        plan,
        plugin_config,
        groups,
        &report_users,
        jellyfin_version,
        plugin_version,
        true,
    );
    builder
}

pub fn issue_source_markdown(
    plan: &Plan,
    users: &[User],
    plugin_config: &str,
    jellyfin_version: &str,
    plugin_version: &str,
    groups: &[ItemDecisionGroup],
) -> String {
    let report_users = ReportUsers::from_users(users);
    let mut builder = String::new();
    let include_item_details = groups.len() <= FULL_REPORT_ITEM_GROUP_THRESHOLD;
    append_issue_markdown_core(
        &mut builder,
        plan,
        plugin_config,
        groups,
        &report_users,
        jellyfin_version,
        plugin_version,
        include_item_details,
    );
    builder
}

pub fn item_page_size() -> usize {
    100
}

pub fn clamp_item_limit(value: usize) -> usize {
    value.clamp(1, MAX_ITEM_PAGE_SIZE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{AuditEntry, Evidence, Plan};
    use crate::http::Playback;

    #[allow(clippy::too_many_arguments)]
    fn entry(
        stage: &str,
        outcome: &str,
        rule_id: &str,
        rule_name: &str,
        item_id: &str,
        item_name: &str,
        kind: &str,
        reason: &str,
    ) -> AuditEntry {
        AuditEntry {
            stage: stage.to_owned(),
            outcome: outcome.to_owned(),
            rule_id: rule_id.to_owned(),
            rule_name: rule_name.to_owned(),
            action: Some("Delete".to_owned()),
            item_id: item_id.to_owned(),
            item_name: item_name.to_owned(),
            kind: kind.to_owned(),
            reason: reason.to_owned(),
            evidence: None,
        }
    }

    #[test]
    fn formats_threshold_distance() {
        assert_eq!(format_threshold_distance(DAY * 2), "2.0 day(s) past");
        assert_eq!(format_threshold_distance(-DAY), "1.0 day(s) remaining");
        assert_eq!(format_threshold_distance(-3600), "1.0 hour(s) remaining");
        assert_eq!(format_threshold_distance(-60), "1 minute(s) remaining");
    }

    #[test]
    fn groups_item_decisions_and_computes_final_outcome() {
        let plan = Plan {
            decisions: vec![],
            audit: vec![
                entry(
                    "Trigger",
                    "Matched",
                    "r1",
                    "Rule one",
                    "item1",
                    "Movie One",
                    "Movie",
                    "matched",
                ),
                entry(
                    "DeletionCascade",
                    "Planned",
                    "r1",
                    "Rule one",
                    "item1",
                    "Movie One",
                    "Movie",
                    "planned",
                ),
            ],
            deletions: vec![],
            now: 0,
        };
        let groups = build_item_groups(&plan, &Config::default());
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].final_outcome, "Planned");
        assert_eq!(groups[0].rule_groups.len(), 1);
        assert!(groups[0].rule_groups[0].matched);
        assert_eq!(label(&groups[0].final_outcome), "Planned");
    }

    #[test]
    fn formats_html_page_with_upstream_classes() {
        let plan = Plan {
            decisions: vec![],
            audit: vec![entry(
                "Trigger",
                "Matched",
                "r1",
                "Rule one",
                "item1",
                "Movie One",
                "Movie",
                "matched",
            )],
            deletions: vec![],
            now: 0,
        };
        let groups = build_item_groups(&plan, &Config::default());
        let html = formatted_html_page(
            &plan,
            &[],
            "<PluginConfiguration />",
            "10.9.0",
            "0.2.1",
            &groups,
            0,
            100,
        );
        assert!(html.contains("mediaCleanerTroubleshootingReport"));
        assert!(html.contains("Jellyfin version:</strong> 10.9.0"));
        assert!(html.contains("mediaCleanerItemDecisionGroup"));
        assert!(html.contains("mediaCleanerOutcomeLegend"));
        assert!(html.contains("Movie: Movie One"));
    }

    #[test]
    fn builds_evidence_html_and_markdown() {
        let mut cfg = Config::default();
        let rule = Rule {
            id: "r1".to_owned(),
            name: "Played rule".to_owned(),
            trigger: crate::config::Trigger {
                kind: "Played".to_owned(),
                days: 30,
                ..Default::default()
            },
            filters: crate::config::Filters {
                user_ids: vec!["u1".to_owned()],
                users_mode: "Acknowledge".to_owned(),
                favorite_filter: "FavoriteByAnyUser".to_owned(),
                favorite_user_ids: vec!["u1".to_owned()],
                favorite_users_mode: "Acknowledge".to_owned(),
                ..Default::default()
            },
            ..Default::default()
        };
        cfg.rules.push(rule);
        let evidence = Evidence {
            date_created: Some(1_700_000_000),
            expiration_cutoff: Some(1_699_000_000),
            evaluated_at: Some(1_700_000_000),
            playback_start: Some(1_690_000_000),
            playback: vec![(
                "u1".to_owned(),
                Playback {
                    played: true,
                    is_watching: false,
                    last_played: Some(1_695_000_000),
                    is_favorite: true,
                },
            )],
        };
        let mut failed = entry(
            "Trigger",
            "Rejected",
            "r1",
            "Played rule",
            "item1",
            "Movie One",
            "Movie",
            "did not have played status",
        );
        failed.evidence = Some(evidence.clone());
        let plan = Plan {
            decisions: vec![],
            audit: vec![failed],
            deletions: vec![],
            now: 1_700_000_000,
        };
        let groups = build_item_groups(&plan, &cfg);
        let users = vec![User {
            id: "u1".to_owned(),
            name: "Alice".to_owned(),
        }];
        let html = formatted_html_page(
            &plan,
            &users,
            "<PluginConfiguration />",
            "10.9.0",
            "0.2.1",
            &groups,
            0,
            100,
        );
        assert!(html.contains("Evidence at dry-run time"));
        assert!(html.contains("Alice"));
        assert!(html.contains("data-media-cleaner-utc"));
        assert!(html.contains("favorite"));
        let md = full_markdown(
            &plan,
            &users,
            "<PluginConfiguration />",
            "10.9.0",
            "0.2.1",
            &groups,
        );
        assert!(md.contains("### Environment"));
        assert!(md.contains("- Jellyfin version: 10.9.0"));
        assert!(!md.contains("### Rule-level decisions"));
        assert!(md.contains("#### Played rule (Cleanup rule)"));
        assert!(md.contains("- User 1 (playback trigger, favorite filter): played"));
        assert!(md.contains("Date added:"));
    }
}
