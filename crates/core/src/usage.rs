//! Token usage read from Claude Code transcripts (`docs/usage.md`): one transcript line in, the numbers out.
//!
//! Every assistant line of a transcript carries the API response's `usage`. A response with several content blocks is
//! written once per block with the same numbers, so the response's id is the key that makes every read idempotent.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::AddAssign;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::names::kept_text;
use crate::vocabulary::{Role, UsageRole};

/// The model Claude Code names on lines it wrote itself (an interrupted turn, an error), which spent nothing.
const SYNTHETIC_MODEL: &str = "<synthetic>";

/// The folder Claude Code writes a session's subagent transcripts under: `<session id>/subagents/`.
const SUBAGENTS_DIR: &str = "subagents";

/// The prefix of a subagent transcript's file name: `agent-<id>.jsonl`.
const AGENT_PREFIX: &str = "agent-";

/// The token counts of one response, or the sum of many.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Tokens {
    /// Uncached input.
    pub input: u64,
    /// Cache writes that live five minutes.
    pub cache_write_5m: u64,
    /// Cache writes that live an hour.
    pub cache_write_1h: u64,
    /// Cache reads.
    pub cache_read: u64,
    /// Output, thinking included.
    pub output: u64,
    /// The thinking part of the output.
    pub thinking: u64,
    /// Server web searches, as requests.
    pub web_searches: u64,
    /// Server web fetches, as requests.
    pub web_fetches: u64,
}

impl Tokens {
    /// Every token, input of each kind plus output; web requests are not tokens and thinking is inside output.
    #[must_use]
    pub const fn total(&self) -> u64 {
        self.input
            .saturating_add(self.cache_write_5m)
            .saturating_add(self.cache_write_1h)
            .saturating_add(self.cache_read)
            .saturating_add(self.output)
    }

    /// The context a response read: input of every kind, cache reads and writes included.
    #[must_use]
    pub const fn context(&self) -> u64 {
        self.input
            .saturating_add(self.cache_write_5m)
            .saturating_add(self.cache_write_1h)
            .saturating_add(self.cache_read)
    }

    /// Cache reads per thousand input tokens of every kind, none when there was no input.
    #[must_use]
    pub const fn cache_hit_permille(&self) -> Option<u64> {
        let all_input = self
            .input
            .saturating_add(self.cache_write_5m)
            .saturating_add(self.cache_write_1h)
            .saturating_add(self.cache_read);
        if all_input == 0 {
            return None;
        }
        Some(self.cache_read.saturating_mul(1000) / all_input)
    }
}

impl AddAssign for Tokens {
    fn add_assign(&mut self, other: Self) {
        self.input = self.input.saturating_add(other.input);
        self.cache_write_5m = self.cache_write_5m.saturating_add(other.cache_write_5m);
        self.cache_write_1h = self.cache_write_1h.saturating_add(other.cache_write_1h);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.output = self.output.saturating_add(other.output);
        self.thinking = self.thinking.saturating_add(other.thinking);
        self.web_searches = self.web_searches.saturating_add(other.web_searches);
        self.web_fetches = self.web_fetches.saturating_add(other.web_fetches);
    }
}

/// What one response spent, read from its transcript line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageLine {
    /// The API response's id (`message.id`, else `requestId`, else the line's `uuid`).
    pub message_id: String,
    /// When the line was written, as the transcript gives it (RFC 3339, UTC).
    pub at: String,
    /// The model that answered.
    pub model: String,
    /// The turn's effort level.
    pub effort: Option<String>,
    /// `standard` or `fast`.
    pub speed: Option<String>,
    /// The service tier.
    pub service_tier: Option<String>,
    /// The session's folder.
    pub cwd: Option<String>,
    /// The numbers.
    pub tokens: Tokens,
}

fn count(value: &Value, path: &[&str]) -> u64 {
    path.iter()
        .try_fold(value, |value, key| value.get(key))
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

fn text(value: &Value, path: &[&str]) -> Option<String> {
    path.iter()
        .try_fold(value, |value, key| value.get(key))
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// Reads one transcript line: the numbers of an assistant response, or none for any other line, a line without usage,
/// a line Claude Code wrote itself, or a half-written last line.
#[must_use]
pub fn parse_line(line: &str) -> Option<UsageLine> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    if value.get("type").and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    let message = value.get("message")?;
    let usage = message.get("usage")?.as_object()?;
    let usage = Value::Object(usage.clone());
    let model = text(message, &["model"])?;
    if model == SYNTHETIC_MODEL {
        return None;
    }
    let message_id = text(message, &["id"])
        .or_else(|| text(&value, &["requestId"]))
        .or_else(|| text(&value, &["uuid"]))?;
    let at = text(&value, &["timestamp"])?;
    let cache_writes = if usage.get("cache_creation").is_some_and(Value::is_object) {
        [
            count(&usage, &["cache_creation", "ephemeral_5m_input_tokens"]),
            count(&usage, &["cache_creation", "ephemeral_1h_input_tokens"]),
        ]
    } else {
        [count(&usage, &["cache_creation_input_tokens"]), 0]
    };
    Some(UsageLine {
        message_id,
        at,
        model,
        effort: text(&value, &["effort"]),
        speed: text(&usage, &["speed"]),
        service_tier: text(&usage, &["service_tier"]),
        cwd: text(&value, &["cwd"]),
        tokens: Tokens {
            input: count(&usage, &["input_tokens"]),
            cache_write_5m: cache_writes[0],
            cache_write_1h: cache_writes[1],
            cache_read: count(&usage, &["cache_read_input_tokens"]),
            output: count(&usage, &["output_tokens"]),
            thinking: count(&usage, &["output_tokens_details", "thinking_tokens"]),
            web_searches: count(&usage, &["server_tool_use", "web_search_requests"]),
            web_fetches: count(&usage, &["server_tool_use", "web_fetch_requests"]),
        },
    })
}

/// Whose transcript a file is, told by its path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptFile {
    /// The Claude session id: the file's name, or for a subagent the folder above `subagents`.
    pub session_id: String,
    /// The subagent's id, from `agent-<id>.jsonl`; none for the session's own transcript.
    pub agent_id: Option<String>,
}

