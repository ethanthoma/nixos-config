use crate::types::{Condition, ConditionKind, Event, EventKind, Mode, Stream};
use aho_corasick::AhoCorasick;
use regex::bytes::{Regex, RegexBuilder, RegexSet, RegexSetBuilder};
use std::collections::HashSet;
use std::io;

const LINE_BYTES_MAX: usize = 64 * 1024;
const BATCH_EVENTS_MAX: usize = 257;

struct Rule {
    specification: Condition,
    pattern: Regex,
    reset: Option<Regex>,
    active: bool,
}

#[derive(Default)]
struct Input {
    tail: Vec<u8>,
    line: Vec<u8>,
}

pub struct Engine {
    rules: Vec<Rule>,
    inputs: [Input; 2],
    tail_bytes: usize,
    has_regex: bool,
    literal_set: Option<AhoCorasick>,
    regex_set: Option<RegexSet>,
}

impl Engine {
    pub fn new(specifications: &[Condition]) -> io::Result<Self> {
        if specifications.len() > 16 {
            return Err(io::Error::other(
                "At most 16 monitor conditions are allowed",
            ));
        }
        let mut names = HashSet::new();
        let mut rules = Vec::new();
        let mut tail_bytes = 0;
        for specification in specifications {
            let id = specification.id.as_bytes();
            if id.is_empty()
                || id.len() > 64
                || !id[0].is_ascii_lowercase()
                || !id.iter().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || matches!(byte, b'_' | b'-')
                })
                || !names.insert(&specification.id)
            {
                return Err(io::Error::other(
                    "Condition ids must be unique lowercase identifiers of 1..64 bytes",
                ));
            }
            let compile = |pattern: &str| -> io::Result<Regex> {
                if pattern.is_empty()
                    || pattern.len() > 1024
                    || pattern.contains(['\n', '\r', '\0'])
                {
                    return Err(io::Error::other(
                        "Condition patterns must be 1..1024 bytes without newlines or NUL",
                    ));
                }
                let pattern = match specification.mode {
                    Mode::Literal => regex::escape(pattern),
                    Mode::Regex => pattern.to_owned(),
                };
                RegexBuilder::new(&pattern)
                    .multi_line(true)
                    .crlf(true)
                    .nest_limit(64)
                    .size_limit(1024 * 1024)
                    .dfa_size_limit(2 * 1024 * 1024)
                    .build()
                    .map_err(io::Error::other)
            };
            if specification.reset.as_ref() == Some(&specification.pattern) {
                return Err(io::Error::other(
                    "A condition's match and reset must differ",
                ));
            }
            let pattern = compile(&specification.pattern)?;
            let reset = specification.reset.as_deref().map(compile).transpose()?;
            if specification.mode == Mode::Literal {
                tail_bytes = tail_bytes.max(specification.pattern.len().saturating_sub(1));
                if let Some(reset) = &specification.reset {
                    tail_bytes = tail_bytes.max(reset.len().saturating_sub(1));
                }
            }
            rules.push(Rule {
                specification: specification.clone(),
                pattern,
                reset,
                active: false,
            });
        }
        let has_regex = rules
            .iter()
            .any(|rule| rule.specification.mode == Mode::Regex);
        let literal_patterns: Vec<&str> = rules
            .iter()
            .filter(|rule| rule.specification.mode == Mode::Literal)
            .flat_map(|rule| {
                std::iter::once(rule.specification.pattern.as_str())
                    .chain(rule.specification.reset.as_deref())
            })
            .collect();
        let literal_set = if literal_patterns.is_empty() {
            None
        } else {
            Some(AhoCorasick::new(literal_patterns).map_err(io::Error::other)?)
        };
        let regex_patterns: Vec<&str> = rules
            .iter()
            .filter(|rule| rule.specification.mode == Mode::Regex)
            .flat_map(|rule| {
                std::iter::once(rule.specification.pattern.as_str())
                    .chain(rule.specification.reset.as_deref())
            })
            .collect();
        let regex_set = if regex_patterns.is_empty() {
            None
        } else {
            Some(
                RegexSetBuilder::new(regex_patterns)
                    .multi_line(true)
                    .crlf(true)
                    .nest_limit(64)
                    .size_limit(2 * 1024 * 1024)
                    .dfa_size_limit(4 * 1024 * 1024)
                    .build()
                    .map_err(io::Error::other)?,
            )
        };
        Ok(Self {
            rules,
            inputs: [Input::default(), Input::default()],
            tail_bytes,
            has_regex,
            literal_set,
            regex_set,
        })
    }

    fn observe(
        &mut self,
        stream: Stream,
        mode: Mode,
        bytes: &[u8],
        previous: Option<usize>,
        log_offset: u64,
        events: &mut Vec<Event>,
    ) {
        match mode {
            Mode::Literal
                if !self
                    .literal_set
                    .as_ref()
                    .is_some_and(|set| set.is_match(bytes)) =>
            {
                return;
            }
            Mode::Regex
                if !self
                    .regex_set
                    .as_ref()
                    .is_some_and(|set| set.is_match(bytes)) =>
            {
                return;
            }
            _ => {}
        }
        for rule in &mut self.rules {
            if rule.specification.mode != mode
                || !matches!(rule.specification.stream, Stream::Either)
                    && rule.specification.stream != stream
            {
                continue;
            }
            let mut position = 0;
            let mut consumed_end = previous;
            while position <= bytes.len() && events.len() < BATCH_EVENTS_MAX {
                let matcher = if rule.active {
                    match &rule.reset {
                        Some(reset) => reset,
                        None => break,
                    }
                } else {
                    &rule.pattern
                };
                let Some(found) = matcher.find_at(bytes, position) else {
                    break;
                };
                position = found.end().max(found.start() + 1);
                if consumed_end.is_some_and(|previous| found.end() <= previous) {
                    position = found.start() + 1;
                    continue;
                }
                rule.active = !rule.active;
                let kind = match (rule.specification.kind, rule.active) {
                    (ConditionKind::Ready, true) => EventKind::Ready,
                    (ConditionKind::Ready, false) => EventKind::NotReady,
                    (ConditionKind::Failure, true) => EventKind::Failure,
                    (ConditionKind::Failure, false) => EventKind::Recovered,
                };
                let first = found.start().saturating_sub(128);
                let last = (first + 512).min(bytes.len());
                let preview = &bytes[first..last];
                events.push(Event {
                    sequence: 0,
                    kind,
                    condition_id: Some(rule.specification.id.clone()),
                    active: Some(rule.active),
                    stream: Some(stream),
                    log_offset,
                    preview: String::from_utf8_lossy(preview).into_owned(),
                    preview_lossy: std::str::from_utf8(preview).is_err(),
                    preview_truncated: first > 0 || last < bytes.len(),
                    completion: None,
                });
                if mode == Mode::Literal {
                    // A reset can overlap the activation match. Advance by
                    // match end, not start, so pipe chunking cannot change state.
                    consumed_end = Some(found.end());
                    position = found.end().saturating_sub(self.tail_bytes);
                }
            }
            if events.len() >= BATCH_EVENTS_MAX {
                break;
            }
        }
    }

    pub fn feed(
        &mut self,
        stream: Stream,
        bytes: &[u8],
        log_offset: u64,
    ) -> io::Result<Vec<Event>> {
        let index = match stream {
            Stream::Stdout => 0,
            Stream::Stderr => 1,
            Stream::Either => {
                return Err(io::Error::other("An input chunk must identify its stream"));
            }
        };
        let mut events = Vec::new();
        if self.rules.is_empty() {
            return Ok(events);
        }
        let mut input = std::mem::take(&mut self.inputs[index]);
        let previous = input.tail.len();
        let mut literal = std::mem::take(&mut input.tail);
        literal.extend_from_slice(bytes);
        self.observe(
            stream,
            Mode::Literal,
            &literal,
            Some(previous),
            log_offset,
            &mut events,
        );
        input
            .tail
            .extend_from_slice(&literal[literal.len().saturating_sub(self.tail_bytes)..]);
        if self.has_regex && events.len() < BATCH_EVENTS_MAX {
            for segment in bytes.split_inclusive(|byte| *byte == b'\n') {
                if input.line.len() + segment.len() > LINE_BYTES_MAX {
                    return Err(io::Error::other(
                        "Regex condition input exceeded a 64 KiB line",
                    ));
                }
                input.line.extend_from_slice(segment);
                if segment.last() == Some(&b'\n') {
                    self.observe(
                        stream,
                        Mode::Regex,
                        &input.line,
                        None,
                        log_offset,
                        &mut events,
                    );
                    input.line.clear();
                    if events.len() >= BATCH_EVENTS_MAX {
                        break;
                    }
                }
            }
        }
        self.inputs[index] = input;
        Ok(events)
    }

    pub fn finish(&mut self, stream: Stream, log_offset: u64) -> Vec<Event> {
        let index = match stream {
            Stream::Stdout => 0,
            Stream::Stderr => 1,
            Stream::Either => return Vec::new(),
        };
        let line = std::mem::take(&mut self.inputs[index].line);
        let mut events = Vec::new();
        if !line.is_empty() {
            self.observe(stream, Mode::Regex, &line, None, log_offset, &mut events);
        }
        events
    }
}
