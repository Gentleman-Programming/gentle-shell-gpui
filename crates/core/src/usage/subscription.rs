//! Provider subscription windows (`lib/shell-usage.ts`): the Codex
//! `wham/usage` and NaN Cloud quota payloads, row grouping and the Codex
//! token's account claim.

use crate::genui::diagram::truncate;
use serde_json::{Map, Value};

use super::finite;
use super::time::{DAY, HOUR, MINUTE, WEEK, clock_text, local_day, parse_iso_ms};

pub const CODEX_PROVIDER: &str = "openai-codex";
pub const OPENAI_PROVIDER: &str = "openai";
pub const ANTHROPIC_PROVIDER: &str = "anthropic";
pub const NAN_PROVIDER: &str = "nan";
const CODEX_MAIN_LIMIT: &str = "codex";
const CODEX_ACCOUNT_CLAIM: &str = "https://api.openai.com/auth";
const NAN_DEFAULT_WINDOW_TOKENS: f64 = 400_000_000.0;
const NAN_DEFAULT_WINDOW_HOURS: f64 = 4.0;

#[derive(Debug, Clone, PartialEq)]
pub struct UsageWindow {
    /// "5h", "week", … Empty for NaN's billing-period allowance.
    pub label: String,
    pub used_percent: f64,
    pub window_seconds: f64,
    /// Unix milliseconds.
    pub reset_at: Option<i64>,
    /// Raw allowance numbers; only NaN reports them.
    pub used: Option<f64>,
    pub budget: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageLimit {
    pub name: String,
    pub windows: Vec<UsageWindow>,
    pub limit_reached: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProviderUsage {
    pub provider: String,
    pub plan: Option<String>,
    pub limits: Vec<UsageLimit>,
    pub fetched_at: i64,
}

pub fn window_label(seconds: i64) -> String {
    if seconds == WEEK {
        "week".into()
    } else if seconds >= DAY && seconds % DAY == 0 {
        format!("{}d", seconds / DAY)
    } else if seconds >= HOUR && seconds % HOUR == 0 {
        format!("{}h", seconds / HOUR)
    } else {
        format!("{}m", (seconds as f64 / MINUTE as f64).round() as i64)
    }
}

/// The catalog's text for a key, in the language in use.
pub type Text<'a> = &'a dyn Fn(&'static str) -> String;

/// A catalog text with each `{name}` replaced by its value.
fn fill(template: String, values: &[(&str, String)]) -> String {
    values.iter().fold(template, |text, (name, value)| {
        text.replace(&format!("{{{name}}}"), value)
    })
}

/// How long until a window resets, in the words of `text`: "resets in 2h 5m".
pub fn format_reset(reset_at: Option<i64>, now: i64, text: Text) -> String {
    let Some(reset_at) = reset_at else {
        return String::new();
    };
    let seconds = (reset_at - now).div_euclid(1000);
    if seconds <= 0 {
        text("usage.reset.now")
    } else if seconds < HOUR {
        let minutes = ((seconds as f64 / MINUTE as f64).round() as i64).max(1);
        fill(
            text("usage.reset.in_minutes"),
            &[("minutes", minutes.to_string())],
        )
    } else if seconds < DAY {
        fill(
            text("usage.reset.in_hours"),
            &[
                ("hours", (seconds / HOUR).to_string()),
                ("minutes", ((seconds % HOUR) / MINUTE).to_string()),
            ],
        )
    } else {
        fill(
            text("usage.reset.in_days"),
            &[
                ("days", (seconds / DAY).to_string()),
                ("hours", ((seconds % DAY) / HOUR).to_string()),
            ],
        )
    }
}

/// "updated just now" / "updated 2m ago": how old a fetch is, for the plan
/// card and the Usage screen.
pub fn updated_ago(fetched_at: i64, now: i64, text: Text) -> String {
    let minutes = (now - fetched_at) / 60_000;
    if minutes < 1 {
        text("usage.card.updated_now")
    } else {
        format!(
            "{} {minutes}{}",
            text("usage.card.updated_prefix"),
            text("usage.card.updated_suffix")
        )
    }
}

/// How alarming one used percent is: calm below 80, warning from 80,
/// danger from 95. The plan-limits chip, the legacy limit chips and the
/// usage meters share these thresholds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitTone {
    Calm,
    Warning,
    Danger,
}

pub fn limit_tone(percent: f64) -> LimitTone {
    if percent >= 95.0 {
        LimitTone::Danger
    } else if percent >= 80.0 {
        LimitTone::Warning
    } else {
        LimitTone::Calm
    }
}

/// The canonical provider id behind a model's provider name: Codex reports
/// as `codex` or `openai-codex` and Claude as `claude`, `anthropic` or
/// `claude-bridge` (Claude Code's subscription through the bridge, whose
/// 5h/7d windows Gentle Shell files under the provider that served the
/// response), so either side of a model-provider → subscription-provider
/// match uses this; anything else matches only its own id
/// ([`same_subscription`]).
pub fn provider_alias(provider: &str) -> Option<&'static str> {
    match provider {
        "codex" | "openai-codex" => Some("codex"),
        "claude" | "anthropic" | "claude-bridge" => Some("claude"),
        "openai" => Some("openai"),
        "nan" => Some("nan"),
        _ => None,
    }
}

/// Words a provider id spells in lower case that read with their own
/// casing: acronyms and the camel-cased names providers write themselves.
const PROVIDER_WORDS: &[&str] = &[
    "AI",
    "API",
    "AWS",
    "GCP",
    "GLM",
    "GPT",
    "LLM",
    "xAI",
    "DeepSeek",
    "GitHub",
    "OpenAI",
    "OpenCode",
    "OpenRouter",
];

/// A readable title for a provider id the app has no title of its own for
/// (a third-party usage source such as `opencode-go` → "OpenCode Go"): the
/// id split on `-`/`_`, each word title-cased unless [`PROVIDER_WORDS`]
/// knows its casing. An id with no words stays as it is.
pub fn humanize_provider_id(id: &str) -> String {
    let mut title = String::with_capacity(id.len());
    for word in id.split(['-', '_']).filter(|word| !word.is_empty()) {
        if !title.is_empty() {
            title.push(' ');
        }
        match PROVIDER_WORDS
            .iter()
            .find(|known| known.eq_ignore_ascii_case(word))
        {
            Some(known) => title.push_str(known),
            None => {
                let mut chars = word.chars();
                if let Some(first) = chars.next() {
                    title.extend(first.to_uppercase());
                    title.push_str(chars.as_str());
                }
            }
        }
    }
    if title.is_empty() {
        id.to_string()
    } else {
        title
    }
}

/// A provider's windows flattened across its limits, most used first (the
/// payload order stands on ties), so a compact view leads with the window
/// that is about to bite.
pub fn windows_most_used(limits: &[UsageLimit]) -> Vec<UsageWindow> {
    let mut windows: Vec<UsageWindow> = limits
        .iter()
        .flat_map(|limit| limit.windows.iter().cloned())
        .collect();
    windows.sort_by(|a, b| b.used_percent.total_cmp(&a.used_percent));
    windows
}

/// Whether a model's provider and a reporting provider draw on the same
/// subscription: the same [`provider_alias`] when both have one, the same id
/// when neither does (a provider Gentle Shell reports under its own name,
/// like a third-party usage source, matches only itself).
pub fn same_subscription(a: &str, b: &str) -> bool {
    match (provider_alias(a), provider_alias(b)) {
        (Some(a), Some(b)) => a == b,
        (None, None) => a == b,
        _ => false,
    }
}

/// The providers a session spends from (Gentle Shell's
/// `usageScopeProviders`): its own model's provider first, then each
/// provider its profile's routes name (orchestrator and agents), in
/// first-seen order and one per subscription. A `provider/id` route names
/// its provider; a bare id names one only through `resolve_bare` (the model
/// catalog, when exactly one provider offers it), so `inherit` (the
/// session's own model) or an ambiguous id adds nothing.
pub fn usage_scope<'a>(
    session_provider: Option<&str>,
    routes: impl IntoIterator<Item = &'a str>,
    resolve_bare: impl Fn(&str) -> Option<String>,
) -> Vec<String> {
    fn add(scope: &mut Vec<String>, provider: &str) {
        if !provider.is_empty() && !scope.iter().any(|seen| same_subscription(seen, provider)) {
            scope.push(provider.to_string());
        }
    }
    let mut scope = Vec::new();
    if let Some(provider) = session_provider {
        add(&mut scope, provider);
    }
    for route in routes {
        let route = route.trim();
        match route.split_once('/') {
            Some((provider, id)) if !provider.is_empty() && !id.is_empty() => {
                add(&mut scope, provider)
            }
            _ if !route.is_empty() => {
                if let Some(provider) = resolve_bare(route) {
                    add(&mut scope, &provider);
                }
            }
            _ => {}
        }
    }
    scope
}

