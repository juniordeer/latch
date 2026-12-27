//! Deterministic command grammar for the MVP.
//!
//! Deliberately small and strict:
//!   click <target>
//!   type <text> | type "<text>"
//!   scroll up|down [by] [N] [lines]
//!   focus <target>
//!
//! There is no natural-language parsing and no model in this path.

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Click {
        target: String,
    },
    Type {
        text: String,
    },
    Scroll {
        direction: ScrollDirection,
        lines: u32,
    },
    Focus {
        target: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrollDirection {
    Up,
    Down,
}

impl ScrollDirection {
    /// CoreGraphics wheel delta sign: positive scrolls content up (wheel up).
    pub fn wheel_delta(self, lines: u32) -> i32 {
        match self {
            ScrollDirection::Up => lines as i32,
            ScrollDirection::Down => -(lines as i32),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    pub raw: String,
    pub action: Action,
}

impl Command {
    pub fn action_name(&self) -> &'static str {
        match self.action {
            Action::Click { .. } => "click",
            Action::Type { .. } => "type",
            Action::Scroll { .. } => "scroll",
            Action::Focus { .. } => "focus",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    #[error("empty command")]
    Empty,
    #[error("unknown command '{0}'. Use click, type, scroll or focus")]
    UnknownVerb(String),
    #[error("{verb} needs a target")]
    MissingTarget { verb: &'static str },
    #[error("type needs some text, e.g. type \"hello\"")]
    MissingText,
    #[error("unterminated quoted text")]
    UnterminatedQuote,
    #[error("scroll needs 'up' or 'down', e.g. scroll down 3")]
    BadScrollDirection,
    #[error("scroll amount must be a whole number of lines between 1 and 20")]
    BadScrollAmount,
    #[error("only one command at a time is supported (found '{0}')")]
    MultiStep(char),
}

pub const MAX_SCROLL_LINES: u32 = 20;
pub const DEFAULT_SCROLL_LINES: u32 = 3;

/// Normalize raw speech-to-text output before parsing it as a spoken command.
///
/// Cohere Transcribe always punctuates and capitalizes its transcripts, so a
/// spoken `click Save Draft` arrives as `Click Save Draft.`. Command parsing is
/// case-insensitive, but trailing sentence punctuation would otherwise become
/// part of a target or typed text. This strips trailing sentence punctuation
/// (including inside a closing quote) while leaving the words untouched.
pub fn normalize_spoken_command(text: &str) -> String {
    fn strip_end(s: &mut String) {
        while let Some(c) = s.chars().last() {
            if c.is_whitespace() || matches!(c, '.' | ',' | '!' | '?' | ';' | ':') {
                s.pop();
            } else {
                break;
            }
        }
    }

    let mut s = text.trim().to_string();
    strip_end(&mut s);
    // Remove sentence punctuation that sits inside a trailing quoted phrase,
    // e.g. `Type "Quarterly plan."` -> `Type "Quarterly plan"`.
    for (open, close) in [('"', '"'), ('\'', '\''), ('“', '”'), ('‘', '’')] {
        if !s.ends_with(close) {
            continue;
        }
        let content_end = s.len() - close.len_utf8();
        if let Some(open_idx) = s[..content_end].rfind(open) {
            let inner_start = open_idx + open.len_utf8();
            if inner_start <= content_end {
                let mut inner = s[inner_start..content_end].to_string();
                strip_end(&mut inner);
                let mut rebuilt = String::with_capacity(s.len());
                rebuilt.push_str(&s[..inner_start]);
                rebuilt.push_str(&inner);
                rebuilt.push(close);
                s = rebuilt;
            }
            break;
        }
    }
    strip_end(&mut s);
    s
}

pub fn parse(input: &str) -> Result<Command, ParseError> {
    let raw = input.trim().to_string();
    if raw.is_empty() {
        return Err(ParseError::Empty);
    }

    let (verb_raw, rest_raw) = match raw.split_once(char::is_whitespace) {
        Some((v, r)) => (v, r.trim()),
        None => (raw.as_str(), ""),
    };
    let verb = verb_raw.to_ascii_lowercase();

    match verb.as_str() {
        "click" | "press" | "tap" => {
            let target = parse_target(rest_raw, "click")?;
            Ok(Command {
                raw,
                action: Action::Click { target },
            })
        }
        "focus" => {
            let target = parse_target(rest_raw, "focus")?;
            Ok(Command {
                raw,
                action: Action::Focus { target },
            })
        }
        "type" => {
            let text = parse_typed_text(rest_raw)?;
            Ok(Command {
                raw,
                action: Action::Type { text },
            })
        }
        "scroll" => {
            let tokens: Vec<&str> = rest_raw.split_whitespace().collect();
            if tokens.is_empty() {
                return Err(ParseError::BadScrollDirection);
            }
            let direction = match tokens[0].to_ascii_lowercase().as_str() {
                "up" => ScrollDirection::Up,
                "down" => ScrollDirection::Down,
                _ => return Err(ParseError::BadScrollDirection),
            };
            let mut lines = DEFAULT_SCROLL_LINES;
            let mut amount_seen = false;
            for token in &tokens[1..] {
                let lower = token.to_ascii_lowercase();
                if lower == "by" || lower == "line" || lower == "lines" || lower == "clicks" {
                    continue;
                }
                if amount_seen {
                    return Err(ParseError::BadScrollAmount);
                }
                let parsed: u32 = lower
                    .parse()
                    .ok()
                    .or_else(|| number_word(&lower))
                    .ok_or(ParseError::BadScrollAmount)?;
                if parsed == 0 || parsed > MAX_SCROLL_LINES {
                    return Err(ParseError::BadScrollAmount);
                }
                lines = parsed;
                amount_seen = true;
            }
            Ok(Command {
                raw,
                action: Action::Scroll { direction, lines },
            })
        }
        _ => Err(ParseError::UnknownVerb(verb_raw.to_string())),
    }
}

/// Small English number words accepted for spoken scroll amounts.
fn number_word(word: &str) -> Option<u32> {
    Some(match word {
        "one" => 1,
        "two" => 2,
        "three" => 3,
        "four" => 4,
        "five" => 5,
        "six" => 6,
        "seven" => 7,
        "eight" => 8,
        "nine" => 9,
        "ten" => 10,
        "eleven" => 11,
        "twelve" => 12,
        "thirteen" => 13,
        "fourteen" => 14,
        "fifteen" => 15,
        "sixteen" => 16,
        "seventeen" => 17,
        "eighteen" => 18,
        "nineteen" => 19,
        "twenty" => 20,
        _ => return None,
    })
}

fn parse_target(rest: &str, verb: &'static str) -> Result<String, ParseError> {
    if rest.is_empty() {
        return Err(ParseError::MissingTarget { verb });
    }
    if let Some(bad) = rest.chars().find(|c| matches!(c, ';' | '\n' | '\r')) {
        return Err(ParseError::MultiStep(bad));
    }
    let mut target = rest.trim().to_string();
    if target.len() >= 2 {
        let bytes = target.as_bytes();
        let first = bytes[0];
        let last = bytes[target.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            target = target[1..target.len() - 1].trim().to_string();
        }
    }
    if target.is_empty() {
        return Err(ParseError::MissingTarget { verb });
    }
    Ok(target)
}

fn parse_typed_text(rest: &str) -> Result<String, ParseError> {
    let rest = rest.trim_start();
    if rest.is_empty() {
        return Err(ParseError::MissingText);
    }
    if let Some(quote) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
        // Quoted form: unescape only the quote and backslash. `\n` becomes a newline.
        let mut out = String::new();
        let mut chars = rest[quote.len_utf8()..].chars();
        let mut closed = false;
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('\\') => out.push('\\'),
                    Some(other) if other == quote => out.push(other),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => return Err(ParseError::UnterminatedQuote),
                }
            } else if c == quote {
                closed = true;
                break;
            } else {
                out.push(c);
            }
        }
        if !closed {
            return Err(ParseError::UnterminatedQuote);
        }
        if out.is_empty() {
            return Err(ParseError::MissingText);
        }
        return Ok(out);
    }
    // Unquoted form takes the rest of the line verbatim (minus outer whitespace).
    let text = rest.trim_end().to_string();
    if text.is_empty() {
        return Err(ParseError::MissingText);
    }
    Ok(text)
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.action {
            Action::Click { target } => write!(f, "click {target}"),
            Action::Focus { target } => write!(f, "focus {target}"),
            Action::Type { text } => write!(f, "type {text:?}"),
            Action::Scroll { direction, lines } => match direction {
                ScrollDirection::Up => write!(f, "scroll up {lines}"),
                ScrollDirection::Down => write!(f, "scroll down {lines}"),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_click_variants() {
        assert_eq!(
            parse("click Save Draft").unwrap().action,
            Action::Click {
                target: "Save Draft".into()
            }
        );
        assert_eq!(
            parse("  TAP  \"Archive\" ").unwrap().action,
            Action::Click {
                target: "Archive".into()
            }
        );
        assert_eq!(
            parse("press Export PDF").unwrap().action,
            Action::Click {
                target: "Export PDF".into()
            }
        );
    }

    #[test]
    fn parses_type_quoted_and_unquoted() {
        assert_eq!(
            parse("type hello world").unwrap().action,
            Action::Type {
                text: "hello world".into()
            }
        );
        assert_eq!(
            parse(r#"type "say \"hi\"\nnow""#).unwrap().action,
            Action::Type {
                text: "say \"hi\"\nnow".into()
            }
        );
        assert_eq!(
            parse("TYPE 'a; b'").unwrap().action,
            Action::Type {
                text: "a; b".into()
            }
        );
    }

    #[test]
    fn parses_scroll() {
        assert_eq!(
            parse("scroll down").unwrap().action,
            Action::Scroll {
                direction: ScrollDirection::Down,
                lines: 3
            }
        );
        assert_eq!(
            parse("scroll down 4").unwrap().action,
            Action::Scroll {
                direction: ScrollDirection::Down,
                lines: 4
            }
        );
        assert_eq!(
            parse("scroll up by 2 lines").unwrap().action,
            Action::Scroll {
                direction: ScrollDirection::Up,
                lines: 2
            }
        );
        assert_eq!(
            parse("scroll DOWN 20").unwrap().action,
            Action::Scroll {
                direction: ScrollDirection::Down,
                lines: 20
            }
        );
        assert_eq!(
            parse("scroll down four").unwrap().action,
            Action::Scroll {
                direction: ScrollDirection::Down,
                lines: 4
            }
        );
        assert_eq!(
            parse("scroll up by twelve lines").unwrap().action,
            Action::Scroll {
                direction: ScrollDirection::Up,
                lines: 12
            }
        );
    }

    #[test]
    fn rejects_bad_or_multi_step_commands() {
        assert_eq!(parse(""), Err(ParseError::Empty));
        assert!(matches!(
            parse("click Save; click Close"),
            Err(ParseError::MultiStep(';'))
        ));
        assert!(matches!(
            parse("click Save\nclick Close"),
            Err(ParseError::MultiStep('\n'))
        ));
        assert_eq!(
            parse("scroll sideways"),
            Err(ParseError::BadScrollDirection)
        );
        assert_eq!(parse("scroll down 0"), Err(ParseError::BadScrollAmount));
        assert_eq!(parse("scroll down 21"), Err(ParseError::BadScrollAmount));
        assert_eq!(parse("scroll down many"), Err(ParseError::BadScrollAmount));
        assert_eq!(parse("type \"oops"), Err(ParseError::UnterminatedQuote));
        assert_eq!(parse("type   "), Err(ParseError::MissingText));
        assert!(matches!(
            parse("launch Terminal"),
            Err(ParseError::UnknownVerb(_))
        ));
        assert_eq!(
            parse("focus"),
            Err(ParseError::MissingTarget { verb: "focus" })
        );
    }

    #[test]
    fn normalizes_punctuated_spoken_transcripts() {
        assert_eq!(
            normalize_spoken_command("Click Save Draft."),
            "Click Save Draft"
        );
        assert_eq!(
            normalize_spoken_command("  Scroll down three! "),
            "Scroll down three"
        );
        assert_eq!(
            normalize_spoken_command("Type \"Quarterly plan.\""),
            "Type \"Quarterly plan\""
        );
        assert_eq!(
            normalize_spoken_command("Click \"Save Draft\"."),
            "Click \"Save Draft\""
        );
        assert_eq!(normalize_spoken_command("focus Notes?"), "focus Notes");
        let scroll = parse(&normalize_spoken_command("Scroll down three.")).unwrap();
        assert_eq!(
            scroll.action,
            Action::Scroll {
                direction: ScrollDirection::Down,
                lines: 3
            }
        );
        let cmd = parse(&normalize_spoken_command("Click Save Draft.")).unwrap();
        assert_eq!(
            cmd.action,
            Action::Click {
                target: "Save Draft".into()
            }
        );
    }
}