/// Tells whose transcript `path` is: `<folder key>/<session id>.jsonl`, or a subagent's
/// `<folder key>/<session id>/subagents/[workflows/<run>/]agent-<id>.jsonl`. None for any other file.
#[must_use]
pub fn transcript_of(path: &Path) -> Option<TranscriptFile> {
    if path.extension()? != "jsonl" {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    let parts: Vec<&str> = path
        .parent()?
        .components()
        .filter_map(|part| part.as_os_str().to_str())
        .collect();
    match stem.strip_prefix(AGENT_PREFIX) {
        Some(agent) => {
            let below = parts.iter().rposition(|part| *part == SUBAGENTS_DIR)?;
            let session = parts.get(below.checked_sub(1)?)?;
            Some(TranscriptFile {
                session_id: (*session).to_owned(),
                agent_id: Some(agent.to_owned()),
            })
        }
        None => Some(TranscriptFile {
            session_id: stem.to_owned(),
            agent_id: None,
        }),
    }
}

/// What a subagent's `agent-<id>.meta.json` says about it: its type, the short label its caller gave it, the model it
/// asked for and how deep it was nested.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentMeta {
    /// Such as `general-purpose` or `Explore`.
    pub agent_type: Option<String>,
    /// The `Agent` call's description, never its prompt.
    pub description: Option<String>,
    /// The model it asked for.
    pub model: Option<String>,
    /// 1 for a session's own subagent, more for nested ones.
    pub spawn_depth: Option<i64>,
    /// The subagent that started a nested one (`parentAgentId`).
    pub parent_agent_id: Option<String>,
    /// Whether it finished (`finished`), when the file says.
    pub finished: Option<bool>,
}

/// The longest subagent id the agent graph records. Migration 0020 seeds `agents` with the same rule written in SQL
/// (`length(agent_id) BETWEEN 1 AND 64`, plain characters only); a change here leaves the seeded rows as they are.
const AGENT_ID_MAX: usize = 64;

/// The longest subagent description kept, in characters.
const DESCRIPTION_CHARS: usize = 200;
/// The longest subagent type or model name kept, in characters.
const NAME_CHARS: usize = 64;

/// Whether a transcript's agent id is one Claude Code writes (letters, digits, `-` and `_`, at most 64), so it can
/// stand as a row key and a graph node id.
#[must_use]
pub fn is_agent_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= AGENT_ID_MAX
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// Reads a subagent's meta file; none when it is not a JSON object.
#[must_use]
pub fn agent_meta(meta: &str) -> Option<AgentMeta> {
    let value: Value = serde_json::from_str(meta).ok()?;
    let kept =
        |key: &str, limit: usize| text(&value, &[key]).and_then(|text| kept_text(&text, limit));
    value.is_object().then(|| AgentMeta {
        agent_type: kept("agentType", NAME_CHARS),
        description: kept("description", DESCRIPTION_CHARS),
        model: kept("model", NAME_CHARS),
        spawn_depth: value.get("spawnDepth").and_then(Value::as_i64),
        parent_agent_id: text(&value, &["parentAgentId"]).filter(|id| is_agent_id(id)),
        finished: value.get("finished").and_then(Value::as_bool),
    })
}

/// The usage role of a session headwork knows: by its task's shape a lead, a part or a worker.
#[must_use]
pub const fn usage_role(session: Role, lead: bool, part: bool) -> UsageRole {
    match session {
        Role::Worker if lead => UsageRole::Lead,
        Role::Worker if part => UsageRole::Part,
        Role::Worker => UsageRole::Worker,
        Role::Console => UsageRole::Console,
        Role::Desk => UsageRole::Desk,
    }
}

/// Millionths of a dollar per million tokens: a list price such as `15.0`, kept as an integer so the config stays
/// comparable and sums stay exact.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "f64", into = "f64")]
pub struct Price(u64);

/// The most a price may be, in dollars per million tokens; anything above is a typo.
const MAX_PRICE: f64 = 1_000_000.0;

impl Price {
    /// A price in millionths of a dollar per million tokens.
    #[must_use]
    pub const fn from_micros(micros: u64) -> Self {
        Self(micros)
    }

    /// Millionths of a dollar per million tokens.
    #[must_use]
    pub const fn micros(self) -> u64 {
        self.0
    }

