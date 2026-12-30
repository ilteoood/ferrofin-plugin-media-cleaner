#[allow(clippy::too_many_arguments)]
mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "plugin",
    });
}

pub use bindings::ferrofin::plugin::host;
pub use bindings::ferrofin::plugin::types::{HttpRequest, LogLevel, PluginRequest, PluginResponse};
use bindings::*;
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex, OnceLock,
};

mod config;
mod core;
mod http;
mod leaving;
mod time;

use config::Config;
use core::Plan;
use http::{query_get, Client};

struct CachedReport {
    id: String,
    created: i64,
    catalog_time: i64,
    plan: Plan,
}

fn reports() -> &'static Mutex<Vec<CachedReport>> {
    static REPORTS: OnceLock<Mutex<Vec<CachedReport>>> = OnceLock::new();
    REPORTS.get_or_init(|| Mutex::new(Vec::new()))
}

fn report_id() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    format!("{:x}", SEQ.fetch_add(1, Ordering::Relaxed))
}

fn response(status: u16, content_type: &str, body: Vec<u8>) -> PluginResponse {
    PluginResponse {
        status,
        headers: vec![("content-type".to_owned(), content_type.to_owned())],
        body,
    }
}

fn json_response(status: u16, value: Value) -> PluginResponse {
    response(
        status,
        "application/json",
        serde_json::to_vec(&value).unwrap_or_default(),
    )
}

fn error_response(status: u16, message: &str) -> PluginResponse {
    json_response(status, json!({"error": message}))
}

