//! Pure, deterministic target resolution over Accessibility snapshots.
//!
//! Nothing here talks to macOS. The native layer collects `ElementInfo`
//! values and maps the chosen index back to its `AXUIElement`.
//!
//! Safety rules:
//! - exact label matches outrank phrase matches;
//! - a tie at the best score is `Ambiguous`, never a guess;
//! - only one focused text field can receive `type`;
//! - only one scroll area can receive `scroll`.

use crate::command::Action;
use crate::geometry::Rect;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ElementInfo {
    pub role: String,
    pub title: String,
    pub description: String,
    pub identifier: String,
    pub enabled: bool,
    pub focused: bool,
    pub editable: bool,
    pub frame: Rect,
    #[serde(default)]
    pub actions: Vec<String>,
}

impl ElementInfo {
    pub fn label(&self) -> String {
        for candidate in [&self.title, &self.description, &self.identifier] {
            if !candidate.trim().is_empty() {
                return candidate.trim().to_string();
            }
        }
        self.role.clone()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Resolution {
    Found {
        index: usize,
        label: String,
        score: u32,
        match_kind: MatchKind,
    },
    Ambiguous {
        query: String,
        candidates: Vec<String>,
    },
    NotFound {
        query: String,
        detail: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchKind {
    Exact,
    Phrase,
}

/// Resolve a parsed command against accessibility elements from the active
/// window. `Action::Type` and `Action::Scroll` ignore any label and use focus /
/// uniqueness rules instead.
pub fn resolve_command(action: &Action, elements: &[ElementInfo]) -> Resolution {
    resolve_command_with_hint(action, elements, None)
}

/// As [`resolve_command`], with an optional label hint for scroll containers.
/// The hint is used only to break a tie between multiple scroll areas, never to
/// override ambiguity for click/focus targets.
pub fn resolve_command_with_hint(
    action: &Action,
    elements: &[ElementInfo],
    scroll_hint: Option<&str>,
) -> Resolution {
    match action {
        Action::Click { target } => {
            let eligible: Vec<usize> = (0..elements.len())
                .filter(|&i| is_clickable(&elements[i]))
                .collect();
            resolve_label(target, elements, &eligible)
        }
        Action::Focus { target } => {
            let eligible: Vec<usize> = (0..elements.len())
                .filter(|&i| is_focusable(&elements[i]))
                .collect();
            resolve_label(target, elements, &eligible)
        }
        Action::Type { .. } => resolve_focused_text(elements),
        Action::Scroll { .. } => resolve_scroll_area(elements, scroll_hint),
    }
}

fn resolve_focused_text(elements: &[ElementInfo]) -> Resolution {
    let focused: Vec<usize> = (0..elements.len())
        .filter(|&i| is_text_input(&elements[i]) && elements[i].focused && elements[i].enabled)
        .collect();
    match focused.as_slice() {
        [index] => Resolution::Found {
            index: *index,
            label: elements[*index].label(),
            score: 1000,
            match_kind: MatchKind::Exact,
        },
        [] => Resolution::NotFound {
            query: "focused text field".into(),
            detail: "no editable text field has keyboard focus".into(),
        },
        many => Resolution::Ambiguous {
            query: "focused text field".into(),
            candidates: many.iter().map(|&i| elements[i].label()).collect(),
        },
    }
}

fn resolve_scroll_area(elements: &[ElementInfo], hint: Option<&str>) -> Resolution {
    let scrolls: Vec<usize> = (0..elements.len())
        .filter(|&i| is_scroll_area(&elements[i]))
        .collect();
    match scrolls.as_slice() {
        [] => Resolution::NotFound {
            query: "scroll area".into(),
            detail: "no enabled scroll area in the active window".into(),
        },
        [index] => Resolution::Found {
            index: *index,
            label: elements[*index].label(),
            score: 1000,
            match_kind: MatchKind::Exact,
        },
        many => {
            // An explicit name hint may select one scroll area uniquely.
            if let Some(hint) = hint.filter(|h| !h.trim().is_empty()) {
                let mut scored: Vec<(usize, u32)> = many
                    .iter()
                    .map(|&i| (i, label_score(&elements[i], hint)))
                    .filter(|(_, s)| *s > 0)
                    .collect();
                scored.sort_by(|a, b| b.1.cmp(&a.1));
                if let Some(&(index, best)) = scored.first() {
                    if scored.len() == 1 || scored.get(1).map(|x| x.1) < Some(best) {
                        return Resolution::Found {
                            index,
                            label: elements[index].label(),
                            score: best,
                            match_kind: if best >= 1000 {
                                MatchKind::Exact
                            } else {
                                MatchKind::Phrase
                            },
                        };
                    }
                }
            }
            Resolution::Ambiguous {
                query: "scroll area".into(),
                candidates: many.iter().map(|&i| elements[i].label()).collect(),
            }
        }
    }
}

fn resolve_label(query: &str, elements: &[ElementInfo], eligible: &[usize]) -> Resolution {
    let query = query.trim();
    if query.is_empty() {
        return Resolution::NotFound {
            query: String::new(),
            detail: "empty target".into(),
        };
    }
    let mut scored: Vec<(usize, u32)> = eligible
        .iter()
        .map(|&i| (i, label_score(&elements[i], query)))
        .filter(|(_, score)| *score > 0)
        .collect();
    scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let Some(&(top_index, top_score)) = scored.first() else {
        return Resolution::NotFound {
            query: query.to_string(),
            detail: "no matching accessible control in the active window".into(),
        };
    };
    let tied: Vec<usize> = scored
        .iter()
        .filter(|(_, score)| *score == top_score)
        .map(|(index, _)| *index)
        .collect();
    if tied.len() > 1 {
        return Resolution::Ambiguous {
            query: query.to_string(),
            candidates: tied.iter().map(|&i| elements[i].label()).collect(),
        };
    }
    let exact = top_score >= 1000;
    Resolution::Found {
        index: top_index,
        label: elements[top_index].label(),
        score: top_score,
        match_kind: if exact {
            MatchKind::Exact
        } else {
            MatchKind::Phrase
        },
    }
}

/// Normalize a UI label for comparison: Unicode lowercase, collapse
/// whitespace, drop trailing ellipsis. Punctuation inside the label is kept.
pub fn normalize_label(label: &str) -> String {
    let mut lowered = label.to_lowercase();
    for ellipsis in ["…", "..."] {
        if let Some(stripped) = lowered.trim_end().strip_suffix(ellipsis) {
            lowered = stripped.to_string();
        }
    }
    lowered.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn label_score(element: &ElementInfo, query: &str) -> u32 {
    let q = normalize_label(query);
    if q.is_empty() {
        return 0;
    }
    let q_words: Vec<&str> = q.split(' ').collect();
    let mut best = 0;
    for field in [&element.title, &element.description, &element.identifier] {
        let f = normalize_label(field);
        if f.is_empty() {
            continue;
        }
        if f == q {
            return 1000;
        }
        let f_words: Vec<&str> = f.split(' ').collect();
        if contains_word_sequence(&f_words, &q_words) {
            // Prefer fields that are mostly the query over long sentences.
            let score = 700 + (q_words.len() as u32) * 10;
            best = best.max(score);
        } else if f_words.len() >= 1 && contains_word_sequence(&q_words, &f_words) {
            let score = 600 + (f_words.len() as u32) * 10;
            best = best.max(score);
        }
    }
    best
}

fn contains_word_sequence(haystack: &[&str], needle: &[&str]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

pub fn role_eq(element: &ElementInfo, role: &str) -> bool {
    element.role.eq_ignore_ascii_case(role)
}

fn is_clickable(element: &ElementInfo) -> bool {
    if !element.enabled || element.frame.is_empty() {
        return false;
    }
    const ROLES: &[&str] = &[
        "AXButton",
        "AXCheckBox",
        "AXRadioButton",
        "AXPopUpButton",
        "AXMenuButton",
        "AXLink",
        "AXDisclosureTriangle",
        "AXToolbarButton",
        "AXColorWell",
        "AXTab",
    ];
    ROLES.iter().any(|r| role_eq(element, r))
}

fn is_text_input(element: &ElementInfo) -> bool {
    if !element.enabled || element.frame.is_empty() {
        return false;
    }
    const ROLES: &[&str] = &["AXTextField", "AXTextArea", "AXSearchField", "AXComboBox"];
    ROLES.iter().any(|r| role_eq(element, r))
}

fn is_focusable(element: &ElementInfo) -> bool {
    // Focusing is restricted to text inputs in the MVP. This makes `focus`
    // deterministic and avoids stealing focus for arbitrary controls.
    is_text_input(element) && element.editable
}

fn is_scroll_area(element: &ElementInfo) -> bool {
    element.enabled && !element.frame.is_empty() && role_eq(element, "AXScrollArea")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{parse, ScrollDirection};

    fn button(title: &str) -> ElementInfo {
        ElementInfo {
            role: "AXButton".into(),
            title: title.into(),
            description: String::new(),
            identifier: String::new(),
            enabled: true,
            focused: false,
            editable: false,
            frame: Rect::new(10.0, 10.0, 80.0, 24.0),
            actions: vec!["AXPress".into()],
        }
    }

    fn field(label: &str, focused: bool) -> ElementInfo {
        ElementInfo {
            role: "AXTextField".into(),
            title: label.into(),
            description: String::new(),
            identifier: label.to_lowercase().replace(' ', "_"),
            enabled: true,
            focused,
            editable: true,
            frame: Rect::new(10.0, 50.0, 200.0, 24.0),
            actions: vec![],
        }
    }

    fn scroll(label: &str) -> ElementInfo {
        ElementInfo {
            role: "AXScrollArea".into(),
            title: label.into(),
            description: String::new(),
            identifier: String::new(),
            enabled: true,
            focused: false,
            editable: false,
            frame: Rect::new(10.0, 100.0, 300.0, 200.0),
            actions: vec![],
        }
    }

    #[test]
    fn click_exact_label_unique() {
        let els = vec![
            button("New Note"),
            button("Save Draft"),
            button("Duplicate"),
        ];
        let r = resolve_command(&parse("click Save Draft").unwrap().action, &els);
        assert_eq!(
            r,
            Resolution::Found {
                index: 1,
                label: "Save Draft".into(),
                score: 1000,
                match_kind: MatchKind::Exact
            }
        );
    }

    #[test]
    fn click_case_and_whitespace_insensitive() {
        let els = vec![button("Save   Draft")];
        let r = resolve_command(&parse("click save draft").unwrap().action, &els);
        assert!(matches!(r, Resolution::Found { index: 0, .. }));
    }

    #[test]
    fn click_duplicate_labels_are_ambiguous_not_a_guess() {
        let els = vec![button("Archive"), button("Archive"), button("Share Link")];
        let r = resolve_command(&parse("click Archive").unwrap().action, &els);
        assert_eq!(
            r,
            Resolution::Ambiguous {
                query: "Archive".into(),
                candidates: vec!["Archive".into(), "Archive".into()]
            }
        );
    }

    #[test]
    fn click_phrase_tie_is_ambiguous() {
        let els = vec![button("New Note"), button("Duplicate Note")];
        let r = resolve_command(&parse("click note").unwrap().action, &els);
        assert!(matches!(r, Resolution::Ambiguous { .. }));
    }

    #[test]
    fn exact_beats_phrase() {
        let els = vec![button("Archive all"), button("Archive")];
        let r = resolve_command(&parse("click archive").unwrap().action, &els);
        assert!(matches!(r, Resolution::Found { index: 1, .. }));
    }

    #[test]
    fn click_ignores_non_actionable_controls() {
        let mut text = field("Archive", false);
        text.frame = Rect::new(1.0, 1.0, 10.0, 10.0);
        let els = vec![text];
        let r = resolve_command(&parse("click Archive").unwrap().action, &els);
        assert!(matches!(r, Resolution::NotFound { .. }));
    }

    #[test]
    fn disabled_button_is_not_found() {
        let mut b = button("Archive");
        b.enabled = false;
        let r = resolve_command(&parse("click Archive").unwrap().action, &[b]);
        assert!(matches!(r, Resolution::NotFound { .. }));
    }

    #[test]
    fn focus_only_editable_text_inputs() {
        let mut els = vec![
            field("Title", false),
            field("Notes", false),
            button("Title"),
        ];
        els[0].editable = false;
        let r = resolve_command(&parse("focus Title").unwrap().action, &els);
        assert!(matches!(r, Resolution::NotFound { .. }));
        els[0].editable = true;
        let r = resolve_command(&parse("focus Title").unwrap().action, &els);
        assert!(matches!(r, Resolution::Found { index: 0, .. }));
    }

    #[test]
    fn type_requires_exactly_one_focused_text_field() {
        let els = vec![field("Title", false), field("Notes", false)];
        let cmd = parse("type hello").unwrap();
        assert!(matches!(
            resolve_command(&cmd.action, &els),
            Resolution::NotFound { .. }
        ));
        let els = vec![field("Title", true), field("Notes", false)];
        assert!(matches!(
            resolve_command(&cmd.action, &els),
            Resolution::Found { index: 0, .. }
        ));
    }

    #[test]
    fn scroll_requires_unique_area_without_hint() {
        let els = vec![scroll("Activity log"), scroll("Messages")];
        let cmd = parse("scroll down 4").unwrap();
        assert!(matches!(
            resolve_command(&cmd.action, &els),
            Resolution::Ambiguous { .. }
        ));
        let hint = resolve_command_with_hint(&cmd.action, &els, Some("Messages"));
        assert!(matches!(hint, Resolution::Found { index: 1, .. }));
    }

    #[test]
    fn scroll_delta_sign() {
        let up = parse("scroll up 2").unwrap();
        match up.action {
            Action::Scroll { direction, lines } => {
                assert_eq!(direction, ScrollDirection::Up);
                assert_eq!(direction.wheel_delta(lines), 2);
            }
            _ => panic!(),
        }
        let down = parse("scroll down 2").unwrap();
        match down.action {
            Action::Scroll { direction, lines } => {
                assert_eq!(direction.wheel_delta(lines), -2);
            }
            _ => panic!(),
        }
    }
}