    /// Millionths of a dollar for `count` tokens at this price.
    #[must_use]
    pub fn of(self, count: u64) -> u64 {
        let micros = u128::from(count).saturating_mul(u128::from(self.0)) / 1_000_000;
        u64::try_from(micros).unwrap_or(u64::MAX)
    }
}

/// A price that is not a number of dollars from 0 to a million.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a price must be dollars per million tokens, from 0 to 1000000")]
pub struct BadPrice;

impl TryFrom<f64> for Price {
    type Error = BadPrice;

    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the value is checked to be finite and within 0..=1e12 before the cast"
    )]
    fn try_from(dollars: f64) -> Result<Self, Self::Error> {
        if !dollars.is_finite() || !(0.0..=MAX_PRICE).contains(&dollars) {
            return Err(BadPrice);
        }
        Ok(Self((dollars * 1_000_000.0).round() as u64))
    }
}

impl From<Price> for f64 {
    fn from(price: Price) -> Self {
        let whole = u32::try_from(price.0 / 1_000_000).unwrap_or(u32::MAX);
        let part = u32::try_from(price.0 % 1_000_000).unwrap_or(0);
        Self::from(whole) + Self::from(part) / 1_000_000.0
    }
}

/// `[usage.prices."<model>"]`: dollars per million tokens of each type, and per thousand web searches.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ModelPrices {
    /// Uncached input.
    pub input: Price,
    /// Five-minute cache writes.
    pub cache_write_5m: Price,
    /// One-hour cache writes.
    pub cache_write_1h: Price,
    /// Cache reads.
    pub cache_read: Price,
    /// Output, thinking included.
    pub output: Price,
    /// Dollars per thousand web searches.
    pub web_search_per_1000: Price,
}

impl ModelPrices {
    /// Millionths of a dollar for `tokens` at these prices.
    #[must_use]
    pub fn cost(&self, tokens: &Tokens) -> u64 {
        let searches = u128::from(tokens.web_searches)
            .saturating_mul(u128::from(self.web_search_per_1000.micros()))
            / 1000;
        [
            self.input.of(tokens.input),
            self.cache_write_5m.of(tokens.cache_write_5m),
            self.cache_write_1h.of(tokens.cache_write_1h),
            self.cache_read.of(tokens.cache_read),
            self.output.of(tokens.output),
            u64::try_from(searches).unwrap_or(u64::MAX),
        ]
        .into_iter()
        .fold(0, u64::saturating_add)
    }
}

/// The list prices built into the binary, by model name prefix. A release updates them; `[usage.prices]` overrides them.
const BUILTIN_PRICES: [(&str, ModelPrices); 6] = [
    (
        "claude-fable-5-2",
        ModelPrices {
            input: Price::from_micros(8_000_000),
            cache_write_5m: Price::from_micros(10_000_000),
            cache_write_1h: Price::from_micros(16_000_000),
            cache_read: Price::from_micros(200_000),
            output: Price::from_micros(40_000_000),
            web_search_per_1000: Price::from_micros(0),
        },
    ),
    (
        "claude-haiku-5-5",
        ModelPrices {
            input: Price::from_micros(100_000),
            cache_write_5m: Price::from_micros(125_000),
            cache_write_1h: Price::from_micros(200_000),
            cache_read: Price::from_micros(10_000),
            output: Price::from_micros(500_000),
            web_search_per_1000: Price::from_micros(0),
        },
    ),
    (
        "claude-opus-5-5",
        ModelPrices {
            input: Price::from_micros(4_000_000),
            cache_write_5m: Price::from_micros(5_000_000),
            cache_write_1h: Price::from_micros(8_000_000),
            cache_read: Price::from_micros(200_000),
            output: Price::from_micros(20_000_000),
            web_search_per_1000: Price::from_micros(0),
        },
    ),
    (
        "claude-opus-5-6",
        ModelPrices {
            input: Price::from_micros(4_000_000),
            cache_write_5m: Price::from_micros(5_000_000),
            cache_write_1h: Price::from_micros(8_000_000),
            cache_read: Price::from_micros(200_000),
            output: Price::from_micros(20_000_000),
            web_search_per_1000: Price::from_micros(0),
        },
    ),
    (
        "claude-sonnet-5-5",
        ModelPrices {
            input: Price::from_micros(2_000_000),
            cache_write_5m: Price::from_micros(2_500_000),
            cache_write_1h: Price::from_micros(4_000_000),
            cache_read: Price::from_micros(100_000),
            output: Price::from_micros(10_000_000),
            web_search_per_1000: Price::from_micros(0),
        },
    ),
    (
        "claude-sonnet-5-6",
        ModelPrices {
            input: Price::from_micros(2_000_000),
            cache_write_5m: Price::from_micros(2_500_000),
            cache_write_1h: Price::from_micros(4_000_000),
            cache_read: Price::from_micros(100_000),
            output: Price::from_micros(10_000_000),
            web_search_per_1000: Price::from_micros(0),
        },
    ),
];