fn percent_decode_path(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(s) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(s, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| path.to_owned())
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn page_by_name(name: &str) -> Vec<u8> {
    match name {
        "MediaCleaner" => include_str!("../assets/web/general.html")
            .as_bytes()
            .to_vec(),
        "MediaCleaner_js.js" => include_str!("../assets/web/general.js").as_bytes().to_vec(),
        "MediaCleaner_commons_js.js" => {
            include_str!("../assets/web/commons.js").as_bytes().to_vec()
        }
        "MediaCleaner_Advanced" => include_str!("../assets/web/advanced.html")
            .as_bytes()
            .to_vec(),
        "MediaCleaner_Advanced_js.js" => include_str!("../assets/web/advanced.js")
            .as_bytes()
            .to_vec(),
        "MediaCleaner_LeavingSoonReview" => include_str!("../assets/web/leavingSoonReview.html")
            .as_bytes()
            .to_vec(),
        "MediaCleaner_LeavingSoonReview_js.js" => {
            include_str!("../assets/web/leavingSoonReview.js")
                .as_bytes()
                .to_vec()
        }
        "MediaCleaner_Troubleshooting" => include_str!("../assets/web/troubleshooting.html")
            .as_bytes()
            .to_vec(),
        "MediaCleaner_Troubleshooting_js.js" => include_str!("../assets/web/troubleshooting.js")
            .as_bytes()
            .to_vec(),
        "itemMenu.js" => include_str!("../assets/web/leavingSoonItemMenu.js")
            .as_bytes()
            .to_vec(),
        _ => vec![],
    }
}

fn decision_section(
    plan: &Plan,
    catalog_now: i64,
    start: usize,
    limit: usize,
    search: &str,
) -> (String, usize, usize) {
    let search_lc = search.to_lowercase();
    let filtered: Vec<_> = plan
        .decisions
        .iter()
        .filter(|d| {
            search_lc.is_empty()
                || d.name.to_lowercase().contains(&search_lc)
                || d.path.to_lowercase().contains(&search_lc)
                || d.item_id.to_lowercase().contains(&search_lc)
        })
        .collect();
    let total = filtered.len();
    let page: Vec<_> = filtered.into_iter().skip(start).take(limit).collect();
    let page_count = page.len();
    let mut html = String::from("<section class=\"mediaCleanerDecisionSection\" id=\"MediaCleanerItemDecisionSection\"><h3>Item-level decisions</h3>");
    if page.is_empty() {
        html.push_str(
            "<p class=\"mediaCleanerDecisionEmpty\">No matching item-level decisions.</p>",
        );
    } else {
        html.push_str("<table class=\"mediaCleanerDecisionTable\"><thead><tr><th>Item</th><th>Status</th><th>Rules</th><th>Reasons</th></tr></thead><tbody>");
        for d in page {
            let rules: Vec<String> = d
                .matched_rules
                .iter()
                .map(|(id, name)| format!("{name} ({id})"))
                .collect();
            let reasons = d.reasons.join("; ");
            html.push_str(&format!(
                "<tr><td><strong>{}</strong><div class=\"mediaCleanerDecisionMeta\">{} · {} · {}</div></td><td>{}</td><td>{}</td><td>{}</td></tr>",
                html_escape(&d.name),
                html_escape(&d.kind),
                html_escape(&d.path),
                html_escape(&d.item_id),
                html_escape(&d.status),
                html_escape(&rules.join(", ")),
                html_escape(&reasons),
            ));
        }
        html.push_str("</tbody></table>");
    }
    let _ = catalog_now;
    let shown_from = if page_count == 0 {
        0
    } else {
        start.min(total) + 1
    };
    let shown_to = (start + page_count).min(total);
    html.push_str(&format!("<p class=\"mediaCleanerDecisionPager\">Showing {shown_from}-{shown_to} of {total} item-level decisions.</p></section>"));
    (html, page_len(total, start, limit), total)
}

fn page_len(total: usize, start: usize, limit: usize) -> usize {
    if start >= total {
        0
    } else {
        limit.min(total - start)
    }
}

fn plan_summary_markdown(plan: &Plan, catalog_now: i64) -> String {
    let _ = catalog_now;
    let planned = plan.planned().len();
    let mut out = String::from("# Media Cleaner troubleshooting report\n\n");
    out.push_str(&format!(
        "- Decisions: {}\n- Planned deletions: {}\n\n",
        plan.decisions.len(),
        planned
    ));
    out.push_str("## Item-level decisions\n\n");
    for d in &plan.decisions {
        let rules: Vec<String> = d
            .matched_rules
            .iter()
            .map(|(_, name)| name.clone())
            .collect();
        out.push_str(&format!(
            "- **{}** — {} — rules: {} — {}\n",
            d.name,
            d.status,
            if rules.is_empty() {
                "none".to_owned()
            } else {
                rules.join(", ")
            },
            d.reasons.join("; ")
        ));
    }
    out.push_str("\n## Audit\n\n");
    for a in &plan.audit {
        out.push_str(&format!(
            "- {} | {} | rule {} ({}) | {} ({}) | {} | {}\n",
            a.stage, a.outcome, a.rule_name, a.rule_id, a.item_name, a.item_id, a.kind, a.reason
        ));
    }
    out
}

fn sanitize_xml(value: &str) -> String {
    value
        .chars()
        .filter(|c| {
            matches!(*c, '\u{9}' | '\u{A}' | '\u{D}' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
        })
        .collect()
}

fn to_xml(name: &str, value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let inner: String = map.iter().map(|(k, v)| to_xml(k, v)).collect();
            format!("<{name}>{inner}</{name}>")
        }
        Value::Array(items) => {
            let inner: String = items.iter().map(|v| to_xml("Item", v)).collect();
            format!("<{name}>{inner}</{name}>")
        }
        Value::Null => format!("<{name} />"),
        Value::Bool(b) => format!("<{name}>{b}</{name}>"),
        Value::Number(n) => format!("<{name}>{n}</{name}>"),
        Value::String(s) => format!("<{name}>{}</{name}>", html_escape(&sanitize_xml(s))),
    }
}

