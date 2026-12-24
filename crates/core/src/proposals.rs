//! The proposals flow: an agent presents a round of numbered proposals, the user answers tersely, and the next round
//! carries what is still open.
//!
//! Everything here is pure: the model and its validation, the numbering across rounds, the reply grammar and the
//! Markdown and plain-text renderings. Nothing calls it yet; the hooks and the MCP tool wire it in later.

use thiserror::Error;

use crate::backlog::ANSWER_SEPARATOR;

/// The fewest proposals a round holds.
pub const MIN_PROPOSALS: usize = 2;
/// The most proposals a round holds.
pub const MAX_PROPOSALS: usize = 10;
/// The most alternatives one proposal offers.
pub const MAX_ALTERNATIVES: usize = 4;
/// The fewest alternatives a new proposal offers when it offers any, and the fewest one proposal of a first round offers.
pub const MIN_VARIANTS: usize = 3;

/// The most one question of the ask may hold, header lines included, in UTF-16 code units. `AskUserQuestion` refuses a
/// question of about 2,000 characters, so this leaves a margin.
pub const ASK_TEXT_LIMIT: usize = 1800;
/// The most one proposal with its alternatives may take of [`ASK_TEXT_LIMIT`]; the rest is kept for the header lines.
pub const ASK_PROPOSAL_LIMIT: usize = ASK_TEXT_LIMIT - ASK_HEADER_RESERVE;

const ASK_HEADER_RESERVE: usize = 400;

const READ_LINE_LIMIT: usize = 250;

const ASK_HINT: &str = "Pick an option, or type 3b, up to 4, or your own words.";

/// The header of the `AskUserQuestion` that puts a round to the user.
pub const PROPOSALS_HEADER: &str = "Proposals";

/// The label of the option that accepts every open proposal and starts the work, without the recommended mark.
pub const ACCEPT_IMPLEMENT_LABEL: &str = "Accept all and implement";

/// The label of the option that parks the plan: not now, nothing gets built.
pub const PARK_LABEL: &str = "Park";

/// The label of the option that drops the plan: do not do it.
pub const DROP_LABEL: &str = "Drop";

const OLD_ACCEPT_ALL_LABEL: &str = "Accept all";

const OLD_IMPLEMENT_LABEL: &str = "Implement";

const RECOMMENDED_MARK: &str = " (Recommended)";

/// The options of the `Proposals` ask, in order, the first marked ` (Recommended)`.
#[must_use]
pub fn ask_options() -> Vec<String> {
    vec![
        format!("{ACCEPT_IMPLEMENT_LABEL}{RECOMMENDED_MARK}"),
        PARK_LABEL.to_owned(),
        DROP_LABEL.to_owned(),
    ]
}

/// Whether `options` are exactly the three [`ask_options`] labels in order, the recommended mark, numbering and case ignored.
#[must_use]
pub fn is_ask_options(options: &[&str]) -> bool {
    let wanted = [ACCEPT_IMPLEMENT_LABEL, PARK_LABEL, DROP_LABEL];
    options.len() == wanted.len()
        && options.iter().zip(wanted).all(|(option, label)| {
            crate::guard::ask::plain_label(option).eq_ignore_ascii_case(label)
        })
}

const MARKDOWN_BREAK: &str = "  ";

const LETTERS: [char; MAX_ALTERNATIVES] = ['A', 'B', 'C', 'D'];

/// Whether `header` is the header of a proposals ask: [`PROPOSALS_HEADER`], trimmed, in any case.
#[must_use]
pub fn is_proposals_header(header: &str) -> bool {
    header.trim().eq_ignore_ascii_case(PROPOSALS_HEADER)
}

/// Why a round, a proposal or a numbering request was refused; each message says what to change.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProposalError {
    /// The round has too few or too many proposals.
    #[error(
        "a round holds {MIN_PROPOSALS} to {MAX_PROPOSALS} proposals, not {0}; split or merge them"
    )]
    ProposalCount(usize),
    /// A proposal's number is zero.
    #[error("proposal numbers start at 1, not 0")]
    ZeroNumber,
    /// Numbers repeat or do not ascend.
    #[error("proposal numbers must be unique and ascending, but {current} follows {previous}")]
    NumberOrder {
        /// The number before.
        previous: u8,
        /// The number that does not come after it.
        current: u8,
    },
    /// A statement is empty or has a `## ` line.
    #[error(
        "proposal {number}: the statement must not be empty or contain a line starting with `## `"
    )]
    Statement {
        /// The proposal.
        number: u8,
    },
    /// A background is empty or has a `## ` line.
    #[error(
        "proposal {number}: the background must not be empty or contain a line starting with `## `"
    )]
    Background {
        /// The proposal.
        number: u8,
    },
    /// More alternatives than allowed.
    #[error("proposal {number}: at most {MAX_ALTERNATIVES} alternatives (A to D), not {count}")]
    AlternativeCount {
        /// The proposal.
        number: u8,
        /// How many were given.
        count: usize,
    },
    /// A new proposal offers one or two alternatives.
    #[error(
        "proposal {number}: offer at least {MIN_VARIANTS} alternatives A, B, C, each with its trade-off, or none for a plain yes/no; \
         not {count}"
    )]
    TooFewAlternatives {
        /// The proposal.
        number: u8,
        /// How many were given.
        count: usize,
    },
    /// The first round has no proposal with the variants of the whole approach.
    #[error(
        "round 1 must offer the variants of the whole approach: give at least one proposal {MIN_VARIANTS} or more alternatives A, B, C, \
         each with its trade-off"
    )]
    FirstRoundWithoutVariants,
    /// An alternative has the wrong letter or an empty text.
    #[error(
        "proposal {number}: alternatives are lettered A, B, C, D in order with a non-empty text; `{letter}` is wrong here"
    )]
    Alternative {
        /// The proposal.
        number: u8,
        /// The offending letter.
        letter: char,
    },
    /// A proposal with its alternatives does not fit in one question of the ask.
    #[error(
        "proposal {number} is too long for one question of the ask: cut at least {cut} characters from its statement and \
         alternatives (at most {ASK_PROPOSAL_LIMIT} together); to shorten a carried one, pass `keep_open: false` and give it again"
    )]
    TooLongToAsk {
        /// The proposal.
        number: u8,
        /// How many characters are over the limit.
        cut: usize,
    },
    /// No number is left after the highest one used.
    #[error("proposal numbers are used up at 255; start a new proposals flow")]
    NumbersExhausted,
}

/// One alternative to a proposal's statement, lettered A to D.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alternative {
    /// `A`, `B`, `C` or `D`.
    pub letter: char,
    /// What the alternative says.
    pub text: String,
}

/// One numbered proposal: a statement, the reasoning behind it and the alternatives the user may take instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    /// The 1-based number, kept across rounds.
    pub number: u8,
    /// What is proposed.
    pub statement: String,
    /// The reasoning, shown folded.
    pub background: String,
    /// Up to four alternatives, lettered in order.
    pub alternatives: Vec<Alternative>,
}

impl Proposal {
    /// The alternative with this letter, compared case-insensitively.
    #[must_use]
    pub fn alternative(&self, letter: char) -> Option<&Alternative> {
        let wanted = letter.to_ascii_uppercase();
        self.alternatives.iter().find(|alt| alt.letter == wanted)
    }

    fn validate(&self) -> Result<(), ProposalError> {
        let number = self.number;
        if number == 0 {
            return Err(ProposalError::ZeroNumber);
        }
        if !clean_text(&self.statement) {
            return Err(ProposalError::Statement { number });
        }
        if !clean_text(&self.background) {
            return Err(ProposalError::Background { number });
        }
        if self.alternatives.len() > MAX_ALTERNATIVES {
            return Err(ProposalError::AlternativeCount {
                number,
                count: self.alternatives.len(),
            });
        }
        for (alt, letter) in self.alternatives.iter().zip(LETTERS) {
            if alt.letter != letter || alt.text.trim().is_empty() {
                return Err(ProposalError::Alternative {
                    number,
                    letter: alt.letter,
                });
            }
        }
        Ok(())
    }
}

fn strip_letter_prefix(text: &str, letter: char) -> String {
    let trimmed = text.trim();
    let mut chars = trimmed.chars();
    match (chars.next(), chars.next(), chars.clone().next()) {
        (Some(first), Some(':' | '.'), after)
            if first.eq_ignore_ascii_case(&letter) && after.is_none_or(char::is_whitespace) =>
        {
            chars.as_str().trim().to_owned()
        }
        _ => trimmed.to_owned(),
    }
}