/// `[usage]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct UsageConfig {
    /// Days the per-response rows stay before the tick sums them per day.
    #[serde(skip_serializing)]
    pub keep_days: u32,
    /// Thousands of context tokens at which a long session is nudged to delegate, and again at each multiple; `0` turns it off.
    #[serde(skip_serializing)]
    pub nudge_context_k: u32,
    /// Prices by model name or model name prefix, overriding the built-in table.
    pub prices: BTreeMap<String, ModelPrices>,
}

impl Default for UsageConfig {
    fn default() -> Self {
        Self {
            keep_days: 90,
            nudge_context_k: 200,
            prices: BTreeMap::new(),
        }
    }
}

impl UsageConfig {
    /// The nudge step a session at `context` tokens is due, given the step it was last nudged at: `context` divided by
    /// the threshold, when that is a step above the last one. `None` when nudging is off, below the threshold, or the
    /// step was already nudged.
    #[must_use]
    pub fn nudge_step(&self, context: u64, last: Option<u64>) -> Option<u64> {
        let unit = u64::from(self.nudge_context_k).saturating_mul(1000);
        let step = context.checked_div(unit)?;
        (step > 0 && last.is_none_or(|last| step > last)).then_some(step)
    }

    /// The prices of `model`: the longest configured name or prefix that matches it (`claude-opus` covers every Opus),
    /// else the longest built-in one.
    #[must_use]
    pub fn price_for(&self, model: &str) -> Option<&ModelPrices> {
        self.prices
            .iter()
            .filter(|(name, _)| model.starts_with(name.as_str()))
            .max_by_key(|(name, _)| name.len())
            .map(|(_, prices)| prices)
            .or_else(|| {
                BUILTIN_PRICES
                    .iter()
                    .filter(|(name, _)| model.starts_with(name))
                    .max_by_key(|(name, _)| name.len())
                    .map(|(_, prices)| prices)
            })
    }

    /// The built-in prices of exactly the model named `name`, when the table has it.
    #[must_use]
    pub fn builtin_price(name: &str) -> Option<&'static ModelPrices> {
        BUILTIN_PRICES
            .iter()
            .find(|(model, _)| *model == name)
            .map(|(_, prices)| prices)
    }

    /// The estimate for tokens spent by several models.
    #[must_use]
    pub fn estimate<'a>(
        &self,
        by_model: impl IntoIterator<Item = (&'a str, &'a Tokens)>,
    ) -> Estimate {
        let mut estimate = Estimate::default();
        for (model, tokens) in by_model {
            match self.price_for(model) {
                Some(prices) => {
                    estimate.micros = estimate.micros.saturating_add(prices.cost(tokens));
                }
                None if tokens.total() > 0 => estimate.unpriced.push(model.to_owned()),
                None => {}
            }
        }
        estimate.unpriced.sort();
        estimate.unpriced.dedup();
        estimate
    }
}

/// An estimate at API list prices, never a bill.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Estimate {
    /// Millionths of a dollar, for the priced models.
    pub micros: u64,
    /// Models that spent tokens and have no price.
    pub unpriced: Vec<String>,
}

impl Estimate {
    /// Adds another estimate.
    pub fn add(&mut self, other: &Self) {
        self.micros = self.micros.saturating_add(other.micros);
        self.unpriced.extend(other.unpriced.iter().cloned());
        self.unpriced.sort();
        self.unpriced.dedup();
    }
}

impl fmt::Display for Estimate {
    /// `$4.10`; `?` when nothing was priced but something spent; `$4.10+?` when part was not priced.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let cents = self.micros.saturating_add(5000) / 10_000;
        match (self.micros, self.unpriced.is_empty()) {
            (0, false) => f.write_str("?"),
            (_, true) => write!(f, "${}.{:02}", cents / 100, cents % 100),
            (_, false) => write!(f, "${}.{:02}+?", cents / 100, cents % 100),
        }
    }
}

/// The prefix of the model names that count as Opus in the delegation figures.
pub const OPUS_PREFIX: &str = "claude-opus";

/// What one role spent in its main session and in its subagents, before the shares are worked out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DelegationInput {
    /// The usage role.
    pub role: String,
    /// Responses of the main session.
    pub main_responses: u64,
    /// The main session's estimate.
    pub main: Estimate,
    /// Responses of the subagents.
    pub sub_responses: u64,
    /// The subagents' estimate.
    pub sub: Estimate,
    /// The part of the subagents' estimate spent by Opus models.
    pub sub_opus: Estimate,
    /// The context of each main-session response, as [`Tokens::context`].
    pub contexts: Vec<u64>,
}

/// One role's delegation: how much it did itself and how much it handed to subagents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Delegation {
    /// The usage role.
    pub role: String,
    /// Responses of the main session.
    pub main_responses: u64,
    /// The main session's estimate, millionths of a dollar.
    pub main_micros: u64,
    /// The main session's estimate as printed.
    pub main_dollars: String,
    /// Responses of the subagents.
    pub sub_responses: u64,
    /// The subagents' estimate, millionths of a dollar.
    pub sub_micros: u64,
    /// The subagents' estimate as printed.
    pub sub_dollars: String,
    /// The subagents' share of the role's estimate, percent; none when the role cost nothing.
    pub subagent_cost_pct: Option<u64>,
    /// The share of the subagents' estimate spent on Opus, percent; none when they cost nothing.
    pub opus_of_subagent_pct: Option<u64>,
    /// The median main-session context in tokens; none without per-response rows.
    pub median_main_context: Option<u64>,
    /// Models that spent tokens and have no price.
    pub unpriced: Vec<String>,
}