fn tag_rename(cfg: &Config, body: &Value, apply: bool) -> Result<Value, String> {
    let get = |pascal: &str, camel: &str| -> String {
        body.get(pascal)
            .or_else(|| body.get(camel))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned()
    };
    let old_tag = get("OldTag", "oldTag");
    let new_tag = get("NewTag", "newTag");
    if old_tag.is_empty() || new_tag.is_empty() {
        return Err("Enter both old and new tag names.".to_owned());
    }
    if old_tag.eq_ignore_ascii_case(&new_tag) {
        return Err("Old and new tag names must be different.".to_owned());
    }
    let client = Client::new(cfg);
    let catalog = client.catalog()?;
    let mut updated = 0usize;
    let mut skipped = 0usize;
    let mut errors = 0usize;
    let mut total = 0usize;
    for item in catalog.items.values() {
        total += 1;
        let tags = &item.tags;
        let has_old = tags.iter().any(|t| t.eq_ignore_ascii_case(&old_tag));
        if !has_old {
            skipped += 1;
            continue;
        }
        let has_new = tags.iter().any(|t| t.eq_ignore_ascii_case(&new_tag));
        if has_new {
            skipped += 1;
            continue;
        }
        if !apply {
            updated += 1;
            continue;
        }
        let mut next: Vec<String> = tags
            .iter()
            .filter(|t| !t.eq_ignore_ascii_case(&old_tag))
            .cloned()
            .collect();
        next.push(new_tag.clone());
        match client.update_tags(&item.id, &next) {
            Ok(()) => updated += 1,
            Err(e) => {
                errors += 1;
                client.log(
                    LogLevel::Error,
                    &format!("tag rename failed for {}: {e}", item.id),
                );
            }
        }
    }
    Ok(json!({
        "UpdatedCount": updated,
        "SkippedCount": skipped,
        "ErrorCount": errors,
        "TotalProcessed": total,
    }))
}

fn status_payload() -> Value {
    let state = leaving::load_state();
    json!({
        "ScheduledTaskAvailable": true,
        "ScheduledTaskState": "Idle",
        "NextRunUtc": null,
        "LeavingSoonStateError": null,
        "LeavingSoonRefreshError": state.last_refresh_error,
        "LastLeavingSoonRefreshUtc": state.last_refresh_utc.map(time::format_rfc3339),
        "WebClientInjectionState": "Installed",
        "WebClientInjectionMethod": "FileTransformation",
        "WebClientInjectionPath": "index.html",
        "WebClientInjectionChanged": false,
        "WebClientInjectionError": null,
    })
}

fn detail_payload(cfg: &Config, user_id: &str, item_id: &str) -> Value {
    let state = leaving::load_state();
    let client = Client::new(cfg);
    let catalog = client.catalog().ok();
    let warning = state.warnings.iter().find(|w| w.item_id == item_id);
    let relevant: Vec<&leaving::Protection> = state
        .protections
        .iter()
        .filter(|p| {
            p.item_id == item_id
                || p.notice_item_id == item_id
                || warning.is_some_and(|w| w.item_id == p.notice_item_id || w.item_id == p.item_id)
        })
        .collect();
    let own = relevant.iter().find(|p| p.user_id == user_id).copied();
    let other = relevant.iter().any(|p| p.user_id != user_id);
    let show_action = warning.is_some() || !relevant.is_empty();
    let item = catalog.as_ref().and_then(|c| c.items.get(item_id));
    let played = item.is_some_and(|i| i.playback.get(user_id).is_some_and(|p| p.played));
    let targets: Vec<String> = if let Some(item) = item {
        match item.kind.as_str() {
            "Series" | "Season" => item.episode_ids.clone(),
            _ => vec![item.id.clone()],
        }
    } else {
        vec![]
    };
    let protected_ids: Vec<String> = state
        .protections
        .iter()
        .filter(|p| targets.contains(&p.item_id) || p.notice_item_id == item_id)
        .map(|p| p.item_id.clone())
        .collect();
    let protected_target_count = protected_ids.len();
    let all_protected = !targets.is_empty()
        && targets
            .iter()
            .all(|t| state.protections.iter().any(|p| &p.item_id == t));
    let is_protected = own.is_some();
    let can_remove = is_protected;
    let can_protect = warning.is_some() && !is_protected && !played && !all_protected;
    let status = if is_protected {
        "ProtectedUntilWatched"
    } else if other {
        "ProtectedByOtherUser"
    } else if let Some(w) = warning {
        if w.not_before_delete_utc > catalog.as_ref().map(|c| c.now).unwrap_or(0) {
            "NoticeActive"
        } else {
            "Ready"
        }
    } else {
        ""
    };
    let delete_after = warning.map(|w| time::format_rfc3339(w.not_before_delete_utc));
    json!({
        "ShowAction": show_action,
        "IsProtected": is_protected,
        "CanProtect": can_protect,
        "CanRemove": can_remove,
        "ProtectedTargetCount": protected_target_count,
        "CollectionId": state.collection_id,
        "Status": status,
        "DeleteAfterUtc": delete_after,
        "ItemId": item_id,
        "NoticeItemId": warning.map(|w| w.item_id.clone()),
        "NoticeItemName": warning.map(|w| w.name.clone()),
    })
}