/// One provider of a session's plan limits: its index in the reported
/// list, and the window the composer's button shows for it.
#[derive(Debug, Clone, PartialEq)]
pub struct ScopeUsage {
    pub index: usize,
    pub window: UsageWindow,
}

/// Key of the app's `settings.json`: which limit the composer's plan-limits
/// button shows.
pub const PLAN_CHIP_WINDOW_KEY: &str = "planChipWindow";
/// Key of the app's `settings.json`: whether the button names the limit.
pub const PLAN_CHIP_NAME_KEY: &str = "planChipName";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PlanChipWindow {
    #[default]
    MostUsed,
    FiveHour,
    Weekly,
}

impl PlanChipWindow {
    pub const ALL: [PlanChipWindow; 3] = [
        PlanChipWindow::MostUsed,
        PlanChipWindow::FiveHour,
        PlanChipWindow::Weekly,
    ];

    /// What the settings file calls it.
    pub fn id(self) -> &'static str {
        match self {
            PlanChipWindow::MostUsed => "mostUsed",
            PlanChipWindow::FiveHour => "fiveHour",
            PlanChipWindow::Weekly => "weekly",
        }
    }

    /// The saved value; anything unreadable (or from a newer build) is the
    /// default.
    pub fn from_json(value: &Value) -> PlanChipWindow {
        value
            .as_str()
            .and_then(|text| {
                Self::ALL
                    .into_iter()
                    .find(|choice| choice.id().eq_ignore_ascii_case(text.trim()))
            })
            .unwrap_or_default()
    }

    pub fn to_json(self) -> Value {
        Value::String(self.id().to_string())
    }
}

/// The two window lengths a plan is recognized by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowKind {
    FiveHour,
    Week,
}

/// Which of those a window is. A window without a label (NaN's
/// billing-period allowance) counts down instead of naming a length.
fn window_kind(window: &UsageWindow) -> Option<WindowKind> {
    if window.label.is_empty() {
        return None;
    }
    // Exactly a week: a longer window (OpenCode Go's month) is not weekly.
    if window.label == "week" || window.label == "7d" || window.window_seconds == WEEK as f64 {
        Some(WindowKind::Week)
    } else if window.label == "5h" || window.window_seconds == 5.0 * HOUR as f64 {
        Some(WindowKind::FiveHour)
    } else {
        None
    }
}

/// The window one provider shows on the composer's button: the chosen one
/// (the most used of that length) when the provider reports it, unless
/// another is both past [`limit_tone`]'s warning and more used.
fn chip_window(limits: &[UsageLimit], choice: PlanChipWindow) -> Option<UsageWindow> {
    let windows = windows_most_used(limits);
    let kind = match choice {
        PlanChipWindow::MostUsed => None,
        PlanChipWindow::FiveHour => Some(WindowKind::FiveHour),
        PlanChipWindow::Weekly => Some(WindowKind::Week),
    };
    let top = windows.first()?;
    let chosen = kind.and_then(|kind| windows.iter().find(|w| window_kind(w) == Some(kind)));
    let shown = match chosen {
        Some(chosen)
            if limit_tone(top.used_percent) == LimitTone::Calm
                || top.used_percent <= chosen.used_percent =>
        {
            chosen
        }
        _ => top,
    };
    Some(shown.clone())
}

/// The plan limits a session's [`usage_scope`] shows: for each scope
/// provider, the first reported provider of the same subscription, with the
/// window `choice` picks for it, the most pressing first. Ties keep the scope's order,
/// so the session's own provider leads; a scope provider that reports no
/// windows is left out.
pub fn scope_usage(
    scope: &[String],
    usages: &[ProviderUsage],
    choice: PlanChipWindow,
) -> Vec<ScopeUsage> {
    let mut entries: Vec<ScopeUsage> = scope
        .iter()
        .filter_map(|provider| {
            let index = usages
                .iter()
                .position(|usage| same_subscription(provider, &usage.provider))?;
            let window = chip_window(&usages[index].limits, choice)?;
            Some(ScopeUsage { index, window })
        })
        .collect();
    entries.sort_by(|a, b| b.window.used_percent.total_cmp(&a.window.used_percent));
    entries
}