/// `part` of `whole` in percent, rounded; none when `whole` is zero.
#[must_use]
pub fn percent(part: u64, whole: u64) -> Option<u64> {
    if whole == 0 {
        return None;
    }
    let scaled = u128::from(part)
        .saturating_mul(100)
        .saturating_add(u128::from(whole) / 2)
        / u128::from(whole);
    Some(u64::try_from(scaled).unwrap_or(u64::MAX))
}

/// The median of `values`, the mean of the two middle ones (rounded down) when their number is even; none when empty.
#[must_use]
pub fn median(values: &[u64]) -> Option<u64> {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let middle = sorted.len() / 2;
    let high = *sorted.get(middle)?;
    if sorted.len() % 2 == 1 {
        return Some(high);
    }
    let low = *sorted.get(middle.checked_sub(1)?)?;
    Some(low.midpoint(high))
}

impl Delegation {
    /// Works the shares out of one role's sums.
    #[must_use]
    pub fn of(input: &DelegationInput) -> Self {
        let mut unpriced = input.main.unpriced.clone();
        unpriced.extend(input.sub.unpriced.iter().cloned());
        unpriced.sort();
        unpriced.dedup();
        Self {
            role: input.role.clone(),
            main_responses: input.main_responses,
            main_micros: input.main.micros,
            main_dollars: input.main.to_string(),
            sub_responses: input.sub_responses,
            sub_micros: input.sub.micros,
            sub_dollars: input.sub.to_string(),
            subagent_cost_pct: percent(
                input.sub.micros,
                input.main.micros.saturating_add(input.sub.micros),
            ),
            opus_of_subagent_pct: percent(input.sub_opus.micros, input.sub.micros),
            median_main_context: median(&input.contexts),
            unpriced,
        }
    }
}

/// The `claude` flags that pick the session's id themselves: a helper started with one keeps that session's own tag.
const SESSION_FLAGS: [&str; 5] = ["--session-id", "--resume", "-r", "--continue", "-c"];

/// Whether `argv` starts a fresh `claude` session that a `--session-id` can name: its program is `claude` (any folder,
/// any extension) and no flag already picks the session.
#[must_use]
pub fn fresh_claude(argv: &[String]) -> bool {
    let Some(program) = argv.first() else {
        return false;
    };
    let is_claude = Path::new(program)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.eq_ignore_ascii_case("claude"));
    is_claude
        && !argv.iter().skip(1).any(|arg| {
            SESSION_FLAGS.iter().any(|flag| {
                arg == flag
                    || arg
                        .strip_prefix(flag)
                        .is_some_and(|rest| rest.starts_with('='))
            })
        })
}