fn admin_protections(cfg: &Config, state: &leaving::State, query: &str) -> Value {
    let start: usize = query_get(query, "startIndex")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let limit: usize = query_get(query, "limit")
        .and_then(|v| v.parse().ok())
        .unwrap_or(50)
        .clamp(1, 500);
    let search = query_get(query, "search")
        .unwrap_or_default()
        .to_lowercase();
    let catalog = Client::new(cfg).catalog().ok();
    let mut rows: Vec<Value> = Vec::new();
    for p in &state.protections {
        let matches = search.is_empty()
            || p.notice_item_name.to_lowercase().contains(&search)
            || p.item_name.to_lowercase().contains(&search)
            || p.user_name.to_lowercase().contains(&search);
        if !matches {
            continue;
        }
        let count = state
            .protections
            .iter()
            .filter(|x| x.notice_item_id == p.notice_item_id)
            .count();
        let available = catalog
            .as_ref()
            .is_none_or(|c| c.items.contains_key(&p.item_id));
        rows.push(json!({
            "ProtectionId": p.protection_id,
            "NoticeItemId": p.notice_item_id,
            "NoticeItemName": p.notice_item_name,
            "ItemName": p.item_name,
            "UserName": p.user_name,
            "CreatedAtUtc": time::format_rfc3339(p.created_at_utc),
            "ItemAvailable": available,
            "NoticeProtectionCount": count,
            "ItemId": p.item_id,
        }));
    }
    let total = rows.len();
    let items: Vec<Value> = rows.into_iter().skip(start).take(limit).collect();
    json!({"Items": items, "StartIndex": start, "TotalRecordCount": total, "Limit": limit})
}

fn report_response(report: &CachedReport, start: usize, limit: usize, search: &str) -> Value {
    let markdown = plan_summary_markdown(&report.plan, report.catalog_time);
    let (html, count, total) =
        decision_section(&report.plan, report.catalog_time, start, limit, search);
    json!({
        "ReportId": report.id,
        "FormattedHtml": html,
        "IssueMarkdown": markdown,
        "ItemGroupCount": count,
        "TotalItemGroupCount": total,
        "ItemPageSize": limit,
        "Start": start,
        "Limit": limit,
    })
}

fn cached_report(id: &str) -> Option<CachedReport> {
    let guard = reports().lock().ok()?;
    guard.iter().find(|r| r.id == id).map(|r| CachedReport {
        id: r.id.clone(),
        created: r.created,
        catalog_time: r.catalog_time,
        plan: r.plan.clone(),
    })
}

fn generate_report(force_new: bool) -> Result<CachedReport, String> {
    let cfg = config::load();
    let client = Client::new(&cfg);
    let catalog = client.catalog()?;
    let state = leaving::load_state();
    let external = leaving::protected_ids(&state);
    let plan = core::build_plan(&catalog, &cfg, &external);
    let now = client.ensure_now()?;
    let report = CachedReport {
        id: report_id(),
        created: now,
        catalog_time: catalog.now,
        plan,
    };
    if let Ok(mut guard) = reports().lock() {
        guard.retain(|r| now - r.created < 900 || !force_new);
        guard.push(CachedReport {
            id: report.id.clone(),
            created: report.created,
            catalog_time: report.catalog_time,
            plan: report.plan.clone(),
        });
        if guard.len() > 3 {
            let drain = guard.len() - 3;
            guard.drain(0..drain);
        }
    }
    Ok(report)
}