fn clean_text(text: &str) -> bool {
    !text.trim().is_empty() && !text.lines().any(|line| line.starts_with("## "))
}

/// A proposal not yet numbered: the agent's new proposal for the next round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    /// What is proposed.
    pub statement: String,
    /// The reasoning.
    pub background: String,
    /// The alternatives' texts, lettered A, B, C, D by position.
    pub alternatives: Vec<String>,
}

/// A validated round of proposals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Round {
    number: u32,
    proposals: Vec<Proposal>,
}

impl Round {
    /// A round of 2 to 10 proposals with unique, ascending numbers, each with a clean statement and background and up to four
    /// alternatives lettered in order.
    ///
    /// # Errors
    ///
    /// A [`ProposalError`] naming the first rule the proposals break.
    pub fn new(number: u32, proposals: Vec<Proposal>) -> Result<Self, ProposalError> {
        if !(MIN_PROPOSALS..=MAX_PROPOSALS).contains(&proposals.len()) {
            return Err(ProposalError::ProposalCount(proposals.len()));
        }
        let mut previous: Option<u8> = None;
        for proposal in &proposals {
            proposal.validate()?;
            if let Some(before) = previous
                && proposal.number <= before
            {
                return Err(ProposalError::NumberOrder {
                    previous: before,
                    current: proposal.number,
                });
            }
            previous = Some(proposal.number);
        }
        Ok(Self { number, proposals })
    }

    /// The next round: the carried open proposals keep their numbers and the drafts are numbered after the highest number
    /// ever used, which is `highest_used` or the highest carried one, whichever is larger.
    ///
    /// # Errors
    ///
    /// A [`ProposalError`] when the numbers run out or the resulting round breaks a rule.
    pub fn next(
        number: u32,
        carried: Vec<Proposal>,
        highest_used: u8,
        drafts: Vec<Draft>,
    ) -> Result<Self, ProposalError> {
        let mut highest = carried
            .iter()
            .map(|proposal| proposal.number)
            .fold(highest_used, u8::max);
        let mut proposals = carried;
        let mut has_variants = false;
        for draft in drafts {
            highest = highest
                .checked_add(1)
                .ok_or(ProposalError::NumbersExhausted)?;
            let count = draft.alternatives.len();
            if (1..MIN_VARIANTS).contains(&count) {
                return Err(ProposalError::TooFewAlternatives {
                    number: highest,
                    count,
                });
            }
            has_variants |= count >= MIN_VARIANTS;
            let alternatives = draft
                .alternatives
                .into_iter()
                .zip(LETTERS.into_iter().chain(std::iter::repeat('?')))
                .map(|(text, letter)| Alternative {
                    letter,
                    text: strip_letter_prefix(&text, letter),
                })
                .collect();
            proposals.push(Proposal {
                number: highest,
                statement: draft.statement,
                background: draft.background,
                alternatives,
            });
        }
        let round = Self::new(number, proposals)?;
        if number == 1 && !has_variants {
            return Err(ProposalError::FirstRoundWithoutVariants);
        }
        Ok(round)
    }

    /// The round's number.
    #[must_use]
    pub const fn number(&self) -> u32 {
        self.number
    }

    /// The proposals, ascending by number.
    #[must_use]
    pub fn proposals(&self) -> &[Proposal] {
        &self.proposals
    }

    /// The highest proposal number in the round.
    #[must_use]
    pub fn highest_number(&self) -> u8 {
        self.proposals.last().map_or(0, |proposal| proposal.number)
    }

    /// The part of the round that holds `numbers`: what one question of the ask puts to the user. It may hold one proposal.
    #[must_use]
    pub fn piece(&self, numbers: &[u8]) -> Self {
        Self {
            number: self.number,
            proposals: self
                .proposals
                .iter()
                .filter(|proposal| numbers.contains(&proposal.number))
                .cloned()
                .collect(),
        }
    }
}

/// A reply to a round: an option picked in the ask, or typed words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// The option that accepts every open proposal.
    AcceptAll,
    /// The option that accepts every open proposal and starts the work.
    Implement,
    /// Typed text.
    Text(String),
}

impl Reply {
    /// The reply an ask's answer is: the label of the `Accept all and implement` option, or the older `Accept all` and
    /// `Implement` labels (with or without the recommended mark, in any case), else the typed text; the `Park` and `Drop`
    /// labels, numbered or marked, become the plain words that [`read_reply`] reads as the picks.
    #[must_use]
    pub fn from_answer(answer: &str) -> Self {
        let plain = crate::guard::ask::plain_label(answer);
        if plain.eq_ignore_ascii_case(OLD_ACCEPT_ALL_LABEL) {
            Self::AcceptAll
        } else if plain.eq_ignore_ascii_case(ACCEPT_IMPLEMENT_LABEL)
            || plain.eq_ignore_ascii_case(OLD_IMPLEMENT_LABEL)
        {
            Self::Implement
        } else if plain.eq_ignore_ascii_case(PARK_LABEL) || plain.eq_ignore_ascii_case(DROP_LABEL) {
            Self::Text(plain)
        } else {
            Self::Text(answer.to_owned())
        }
    }
}

/// What the reply decided about one proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// The statement stands.
    Accepted,
    /// The user took this alternative instead.
    Alternative(char),
    /// Still undecided; the next round repeats it.
    Open,
}

/// A pick that asks for no decision on the proposals but for the whole plan to be parked or dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    /// Park the plan.
    Park,
    /// Drop the plan.
    Drop,
}

/// How a reply was read against a round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    decisions: Vec<(u8, Decision)>,
    go: bool,
    pick: Option<Pick>,
    unread: bool,
    text: String,
    label: String,
    narrowed: bool,
}

impl Reading {
    /// Each proposal number of the round with its decision, ascending.
    #[must_use]
    pub fn decisions(&self) -> &[(u8, Decision)] {
        &self.decisions
    }

    /// Whether the reply also asks to start the work.
    #[must_use]
    pub const fn go(&self) -> bool {
        self.go
    }

    /// The park or drop pick, when the reply was that.
    #[must_use]
    pub const fn pick(&self) -> Option<Pick> {
        self.pick
    }

    /// Whether the reply could not be read, so its words go to the agent.
    #[must_use]
    pub const fn unread(&self) -> bool {
        self.unread
    }

    /// The reply's raw text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// How many proposals are still open.
    #[must_use]
    pub fn open_count(&self) -> usize {
        self.decisions
            .iter()
            .filter(|(_, decision)| *decision == Decision::Open)
            .count()
    }

    /// The proposals of `round` the reply left open, to carry into the next round.
    #[must_use]
    pub fn carried(&self, round: &Round) -> Vec<Proposal> {
        self.select(round, |decision| decision == Decision::Open)
            .into_iter()
            .map(|(proposal, _)| proposal)
            .collect()
    }

    /// The proposals of `round` the reply decided, with their decisions, for [`render_decisions`].
    #[must_use]
    pub fn settled(&self, round: &Round) -> Vec<(Proposal, Decision)> {
        self.select(round, |decision| decision != Decision::Open)
    }

    fn select(&self, round: &Round, keep: impl Fn(Decision) -> bool) -> Vec<(Proposal, Decision)> {
        round
            .proposals()
            .iter()
            .filter_map(|proposal| {
                let decision = self
                    .decisions
                    .iter()
                    .find(|(number, _)| *number == proposal.number)
                    .map(|(_, decision)| *decision)?;
                keep(decision).then(|| (proposal.clone(), decision))
            })
            .collect()
    }

    /// One line on how the reply was read and how many proposals are open, such as
    /// `Read "3b": 1-2 accepted, 3 takes B, 4-10 unread. 7 open.`
    #[must_use]
    pub fn summary_line(&self) -> String {
        let open = self.open_count();
        if self.unread {
            return format!("Not read: your words go to the agent. {open} open.");
        }
        let mut parts = describe_runs(
            &self.decisions,
            if self.narrowed { "unread" } else { "open" },
        );
        if self.go {
            parts.push(String::from("go"));
        }
        if parts.is_empty() || self.pick.is_some() {
            parts = vec![String::from("nothing decided")];
        }
        format!(
            "Read \"{}\": {}. {open} open.",
            self.label,
            parts.join(", ")
        )
    }
}