/// Shortens a token count for a narrow column: `950`, `12k`, `1.2M`, `3.4B`.
#[must_use]
pub fn short_count(count: u64) -> String {
    const UNITS: [(u64, &str); 3] = [(1_000_000_000, "B"), (1_000_000, "M"), (1_000, "k")];
    for (size, unit) in UNITS {
        if count >= size {
            let tenths = count / (size / 10);
            return if tenths >= 100 {
                format!("{}{unit}", tenths / 10)
            } else {
                format!("{}.{}{unit}", tenths / 10, tenths % 10)
            };
        }
    }
    count.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response() -> String {
        serde_json::json!({
            "parentUuid": "p",
            "isSidechain": false,
            "message": {
                "model": "claude-opus-5-5",
                "id": "msg_1",
                "type": "message",
                "role": "assistant",
                "content": [],
                "usage": {
                    "input_tokens": 2,
                    "cache_creation_input_tokens": 34277,
                    "cache_read_input_tokens": 35483,
                    "output_tokens": 75,
                    "output_tokens_details": { "thinking_tokens": 20 },
                    "server_tool_use": { "web_search_requests": 1, "web_fetch_requests": 2 },
                    "service_tier": "standard",
                    "cache_creation": { "ephemeral_1h_input_tokens": 34000, "ephemeral_5m_input_tokens": 277 },
                    "speed": "standard"
                }
            },
            "requestId": "req_1",
            "type": "assistant",
            "uuid": "u1",
            "timestamp": "2026-11-22T20:03:15.027Z",
            "effort": "medium",
            "sessionId": "s1",
            "cwd": r"S:\Code\x"
        })
        .to_string()
    }

    #[test]
    fn a_response_line_gives_every_field() {
        let line = parse_line(&response());
        assert_eq!(
            line,
            Some(UsageLine {
                message_id: "msg_1".to_owned(),
                at: "2026-11-22T20:03:15.027Z".to_owned(),
                model: "claude-opus-5-5".to_owned(),
                effort: Some("medium".to_owned()),
                speed: Some("standard".to_owned()),
                service_tier: Some("standard".to_owned()),
                cwd: Some("S:\\Code\\x".to_owned()),
                tokens: Tokens {
                    input: 2,
                    cache_write_5m: 277,
                    cache_write_1h: 34000,
                    cache_read: 35483,
                    output: 75,
                    thinking: 20,
                    web_searches: 1,
                    web_fetches: 2,
                },
            }),
            "every field read"
        );
    }

    #[test]
    fn lines_without_a_response_give_none() {
        let cases = [
            (
                "user line",
                r#"{"type":"user","message":{"role":"user","content":"hi"}}"#,
            ),
            (
                "no usage",
                r#"{"type":"assistant","message":{"model":"m","id":"x"},"timestamp":"t"}"#,
            ),
            (
                "synthetic",
                r#"{"type":"assistant","message":{"model":"<synthetic>","id":"x","usage":{"input_tokens":0}},"timestamp":"t"}"#,
            ),
            (
                "half written",
                r#"{"type":"assistant","message":{"model":"claude"#,
            ),
            ("not json", "garbage"),
            ("empty", ""),
            (
                "no time",
                r#"{"type":"assistant","message":{"model":"m","id":"x","usage":{"input_tokens":1}}}"#,
            ),
        ];
        for (name, line) in cases {
            assert_eq!(parse_line(line), None, "{name}");
        }
    }

    #[test]
    fn missing_fields_count_as_zero_and_old_cache_writes_are_five_minute() {
        let line = parse_line(concat!(
            r#"{"type":"assistant","requestId":"req_9","timestamp":"t","message":{"model":"m","#,
            r#""usage":{"input_tokens":5,"cache_creation_input_tokens":7,"output_tokens":3}}}"#
        ));
        let line = line.unwrap_or_else(|| unreachable!("the line parses"));
        assert_eq!(
            line.message_id, "req_9",
            "request id stands in for the message id"
        );
        assert_eq!(
            line.tokens,
            Tokens {
                input: 5,
                cache_write_5m: 7,
                output: 3,
                ..Tokens::default()
            },
            "missing counts are zero"
        );
        assert_eq!(line.effort, None, "no effort");
        assert_eq!(line.cwd, None, "no folder");
    }

    #[test]
    fn copies_of_one_response_share_the_id() {
        let other_block = response().replace("\"uuid\":\"u1\"", "\"uuid\":\"u2\"");
        let first = parse_line(&response()).map(|line| line.message_id);
        let second = parse_line(&other_block).map(|line| line.message_id);
        assert_eq!(first, second, "one key for both blocks");
    }

    #[test]
    fn sidechain_lines_are_read_like_any_other() {
        let sidechain = response().replace("\"isSidechain\":false", "\"isSidechain\":true");
        assert!(
            parse_line(&sidechain).is_some(),
            "a sidechain response counts"
        );
    }

    #[test]
    fn transcript_paths_tell_the_session_and_agent() {
        let cases = [
            ("p/k/0a.jsonl", Some(("0a", None))),
            ("p/k/0a/subagents/agent-a1.jsonl", Some(("0a", Some("a1")))),
            (
                "p/k/0a/subagents/workflows/wf_1/agent-a2.jsonl",
                Some(("0a", Some("a2"))),
            ),
            ("p/k/0a/subagents/agent-a1.meta.json", None),
            ("agent-a1.jsonl", None),
            ("p/k/notes.txt", None),
        ];
        for (path, expected) in cases {
            let found = transcript_of(Path::new(path));
            let expected = expected.map(|(session, agent)| TranscriptFile {
                session_id: session.to_owned(),
                agent_id: agent.map(str::to_owned),
            });
            assert_eq!(found, expected, "{path}");
        }
    }

    #[test]
    fn agent_ids_are_short_plain_words() {
        let table = [
            ("a0e783e096e8bfe7b", true),
            ("acompact-1_x", true),
            ("", false),
            ("a/b", false),
            ("a b", false),
            ("é", false),
        ];
        for (id, ok) in table {
            assert_eq!(is_agent_id(id), ok, "{id:?}");
        }
        assert!(!is_agent_id(&"a".repeat(65)), "too long");
    }

    #[test]
    fn agent_meta_reads_type_label_model_and_depth() {
        let meta = agent_meta(concat!(
            r#"{"agentType":"general-purpose","description":"Build the graph","model":"opus","#,
            r#""spawnDepth":2,"parentAgentId":"a0b2","finished":true}"#
        ));
        assert_eq!(
            meta,
            Some(AgentMeta {
                agent_type: Some("general-purpose".to_owned()),
                description: Some("Build the graph".to_owned()),
                model: Some("opus".to_owned()),
                spawn_depth: Some(2),
                parent_agent_id: Some("a0b2".to_owned()),
                finished: Some(true),
            }),
            "every field"
        );
        assert_eq!(
            agent_meta("{}"),
            Some(AgentMeta::default()),
            "an empty object"
        );
        assert_eq!(agent_meta("[1]"), None, "not an object");
        let odd = agent_meta(&format!(
            r#"{{"description":" a\u202eb {} ","agentType":"\u0007x"}}"#,
            "c".repeat(300)
        ))
        .unwrap_or_default();
        assert_eq!(
            odd.description.map(|text| text.chars().count()),
            Some(DESCRIPTION_CHARS),
            "cut"
        );
        assert_eq!(
            odd.agent_type.as_deref(),
            Some("x"),
            "control characters dropped"
        );
        assert_eq!(agent_meta("nope"), None, "not json");
    }

    #[test]
    fn roles_follow_the_task_shape() {
        assert_eq!(
            usage_role(Role::Worker, true, false),
            UsageRole::Lead,
            "lead"
        );
        assert_eq!(
            usage_role(Role::Worker, false, true),
            UsageRole::Part,
            "part"
        );
        assert_eq!(
            usage_role(Role::Worker, false, false),
            UsageRole::Worker,
            "worker"
        );
    }

    #[test]
    fn sums_and_ratios() {
        let mut sum = Tokens {
            input: 10,
            cache_read: 90,
            output: 5,
            ..Tokens::default()
        };
        sum += Tokens {
            cache_write_1h: 100,
            output: 5,
            thinking: 2,
            ..Tokens::default()
        };
        assert_eq!(sum.total(), 210, "total");
        assert_eq!(sum.cache_hit_permille(), Some(450), "90 of 200 input");
        assert_eq!(Tokens::default().cache_hit_permille(), None, "no input");
    }

    fn prices(input: f64, output: f64) -> ModelPrices {
        ModelPrices {
            input: Price::try_from(input).unwrap_or_default(),
            output: Price::try_from(output).unwrap_or_default(),
            cache_read: Price::try_from(1.5).unwrap_or_default(),
            web_search_per_1000: Price::try_from(10.0).unwrap_or_default(),
            ..ModelPrices::default()
        }
    }

    #[test]
    fn prices_are_read_and_bad_ones_refused() {
        assert_eq!(
            Price::try_from(15.0).map(Price::micros),
            Ok(15_000_000),
            "whole"
        );
        assert_eq!(
            Price::try_from(0.3).map(Price::micros),
            Ok(300_000),
            "fraction"
        );
        assert_eq!(Price::try_from(-1.0), Err(BadPrice), "negative");
        assert_eq!(Price::try_from(f64::NAN), Err(BadPrice), "not a number");
        assert_eq!(Price::try_from(2e6), Err(BadPrice), "a typo");
        assert!(
            (f64::from(Price::from_micros(3_750_000)) - 3.75).abs() < 1e-9,
            "back to dollars"
        );
    }

    #[test]
    fn costs_sum_every_type() {
        let tokens = Tokens {
            input: 1_000_000,
            cache_read: 2_000_000,
            output: 100_000,
            web_searches: 3,
            ..Tokens::default()
        };
        assert_eq!(
            prices(15.0, 75.0).cost(&tokens),
            15_000_000 + 3_000_000 + 7_500_000 + 30_000,
            "every type"
        );
    }

    #[test]
    fn nudges_once_per_step_of_the_threshold() {
        let on = UsageConfig::default();
        let off = UsageConfig {
            nudge_context_k: 0,
            ..UsageConfig::default()
        };
        let cases = [
            (&on, 0, None, None),
            (&on, 199_999, None, None),
            (&on, 200_000, None, Some(1)),
            (&on, 250_000, Some(1), None),
            (&on, 399_999, Some(1), None),
            (&on, 400_000, Some(1), Some(2)),
            (&on, 650_000, None, Some(3)),
            (&on, 650_000, Some(3), None),
            (&on, 150_000, Some(2), None),
            (&off, 900_000, None, None),
        ];
        for (config, context, last, want) in cases {
            assert_eq!(
                config.nudge_step(context, last),
                want,
                "{context} after {last:?}"
            );
        }
    }

    #[test]
    fn models_match_exactly_then_by_the_longest_prefix() {
        let config = UsageConfig {
            keep_days: 90,
            nudge_context_k: 200,
            prices: [
                ("claude-opus".to_owned(), prices(15.0, 75.0)),
                ("claude-haiku-5-5".to_owned(), prices(9.0, 9.0)),
            ]
            .into(),
        };
        let input = |model: &str| config.price_for(model).map(|prices| prices.input.micros());
        assert_eq!(
            input("claude-opus-5-5"),
            Some(15_000_000),
            "an override covers a built-in model"
        );
        assert_eq!(
            input("claude-opus-4-1"),
            Some(15_000_000),
            "longest override prefix"
        );
        assert_eq!(input("claude-haiku-5-5"), Some(9_000_000), "exact override");
        assert_eq!(input("claude-sonnet-5-5"), Some(2_000_000), "built in");
        assert_eq!(
            input("claude-sonnet-5-5-20261101"),
            Some(2_000_000),
            "dated id by prefix"
        );
        assert_eq!(input("gpt"), None, "none");
    }

    #[test]
    fn built_in_prices_cover_every_current_model_without_config() {
        let config = UsageConfig::default();
        assert!(config.prices.is_empty(), "no override by default");
        for model in [
            "claude-fable-5-2",
            "claude-opus-5-5",
            "claude-opus-5-6",
            "claude-sonnet-5-5",
            "claude-sonnet-5-6",
            "claude-haiku-5-5",
        ] {
            assert!(config.price_for(model).is_some(), "{model}");
        }
        for (model, expected) in [
            (
                "claude-opus-5-5",
                [4_000_000, 5_000_000, 8_000_000, 200_000, 20_000_000, 0],
            ),
            (
                "claude-opus-5-6",
                [4_000_000, 5_000_000, 8_000_000, 200_000, 20_000_000, 0],
            ),
            (
                "claude-sonnet-5-6",
                [2_000_000, 2_500_000, 4_000_000, 100_000, 10_000_000, 0],
            ),
        ] {
            let found = config.price_for(model).cloned().unwrap_or_default();
            assert_eq!(
                [
                    found.input,
                    found.cache_write_5m,
                    found.cache_write_1h,
                    found.cache_read,
                    found.output,
                    found.web_search_per_1000,
                ]
                .map(Price::micros),
                expected,
                "{model} per million"
            );
        }
    }

    #[test]
    fn estimates_list_unpriced_models_and_print_dollars() {
        let config = UsageConfig::default();
        let spent = Tokens {
            input: 100_000,
            ..Tokens::default()
        };
        let priced = config.estimate([("claude-opus-5-5", &spent)]);
        assert_eq!(priced.to_string(), "$0.40", "priced");
        let mixed = config.estimate([("claude-opus-5-5", &spent), ("gpt-x", &spent)]);
        assert_eq!(mixed.to_string(), "$0.40+?", "part priced");
        assert_eq!(mixed.unpriced, ["gpt-x"], "listed");
        let none = config.estimate([("gpt-x", &spent)]);
        assert_eq!(none.to_string(), "?", "nothing priced");
        let idle = config.estimate([("gpt-x", &Tokens::default())]);
        assert_eq!(
            idle.to_string(),
            "$0.00",
            "a model that spent nothing needs no price"
        );
    }

    #[test]
    fn only_a_fresh_claude_gets_a_session_id() {
        let argv = |words: &[&str]| {
            words
                .iter()
                .map(|word| (*word).to_owned())
                .collect::<Vec<_>>()
        };
        let cases = [
            (argv(&["claude"]), true),
            (argv(&["C:/bin/claude.exe", "--model", "haiku"]), true),
            (argv(&["Claude"]), true),
            (argv(&["claude", "--resume", "abc"]), false),
            (argv(&["claude", "--session-id=abc"]), false),
            (argv(&["claude", "-c"]), false),
            (argv(&["bash", "-c", "claude"]), false),
            (argv(&[]), false),
        ];
        for (argv, expected) in cases {
            assert_eq!(fresh_claude(&argv), expected, "{argv:?}");
        }
    }

    #[test]
    fn counts_shorten() {
        let cases = [
            (0, "0"),
            (950, "950"),
            (1_000, "1.0k"),
            (12_345, "12k"),
            (1_234_567, "1.2M"),
            (3_400_000_000, "3.4B"),
        ];
        for (count, expected) in cases {
            assert_eq!(short_count(count), expected, "{count}");
        }
    }

    #[test]
    fn medians_take_the_middle() {
        let cases: [(&[u64], Option<u64>); 5] = [
            (&[], None),
            (&[7], Some(7)),
            (&[9, 1, 5], Some(5)),
            (&[4, 1, 3, 2], Some(2)),
            (&[u64::MAX, u64::MAX], Some(u64::MAX)),
        ];
        for (values, expected) in cases {
            assert_eq!(median(values), expected, "{values:?}");
        }
    }

    #[test]
    fn percents_round_and_refuse_nothing_over_nothing() {
        let cases = [
            (0, 0, None),
            (5, 0, None),
            (0, 10, Some(0)),
            (1, 3, Some(33)),
            (2, 3, Some(67)),
            (10, 10, Some(100)),
        ];
        for (part, whole, expected) in cases {
            assert_eq!(percent(part, whole), expected, "{part}/{whole}");
        }
    }

    fn estimate(micros: u64) -> Estimate {
        Estimate {
            micros,
            unpriced: Vec::new(),
        }
    }

    #[test]
    fn delegation_shares_follow_the_costs() {
        let delegation = Delegation::of(&DelegationInput {
            role: "lead".to_owned(),
            main_responses: 10,
            main: estimate(6_000_000),
            sub_responses: 4,
            sub: estimate(2_000_000),
            sub_opus: estimate(500_000),
            contexts: vec![100_000, 50_000, 200_000],
        });
        assert_eq!(delegation.subagent_cost_pct, Some(25));
        assert_eq!(delegation.opus_of_subagent_pct, Some(25));
        assert_eq!(delegation.median_main_context, Some(100_000));
        assert_eq!(delegation.main_dollars, "$6.00");
        assert_eq!(delegation.sub_dollars, "$2.00");
    }

    #[test]
    fn a_role_without_subagents_has_no_opus_share() {
        let delegation = Delegation::of(&DelegationInput {
            role: "worker".to_owned(),
            main_responses: 1,
            main: estimate(1_000_000),
            ..DelegationInput::default()
        });
        assert_eq!(delegation.subagent_cost_pct, Some(0));
        assert_eq!(delegation.opus_of_subagent_pct, None);
        assert_eq!(delegation.median_main_context, None);
    }

    #[test]
    fn a_response_context_is_every_input_kind() {
        let tokens = Tokens {
            input: 1,
            cache_write_5m: 2,
            cache_write_1h: 4,
            cache_read: 8,
            output: 100,
            ..Tokens::default()
        };
        assert_eq!(tokens.context(), 15);
    }
}