fn handle_api(request: &PluginRequest, path: &str) -> PluginResponse {
    let method = request.method.to_uppercase();
    let query = request.query.as_str();
    let body_bytes = request.body.clone().unwrap_or_default();
    let body_json: Value = serde_json::from_slice(&body_bytes).unwrap_or(Value::Null);
    let admin_route = path == "/api/Status"
        || path == "/api/ConfigBackup"
        || path == "/api/PreviewTagReplacement"
        || path == "/api/ReplaceTag"
        || path == "/api/Report"
        || path == "/api/ReportItems"
        || path == "/api/ReportIssueMarkdown"
        || path == "/api/ReportIssueSource"
        || path.starts_with("/api/LeavingSoon/Admin/");
    if admin_route && !request.is_admin {
        return if request.is_authenticated {
            error_response(403, "Administrator access required")
        } else {
            error_response(401, "Authentication required")
        };
    }
    if !admin_route && !request.is_authenticated {
        return error_response(401, "Authentication required");
    }
    if path == "/api/Status" && method == "GET" {
        return json_response(200, status_payload());
    }
    if path == "/api/ConfigBackup" && method == "GET" {
        let cfg = config::load();
        let mut value = serde_json::to_value(&cfg).unwrap_or(Value::Null);
        if let Some(obj) = value.as_object_mut() {
            if !cfg.api_key.is_empty() {
                obj.insert("ApiKey".to_owned(), Value::String("***".to_owned()));
            }
        }
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>{}\n",
            to_xml("PluginConfiguration", &value)
        );
        return response(200, "application/xml; charset=utf-8", xml.into_bytes());
    }
    if path == "/api/PreviewTagReplacement" && method == "POST" {
        let cfg = config::load();
        return match tag_rename(&cfg, &body_json, false) {
            Ok(v) => json_response(200, v),
            Err(e) => error_response(400, &e),
        };
    }
    if path == "/api/ReplaceTag" && method == "POST" {
        let cfg = config::load();
        return match tag_rename(&cfg, &body_json, true) {
            Ok(v) => json_response(200, v),
            Err(e) => error_response(400, &e),
        };
    }
    if path == "/api/Report" && method == "GET" {
        let requested = query_get(query, "reportId").unwrap_or_default();
        if !requested.is_empty() {
            if let Some(report) = cached_report(&requested) {
                return json_response(200, report_response(&report, 0, 100, ""));
            }
            return error_response(404, "This troubleshooting report has expired. Use Refresh report to generate a new snapshot.");
        }
        return match generate_report(true) {
            Ok(report) => json_response(200, report_response(&report, 0, 100, "")),
            Err(e) => error_response(500, &e),
        };
    }
    if path == "/api/ReportItems" && method == "GET" {
        let report_id_value = query_get(query, "reportId").unwrap_or_default();
        let Some(report) = cached_report(&report_id_value) else {
            return error_response(404, "This troubleshooting report has expired. Use Refresh report to generate a new snapshot.");
        };
        let start: usize = query_get(query, "start")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let limit: usize = query_get(query, "limit")
            .and_then(|v| v.parse().ok())
            .unwrap_or(100)
            .clamp(1, 500);
        let search = query_get(query, "search").unwrap_or_default();
        return json_response(200, report_response(&report, start, limit, &search));
    }
    if path == "/api/ReportIssueMarkdown" && method == "GET" {
        let report_id_value = query_get(query, "reportId").unwrap_or_default();
        let Some(report) = cached_report(&report_id_value) else {
            return error_response(404, "This troubleshooting report has expired. Use Refresh report to generate a new snapshot.");
        };
        let markdown = plan_summary_markdown(&report.plan, report.catalog_time);
        return response(200, "text/markdown; charset=utf-8", markdown.into_bytes());
    }
    if path == "/api/ReportIssueSource" && method == "GET" {
        let report_id_value = query_get(query, "reportId").unwrap_or_default();
        let Some(report) = cached_report(&report_id_value) else {
            return error_response(404, "This troubleshooting report has expired. Use Refresh report to generate a new snapshot.");
        };
        return json_response(
            200,
            json!({"IssueMarkdown": plan_summary_markdown(&report.plan, report.catalog_time)}),
        );
    }
    if path == "/api/LeavingSoon/Admin/Refresh" && method == "POST" {
        return match leaving::refresh() {
            Ok(state) => json_response(
                200,
                json!({"Ok": true, "Warnings": leaving::warning_count(&state), "Protections": leaving::protection_count(&state), "LastRefreshUtc": leaving::last_refresh_display(&state)}),
            ),
            Err(e) => error_response(502, &e),
        };
    }
    if path == "/api/LeavingSoon/Admin/Protections" && method == "GET" {
        let cfg = config::load();
        let state = leaving::load_state();
        return json_response(200, admin_protections(&cfg, &state, query));
    }
    if let Some(rest) = path.strip_prefix("/api/LeavingSoon/Admin/Protections/") {
        if method == "DELETE" {
            return match leaving::unprotect_by_id(rest) {
                Ok(true) => json_response(200, json!({"Removed": true})),
                Ok(false) => error_response(404, "Protection not found"),
                Err(e) => error_response(500, &e),
            };
        }
    }
    if let Some(rest) = path.strip_prefix("/api/LeavingSoon/Admin/Items/") {
        if let Some(item_id) = rest.strip_suffix("/Protections") {
            if method == "DELETE" {
                return match leaving::unprotect_admin_item(item_id) {
                    Ok(true) => json_response(200, json!({"Removed": true})),
                    Ok(false) => error_response(404, "Protection not found"),
                    Err(e) => error_response(500, &e),
                };
            }
        }
    }
    if let Some(rest) = path.strip_prefix("/api/LeavingSoon/Collections/") {
        if let Some(collection_id) = rest.strip_suffix("/Cards") {
            if method == "GET" {
                let state = leaving::load_state();
                let is_owned = state.collection_id.as_deref() == Some(collection_id);
                let items = if is_owned {
                    leaving::collection_cards(&state, collection_id)
                } else {
                    vec![]
                };
                let items: Vec<Value> = items
                    .into_iter()
                    .map(|mut v| {
                        if let Some(obj) = v.as_object_mut() {
                            if let Some(ts) = obj.remove("NotBeforeDeleteUtc") {
                                obj.insert("DeleteAfterUtc".to_owned(), ts);
                            }
                        }
                        v
                    })
                    .collect();
                return json_response(
                    200,
                    json!({"IsOwned": is_owned, "CollectionId": collection_id, "Items": items}),
                );
            }
        }
    }
    if let Some(rest) = path.strip_prefix("/api/LeavingSoon/Protections/Mine/Items/") {
        if method == "DELETE" {
            let Some(user_id) = request.user_id.clone() else {
                return error_response(401, "Authentication required");
            };
            return match leaving::unprotect_own(&user_id, rest) {
                Ok(()) => json_response(200, json!({"Removed": true})),
                Err((status, message)) => error_response(status, &message),
            };
        }
    }
    if let Some(rest) = path.strip_prefix("/api/LeavingSoon/") {
        if let Some(item_id) = rest.strip_suffix("/Protection") {
            if method == "GET" {
                let Some(user_id) = request.user_id.clone() else {
                    return error_response(401, "Authentication required");
                };
                let cfg = config::load();
                return json_response(200, detail_payload(&cfg, &user_id, item_id));
            }
            if method == "PUT" {
                let Some(user_id) = request.user_id.clone() else {
                    return error_response(401, "Authentication required");
                };
                let cfg = config::load();
                let user_name = Client::new(&cfg)
                    .users()
                    .ok()
                    .and_then(|users| users.into_iter().find(|u| u.id == user_id).map(|u| u.name))
                    .unwrap_or_else(|| user_id.clone());
                return match leaving::protect(&cfg, &user_id, &user_name, item_id) {
                    Ok(count) => json_response(200, json!({"Protected": count})),
                    Err((status, message)) => error_response(status, &message),
                };
            }
        }
    }
    error_response(404, "Not found")
}