/// A provider's windows flattened across its limits, shortest first (the
/// payload order stands on ties), so the plan card reads its 5-hour window
/// above its weekly one while the trigger still shows the most-used window.
/// Windows without a declared length (NaN's billing-period allowance has no
/// label, and its `window_seconds` count down to the reset) go last.
pub fn windows_by_length(limits: &[UsageLimit]) -> Vec<UsageWindow> {
    let length = |window: &UsageWindow| {
        if window.window_seconds > 0.0 && !window.label.is_empty() {
            Some(window.window_seconds)
        } else {
            None
        }
    };
    let mut windows: Vec<UsageWindow> = limits
        .iter()
        .flat_map(|limit| limit.windows.iter().cloned())
        .collect();
    // `sort_by` is stable, so ties and the unknown tail keep the payload's
    // order.
    windows.sort_by(|a, b| match (length(a), length(b)) {
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(a), Some(b)) => a.total_cmp(&b),
        (None, None) => std::cmp::Ordering::Equal,
    });
    windows
}

/// A window's row label: friendly for the two windows a plan cares about —
/// a 5-hour window reads "5-hour limit" and a week reads "Weekly · all
/// models" — the payload's own label otherwise, and "period" for NaN's
/// billing-period allowance (whose `window_seconds` counts down to the
/// reset instead of naming a window length).
pub fn window_display_label(window: &UsageWindow, text: Text) -> String {
    if window.label.is_empty() {
        return text("usage.card.period");
    }
    match window_kind(window) {
        Some(WindowKind::Week) => text("usage.window.weekly"),
        Some(WindowKind::FiveHour) => text("usage.window.five_hour"),
        None => window.label.clone(),
    }
}

/// How long a provider's own window name may be on the composer's button.
const SHORT_NAME_CHARS: usize = 12;

/// [`window_display_label`] as short as the composer's button writes it: a
/// provider's own name is cut, so it can't take the model picker's space.
pub fn window_short_label(window: &UsageWindow, text: Text) -> String {
    match window_kind(window) {
        Some(WindowKind::Week) => text("session.plan.short.weekly"),
        Some(WindowKind::FiveHour) => text("session.plan.short.five_hour"),
        None => truncate(&window_display_label(window, text), SHORT_NAME_CHARS),
    }
}

/// When this window resets, in the reader's local clock (`offset_secs` from
/// UTC): a reset later the same local day reads "resets at 5:30 p.m.", a
/// later day reads "resets Sun 6:00 a.m." (a 24-hour clock where the language
/// writes one), and a past or unknown reset says nothing.
pub fn reset_clock_label(reset_at: Option<i64>, now: i64, offset_secs: i64, text: Text) -> String {
    let Some(reset_at) = reset_at.filter(|at| *at > now) else {
        return String::new();
    };
    let time = clock_text(reset_at, offset_secs, text);
    if local_day(reset_at, offset_secs) == local_day(now, offset_secs) {
        fill(text("usage.reset.at"), &[("time", time)])
    } else {
        // 1970-01-01 (day 0) was a Thursday.
        let weekday = weekday(local_day(reset_at, offset_secs));
        fill(
            text("usage.reset.on"),
            &[("day", text(WEEKDAYS[weekday])), ("time", time)],
        )
    }
}

/// The seven day names in the catalog, Sunday first.
const WEEKDAYS: [&str; 7] = [
    "date.weekday.sun",
    "date.weekday.mon",
    "date.weekday.tue",
    "date.weekday.wed",
    "date.weekday.thu",
    "date.weekday.fri",
    "date.weekday.sat",
];

fn weekday(day: i64) -> usize {
    (day + 4).rem_euclid(7) as usize
}

fn parse_codex_window(raw: Option<&Value>, now: i64) -> Option<UsageWindow> {
    let raw = raw?.as_object()?;
    let used = finite(raw.get("used_percent"))?;
    let seconds = finite(raw.get("limit_window_seconds")).filter(|s| *s > 0.0)?;
    let reset_at = match (
        raw.get("reset_at").and_then(Value::as_f64),
        raw.get("reset_after_seconds").and_then(Value::as_f64),
    ) {
        (Some(at), _) => Some((at * 1000.0) as i64),
        (None, Some(after)) => Some(now + (after * 1000.0) as i64),
        _ => None,
    };
    Some(UsageWindow {
        label: window_label(seconds.round() as i64),
        used_percent: used,
        window_seconds: seconds,
        reset_at,
        used: None,
        budget: None,
    })
}

fn parse_codex_rate_limit(name: &str, raw: Option<&Value>, now: i64) -> Option<UsageLimit> {
    let raw = raw?.as_object()?;
    let windows: Vec<UsageWindow> = [raw.get("primary_window"), raw.get("secondary_window")]
        .into_iter()
        .filter_map(|window| parse_codex_window(window, now))
        .collect();
    if windows.is_empty() {
        return None;
    }
    Some(UsageLimit {
        name: name.to_string(),
        windows,
        limit_reached: raw.get("limit_reached") == Some(&Value::Bool(true)),
    })
}

/// The `wham/usage` payload: the main Codex limit plus any additional ones.
pub fn parse_codex_usage(payload: &Value, now: i64) -> ProviderUsage {
    let mut limits = Vec::new();
    if let Some(main) = parse_codex_rate_limit(CODEX_MAIN_LIMIT, payload.get("rate_limit"), now) {
        limits.push(main);
    }
    for extra in payload
        .get("additional_rate_limits")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let name = extra
            .get("limit_name")
            .and_then(Value::as_str)
            .unwrap_or("limit");
        if let Some(limit) = parse_codex_rate_limit(name, extra.get("rate_limit"), now) {
            limits.push(limit);
        }
    }
    ProviderUsage {
        provider: CODEX_PROVIDER.into(),
        plan: payload
            .get("plan_type")
            .and_then(Value::as_str)
            .map(str::to_string),
        limits,
        fetched_at: now,
    }
}

fn quota_timestamp(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(n) => n
            .as_f64()
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| (v * 1000.0) as i64),
        Value::String(s) => parse_iso_ms(s),
        _ => None,
    }
}

fn quota_number(value: Option<&Value>, positive: bool) -> Option<f64> {
    let v = finite(value)?;
    if positive {
        (v > 0.0).then_some(v)
    } else {
        (v >= 0.0).then_some(v)
    }
}