fn describe_runs(decisions: &[(u8, Decision)], open_word: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut index = 0;
    while let Some(&(first, decision)) = decisions.get(index) {
        let mut last = first;
        let mut end = index + 1;
        if !matches!(decision, Decision::Alternative(_)) {
            while let Some(&(next, next_decision)) = decisions.get(end)
                && next_decision == decision
                && next == last.saturating_add(1)
            {
                last = next;
                end += 1;
            }
        }
        let span = if first == last {
            first.to_string()
        } else {
            format!("{first}-{last}")
        };
        parts.push(match decision {
            Decision::Accepted => format!("{span} accepted"),
            Decision::Alternative(letter) => format!("{span} takes {letter}"),
            Decision::Open => format!("{span} {open_word}"),
        });
        index = end;
    }
    parts
}

/// Reads `reply` against `round`: `accept`, `ok`, `yes`, `implement`, `go`, `3b 5a` pairs, one bare number, `park` or
/// `drop`, anything else unread. Case, surrounding whitespace and punctuation do not matter.
///
/// Letters and numbers the round does not have make the reply unread. With letter pairs, every proposal before the lowest
/// named number is accepted, each named one takes its alternative and the rest stay open; with one bare number, the proposals
/// before it are accepted and it and the rest stay open.
#[must_use]
pub fn read_reply(round: &Round, reply: &Reply) -> Reading {
    match reply {
        Reply::AcceptAll => accepted_all(round, false, "accept", "accept"),
        Reply::Implement => accepted_all(round, true, "implement", "implement"),
        Reply::Text(text) => read_text(round, text),
    }
}

fn base(round: &Round, text: &str, label: &str) -> Reading {
    Reading {
        decisions: round
            .proposals()
            .iter()
            .map(|proposal| (proposal.number, Decision::Open))
            .collect(),
        go: false,
        pick: None,
        unread: false,
        text: text.to_owned(),
        label: label.to_owned(),
        narrowed: false,
    }
}

fn accepted_all(round: &Round, go: bool, text: &str, label: &str) -> Reading {
    let mut reading = base(round, text, label);
    for (_, decision) in &mut reading.decisions {
        *decision = Decision::Accepted;
    }
    reading.go = go;
    reading
}

fn unread(round: &Round, text: &str) -> Reading {
    let mut reading = base(round, text, text.trim());
    reading.unread = true;
    reading
}

fn read_text(round: &Round, text: &str) -> Reading {
    let key = text
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase();
    match key.as_str() {
        "accept" | "ok" | "yes" => return accepted_all(round, false, text, text.trim()),
        "implement" | "go" => return accepted_all(round, true, text, text.trim()),
        "park" | "drop" => {
            let mut reading = base(round, text, text.trim());
            reading.pick = Some(if key == "park" {
                Pick::Park
            } else {
                Pick::Drop
            });
            return reading;
        }
        _ => {}
    }
    if let Some(pairs) = parse_pairs(text) {
        return read_pairs(round, text, &pairs);
    }
    if let Some(number) = parse_single_number(text) {
        return read_cut_off(round, text, number);
    }
    unread(round, text)
}

fn read_pairs(round: &Round, text: &str, pairs: &[(u32, char)]) -> Reading {
    let mut chosen: Vec<(u8, char)> = Vec::new();
    for &(number, letter) in pairs {
        let Ok(number) = u8::try_from(number) else {
            return unread(round, text);
        };
        let Some(proposal) = round
            .proposals()
            .iter()
            .find(|proposal| proposal.number == number)
        else {
            return unread(round, text);
        };
        if proposal.alternative(letter).is_none() {
            return unread(round, text);
        }
        let letter = letter.to_ascii_uppercase();
        match chosen.iter().find(|(named, _)| *named == number) {
            Some(&(_, earlier)) if earlier != letter => return unread(round, text),
            Some(_) => {}
            None => chosen.push((number, letter)),
        }
    }
    let Some(lowest) = chosen.iter().map(|(number, _)| *number).min() else {
        return unread(round, text);
    };
    let mut reading = base(round, text, text.trim());
    reading.narrowed = true;
    for (number, decision) in &mut reading.decisions {
        if let Some(&(_, letter)) = chosen.iter().find(|(named, _)| named == number) {
            *decision = Decision::Alternative(letter);
        } else if *number < lowest {
            *decision = Decision::Accepted;
        }
    }
    reading
}

fn read_cut_off(round: &Round, text: &str, number: u32) -> Reading {
    let Ok(number) = u8::try_from(number) else {
        return unread(round, text);
    };
    if !round
        .proposals()
        .iter()
        .any(|proposal| proposal.number == number)
    {
        return unread(round, text);
    }
    let mut reading = base(round, text, text.trim());
    for (proposal_number, decision) in &mut reading.decisions {
        if *proposal_number < number {
            *decision = Decision::Accepted;
        }
    }
    reading
}

fn parse_pairs(text: &str) -> Option<Vec<(u32, char)>> {
    let mut pairs = Vec::new();
    for token in text
        .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
        .map(|token| token.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|token| !token.is_empty())
    {
        let digits: String = token.chars().take_while(char::is_ascii_digit).collect();
        let mut rest = token.chars().skip(digits.chars().count());
        let letter = rest.next().filter(char::is_ascii_alphabetic)?;
        if rest.next().is_some() {
            return None;
        }
        pairs.push((digits.parse().ok()?, letter));
    }
    (!pairs.is_empty()).then_some(pairs)
}

fn parse_single_number(text: &str) -> Option<u32> {
    let mut found: Option<u32> = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if !c.is_ascii_digit() {
            continue;
        }
        let mut digits = String::from(c);
        while let Some(next) = chars.next_if(char::is_ascii_digit) {
            digits.push(next);
        }
        if chars.peek().is_some_and(|next| next.is_alphabetic()) {
            return None;
        }
        let value: u32 = digits.parse().ok()?;
        match found {
            Some(earlier) if earlier != value => return None,
            Some(_) | None => found = Some(value),
        }
    }
    found
}

/// The Markdown of a round.
///
/// The read-as line when there is a previous reading, the open count, then each proposal as a bold statement with its
/// alternatives on tab-indented lines and its background folded under a `<details>` block.
#[must_use]
pub fn render_markdown(round: &Round, previous: Option<&Reading>) -> String {
    let mut blocks: Vec<String> = Vec::new();
    if let Some(reading) = previous {
        blocks.push(reading.summary_line());
    }
    blocks.push(format!("{} open", round.proposals().len()));
    for proposal in round.proposals() {
        blocks.push(format!(
            "{}. **{}**",
            proposal.number,
            proposal.statement.trim()
        ));
        if !proposal.alternatives.is_empty() {
            blocks.push(tab_lines(&proposal.alternatives, None, MARKDOWN_BREAK));
        }
        blocks.push(format!(
            "<details><summary>Why this</summary>\n\n{}\n\n</details>",
            proposal.background.trim()
        ));
    }
    blocks.join("\n\n") + "\n"
}

/// The question texts of the `AskUserQuestion` for a round, one while it fits in [`ASK_TEXT_LIMIT`].
///
/// Each holds the reply hint and one numbered line per statement with its alternatives; the first also holds the read-as line
/// when there is a previous reading. A longer round is split between proposals into the fewest pieces of even size that
/// avoid a piece of one proposal, each saying which part it is.
///
/// # Errors
///
/// [`ProposalError::TooLongToAsk`] when one proposal takes more than [`ASK_PROPOSAL_LIMIT`].
pub fn render_ask_pieces(
    round: &Round,
    previous: Option<&Reading>,
) -> Result<Vec<String>, ProposalError> {
    let proposals = round.proposals();
    for proposal in proposals {
        let length = ask_length(&ask_block(proposal));
        if length > ASK_PROPOSAL_LIMIT {
            return Err(ProposalError::TooLongToAsk {
                number: proposal.number,
                cut: length - ASK_PROPOSAL_LIMIT,
            });
        }
    }
    let read_line = previous.map(ask_read_line);
    let whole = ask_text(
        read_line.as_deref(),
        &format!("{} open. {ASK_HINT}", proposals.len()),
        proposals,
    );
    if ask_length(&whole) <= ASK_TEXT_LIMIT {
        return Ok(vec![whole]);
    }
    Ok(split_ask(proposals, read_line.as_deref()).unwrap_or_else(|| vec![whole]))
}