fn handle_item_menu() -> PluginResponse {
    let js = include_str!("../assets/web/leavingSoonItemMenu.js");
    response(
        200,
        "application/javascript; charset=utf-8",
        js.as_bytes().to_vec(),
    )
}

fn handle_page(name: &str) -> Option<PluginResponse> {
    if name.eq_ignore_ascii_case("itemMenu.js") {
        return Some(handle_item_menu());
    }
    let known = [
        "MediaCleaner",
        "MediaCleaner_js.js",
        "MediaCleaner_commons_js.js",
        "MediaCleaner_Advanced",
        "MediaCleaner_Advanced_js.js",
        "MediaCleaner_LeavingSoonReview",
        "MediaCleaner_LeavingSoonReview_js.js",
        "MediaCleaner_Troubleshooting",
        "MediaCleaner_Troubleshooting_js.js",
        "itemMenu.js",
    ];
    let found = known.iter().find(|k| k.eq_ignore_ascii_case(name))?;
    let bytes = page_by_name(found);
    let content_type = if found.ends_with(".js") {
        "application/javascript; charset=utf-8"
    } else {
        "text/html; charset=utf-8"
    };
    Some(response(200, content_type, bytes))
}

struct Plugin;

impl Guest for Plugin {
    fn descriptor() -> PluginDescriptor {
        PluginDescriptor {
            id: env!("FERROFIN_PLUGIN_GUID").to_owned(),
            name: env!("FERROFIN_PLUGIN_NAME").to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            description: env!("FERROFIN_PLUGIN_DESCRIPTION").to_owned(),
        }
    }

