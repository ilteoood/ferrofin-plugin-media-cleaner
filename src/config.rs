use serde::{Deserialize, Serialize};
use serde_json::Value;

fn yes() -> bool {
    true
}
fn v1() -> i32 {
    1
}
fn default_notice() -> i32 {
    7
}
fn default_collection() -> String {
    "Leaving Soon".to_owned()
}
fn default_generation() -> String {
    "initial".to_owned()
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(rename_all = "PascalCase", default)]
pub struct Config {
    #[serde(default = "v1")]
    pub config_version: i32,
    pub rules: Vec<Rule>,
    pub leaving_soon: LeavingSoon,
    pub allow_delete_if_played_before_added: bool,
    pub server_url: String,
    pub api_key: String,
    pub keep_movies_for: i32,
    pub keep_movies_not_played_for: i32,
    pub keep_played_movies: String,
    pub keep_favorite_movies: String,
    pub keep_episodes_for: i32,
    pub keep_episodes_not_played_for: i32,
    pub keep_played_episodes: String,
    pub keep_favorite_episodes: String,
    pub delete_episodes: String,
    pub keep_series_kind: String,
    pub keep_videos_for: i32,
    pub keep_videos_not_played_for: i32,
    pub keep_played_videos: String,
    pub keep_favorite_videos: String,
    pub keep_audio_for: i32,
    pub keep_audio_not_played_for: i32,
    pub keep_played_audio: String,
    pub keep_favorite_audio: String,
    pub keep_audio_books_for: i32,
    pub keep_audio_books_not_played_for: i32,
    pub keep_played_audio_books: String,
    pub keep_favorite_audio_books: String,
    pub users_ignore_played: Vec<String>,
    pub users_played_mode: String,
    pub users_ignore_favorited: Vec<String>,
    pub users_favorited_mode: String,
    pub locations_excluded: Vec<String>,
    pub locations_mode: String,
    pub mark_as_unplayed: bool,
    pub count_as_not_played_after: i32,
    pub enable_tag_exclusion: bool,
    pub tag_filter_mode: String,
    pub exclusion_tag: String,
    pub inclusion_tag: String,
    pub replace_exclusion_tag: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            config_version: 1,
            rules: vec![],
            leaving_soon: LeavingSoon::default(),
            allow_delete_if_played_before_added: false,
            server_url: String::new(),
            api_key: String::new(),
            keep_movies_for: -1,
            keep_movies_not_played_for: -1,
            keep_played_movies: "AnyUser".to_owned(),
            keep_favorite_movies: "AnyUser".to_owned(),
            keep_episodes_for: -1,
            keep_episodes_not_played_for: -1,
            keep_played_episodes: "AnyUser".to_owned(),
            keep_favorite_episodes: "AnyUser".to_owned(),
            delete_episodes: "Season".to_owned(),
            keep_series_kind: "None".to_owned(),
            keep_videos_for: -1,
            keep_videos_not_played_for: -1,
            keep_played_videos: "AnyUser".to_owned(),
            keep_favorite_videos: "AnyUser".to_owned(),
            keep_audio_for: -1,
            keep_audio_not_played_for: -1,
            keep_played_audio: "AnyUser".to_owned(),
            keep_favorite_audio: "AnyUser".to_owned(),
            keep_audio_books_for: -1,
            keep_audio_books_not_played_for: -1,
            keep_played_audio_books: "AnyUser".to_owned(),
            keep_favorite_audio_books: "AnyUser".to_owned(),
            users_ignore_played: vec![],
            users_played_mode: "Ignore".to_owned(),
            users_ignore_favorited: vec![],
            users_favorited_mode: "Ignore".to_owned(),
            locations_excluded: vec![],
            locations_mode: "Exclude".to_owned(),
            mark_as_unplayed: false,
            count_as_not_played_after: -1,
            enable_tag_exclusion: true,
            tag_filter_mode: "Exclusion".to_owned(),
            exclusion_tag: "mediacleaner_keep".to_owned(),
            inclusion_tag: "mediacleaner_delete".to_owned(),
            replace_exclusion_tag: false,
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(rename_all = "PascalCase", default)]
pub struct LeavingSoon {
    pub enabled: bool,
    #[serde(default = "default_notice")]
    pub notice_days: i32,
    #[serde(default = "default_collection")]
    pub collection_name: String,
    #[serde(default = "default_generation")]
    pub notice_generation: String,
}