fn split_ask(proposals: &[Proposal], read_line: Option<&str>) -> Option<Vec<String>> {
    let gaps = proposals.len().saturating_sub(1);
    (1_u32..1 << gaps)
        .filter_map(|cuts| {
            let mut groups: Vec<&[Proposal]> = Vec::new();
            let mut start = 0;
            for gap in 0..gaps {
                if cuts & (1 << gap) != 0 {
                    groups.push(proposals.get(start..=gap)?);
                    start = gap + 1;
                }
            }
            groups.push(proposals.get(start..)?);
            let texts: Vec<String> = groups
                .iter()
                .enumerate()
                .map(|(index, group)| {
                    let head = part_line(index + 1, groups.len(), group, proposals.len());
                    ask_text(read_line.filter(|_| index == 0), &head, group)
                })
                .collect();
            let longest = texts.iter().map(|text| ask_length(text)).max()?;
            let singles = groups.iter().filter(|group| group.len() == 1).count();
            let unevenness: usize = groups.iter().map(|group| group.len() * group.len()).sum();
            (longest <= ASK_TEXT_LIMIT)
                .then_some(((singles, groups.len(), unevenness, longest), texts))
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, texts)| texts)
}

fn part_line(part: usize, parts: usize, group: &[Proposal], open: usize) -> String {
    let span = match group {
        [first, .., last] => format!("proposals {} to {}", first.number, last.number),
        [only] => format!("proposal {}", only.number),
        [] => String::new(),
    };
    format!("Part {part} of {parts}, {span} ({open} open). {ASK_HINT}")
}

fn ask_read_line(reading: &Reading) -> String {
    let line = reading.summary_line();
    if ask_length(&line) <= READ_LINE_LIMIT {
        return line;
    }
    let short = Reading {
        label: String::from("your reply"),
        ..reading.clone()
    };
    short.summary_line()
}

fn ask_text(read_line: Option<&str>, head: &str, proposals: &[Proposal]) -> String {
    read_line
        .map(str::to_owned)
        .into_iter()
        .chain(std::iter::once(head.to_owned()))
        .chain(proposals.iter().map(ask_block))
        .collect::<Vec<_>>()
        .join("\n")
}

fn ask_block(proposal: &Proposal) -> String {
    let head = ask_head(proposal);
    if proposal.alternatives.is_empty() {
        head
    } else {
        format!("{head}\n{}", tab_lines(&proposal.alternatives, None, ""))
    }
}

fn ask_head(proposal: &Proposal) -> String {
    format!("{}. {}", proposal.number, proposal.statement.trim())
}

fn ask_length(text: &str) -> usize {
    text.encode_utf16().count()
}

fn spaced_words(text: &str) -> String {
    format!(
        " {} ",
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    )
}

/// The numbers of the proposals `question` puts to the user whole, spacing ignored.
///
/// `None` when it shows none, or when another proposal of the round appears in it shortened or reworded: its statement without
/// every alternative, or a line that starts with its number.
#[must_use]
pub fn shown_numbers(round: &Round, question: &str) -> Option<Vec<u8>> {
    let shown = spaced_words(question);
    let mut numbers = Vec::new();
    for proposal in round.proposals() {
        if shown.contains(&spaced_words(&ask_block(proposal))) {
            numbers.push(proposal.number);
        } else if shown.contains(&spaced_words(&ask_head(proposal))) {
            return None;
        }
    }
    (!numbers.is_empty() && !has_stray_line(round, question, &numbers)).then_some(numbers)
}

/// Whether a line of `question` starts with the number of a proposal not in `whole` and belongs to none of those that are.
fn has_stray_line(round: &Round, question: &str, whole: &[u8]) -> bool {
    let (shown, hidden): (Vec<&Proposal>, Vec<&Proposal>) = round
        .proposals()
        .iter()
        .partition(|proposal| whole.contains(&proposal.number));
    let blocks: Vec<String> = shown.into_iter().map(ask_block).collect();
    question.lines().map(str::trim).any(|line| {
        hidden
            .iter()
            .any(|proposal| line.starts_with(&format!("{}. ", proposal.number)))
            && !blocks
                .iter()
                .flat_map(|block| block.lines())
                .any(|whole_line| whole_line.trim() == line)
    })
}

/// The answer to one question of a round's ask: the proposals it showed and the reply to them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PieceReply {
    /// The numbers the question showed.
    pub numbers: Vec<u8>,
    /// The reply.
    pub reply: Reply,
}

/// Reads the answers to a round's questions, oldest first; `None` while a proposal is in no answered question.
///
/// A later answer for a proposal replaces an earlier one. A `park` or `drop` answer to any question is the reading of the
/// whole round. The work starts when an answer asked for it and no proposal is left open.
#[must_use]
pub fn read_pieces(round: &Round, replies: &[PieceReply]) -> Option<Reading> {
    let readings: Vec<Reading> = replies
        .iter()
        .map(|answer| read_reply(&round.piece(&answer.numbers), &answer.reply))
        .collect();
    if let Some(picked) = readings.iter().rev().find(|reading| reading.pick.is_some()) {
        let mut whole = base(round, &picked.text, &picked.label);
        whole.pick = picked.pick;
        return Some(whole);
    }
    let mut used = Vec::new();
    let mut decisions = Vec::new();
    for proposal in round.proposals() {
        let (at, decision) = readings
            .iter()
            .enumerate()
            .rev()
            .find_map(|(at, reading)| {
                reading
                    .decisions
                    .iter()
                    .find(|(number, _)| *number == proposal.number)
                    .map(|(_, decision)| (at, *decision))
            })?;
        used.push(at);
        decisions.push((proposal.number, decision));
    }
    used.sort_unstable();
    used.dedup();
    let used: Vec<&Reading> = used.iter().filter_map(|&at| readings.get(at)).collect();
    if let [only] = used.as_slice()
        && only.decisions.len() == decisions.len()
    {
        return Some((*only).clone());
    }
    let mut labels: Vec<&str> = Vec::new();
    for reading in &used {
        if !labels.contains(&reading.label.as_str()) {
            labels.push(&reading.label);
        }
    }
    let open = decisions
        .iter()
        .any(|(_, decision)| *decision == Decision::Open);
    Some(Reading {
        go: !open && used.iter().any(|reading| reading.go),
        pick: None,
        unread: used.iter().all(|reading| reading.unread),
        text: used
            .iter()
            .map(|reading| reading.text.as_str())
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        label: labels.join("\", \""),
        narrowed: used.iter().any(|reading| reading.narrowed),
        decisions,
    })
}