    fn default_config() -> String {
        config::default_json()
    }

    fn config_pages() -> Vec<ConfigPage> {
        let pages = [
            ("MediaCleaner", true),
            ("MediaCleaner_js.js", false),
            ("MediaCleaner_commons_js.js", false),
            ("MediaCleaner_Advanced", true),
            ("MediaCleaner_Advanced_js.js", false),
            ("MediaCleaner_LeavingSoonReview", true),
            ("MediaCleaner_LeavingSoonReview_js.js", false),
            ("MediaCleaner_Troubleshooting", true),
            ("MediaCleaner_Troubleshooting_js.js", false),
        ];
        pages
            .into_iter()
            .map(|(name, main)| ConfigPage {
                name: name.to_owned(),
                content: page_by_name(name),
                enable_in_main_menu: main,
            })
            .collect()
    }

    fn declared_egress() -> Vec<String> {
        env!("FERROFIN_PLUGIN_EGRESS")
            .split(',')
            .filter(|e| !e.is_empty())
            .map(str::to_owned)
            .collect()
    }

    fn provider_info() -> Option<ProviderDescriptor> {
        None
    }

    fn scan_targets() -> Vec<String> {
        Vec::new()
    }

    fn scan_media(_item: ItemSummary) -> Result<(), String> {
        Ok(())
    }

    fn web_transforms() -> Vec<WebTransform> {
        let id = env!("FERROFIN_PLUGIN_GUID");
        vec![WebTransform {
            path_pattern: "^index\\.html$".to_owned(),
            search: "</body>".to_owned(),
            replace: format!(
                "<script type=\"module\" src=\"/Plugins/{id}/web/itemMenu.js\"></script></body>"
            ),
        }]
    }