impl Default for LeavingSoon {
    fn default() -> Self {
        Self {
            enabled: false,
            notice_days: 7,
            collection_name: default_collection(),
            notice_generation: default_generation(),
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(rename_all = "PascalCase", default)]
pub struct Rule {
    pub id: String,
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    pub trigger: Trigger,
    pub filters: Filters,
    pub actions: Actions,
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            enabled: true,
            trigger: Trigger::default(),
            filters: Filters::default(),
            actions: Actions::default(),
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(rename_all = "PascalCase", default)]
pub struct Trigger {
    pub kind: String,
    pub days: i32,
    pub played_keep_kind: String,
    pub count_as_not_played_after: i32,
}

impl Default for Trigger {
    fn default() -> Self {
        Self {
            kind: "Played".to_owned(),
            days: -1,
            played_keep_kind: "AnyUser".to_owned(),
            count_as_not_played_after: -1,
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(rename_all = "PascalCase", default)]
pub struct Filters {
    pub media_kinds: Vec<String>,
    pub user_ids: Vec<String>,
    pub users_mode: String,
    pub favorite_user_ids: Vec<String>,
    pub favorite_users_mode: String,
    pub favorite_filter: String,
    pub locations: Vec<String>,
    pub locations_mode: String,
    pub enable_tag_filter: bool,
    pub tag_filter_mode: String,
    pub tags: Vec<String>,
    pub delete_episodes: String,
    pub keep_series_kind: String,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            media_kinds: vec![],
            user_ids: vec![],
            users_mode: "Ignore".to_owned(),
            favorite_user_ids: vec![],
            favorite_users_mode: "Ignore".to_owned(),
            favorite_filter: "Ignore".to_owned(),
            locations: vec![],
            locations_mode: "Exclude".to_owned(),
            enable_tag_filter: false,
            tag_filter_mode: "Exclusion".to_owned(),
            tags: vec![],
            delete_episodes: "Season".to_owned(),
            keep_series_kind: "None".to_owned(),
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(rename_all = "PascalCase", default)]
pub struct Actions {
    pub kind: String,
    pub mark_as_unplayed: bool,
    pub notice_days_override: Option<i32>,
}

impl Default for Actions {
    fn default() -> Self {
        Self {
            kind: "Delete".to_owned(),
            mark_as_unplayed: false,
            notice_days_override: None,
        }
    }
}

fn normalize_numbers(value: &mut Value) {
    match value {
        Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                if !f.is_finite() || f.fract() != 0.0 {
                    let rounded = f.round() as i64;
                    *n = serde_json::Number::from(rounded);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                normalize_numbers(item);
            }
        }
        Value::Object(map) => {
            for (_, item) in map {
                normalize_numbers(item);
            }
        }
        _ => {}
    }
}

fn legacy_rule(
    cfg: &Config,
    trigger_kind: &str,
    media_kind: &str,
    days: i32,
    played_keep: &str,
    fav_keep: &str,
) -> Option<Rule> {
    if days < 0 {
        return None;
    }
    let filters = Filters {
        media_kinds: vec![media_kind.to_owned()],
        locations: cfg.locations_excluded.clone(),
        locations_mode: cfg.locations_mode.clone(),
        favorite_filter: match fav_keep {
            "AnyUser" => "FavoriteByAnyUser",
            "AllUsers" => "FavoriteByAllUsers",
            _ => "Ignore",
        }
        .to_owned(),
        favorite_user_ids: cfg.users_ignore_favorited.clone(),
        favorite_users_mode: cfg.users_favorited_mode.clone(),
        enable_tag_filter: cfg.enable_tag_exclusion,
        tag_filter_mode: cfg.tag_filter_mode.clone(),
        tags: vec![cfg.exclusion_tag.clone()],
        delete_episodes: cfg.delete_episodes.clone(),
        keep_series_kind: cfg.keep_series_kind.clone(),
        user_ids: cfg.users_ignore_played.clone(),
        users_mode: cfg.users_played_mode.clone(),
    };
    let actions = Actions {
        mark_as_unplayed: cfg.mark_as_unplayed,
        ..Actions::default()
    };
    let trigger = Trigger {
        kind: trigger_kind.to_owned(),
        days,
        played_keep_kind: played_keep.to_owned(),
        count_as_not_played_after: cfg.count_as_not_played_after,
    };
    Some(Rule {
        id: format!("legacy-{media_kind}-{trigger_kind}").to_lowercase(),
        name: format!("Legacy {media_kind} {trigger_kind}"),
        enabled: true,
        trigger,
        filters,
        actions,
    })
}

pub fn load() -> Config {
    let raw = crate::host::get_config();
    let Ok(mut value): Result<Value, _> = serde_json::from_str(&raw) else {
        return Config::default();
    };
    normalize_numbers(&mut value);
    let mut cfg: Config = serde_json::from_value(value.clone()).unwrap_or_else(|e| {
        crate::host::log(
            crate::LogLevel::Error,
            &format!("invalid configuration: {e}"),
        );
        Config::default()
    });
    if cfg.rules.is_empty() && cfg.config_version < 2 {
        let specs = [
            (
                "movies",
                "Movie",
                cfg.keep_movies_for,
                cfg.keep_movies_not_played_for,
                cfg.keep_played_movies.clone(),
                cfg.keep_favorite_movies.clone(),
            ),
            (
                "episodes",
                "Episode",
                cfg.keep_episodes_for,
                cfg.keep_episodes_not_played_for,
                cfg.keep_played_episodes.clone(),
                cfg.keep_favorite_episodes.clone(),
            ),
            (
                "videos",
                "Video",
                cfg.keep_videos_for,
                cfg.keep_videos_not_played_for,
                cfg.keep_played_videos.clone(),
                cfg.keep_favorite_videos.clone(),
            ),
            (
                "audio",
                "Audio",
                cfg.keep_audio_for,
                cfg.keep_audio_not_played_for,
                cfg.keep_played_audio.clone(),
                cfg.keep_favorite_audio.clone(),
            ),
            (
                "audiobooks",
                "AudioBook",
                cfg.keep_audio_books_for,
                cfg.keep_audio_books_not_played_for,
                cfg.keep_played_audio_books.clone(),
                cfg.keep_favorite_audio_books.clone(),
            ),
        ];
        for (_slug, kind, d1, d2, pk, fk) in specs {
            for (trigger_kind, days) in [("Played", d1), ("NotPlayed", d2)] {
                if let Some(rule) = legacy_rule(&cfg, trigger_kind, kind, days, &pk, &fk) {
                    cfg.rules.push(rule);
                }
            }
        }
        cfg.config_version = 2;
    }
    let _ = &mut value;
    cfg
}

pub fn default_json() -> String {
    let cfg = Config {
        server_url: "http://localhost:8096".to_owned(),
        ..Config::default()
    };
    serde_json::to_string_pretty(&cfg).unwrap_or_else(|_| "{}".to_owned())
}

pub fn leaving_soon_fingerprint(cfg: &Config) -> String {
    let mut clone = cfg.clone();
    clone.leaving_soon.notice_generation = String::new();
    clone.server_url.clear();
    clone.api_key.clear();
    serde_json::to_string(&clone).unwrap_or_default()
}