fn tab_lines(alternatives: &[Alternative], taken: Option<char>, line_end: &str) -> String {
    alternatives
        .iter()
        .map(|alt| {
            let mark = if taken == Some(alt.letter) {
                " \u{2190} taken"
            } else {
                ""
            };
            let text = alt.text.split_whitespace().collect::<Vec<_>>().join(" ");
            format!("\t{}: {text}{mark}{line_end}", alt.letter)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The lines [`render_decisions`] writes, grouped per decided proposal: the tab-indented alternative lines join the line above
/// them, and the Markdown hard break at their end is dropped.
#[must_use]
pub fn decision_entries(decisions: &str) -> Vec<String> {
    let mut entries: Vec<String> = Vec::new();
    for line in decisions.lines().filter(|line| !line.trim().is_empty()) {
        match entries.last_mut() {
            Some(last) if line.starts_with('\t') => {
                last.push('\n');
                last.push_str(line.trim_end());
            }
            _ => entries.push(line.to_owned()),
        }
    }
    entries
}

/// The decided proposals as a numbered list.
///
/// Each reads `N. <statement> — accepted` or `N. <statement> — took B: <alternative>`, followed by its alternatives on
/// one-tab-indented lines (the taken one marked `← taken`); `none` when nothing is decided. Open proposals are skipped.
/// [`decision_entries`] groups the lines back per proposal.
#[must_use]
pub fn render_decisions(decided: &[(Proposal, Decision)]) -> String {
    let lines: Vec<String> = decided
        .iter()
        .filter_map(|(proposal, decision)| {
            let statement = proposal.statement.trim();
            let listed = |head: String, taken: Option<char>| {
                if proposal.alternatives.is_empty() {
                    head
                } else {
                    format!(
                        "{head}\n{}",
                        tab_lines(&proposal.alternatives, taken, MARKDOWN_BREAK)
                    )
                }
            };
            match decision {
                Decision::Open => None,
                Decision::Accepted => Some(listed(
                    format!("{}. {statement}{ANSWER_SEPARATOR}accepted", proposal.number),
                    None,
                )),
                Decision::Alternative(letter) => {
                    let text = proposal
                        .alternative(*letter)
                        .map(|alt| format!(": {}", alt.text.trim()))
                        .unwrap_or_default();
                    Some(listed(
                        format!(
                            "{}. {statement}{ANSWER_SEPARATOR}took {letter}{text}",
                            proposal.number
                        ),
                        Some(*letter),
                    ))
                }
            }
        })
        .collect();
    if lines.is_empty() {
        String::from("none")
    } else {
        lines.join("\n")
    }
}

#[cfg(test)]
#[expect(
    clippy::expect_used,
    reason = "tests fail loudly on an unexpected error"
)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn proposal(number: u8, alternatives: usize) -> Proposal {
        Proposal {
            number,
            statement: format!("statement {number}"),
            background: format!("because {number}"),
            alternatives: LETTERS
                .iter()
                .take(alternatives)
                .map(|&letter| Alternative {
                    letter,
                    text: format!("option {letter}"),
                })
                .collect(),
        }
    }

    fn round_of(numbers: &[u8], alternatives: usize) -> Round {
        Round::new(
            1,
            numbers.iter().map(|&n| proposal(n, alternatives)).collect(),
        )
        .expect("valid round")
    }

    fn ten() -> Round {
        round_of(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10], 3)
    }

    fn ask(round: &Round, previous: Option<&Reading>) -> String {
        let mut pieces = render_ask_pieces(round, previous).expect("fits");
        assert_eq!(pieces.len(), 1, "one question");
        pieces.remove(0)
    }

    /// A round whose proposal `n` has a statement of `lengths[n - 1]` characters and three alternatives of 40.
    fn sized(lengths: &[usize]) -> Round {
        let proposals = lengths
            .iter()
            .zip(1_u8..)
            .map(|(&length, number)| {
                let mut made = proposal(number, 3);
                made.statement = "s".repeat(length);
                for alt in &mut made.alternatives {
                    alt.text = format!("{number}{}", "a".repeat(40));
                }
                made
            })
            .collect();
        Round::new(1, proposals).expect("valid round")
    }

    fn pieces_of(round: &Round) -> Vec<Vec<u8>> {
        render_ask_pieces(round, None)
            .expect("fits")
            .iter()
            .map(|text| shown_numbers(round, text).expect("whole proposals"))
            .collect()
    }

    #[test]
    fn a_long_round_splits_evenly_and_shows_everything_once() {
        let round = sized(&[180; 10]);
        let texts = render_ask_pieces(&round, Some(&read(&ten(), "3b"))).expect("fits");
        assert!(texts.iter().all(|text| ask_length(text) <= ASK_TEXT_LIMIT));
        assert_eq!(
            pieces_of(&round),
            [vec![1, 2, 3, 4, 5], vec![6, 7, 8, 9, 10]]
        );
        assert!(texts[0].starts_with("Read \"3b\":"), "{}", texts[0]);
        assert!(texts[0].contains("\nPart 1 of 2, proposals 1 to 5 (10 open). Pick"));
        assert!(texts[1].starts_with("Part 2 of 2, proposals 6 to 10 (10 open)."));
        let joined = texts.join("\n");
        for proposal in round.proposals() {
            assert_eq!(joined.matches(&ask_block(proposal)).count(), 1);
        }
    }

    #[test]
    fn six_split_without_a_leftover() {
        let pieces = pieces_of(&sized(&[300; 6]));
        assert_eq!(pieces, [vec![1, 2, 3], vec![4, 5, 6]]);
        let uneven = pieces_of(&sized(&[1000, 300, 100, 100, 100, 100]));
        assert!(
            uneven.len() == 2 && uneven.iter().all(|piece| piece.len() > 1),
            "{uneven:?}"
        );
    }

    #[test]
    fn proposals_too_long_to_share_go_alone() {
        assert_eq!(pieces_of(&sized(&[1200; 3])), [vec![1], vec![2], vec![3]]);
    }

    #[test]
    fn one_proposal_over_the_limit_is_refused_with_how_much_to_cut() {
        let fixed = ask_length(&ask_block(&sized(&[1, 1]).proposals()[0])) - 1;
        let room = ASK_PROPOSAL_LIMIT - fixed;
        assert!(render_ask_pieces(&sized(&[room, 10]), None).is_ok());
        let refused = render_ask_pieces(&sized(&[10, room + 7]), None).expect_err("too long");
        assert_eq!(refused, ProposalError::TooLongToAsk { number: 2, cut: 7 });
        assert!(
            refused.to_string().contains("cut at least 7 characters"),
            "{refused}"
        );
    }

    #[test]
    fn the_read_line_drops_an_overlong_quote() {
        let long = read(
            &ten(),
            &format!("not sure about 4 {}", "really ".repeat(100)),
        );
        let text = ask(&round_of(&[1, 2], 0), Some(&long));
        assert!(
            text.starts_with("Read \"your reply\": 1-3 accepted"),
            "{text}"
        );
    }

    #[test]
    fn a_question_that_drops_an_alternative_shows_nothing() {
        let round = round_of(&[1, 2], 3);
        let text = ask(&round, None);
        assert_eq!(shown_numbers(&round, &text), Some(vec![1, 2]));
        assert_eq!(
            shown_numbers(&round, &text.replace('\n', "  ")),
            Some(vec![1, 2])
        );
        assert_eq!(
            shown_numbers(&round, "1. statement 1\n2. statement 2"),
            None
        );
        assert_eq!(shown_numbers(&round, "Which one?"), None);
        let reworded = text.replace(
            "2. statement 2\n\tA: option A\n\tB: option B\n\tC: option C",
            "2. the second",
        );
        assert_eq!(shown_numbers(&round, &reworded), None);
    }

    #[test]
    fn a_numbered_line_inside_a_shown_statement_is_not_another_proposal() {
        let mut listed = proposal(1, 0);
        listed.statement = String::from("do both:\n2. then this");
        let round = Round::new(1, vec![listed, proposal(2, 0)]).expect("valid round");
        assert_eq!(
            shown_numbers(&round, &ask_block(&round.proposals()[0])),
            Some(vec![1])
        );
    }

    fn answer(numbers: &[u8], text: &str) -> PieceReply {
        PieceReply {
            numbers: numbers.to_vec(),
            reply: Reply::from_answer(text),
        }
    }

    #[test]
    fn answers_in_either_order_settle_the_same_numbers() {
        let first = answer(&[1, 2, 3, 4, 5], "3b");
        let second = answer(&[6, 7, 8, 9, 10], "up to 8");
        assert_eq!(read_pieces(&ten(), std::slice::from_ref(&first)), None);
        assert_eq!(read_pieces(&ten(), std::slice::from_ref(&second)), None);
        let forth = read_pieces(&ten(), &[first.clone(), second.clone()]).expect("settled");
        let back = read_pieces(&ten(), &[second, first]).expect("settled");
        assert_eq!(forth.decisions(), back.decisions());
        let open: Vec<u8> = forth.carried(&ten()).iter().map(|p| p.number).collect();
        assert_eq!(open, [4, 5, 8, 9, 10]);
        assert_eq!(decision_of(&forth, 3), Decision::Alternative('B'));
        assert!(!forth.go());
    }

    #[test]
    fn a_number_from_another_piece_is_unread_there() {
        let reading = read_pieces(
            &ten(),
            &[
                answer(&[1, 2, 3, 4, 5], "7b"),
                answer(&[6, 7, 8, 9, 10], "accept"),
            ],
        )
        .expect("settled");
        assert_eq!(reading.open_count(), 5);
        assert!(!reading.unread());
    }

    #[test]
    fn the_work_starts_once_every_piece_is_answered_with_nothing_open() {
        let go = answer(&[1, 2, 3, 4, 5], ACCEPT_IMPLEMENT_LABEL);
        assert_eq!(read_pieces(&ten(), std::slice::from_ref(&go)), None);
        let done = read_pieces(&ten(), &[go.clone(), answer(&[6, 7, 8, 9, 10], "accept")]);
        assert!(done.expect("settled").go());
        let held = read_pieces(&ten(), &[go, answer(&[6, 7, 8, 9, 10], "7b")]);
        assert!(!held.expect("settled").go());
    }

    #[test]
    fn park_or_drop_on_one_piece_settles_the_whole_round() {
        for (label, pick) in [(PARK_LABEL, Pick::Park), (DROP_LABEL, Pick::Drop)] {
            let reading = read_pieces(&ten(), &[answer(&[6, 7], label)]).expect("settled");
            assert_eq!(reading.pick(), Some(pick));
            assert_eq!(reading.open_count(), 10);
        }
    }

    #[test]
    fn one_answer_for_the_whole_round_reads_as_before() {
        let all: Vec<u8> = (1..=10).collect();
        assert_eq!(
            read_pieces(&ten(), &[answer(&all, "3b")]),
            Some(read(&ten(), "3b"))
        );
    }

    fn read(round: &Round, text: &str) -> Reading {
        read_reply(round, &Reply::Text(text.to_owned()))
    }

    fn decision_of(reading: &Reading, number: u8) -> Decision {
        reading
            .decisions()
            .iter()
            .find(|(n, _)| *n == number)
            .map(|(_, d)| *d)
            .expect("number in round")
    }

    #[test]
    fn accept_words_accept_everything() {
        for text in ["accept", "OK", " yes! ", "Accept.", "..ok.."] {
            let reading = read(&ten(), text);
            assert_eq!(reading.open_count(), 0, "{text}");
            assert!(!reading.go() && !reading.unread(), "{text}");
            assert!(
                reading
                    .decisions()
                    .iter()
                    .all(|(_, d)| *d == Decision::Accepted),
                "{text}"
            );
        }
    }

    #[test]
    fn implement_words_accept_and_go() {
        for text in ["implement", "go", "Go!"] {
            let reading = read(&ten(), text);
            assert!(reading.go(), "{text}");
            assert_eq!(reading.open_count(), 0, "{text}");
        }
        assert!(read_reply(&ten(), &Reply::Implement).go());
        assert_eq!(read_reply(&ten(), &Reply::AcceptAll).open_count(), 0);
        assert!(!read_reply(&ten(), &Reply::AcceptAll).go());
    }

    #[test]
    fn letter_pair_accepts_before_and_leaves_the_rest_unread() {
        let reading = read(&ten(), "3b");
        assert_eq!(decision_of(&reading, 1), Decision::Accepted);
        assert_eq!(decision_of(&reading, 2), Decision::Accepted);
        assert_eq!(decision_of(&reading, 3), Decision::Alternative('B'));
        assert_eq!(decision_of(&reading, 4), Decision::Open);
        assert_eq!(decision_of(&reading, 10), Decision::Open);
        assert_eq!(reading.open_count(), 7);
        assert_eq!(
            reading.summary_line(),
            "Read \"3b\": 1-2 accepted, 3 takes B, 4-10 unread. 7 open."
        );
    }

    #[test]
    fn several_pairs_name_several_proposals() {
        let reading = read(&ten(), "3b 5a");
        assert_eq!(decision_of(&reading, 2), Decision::Accepted);
        assert_eq!(decision_of(&reading, 3), Decision::Alternative('B'));
        assert_eq!(decision_of(&reading, 4), Decision::Open);
        assert_eq!(decision_of(&reading, 5), Decision::Alternative('A'));
        assert_eq!(decision_of(&reading, 6), Decision::Open);
        assert_eq!(reading.open_count(), 6);
        assert_eq!(
            reading.summary_line(),
            "Read \"3b 5a\": 1-2 accepted, 3 takes B, 4 unread, 5 takes A, 6-10 unread. 6 open."
        );
    }

    #[test]
    fn pairs_may_come_in_any_order_and_case() {
        let reading = read(&ten(), "5A, 3b");
        assert_eq!(decision_of(&reading, 3), Decision::Alternative('B'));
        assert_eq!(decision_of(&reading, 5), Decision::Alternative('A'));
        assert_eq!(decision_of(&reading, 1), Decision::Accepted);
    }

    #[test]
    fn a_letter_the_proposal_lacks_is_unread() {
        let round = round_of(&[1, 2, 3], 2);
        let reading = read(&round, "2c");
        assert!(reading.unread());
        assert_eq!(reading.open_count(), 3);
        let none = round_of(&[1, 2, 3], 0);
        assert!(read(&none, "1a").unread());
    }

    #[test]
    fn numbers_out_of_range_are_unread() {
        for text in ["11b", "0a", "99", "300a", "up to 11"] {
            let reading = read(&ten(), text);
            assert!(reading.unread(), "{text}");
            assert_eq!(reading.open_count(), 10, "{text}");
        }
    }

    #[test]
    fn conflicting_letters_for_one_number_are_unread() {
        assert!(read(&ten(), "3a 3b").unread());
        assert!(!read(&ten(), "3a 3a").unread());
    }

    #[test]
    fn a_bare_number_cuts_off_acceptance() {
        for text in [
            "4",
            "up to 4",
            "accept, but I don't know about 4..",
            "not sure about 4",
            "4 4",
        ] {
            let reading = read(&ten(), text);
            assert!(!reading.unread(), "{text}");
            assert_eq!(decision_of(&reading, 3), Decision::Accepted, "{text}");
            assert_eq!(decision_of(&reading, 4), Decision::Open, "{text}");
            assert_eq!(decision_of(&reading, 10), Decision::Open, "{text}");
            assert_eq!(reading.open_count(), 7, "{text}");
        }
        assert_eq!(
            read(&ten(), "4").summary_line(),
            "Read \"4\": 1-3 accepted, 4-10 open. 7 open."
        );
    }

    #[test]
    fn two_different_bare_numbers_are_unread() {
        assert!(read(&ten(), "3 and 5").unread());
    }

    #[test]
    fn park_and_drop_decide_nothing() {
        let park = read(&ten(), "Park");
        assert_eq!(park.pick(), Some(Pick::Park));
        assert_eq!(park.open_count(), 10);
        assert!(!park.unread());
        assert_eq!(read(&ten(), "drop.").pick(), Some(Pick::Drop));
        assert_eq!(
            park.summary_line(),
            "Read \"Park\": nothing decided. 10 open."
        );
    }

    #[test]
    fn other_words_are_unread_and_kept() {
        let reading = read(&ten(), "make it faster");
        assert!(reading.unread());
        assert_eq!(reading.text(), "make it faster");
        assert_eq!(reading.pick(), None);
        assert_eq!(
            reading.summary_line(),
            "Not read: your words go to the agent. 10 open."
        );
        assert!(read(&ten(), "").unread());
    }

    #[test]
    fn accept_summary_lists_the_whole_round() {
        assert_eq!(
            read_reply(&ten(), &Reply::AcceptAll).summary_line(),
            "Read \"accept\": 1-10 accepted. 0 open."
        );
        assert_eq!(
            read_reply(&ten(), &Reply::Implement).summary_line(),
            "Read \"implement\": 1-10 accepted, go. 0 open."
        );
    }

    #[test]
    fn runs_break_where_numbers_have_gaps() {
        let round = round_of(&[2, 3, 5, 6], 1);
        assert_eq!(
            read(&round, "accept").summary_line(),
            "Read \"accept\": 2-3 accepted, 5-6 accepted. 0 open."
        );
    }

    #[test]
    fn round_validation_refuses_what_breaks_the_rules() {
        let one = vec![proposal(1, 0)];
        assert_eq!(Round::new(1, one), Err(ProposalError::ProposalCount(1)));
        let many: Vec<Proposal> = (1..=11).map(|n| proposal(n, 0)).collect();
        assert_eq!(Round::new(1, many), Err(ProposalError::ProposalCount(11)));
        assert_eq!(
            Round::new(1, vec![proposal(0, 0), proposal(1, 0)]),
            Err(ProposalError::ZeroNumber)
        );
        assert_eq!(
            Round::new(1, vec![proposal(2, 0), proposal(2, 0)]),
            Err(ProposalError::NumberOrder {
                previous: 2,
                current: 2
            })
        );
        assert_eq!(
            Round::new(1, vec![proposal(3, 0), proposal(2, 0)]),
            Err(ProposalError::NumberOrder {
                previous: 3,
                current: 2
            })
        );
    }

    #[test]
    fn proposal_validation_refuses_bad_text_and_letters() {
        let mut empty = proposal(1, 0);
        empty.statement = String::from("  ");
        assert_eq!(
            Round::new(1, vec![empty, proposal(2, 0)]),
            Err(ProposalError::Statement { number: 1 })
        );
        let mut heading = proposal(2, 0);
        heading.background = String::from("fine\n## Heading\nmore");
        assert_eq!(
            Round::new(1, vec![proposal(1, 0), heading]),
            Err(ProposalError::Background { number: 2 })
        );
        let mut inline = proposal(2, 0);
        inline.statement = String::from("a ## b");
        assert!(Round::new(1, vec![proposal(1, 0), inline]).is_ok());
        let mut five = proposal(1, 4);
        five.alternatives.push(Alternative {
            letter: 'E',
            text: String::from("x"),
        });
        assert_eq!(
            Round::new(1, vec![five, proposal(2, 0)]),
            Err(ProposalError::AlternativeCount {
                number: 1,
                count: 5
            })
        );
        let mut skipped = proposal(1, 2);
        skipped.alternatives[1].letter = 'C';
        assert_eq!(
            Round::new(1, vec![skipped, proposal(2, 0)]),
            Err(ProposalError::Alternative {
                number: 1,
                letter: 'C'
            })
        );
        let mut blank = proposal(1, 1);
        blank.alternatives[0].text.clear();
        assert!(Round::new(1, vec![blank, proposal(2, 0)]).is_err());
    }

    #[test]
    fn error_messages_tell_what_to_change() {
        let message = ProposalError::ProposalCount(1).to_string();
        assert!(
            message.contains("2 to 10") && message.contains("split or merge"),
            "{message}"
        );
    }

    fn draft(tag: &str) -> Draft {
        Draft {
            statement: format!("new {tag}"),
            background: String::from("why"),
            alternatives: vec![String::from("x"), String::from("y"), String::from("z")],
        }
    }

    #[test]
    fn carried_keep_numbers_and_new_follow_the_highest_used() {
        let carried = vec![proposal(2, 0), proposal(5, 1)];
        let round = Round::next(2, carried, 7, vec![draft("a"), draft("b")]).expect("next round");
        let numbers: Vec<u8> = round.proposals().iter().map(|p| p.number).collect();
        assert_eq!(numbers, [2, 5, 8, 9]);
        assert_eq!(round.number(), 2);
        assert_eq!(round.highest_number(), 9);
        let letters: Vec<char> = round.proposals()[2]
            .alternatives
            .iter()
            .map(|a| a.letter)
            .collect();
        assert_eq!(letters, ['A', 'B', 'C']);
    }

    #[test]
    fn highest_carried_counts_when_higher_than_the_given_highest() {
        let round = Round::next(2, vec![proposal(6, 0)], 3, vec![draft("a")]).expect("next round");
        assert_eq!(round.highest_number(), 7);
    }

    #[test]
    fn numbering_runs_out_at_255() {
        assert_eq!(
            Round::next(2, vec![proposal(1, 0)], 255, vec![draft("a")]),
            Err(ProposalError::NumbersExhausted)
        );
    }

    fn with_alternatives(count: usize) -> Draft {
        let mut made = draft("v");
        made.alternatives = (0..count).map(|n| format!("alt {n}")).collect();
        made
    }

    #[test]
    fn a_new_proposal_with_one_or_two_alternatives_is_refused() {
        for count in [1, 2] {
            assert_eq!(
                Round::next(2, vec![proposal(1, 0)], 1, vec![with_alternatives(count)]),
                Err(ProposalError::TooFewAlternatives { number: 2, count })
            );
        }
        for count in [0, 3, 4] {
            assert!(
                Round::next(2, vec![proposal(1, 0)], 1, vec![with_alternatives(count)]).is_ok(),
                "{count}"
            );
        }
    }

    #[test]
    fn the_first_round_needs_a_proposal_with_three_alternatives() {
        assert_eq!(
            Round::next(
                1,
                vec![],
                0,
                vec![with_alternatives(0), with_alternatives(0)]
            ),
            Err(ProposalError::FirstRoundWithoutVariants)
        );
        assert!(
            Round::next(
                1,
                vec![],
                0,
                vec![with_alternatives(0), with_alternatives(3)]
            )
            .is_ok()
        );
        assert!(
            Round::next(
                2,
                vec![],
                0,
                vec![with_alternatives(0), with_alternatives(0)]
            )
            .is_ok()
        );
    }

    #[test]
    fn a_matching_letter_prefix_is_stripped() {
        let mut made = with_alternatives(3);
        made.alternatives = ["A: one", "b. two", "C: three"].map(String::from).to_vec();
        let round = Round::next(2, vec![proposal(1, 0)], 1, vec![made]).expect("round");
        let texts: Vec<&str> = round.proposals()[1]
            .alternatives
            .iter()
            .map(|a| a.text.as_str())
            .collect();
        assert_eq!(texts, ["one", "two", "three"]);
        assert_eq!(strip_letter_prefix("B: A: x", 'B'), "A: x");
        assert_eq!(strip_letter_prefix("A: x", 'B'), "A: x");
        assert_eq!(strip_letter_prefix("Auth: x", 'A'), "Auth: x");
    }

    #[test]
    fn decision_entries_group_the_tab_lines_per_proposal_and_flatten_newlines() {
        let mut taken = proposal(3, 2);
        taken.alternatives[0].text = String::from("keep it\nbut log");
        let text = render_decisions(&[
            (proposal(1, 0), Decision::Accepted),
            (taken, Decision::Alternative('B')),
        ]);
        let entries = decision_entries(&text);
        assert_eq!(entries.len(), 2, "{entries:?}");
        assert_eq!(
            entries[1],
            "3. statement 3 \u{2014} took B: option B\n\tA: keep it but log\n\tB: option B \u{2190} taken"
        );
        assert_eq!(decision_entries("none").len(), 1);
    }

    #[test]
    fn markdown_and_decisions_end_alternative_lines_with_a_hard_break() {
        let round = round_of(&[1, 2], 2);
        assert!(render_markdown(&round, None).contains("\tA: option A  \n\tB: option B  \n"));
        assert!(!ask(&round, None).contains("  \n"));
    }

    #[test]
    fn the_letter_prefix_needs_a_space_and_an_empty_remainder_fails() {
        assert_eq!(strip_letter_prefix("A.I. triage", 'A'), "A.I. triage");
        assert_eq!(strip_letter_prefix("a: x", 'A'), "x");
        let mut made = with_alternatives(3);
        made.alternatives[0] = String::from("A: ");
        assert!(Round::next(2, vec![proposal(1, 0)], 1, vec![made]).is_err());
    }

    #[test]
    fn round_one_variants_boundaries_and_error_order() {
        assert!(
            Round::next(
                1,
                vec![],
                0,
                vec![with_alternatives(0), with_alternatives(4)]
            )
            .is_ok()
        );
        assert_eq!(
            Round::next(
                1,
                vec![],
                0,
                vec![with_alternatives(1), with_alternatives(0)]
            ),
            Err(ProposalError::TooFewAlternatives {
                number: 1,
                count: 1
            })
        );
    }

    #[test]
    fn stored_rounds_with_zero_or_two_alternatives_still_read() {
        let round = Round::new(1, vec![proposal(1, 0), proposal(2, 2)]).expect("stored round");
        assert_eq!(round.proposals().len(), 2);
    }

    #[test]
    fn too_many_alternatives_in_a_draft_are_refused() {
        let mut big = draft("a");
        big.alternatives = (0..5).map(|n| n.to_string()).collect();
        assert!(Round::next(2, vec![proposal(1, 0)], 1, vec![big]).is_err());
    }

    #[test]
    fn carried_and_settled_split_the_round() {
        let round = round_of(&[1, 2, 3, 4], 2);
        let reading = read(&round, "3a");
        let carried: Vec<u8> = reading.carried(&round).iter().map(|p| p.number).collect();
        assert_eq!(carried, [4]);
        let settled: Vec<(u8, Decision)> = reading
            .settled(&round)
            .iter()
            .map(|(p, d)| (p.number, *d))
            .collect();
        assert_eq!(
            settled,
            [
                (1, Decision::Accepted),
                (2, Decision::Accepted),
                (3, Decision::Alternative('A'))
            ]
        );
    }

    #[test]
    fn markdown_has_the_read_line_the_count_and_folded_proposals() {
        let round = round_of(&[4, 5], 2);
        let previous = read(&ten(), "3b");
        let text = render_markdown(&round, Some(&previous));
        assert!(text.starts_with("Read \"3b\":"), "{text}");
        assert!(text.contains("\n\n2 open\n"), "{text}");
        assert!(text.contains("4. **statement 4**"), "{text}");
        assert!(
            text.contains("<details><summary>Why this</summary>"),
            "{text}"
        );
        assert!(text.contains("because 4"), "{text}");
        assert!(
            text.contains("4. **statement 4**\n\n\tA: option A  \n\tB: option B  \n\n<details>"),
            "{text}"
        );
        assert!(!text.contains("Alternatives:"), "{text}");
        assert!(text.contains("</details>"), "{text}");
        let first = render_markdown(&round, None);
        assert!(first.starts_with("2 open\n"), "{first}");
        let bare = render_markdown(&round_of(&[1, 2], 0), None);
        assert!(!bare.contains("Alternatives:"), "{bare}");
    }

    #[test]
    fn ask_text_has_hint_and_one_line_per_statement_only() {
        let round = round_of(&[4, 5], 2);
        let text = ask(&round, Some(&read(&ten(), "make it faster")));
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "Not read: your words go to the agent. 10 open.");
        assert_eq!(
            lines[1],
            "2 open. Pick an option, or type 3b, up to 4, or your own words."
        );
        assert_eq!(
            lines[2..],
            [
                "4. statement 4",
                "\tA: option A",
                "\tB: option B",
                "5. statement 5",
                "\tA: option A",
                "\tB: option B"
            ]
        );
        assert!(!text.contains("because"), "{text}");
    }

    #[test]
    fn numbered_and_marked_park_and_drop_labels_read_as_picks() {
        let round = round_of(&[1, 2], 1);
        for (label, pick) in [
            ("2. Park", Pick::Park),
            ("Park (Recommended)", Pick::Park),
            ("PARK", Pick::Park),
            ("3. drop", Pick::Drop),
        ] {
            let reading = read_reply(&round, &Reply::from_answer(label));
            assert_eq!(reading.pick(), Some(pick), "{label}");
        }
    }

    #[test]
    fn ask_options_must_be_exactly_the_three_in_order() {
        assert!(is_ask_options(&[
            "1. Accept all and implement (Recommended)",
            "2. Park",
            "3. Drop"
        ]));
        assert!(!is_ask_options(&[
            "Park",
            "Accept all and implement",
            "Drop"
        ]));
        assert!(!is_ask_options(&[
            "Accept all and implement",
            "Park",
            "Drop",
            "Other"
        ]));
        assert!(!is_ask_options(&["Accept all and implement"]));
        assert!(!is_ask_options(&[]));
    }

    #[test]
    fn park_and_drop_labels_read_as_picks_deciding_nothing() {
        let round = round_of(&[1, 2], 1);
        for (label, pick) in [(PARK_LABEL, Pick::Park), (DROP_LABEL, Pick::Drop)] {
            let reading = read_reply(&round, &Reply::from_answer(label));
            assert_eq!(reading.pick(), Some(pick), "{label}");
            assert_eq!(reading.open_count(), 2, "{label}");
            assert!(!reading.go() && !reading.unread(), "{label}");
        }
    }

    #[test]
    fn ask_text_has_no_brackets_without_alternatives() {
        let text = ask(&round_of(&[1, 2], 0), None);
        assert_eq!(
            text.lines().collect::<Vec<_>>()[1..],
            ["1. statement 1", "2. statement 2"]
        );
    }

    #[test]
    fn ask_text_keeps_long_alternatives_whole() {
        let mut long = proposal(1, 1);
        long.alternatives[0].text = "x".repeat(300);
        let round = Round::new(1, vec![long, proposal(2, 0)]).expect("valid round");
        assert!(ask(&round, None).contains(&format!("\tA: {}", "x".repeat(300))));
    }

    #[test]
    fn decisions_list_accepted_and_taken_alternatives() {
        let mut taken = proposal(3, 2);
        taken.statement = String::from("use X");
        let decided = vec![
            (proposal(1, 0), Decision::Accepted),
            (taken, Decision::Alternative('B')),
            (proposal(4, 0), Decision::Open),
        ];
        assert_eq!(
            render_decisions(&decided),
            "1. statement 1 \u{2014} accepted\n3. use X \u{2014} took B: option B\n\tA: option A  \n\tB: option B \u{2190} taken  "
        );
        assert_eq!(render_decisions(&[]), "none");
    }

    fn round_strategy() -> impl Strategy<Value = Round> {
        proptest::collection::vec((1_u8..=4, 0_usize..=4), MIN_PROPOSALS..=MAX_PROPOSALS).prop_map(
            |steps| {
                let mut number = 0_u8;
                let proposals = steps
                    .into_iter()
                    .map(|(gap, alternatives)| {
                        number += gap;
                        proposal(number, alternatives)
                    })
                    .collect();
                Round::new(1, proposals).expect("valid generated round")
            },
        )
    }

    fn reply_strategy() -> impl Strategy<Value = String> {
        prop_oneof![
            proptest::collection::vec((0_u32..=45, "[a-eA-E]"), 1..4).prop_map(|pairs| {
                pairs
                    .into_iter()
                    .map(|(n, l)| format!("{n}{l}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            }),
            (0_u32..=45).prop_map(|n| format!("up to {n}")),
            Just(String::from("accept")),
            Just(String::from("implement")),
            Just(String::from("park")),
            ".{0,20}",
        ]
    }

    proptest! {
        #[test]
        fn every_piece_stays_under_the_limit(
            lengths in proptest::collection::vec(1_usize..1250, MIN_PROPOSALS..=MAX_PROPOSALS),
        ) {
            let round = sized(&lengths);
            let texts = render_ask_pieces(&round, Some(&read(&ten(), "3b"))).expect("each fits");
            prop_assert!(texts.iter().all(|text| ask_length(text) <= ASK_TEXT_LIMIT));
            let shown: Vec<u8> = texts.iter().filter_map(|text| shown_numbers(&round, text)).flatten().collect();
            let all: Vec<u8> = round.proposals().iter().map(|p| p.number).collect();
            prop_assert_eq!(shown, all);
        }

        #[test]
        fn every_proposal_ends_decided_or_open(round in round_strategy(), reply in reply_strategy()) {
            let reading = read_reply(&round, &Reply::Text(reply));
            let numbers: Vec<u8> = round.proposals().iter().map(|p| p.number).collect();
            let read_numbers: Vec<u8> = reading.decisions().iter().map(|(n, _)| *n).collect();
            prop_assert_eq!(numbers, read_numbers);
            let carried = reading.carried(&round).len();
            let settled = reading.settled(&round).len();
            prop_assert_eq!(carried + settled, round.proposals().len());
            prop_assert_eq!(carried, reading.open_count());
        }

        #[test]
        fn nothing_after_the_lowest_named_number_is_accepted(
            round in round_strategy(),
            pairs in proptest::collection::vec((0_u32..=45, "[a-d]"), 1..4),
        ) {
            let lowest = pairs.iter().map(|(n, _)| *n).min().expect("one pair");
            let text = pairs.iter().map(|(n, l)| format!("{n}{l}")).collect::<Vec<_>>().join(" ");
            let reading = read_reply(&round, &Reply::Text(text));
            for (number, decision) in reading.decisions() {
                if u32::from(*number) >= lowest {
                    prop_assert!(*decision != Decision::Accepted);
                }
            }
        }

        #[test]
        fn nothing_from_a_bare_number_on_is_accepted(round in round_strategy(), n in 0_u32..=45) {
            let reading = read_reply(&round, &Reply::Text(format!("up to {n}")));
            for (number, decision) in reading.decisions() {
                if u32::from(*number) >= n {
                    prop_assert!(*decision != Decision::Accepted);
                }
            }
        }

        #[test]
        fn reading_accept_twice_is_idempotent(round in round_strategy()) {
            let first = read_reply(&round, &Reply::AcceptAll);
            let second = read_reply(&round, &Reply::AcceptAll);
            prop_assert_eq!(&first, &second);
            prop_assert_eq!(first.open_count(), 0);
            let typed = read_reply(&round, &Reply::Text(String::from("accept")));
            prop_assert_eq!(first.decisions(), typed.decisions());
        }
    }
}

#[cfg(test)]
mod header_tests {
    use super::*;

    #[test]
    fn the_header_and_the_option_labels_are_read() {
        assert!(is_proposals_header(" proposals "));
        assert!(!is_proposals_header("Go"));
        assert_eq!(
            Reply::from_answer("Accept all (Recommended)"),
            Reply::AcceptAll
        );
        assert_eq!(Reply::from_answer("implement"), Reply::Implement);
        for label in [
            "Accept all and implement (Recommended)",
            "accept ALL and Implement",
            "1. Accept all and implement",
        ] {
            assert_eq!(Reply::from_answer(label), Reply::Implement, "{label}");
        }
    }

    #[test]
    fn the_ask_options_are_three_with_the_first_recommended() {
        assert_eq!(
            ask_options(),
            ["Accept all and implement (Recommended)", "Park", "Drop"]
        );
        assert!(is_ask_options(&[
            "Accept all and implement (Recommended)",
            "Park",
            "Drop"
        ]));
        assert!(is_ask_options(&[
            "accept all and implement",
            "park",
            "DROP"
        ]));
        assert!(!is_ask_options(&["Accept all (Recommended)", "Implement"]));
        assert!(!is_ask_options(&["Park", "Drop"]));
    }

    #[test]
    fn the_typed_answers_still_read() {
        assert_eq!(Reply::from_answer("3b"), Reply::Text("3b".to_owned()));
        assert_eq!(
            Reply::from_answer("accept up to 4"),
            Reply::Text("accept up to 4".to_owned())
        );
    }
}