fn nan_rolling_window(raw: &Map<String, Value>) -> Option<UsageWindow> {
    let used = quota_number(raw.get("windowTokensUsed"), false)?;
    let budget = quota_number(raw.get("fullWindowTokens"), true)
        .or_else(|| quota_number(raw.get("windowTokens"), true))
        .unwrap_or(NAN_DEFAULT_WINDOW_TOKENS);
    let hours = quota_number(raw.get("windowHours"), true).unwrap_or(NAN_DEFAULT_WINDOW_HOURS);
    let seconds = hours * HOUR as f64;
    Some(UsageWindow {
        label: window_label(seconds.round() as i64),
        used_percent: used / budget * 100.0,
        window_seconds: seconds,
        reset_at: quota_timestamp(raw.get("windowResetsAt")),
        used: None,
        budget: None,
    })
}

/// NaN Cloud's quota payload: one billing-period allowance per metered model
/// plus its rolling window. A metered model whose usage is unreadable makes
/// the whole read empty (schema drift), exactly like the source.
pub fn parse_nan_quota(payload: &Value, now: i64) -> ProviderUsage {
    let empty = |limits| ProviderUsage {
        provider: NAN_PROVIDER.into(),
        plan: None,
        limits,
        fetched_at: now,
    };
    let fallback_reset = quota_timestamp(payload.get("periodEnd"));
    let mut limits = Vec::new();
    for entry in payload
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(model) = entry.as_object() else {
            continue;
        };
        let Some(name) = model
            .get("model")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(allowance) = quota_number(model.get("fullCap"), true)
            .or_else(|| quota_number(model.get("cap"), true))
        else {
            continue;
        };
        let Some(tokens_used) = quota_number(model.get("tokensUsed"), false) else {
            return empty(Vec::new());
        };
        let reset_at = quota_timestamp(model.get("periodEnd")).or(fallback_reset);
        let mut windows = vec![UsageWindow {
            label: String::new(),
            used_percent: tokens_used / allowance * 100.0,
            window_seconds: reset_at
                .map_or(0.0, |at| ((at - now) as f64 / 1000.0).round().max(0.0)),
            reset_at,
            used: Some(tokens_used),
            budget: Some(allowance),
        }];
        windows.extend(nan_rolling_window(model));
        limits.push(UsageLimit {
            name: name.to_string(),
            windows,
            limit_reached: tokens_used >= allowance,
        });
    }
    empty(limits)
}

fn raw_allowance(limit: &UsageLimit) -> Option<(f64, f64)> {
    let first = limit.windows.first()?;
    match (first.used, first.budget) {
        (Some(used), Some(budget)) if budget > 0.0 => Some((used, budget)),
        _ => None,
    }
}

/// The leading alphabetic run of a model id: `glm5.3-flash` → `glm`.
pub fn model_family(model_id: &str) -> String {
    let run: String = model_id
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect();
    if run.is_empty() {
        model_id.to_lowercase()
    } else {
        run.to_lowercase()
    }
}

/// NaN rows: families together, families by Σused/Σbudget, members most used
/// first. Providers without raw allowances keep their payload order.
pub fn group_usage_limits(limits: &[UsageLimit]) -> Vec<UsageLimit> {
    if limits.is_empty() || !limits.iter().all(|l| raw_allowance(l).is_some()) {
        return limits.to_vec();
    }
    let percent = |l: &UsageLimit| l.windows.first().map_or(0.0, |w| w.used_percent);
    let mut families: Vec<(String, Vec<UsageLimit>)> = Vec::new();
    for limit in limits {
        let family = model_family(&limit.name);
        match families.iter_mut().find(|(f, _)| *f == family) {
            Some((_, members)) => members.push(limit.clone()),
            None => families.push((family, vec![limit.clone()])),
        }
    }
    let mut ranked: Vec<(f64, Vec<UsageLimit>)> = families
        .into_iter()
        .map(|(_, mut members)| {
            members.sort_by(|a, b| percent(b).total_cmp(&percent(a)));
            let (used, budget) = members
                .iter()
                .filter_map(raw_allowance)
                .fold((0.0, 0.0), |(u, b), (mu, mb)| (u + mu, b + mb));
            let share = if budget > 0.0 {
                used / budget * 100.0
            } else {
                percent(&members[0])
            };
            (share, members)
        })
        .collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    ranked
        .into_iter()
        .flat_map(|(_, members)| members)
        .collect()
}