    fn handle_request(request: PluginRequest) -> PluginResponse {
        if request.method.eq_ignore_ascii_case("GET") && request.path == "/ConfigurationPage" {
            if let Some(name) = query_get(&request.query, "name") {
                if let Some(resp) = handle_page(&name) {
                    return resp;
                }
            }
            return error_response(404, "Configuration page not found");
        }
        let decoded = percent_decode_path(&request.path);
        if decoded == "/itemMenu.js" {
            return handle_item_menu();
        }
        if decoded.starts_with("/api/") {
            return handle_api(&request, &decoded);
        }
        if let Some(name) = decoded.strip_prefix("/pages/") {
            if let Some(resp) = handle_page(name) {
                return resp;
            }
        }
        if let Some(name) = decoded.strip_prefix("/assets/") {
            if let Some(resp) = handle_page(name) {
                return resp;
            }
        }
        error_response(404, "Not found")
    }

    fn tasks() -> Vec<TaskDescriptor> {
        vec![
            TaskDescriptor {
                id: "MediaCleanup".to_owned(),
                name: "Media Cleaner".to_owned(),
                description:
                    "Deletes played and old media according to the configured cleanup rules."
                        .to_owned(),
                category: env!("FERROFIN_PLUGIN_NAME").to_owned(),
            },
            TaskDescriptor {
                id: "LeavingSoonRefresh".to_owned(),
                name: "Media Cleaner Leaving Soon refresh".to_owned(),
                description: "Refreshes the Leaving Soon warnings, collection and deadline state."
                    .to_owned(),
                category: env!("FERROFIN_PLUGIN_NAME").to_owned(),
            },
        ]
    }

    fn run_task(task_id: String) -> Result<(), String> {
        match task_id.as_str() {
            "MediaCleanup" => {
                let cfg = config::load();
                let client = Client::new(&cfg);
                let catalog = client.catalog()?;
                let state = leaving::load_state();
                let external = leaving::protected_ids(&state);
                let plan = core::build_plan(&catalog, &cfg, &external);
                let (deleted, failed, errors) = core::apply_plan(&client, &plan);
                host::log(
                    LogLevel::Info,
                    &format!("Media Cleaner deleted {deleted} item(s), {failed} failure(s)"),
                );
                if !errors.is_empty() {
                    host::log(
                        LogLevel::Error,
                        &format!("Media Cleaner errors: {}", errors.join("; ")),
                    );
                }
                if cfg.leaving_soon.enabled {
                    match leaving::refresh() {
                        Ok(state) => host::log(
                            LogLevel::Info,
                            &format!(
                                "Leaving Soon refreshed: {} warning(s), {} protection(s)",
                                leaving::warning_count(&state),
                                leaving::protection_count(&state)
                            ),
                        ),
                        Err(e) => host::log(
                            LogLevel::Error,
                            &format!("Leaving Soon refresh failed: {e}"),
                        ),
                    }
                }
                if failed > 0 {
                    Err(format!("{failed} deletion(s) failed"))
                } else {
                    Ok(())
                }
            }
            "LeavingSoonRefresh" => {
                let state = leaving::refresh()?;
                host::log(
                    LogLevel::Info,
                    &format!(
                        "Leaving Soon refreshed: {} warning(s), {} protection(s)",
                        leaving::warning_count(&state),
                        leaving::protection_count(&state)
                    ),
                );
                Ok(())
            }
            other => Err(format!("unknown task `{other}`")),
        }
    }

    fn on_event(_event_name: String, _event_json: String) {}

    fn remote_images(_item: ItemSummary) -> Result<Vec<ImageCandidate>, String> {
        Ok(vec![])
    }

    fn metadata_lookup(
        _item: ItemSummary,
        _provider_ids: Vec<(String, String)>,
    ) -> Result<Option<MetadataResult>, String> {
        Ok(None)
    }
}

bindings::export!(Plugin with_types_in bindings);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_escapes_strings() {
        let xml = to_xml("PluginConfiguration", &json!({"Name": "A & B <C>"}));
        assert_eq!(
            xml,
            "<PluginConfiguration><Name>A &amp; B &lt;C&gt;</Name></PluginConfiguration>"
        );
    }
}