fn base64url_decode(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let (mut buffer, mut bits) = (0u32, 0u32);
    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' => break,
            _ => return None,
        } as u32;
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// The ChatGPT account id claim inside a Codex access token.
pub fn account_id_from_token(token: &str) -> Option<String> {
    let mut parts = token.split('.');
    let (Some(_), Some(payload), Some(_), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    let claims: Value = serde_json::from_slice(&base64url_decode(payload)?).ok()?;
    claims
        .get(CODEX_ACCOUNT_CLAIM)?
        .get("chatgpt_account_id")?
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::PlanChipWindow::{self, FiveHour, MostUsed, Weekly};
    use super::{
        LimitTone, ProviderUsage, UsageLimit, UsageWindow, format_reset, group_usage_limits,
        humanize_provider_id, limit_tone, parse_codex_usage, parse_nan_quota, provider_alias,
        reset_clock_label, same_subscription, scope_usage, updated_ago, usage_scope,
        window_display_label, window_short_label, windows_by_length, windows_most_used,
    };
    use crate::usage::time::{DAY, HOUR, MINUTE, WEEK, days_from_civil, parse_iso_ms};
    use serde_json::Value;
    use serde_json::json;

    const NOW: i64 = 1_762_400_000_000;

    /// The words each key is drawn with in one language.
    fn read(language: &'static str) -> impl Fn(&'static str) -> String {
        let catalog = crate::locale::Catalog::builtin();
        move |key| catalog.text(language, key).to_string()
    }

    fn window(label: &str, percent: f64) -> UsageWindow {
        UsageWindow {
            label: label.into(),
            used_percent: percent,
            window_seconds: 0.0,
            reset_at: None,
            used: None,
            budget: None,
        }
    }

    fn window_len(label: &str, percent: f64, seconds: f64) -> UsageWindow {
        UsageWindow {
            window_seconds: seconds,
            ..window(label, percent)
        }
    }

    #[test]
    fn tone_thresholds_are_80_and_95() {
        assert_eq!(limit_tone(0.0), LimitTone::Calm);
        assert_eq!(limit_tone(79.0), LimitTone::Calm);
        assert_eq!(limit_tone(79.9), LimitTone::Calm);
        assert_eq!(limit_tone(80.0), LimitTone::Warning);
        assert_eq!(limit_tone(94.0), LimitTone::Warning);
        assert_eq!(limit_tone(94.9), LimitTone::Warning);
        assert_eq!(limit_tone(95.0), LimitTone::Danger);
        assert_eq!(limit_tone(100.0), LimitTone::Danger);
    }

    #[test]
    fn provider_aliases_match_the_same_account() {
        assert_eq!(provider_alias("codex"), Some("codex"));
        assert_eq!(provider_alias("openai-codex"), Some("codex"));
        assert_eq!(provider_alias("claude"), Some("claude"));
        assert_eq!(provider_alias("anthropic"), Some("claude"));
        assert_eq!(provider_alias("claude-bridge"), Some("claude"));
        assert_eq!(provider_alias("openai"), Some("openai"));
        assert_eq!(provider_alias("nan"), Some("nan"));
        assert_eq!(provider_alias("deepseek"), None);
        assert_eq!(provider_alias(""), None);
    }

    #[test]
    fn provider_ids_without_a_title_read_as_words() {
        assert_eq!(humanize_provider_id("opencode-go"), "OpenCode Go");
        assert_eq!(humanize_provider_id("github_copilot"), "GitHub Copilot");
        assert_eq!(humanize_provider_id("zai-glm-api"), "Zai GLM API");
        assert_eq!(humanize_provider_id("deepseek"), "DeepSeek");
        assert_eq!(humanize_provider_id("acme--quota"), "Acme Quota");
        assert_eq!(humanize_provider_id("-"), "-");
    }

    #[test]
    fn reset_clock_speaks_the_local_day() {
        // 2025-11-06 is a Thursday; 2025-11-07 a Friday.
        let en = read("en");
        let day = days_from_civil(2025, 11, 6);
        let now = day * DAY * 1000 + (10 * HOUR + 30 * MINUTE) * 1000;
        // Same local day: a plain clock time.
        assert_eq!(
            reset_clock_label(Some(now + 7 * HOUR * 1000), now, 0, &en),
            "resets at 5:30 p.m."
        );
        // A later day: short weekday first.
        assert_eq!(
            reset_clock_label(
                Some(now + DAY * 1000 - (4 * HOUR + 30 * MINUTE) * 1000),
                now,
                0,
                &en
            ),
            "resets Fri 6:00 a.m."
        );
        // Midnight reads as 12 a.m., noon as 12 p.m.
        assert_eq!(
            reset_clock_label(
                Some(now + DAY * 1000 + 13 * HOUR * 1000 + 30 * MINUTE * 1000),
                now,
                0,
                &en
            ),
            "resets Sat 12:00 a.m."
        );
        assert_eq!(
            reset_clock_label(Some(now + 2 * HOUR * 1000), now, 0, &en),
            "resets at 12:30 p.m."
        );
        // A past or unknown reset says nothing.
        assert_eq!(reset_clock_label(Some(now - 1), now, 0, &en), "");
        assert_eq!(reset_clock_label(Some(now), now, 0, &en), "");
        assert_eq!(reset_clock_label(None, now, 0, &en), "");
        // The offset moves the local day: 10:30 UTC with a -5h offset is
        // 5:30 a.m. local, and a 17:30 UTC reset lands on the same local day.
        let offset = -5 * HOUR;
        assert_eq!(
            reset_clock_label(Some(now + 7 * HOUR * 1000), now, offset, &en),
            "resets at 12:30 p.m."
        );
        // Just before local midnight: the reset lands on the next day.
        let utc_now = day * DAY * 1000 + 3 * HOUR * 1000; // local 22:00 the day before
        assert_eq!(
            reset_clock_label(
                Some(day * DAY * 1000 + 9 * HOUR * 1000),
                utc_now,
                offset,
                &en
            ),
            "resets Thu 4:00 a.m."
        );
    }

    #[test]
    fn reset_clock_in_spanish_uses_a_24_hour_clock_and_spanish_weekdays() {
        let es = read("es");
        let day = days_from_civil(2025, 11, 6);
        let now = day * DAY * 1000 + (10 * HOUR + 30 * MINUTE) * 1000;
        let at = |seconds: i64| Some(now + seconds * 1000);
        // Same local day.
        assert_eq!(
            reset_clock_label(at(7 * HOUR), now, 0, &es),
            "se reinicia a las 17:30"
        );
        assert_eq!(
            reset_clock_label(at(8 * HOUR + 40 * MINUTE), now, -5 * HOUR, &es),
            "se reinicia a las 14:10"
        );
        // Another weekday: the Spanish short name, then the clock.
        assert_eq!(
            reset_clock_label(at(DAY - (4 * HOUR + 30 * MINUTE)), now, 0, &es),
            "se reinicia vie 6:00"
        );
        assert_eq!(
            reset_clock_label(at(2 * DAY), now, 0, &es),
            "se reinicia sáb 10:30"
        );
        assert_eq!(
            reset_clock_label(at(DAY + 13 * HOUR + 30 * MINUTE), now, 0, &es),
            "se reinicia sáb 0:00"
        );
        // Past or unknown: nothing, in any language.
        assert_eq!(reset_clock_label(at(-1), now, 0, &es), "");
        assert_eq!(reset_clock_label(None, now, 0, &es), "");
    }

    #[test]
    fn relative_resets_read_in_both_languages() {
        let (en, es) = (read("en"), read("es"));
        let at = |seconds: i64| Some(NOW + seconds * 1000);
        let cases = [
            (at(-1), "resets now", "se reinicia ahora"),
            (at(0), "resets now", "se reinicia ahora"),
            (at(30 * MINUTE), "resets in 30m", "se reinicia en 30 min"),
            (
                at(2 * HOUR + 5 * MINUTE),
                "resets in 2h 5m",
                "se reinicia en 2 h 5 min",
            ),
            (
                at(3 * DAY + 4 * HOUR),
                "resets in 3d 4h",
                "se reinicia en 3 d 4 h",
            ),
        ];
        for (reset, english, spanish) in cases {
            assert_eq!(format_reset(reset, NOW, &en), english);
            assert_eq!(format_reset(reset, NOW, &es), spanish);
        }
        assert_eq!(format_reset(None, NOW, &en), "");
        assert_eq!(format_reset(None, NOW, &es), "");
    }

    #[test]
    fn updated_notes_read_in_both_languages() {
        let (en, es) = (read("en"), read("es"));
        assert_eq!(updated_ago(NOW - 30_000, NOW, &en), "updated just now");
        assert_eq!(
            updated_ago(NOW - 30_000, NOW, &es),
            "actualizado hace instantes"
        );
        assert_eq!(updated_ago(NOW - 2 * 60_000, NOW, &en), "updated 2m ago");
        assert_eq!(
            updated_ago(NOW - 2 * 60_000, NOW, &es),
            "actualizado hace 2 min"
        );
    }

    #[test]
    fn windows_order_most_used_first() {
        let limits = vec![
            UsageLimit {
                name: "prompts".into(),
                windows: vec![window("5h", 42.0), window("week", 10.0)],
                limit_reached: false,
            },
            UsageLimit {
                name: "codex".into(),
                windows: vec![window("1d", 77.5), window("5h", 42.0)],
                limit_reached: false,
            },
        ];
        let ordered: Vec<f64> = windows_most_used(&limits)
            .iter()
            .map(|w| w.used_percent)
            .collect();
        assert_eq!(ordered, vec![77.5, 42.0, 42.0, 10.0]);
        assert!(windows_most_used(&[]).is_empty());
    }

    #[test]
    fn windows_order_shortest_first_with_unknown_last() {
        let limits = vec![
            UsageLimit {
                name: "prompts".into(),
                windows: vec![
                    window_len("week", 10.0, WEEK as f64),
                    window_len("5h", 42.0, 5.0 * HOUR as f64),
                ],
                limit_reached: false,
            },
            UsageLimit {
                name: "codex".into(),
                windows: vec![
                    window_len("1d", 77.5, DAY as f64),
                    window_len("4h", 3.0, 4.0 * HOUR as f64),
                ],
                limit_reached: false,
            },
        ];
        let ordered: Vec<String> = windows_by_length(&limits)
            .iter()
            .map(|w| w.label.clone())
            .collect();
        assert_eq!(ordered, ["4h", "5h", "1d", "week"], "shortest first");
        // Windows without a length (NaN's billing-period allowance) go last,
        // in the payload's order.
        let with_unknown = vec![UsageLimit {
            name: "glm".into(),
            windows: vec![
                window_len("4h", 3.0, 4.0 * HOUR as f64),
                window("", 25.0),
                window_len("1d", 77.5, DAY as f64),
            ],
            limit_reached: false,
        }];
        let ordered: Vec<String> = windows_by_length(&with_unknown)
            .iter()
            .map(|w| w.label.clone())
            .collect();
        assert_eq!(ordered, ["4h", "1d", ""], "unknown lengths last");
        assert!(windows_by_length(&[]).is_empty());
    }

    #[test]
    fn window_labels_speak_like_the_plan_card() {
        let en = read("en");
        // The two windows Claude reports read like the plan, everything else
        // keeps the payload's label ("period" for NaN's billing-period
        // allowance, whose `window_seconds` counts down instead).
        assert_eq!(
            window_display_label(&window("5h", 0.0), &en),
            "5-hour limit"
        );
        assert_eq!(
            window_display_label(&window("week", 0.0), &en),
            "Weekly · all models"
        );
        assert_eq!(
            window_display_label(&window("7d", 0.0), &en),
            "Weekly · all models"
        );
        assert_eq!(window_display_label(&window("1d", 0.0), &en), "1d");
        assert_eq!(window_display_label(&window("4h", 0.0), &en), "4h");
        assert_eq!(window_display_label(&window("", 0.0), &en), "period");
        // NaN's billing-period allowance keeps "period" even when its
        // remaining time coincides with a window length: only a payload that
        // names the window gets the friendly name.
        let five_hours_left = UsageWindow {
            window_seconds: 5.0 * HOUR as f64,
            ..window("", 0.0)
        };
        assert_eq!(window_display_label(&five_hours_left, &en), "period");
        // A month is not a week, however long its window.
        assert_eq!(
            window_display_label(&window_len("month", 0.0, 30.0 * DAY as f64), &en),
            "month"
        );
        assert_eq!(
            window_display_label(&window_len("168h", 0.0, WEEK as f64), &en),
            "Weekly · all models"
        );
    }

    #[test]
    fn window_labels_in_spanish() {
        let es = read("es");
        assert_eq!(
            window_display_label(&window("5h", 0.0), &es),
            "Límite de 5 horas"
        );
        assert_eq!(
            window_display_label(&window("week", 0.0), &es),
            "Semanal · todos los modelos"
        );
        assert_eq!(window_display_label(&window("", 0.0), &es), "período");
        // The payload's own label is not ours to translate.
        assert_eq!(window_display_label(&window("4h", 0.0), &es), "4h");
        assert_eq!(
            window_display_label(&window_len("month", 0.0, 30.0 * DAY as f64), &es),
            "month"
        );
    }

    #[test]
    fn saved_choices_round_trip_and_unknown_ones_read_as_most_used() {
        assert_eq!(PlanChipWindow::default(), PlanChipWindow::MostUsed);
        assert_eq!(
            PlanChipWindow::ALL.map(PlanChipWindow::id),
            ["mostUsed", "fiveHour", "weekly"]
        );
        for choice in PlanChipWindow::ALL {
            assert_eq!(PlanChipWindow::from_json(&choice.to_json()), choice);
        }
        for unreadable in [json!("monthly"), json!(""), json!(5), Value::Null] {
            assert_eq!(
                PlanChipWindow::from_json(&unreadable),
                PlanChipWindow::MostUsed
            );
        }
    }

    #[test]
    fn short_window_names_read_in_both_languages() {
        let (en, es) = (read("en"), read("es"));
        let cases = [
            (window("5h", 0.0), "5h", "5h"),
            (window("week", 0.0), "Weekly", "Semanal"),
            (window_len("168h", 0.0, WEEK as f64), "Weekly", "Semanal"),
            (window("month", 0.0), "month", "month"),
            (window("", 0.0), "period", "período"),
        ];
        for (window, english, spanish) in cases {
            assert_eq!(window_short_label(&window, &en), english);
            assert_eq!(window_short_label(&window, &es), spanish);
        }
    }

    #[test]
    fn a_long_window_name_is_cut_on_the_button_only() {
        let twelve = window("ñ23456789012", 0.0);
        assert_eq!(window_short_label(&twelve, &read("en")), "ñ23456789012");
        let thirteen = window("ñ234567890123", 0.0);
        assert_eq!(window_short_label(&thirteen, &read("en")), "ñ2345678901…");
        assert_eq!(
            window_display_label(&thirteen, &read("en")),
            "ñ234567890123"
        );
    }

    #[test]
    fn codex_usage_parses_main_and_additional_limits() {
        let payload = json!({
            "plan_type": "plus",
            "rate_limit": {
                "allowed": true,
                "limit_reached": false,
                "primary_window": { "used_percent": 42, "limit_window_seconds": 18000, "reset_after_seconds": 3600, "reset_at": 1_762_403_600 },
                "secondary_window": { "used_percent": 81.5, "limit_window_seconds": 604800, "reset_after_seconds": 7200 }
            },
            "additional_rate_limits": [
                { "limit_name": "codex_other", "rate_limit": { "limit_reached": true, "primary_window": { "used_percent": 100, "limit_window_seconds": 86400 } } },
                { "limit_name": "empty", "rate_limit": { "primary_window": null, "secondary_window": null } },
                { "rate_limit": { "primary_window": { "used_percent": 5, "limit_window_seconds": 0 } } }
            ]
        });
        let usage = parse_codex_usage(&payload, NOW);
        assert_eq!(usage.provider, "openai-codex");
        assert_eq!(usage.plan.as_deref(), Some("plus"));
        assert_eq!(usage.limits.len(), 2);
        let main = &usage.limits[0];
        assert_eq!(main.name, "codex");
        assert!(!main.limit_reached);
        assert_eq!(main.windows[0].label, "5h");
        assert_eq!(main.windows[0].used_percent, 42.0);
        assert_eq!(
            main.windows[0].reset_at,
            Some(1_762_403_600_000),
            "reset_at wins over reset_after_seconds"
        );
        assert_eq!(main.windows[1].label, "week");
        assert_eq!(main.windows[1].reset_at, Some(NOW + 7_200_000));
        let extra = &usage.limits[1];
        assert_eq!(extra.name, "codex_other");
        assert!(extra.limit_reached);
        assert_eq!(extra.windows[0].label, "1d");
        assert_eq!(extra.windows[0].reset_at, None);
        assert!(parse_codex_usage(&Value::Null, NOW).limits.is_empty());
    }

    #[test]
    fn nan_quota_parses_period_and_rolling_windows() {
        let payload = json!({
            "periodEnd": "2025-11-30T00:00:00.000Z",
            "models": [
                { "model": "glm5.2", "cap": 500, "fullCap": 1000, "tokensUsed": 250,
                  "windowHours": 4, "fullWindowTokens": 200, "windowTokensUsed": 50, "windowResetsAt": 1_762_401_000 },
                { "model": "kimi-k2", "cap": 100, "tokensUsed": 100, "periodEnd": "2025-11-20T00:00:00Z" },
                { "model": "free-model", "tokensUsed": 9 },
                { "model": "", "cap": 10, "tokensUsed": 1 },
                "junk"
            ]
        });
        let usage = parse_nan_quota(&payload, NOW);
        assert_eq!(usage.provider, "nan");
        assert_eq!(
            usage.limits.len(),
            2,
            "unmetered and nameless models are skipped"
        );
        let glm = &usage.limits[0];
        assert_eq!(glm.name, "glm5.2");
        assert_eq!(glm.windows[0].label, "");
        assert_eq!(
            glm.windows[0].used_percent, 25.0,
            "fullCap is the allowance"
        );
        assert_eq!(glm.windows[0].budget, Some(1000.0));
        assert_eq!(
            glm.windows[0].reset_at,
            parse_iso_ms("2025-11-30T00:00:00Z"),
            "falls back to the payload periodEnd"
        );
        assert_eq!(glm.windows[1].label, "4h");
        assert_eq!(glm.windows[1].used_percent, 25.0);
        assert_eq!(glm.windows[1].reset_at, Some(1_762_401_000_000));
        assert!(!glm.limit_reached);
        let kimi = &usage.limits[1];
        assert!(kimi.limit_reached);
        assert_eq!(kimi.windows.len(), 1);
        assert_eq!(
            kimi.windows[0].reset_at,
            parse_iso_ms("2025-11-20T00:00:00Z")
        );

        // Rolling defaults: 400M tokens over 4h.
        let defaults = parse_nan_quota(
            &json!({ "models": [{ "model": "m", "cap": 10, "tokensUsed": 0, "windowTokensUsed": 40_000_000 }] }),
            NOW,
        );
        assert_eq!(defaults.limits[0].windows[1].used_percent, 10.0);
        assert_eq!(defaults.limits[0].windows[1].label, "4h");

        // A metered model with unreadable usage is drift: the whole read is empty.
        let drift = json!({ "models": [{ "model": "a", "cap": 10, "tokensUsed": 1 }, { "model": "b", "cap": 10, "tokensUsed": "x" }] });
        assert!(parse_nan_quota(&drift, NOW).limits.is_empty());

        // Grouping: kimi (100%) family before glm (25%).
        let grouped = group_usage_limits(&usage.limits);
        assert_eq!(grouped[0].name, "kimi-k2");
    }

    fn usage(provider: &str, windows: Vec<UsageWindow>) -> ProviderUsage {
        ProviderUsage {
            provider: provider.into(),
            plan: None,
            limits: vec![UsageLimit {
                name: provider.into(),
                windows,
                limit_reached: false,
            }],
            fetched_at: NOW,
        }
    }

    #[test]
    fn a_mixed_profile_scopes_every_routed_provider_once() {
        let catalog = |id: &str| (id == "gpt-5").then(|| "openai-codex".to_string());
        let scope = usage_scope(
            Some("claude-bridge"),
            [
                "claude-bridge/claude-opus",
                "opencode-go/glm-5",
                // The session's own model: nothing more.
                "inherit",
                // The same Claude plan under another name.
                "anthropic/claude-sonnet",
                // A bare id the catalog names exactly one provider for.
                "gpt-5",
                "opencode-go/kimi-k2",
            ],
            catalog,
        );
        assert_eq!(scope, ["claude-bridge", "opencode-go", "openai-codex"]);

        // A single-provider profile scopes only the session's provider.
        let single = usage_scope(
            Some("anthropic"),
            [
                "claude-bridge/claude-opus",
                "inherit",
                "claude/claude-haiku",
            ],
            |_| None,
        );
        assert_eq!(single, ["anthropic"]);
        // No model yet and no profile: nothing to show.
        assert!(usage_scope(None, [], |_| None).is_empty());
    }

    #[test]
    fn providers_match_by_alias_or_by_their_own_id() {
        assert!(same_subscription("claude-bridge", "anthropic"));
        assert!(same_subscription("openai-codex", "codex"));
        assert!(same_subscription("opencode-go", "opencode-go"));
        assert!(!same_subscription("opencode-go", "opencode"));
        assert!(!same_subscription("codex", "openai"));
    }

    #[test]
    fn scope_usage_puts_the_most_pressing_provider_first() {
        let usages = [
            usage("nan", vec![window("4h", 99.0)]),
            usage(
                "opencode-go",
                vec![
                    window("5h", 4.0),
                    window("week", 11.0),
                    window("month", 61.0),
                ],
            ),
            usage("anthropic", vec![window("5h", 24.0), window("week", 5.0)]),
        ];
        let scope = ["claude-bridge".to_string(), "opencode-go".to_string()];
        let entries = scope_usage(&scope, &usages, MostUsed);
        // Only scope providers: NaN reports, but the profile never routes there.
        assert_eq!(
            entries
                .iter()
                .map(|entry| (
                    usages[entry.index].provider.as_str(),
                    entry.window.label.as_str()
                ))
                .collect::<Vec<_>>(),
            [("opencode-go", "month"), ("anthropic", "5h")]
        );

        // On a tie the session's own provider (first in scope) leads.
        let tied = [
            usage("opencode-go", vec![window("5h", 24.0)]),
            usage("anthropic", vec![window("5h", 24.0)]),
        ];
        let entries = scope_usage(&scope, &tied, MostUsed);
        assert_eq!(tied[entries[0].index].provider, "anthropic");

        // A single-provider scope is one entry, as before.
        let entries = scope_usage(&scope[..1], &usages, MostUsed);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].window.used_percent, 24.0);
    }

    #[test]
    fn scope_providers_without_windows_are_left_out() {
        let scope = [
            "claude-bridge".to_string(),
            "opencode-go".to_string(),
            "openai-codex".to_string(),
        ];
        // opencode-go reports no windows; Codex reports nothing at all.
        let usages = [
            usage("opencode-go", Vec::new()),
            usage("claude", vec![window("5h", 30.0)]),
        ];
        let entries = scope_usage(&scope, &usages, MostUsed);
        assert_eq!(entries.len(), 1);
        assert_eq!(usages[entries[0].index].provider, "claude");
        assert!(scope_usage(&scope, &[], MostUsed).is_empty());
    }

    /// A 5-hour and a weekly window at these percents, plus a month at 1%.
    fn plan(five_hour: f64, week: f64) -> [ProviderUsage; 1] {
        [usage(
            "claude",
            vec![
                window_len("5h", five_hour, 5.0 * HOUR as f64),
                window_len("week", week, WEEK as f64),
                window_len("month", 1.0, 30.0 * DAY as f64),
            ],
        )]
    }

    /// The label and percent the button shows for a single provider.
    fn shown(usages: &[ProviderUsage], choice: PlanChipWindow) -> Vec<(String, f64)> {
        scope_usage(&["claude".to_string()], usages, choice)
            .into_iter()
            .map(|entry| (entry.window.label, entry.window.used_percent))
            .collect()
    }

    fn one(label: &str, percent: f64) -> Vec<(String, f64)> {
        vec![(label.to_string(), percent)]
    }

    #[test]
    fn the_chosen_window_is_shown_when_the_provider_has_it() {
        let usages = plan(2.0, 11.0);
        assert_eq!(shown(&usages, MostUsed), one("week", 11.0));
        assert_eq!(shown(&usages, FiveHour), one("5h", 2.0));
        let usages = plan(40.0, 11.0);
        assert_eq!(shown(&usages, Weekly), one("week", 11.0));
        // A window is recognized by its length too, whatever its label.
        let by_length = [usage(
            "claude",
            vec![
                window_len("primary", 3.0, 5.0 * HOUR as f64),
                window_len("secondary", 9.0, WEEK as f64),
            ],
        )];
        assert_eq!(shown(&by_length, FiveHour), one("primary", 3.0));
        assert_eq!(shown(&by_length, Weekly), one("secondary", 9.0));
    }

    #[test]
    fn a_provider_without_the_chosen_window_shows_its_most_used() {
        let usages = [usage(
            "claude",
            vec![window("1d", 7.0), window("month", 61.0)],
        )];
        assert_eq!(shown(&usages, FiveHour), one("month", 61.0));
        assert_eq!(shown(&usages, Weekly), one("month", 61.0));
        // NaN's billing period counts down, so it is never a 5-hour window.
        let period = [usage(
            "claude",
            vec![window_len("", 3.0, 5.0 * HOUR as f64), window("4h", 30.0)],
        )];
        assert_eq!(shown(&period, FiveHour), one("4h", 30.0));
    }

    #[test]
    fn a_more_used_window_takes_over_from_80_percent() {
        assert_eq!(shown(&plan(2.0, 79.0), FiveHour), one("5h", 2.0));
        assert_eq!(shown(&plan(2.0, 79.9), FiveHour), one("5h", 2.0));
        assert_eq!(shown(&plan(2.0, 80.0), FiveHour), one("week", 80.0));
        assert_eq!(shown(&plan(96.0, 2.0), Weekly), one("5h", 96.0));
        // The chosen window is the higher one, or level with the other: kept.
        assert_eq!(shown(&plan(90.0, 85.0), FiveHour), one("5h", 90.0));
        assert_eq!(shown(&plan(85.0, 85.0), Weekly), one("week", 85.0));
    }

    #[test]
    fn several_windows_of_the_chosen_length_show_the_most_used() {
        let mut usages = vec![usage("claude", vec![window("5h", 10.0)])];
        usages[0].limits.push(UsageLimit {
            name: "extra".into(),
            windows: vec![window("5h", 30.0), window("1d", 50.0)],
            limit_reached: false,
        });
        assert_eq!(shown(&usages, FiveHour), one("5h", 30.0));
    }

    #[test]
    fn no_windows_show_nothing_whatever_the_choice() {
        let usages = [usage("claude", Vec::new())];
        for choice in PlanChipWindow::ALL {
            assert!(shown(&usages, choice).is_empty());
        }
    }

    #[test]
    fn providers_order_by_the_window_each_one_shows() {
        let usages = [
            usage("anthropic", vec![window("5h", 10.0), window("week", 70.0)]),
            usage("opencode-go", vec![window("5h", 40.0), window("week", 2.0)]),
        ];
        let scope = ["anthropic".to_string(), "opencode-go".to_string()];
        let order = |choice| {
            scope_usage(&scope, &usages, choice)
                .into_iter()
                .map(|entry| (entry.index, entry.window.used_percent))
                .collect::<Vec<_>>()
        };
        assert_eq!(order(MostUsed), [(0, 70.0), (1, 40.0)]);
        assert_eq!(order(FiveHour), [(1, 40.0), (0, 10.0)]);
        assert_eq!(order(Weekly), [(0, 70.0), (1, 2.0)]);
    }
}
