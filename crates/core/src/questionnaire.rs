//! Where a Select dialog sits in a pending `ask_user_question`
//! questionnaire. Over RPC, Gentle Shell asks each question as its own
//! `select` titled `"<header>: <question>"`; the desktop feed publishes the
//! whole questionnaire, so the title gives the dialog's position in it.

/// The position of a dialog in a questionnaire: `index` is 0-based.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    pub index: usize,
    pub total: usize,
}

/// The step whose `"<header>: <question>"` is `title`, among the
/// questionnaire's `(header, question)` pairs in order. `None` for a
/// single question (it looks as it always did), for a title that matches
/// none (another dialog, an older Gentle Shell, a feed not arrived yet) and
/// for one that matches several (the position can't be told).
///
/// The feed strips control characters and cuts long questions with `…`, so
/// the title is compared the same way.
pub fn step<'a>(
    title: &str,
    questions: impl ExactSizeIterator<Item = (Option<&'a str>, &'a str)>,
) -> Option<Step> {
    let total = questions.len();
    if total < 2 {
        return None;
    }
    let title: String = title.chars().filter(|c| !feed_strips(*c)).collect();
    let mut found = None;
    for (index, (header, question)) in questions.enumerate() {
        let Some(asked) = title
            .strip_prefix(header.unwrap_or_default())
            .and_then(|rest| rest.strip_prefix(": "))
        else {
            continue;
        };
        let matches = asked == question
            || question
                .strip_suffix('…')
                .is_some_and(|cut| !cut.is_empty() && asked.starts_with(cut));
        if matches {
            if found.is_some() {
                return None;
            }
            found = Some(Step { index, total });
        }
    }
    found
}

/// The free-text row Gentle Shell adds to every question; picking it asks
/// for the answer in an `input` dialog with the same title.
pub const CUSTOM_ROW: &str = "Type something.";

/// `ask_user_question` multi-select rows: `[x] label` / `[ ] label`.
pub fn checkbox(option: &str) -> Option<(bool, &str)> {
    [
        ("[x] ", true),
        ("[X] ", true),
        ("[ ] ", false),
        ("☑ ", true),
        ("☐ ", false),
    ]
    .into_iter()
    .find_map(|(prefix, checked)| option.strip_prefix(prefix).map(|rest| (checked, rest)))
}

/// What the user answered to one question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// A single-select option.
    Option(String),
    /// The checked options of a multi-select (maybe none).
    Multi(Vec<String>),
    /// Free text, with the options a multi-select had checked.
    Custom { text: String, selected: Vec<String> },
}

/// One question of a questionnaire with its answer, for the review.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub header: Option<String>,
    pub question: String,
    pub answer: Answer,
}

/// The answers given so far to one questionnaire, step by step, read from
/// the dialogs the app answers. Gentle Shell keeps the real answers; this
/// only mirrors them to show a review before the last one is sent.
#[derive(Clone, Debug, Default)]
pub struct Answers {
    key: String,
    steps: Vec<Option<Answer>>,
    /// Options checked when the free-text row of a multi-select was picked.
    custom_selected: Vec<String>,
}

impl Answers {
    /// Keeps the answers while `key` names the same questionnaire (of
    /// `total` questions) and starts over for another one.
    pub fn follow(&mut self, key: &str, total: usize) {
        if self.key != key || self.steps.len() != total {
            self.key = key.to_string();
            self.steps = vec![None; total];
            self.custom_selected.clear();
        }
    }

    /// Records a Select pick on `step`, returning the answer it commits:
    /// `None` while the question continues (a multi-select toggle, the
    /// free-text row) or for a value the dialog doesn't offer.
    pub fn select(&mut self, step: Step, options: &[String], value: &str) -> Option<Answer> {
        let picked = options.iter().position(|o| o == value)?;
        let rows: Vec<(bool, &str)> = options.iter().filter_map(|o| checkbox(o)).collect();
        let checked = |flip: Option<usize>| -> Vec<String> {
            options
                .iter()
                .enumerate()
                .filter_map(|(i, o)| {
                    checkbox(o).map(|(on, label)| (on != (flip == Some(i)), label))
                })
                .filter(|(on, _)| *on)
                .map(|(_, label)| label.to_string())
                .collect()
        };
        let answer = if value == CUSTOM_ROW {
            self.custom_selected = checked(None);
            return None;
        } else if rows.is_empty() {
            Answer::Option(value.to_string())
        } else if checkbox(value).is_some() {
            // A toggle: it answers only when it turns the last option on.
            let now = checked(Some(picked));
            if now.len() < rows.len() {
                return None;
            }
            Answer::Multi(now)
        } else {
            Answer::Multi(checked(None))
        };
        self.record(step, answer)
    }

    /// Records the free-text answer typed after picking the free-text row.
    /// A blank one answers nothing (Gentle Shell cancels on it).
    pub fn input(&mut self, step: Step, text: &str) -> Option<Answer> {
        if text.trim().is_empty() {
            return None;
        }
        let selected = std::mem::take(&mut self.custom_selected);
        self.record(
            step,
            Answer::Custom {
                text: text.to_string(),
                selected,
            },
        )
    }

    fn record(&mut self, step: Step, answer: Answer) -> Option<Answer> {
        let slot = self.steps.get_mut(step.index)?;
        *slot = Some(answer.clone());
        Some(answer)
    }

    /// Every question with its answer, in order; `None` until all of the
    /// questionnaire's `(header, question)` pairs have one.
    pub fn summary<'a>(
        &self,
        questions: impl ExactSizeIterator<Item = (Option<&'a str>, &'a str)>,
    ) -> Option<Vec<Row>> {
        if questions.len() != self.steps.len() {
            return None;
        }
        questions
            .zip(&self.steps)
            .map(|((header, question), answer)| {
                Some(Row {
                    header: header.map(str::to_string),
                    question: question.to_string(),
                    answer: answer.clone()?,
                })
            })
            .collect()
    }
}

/// The control characters the desktop feed removes from its text.
fn feed_strips(c: char) -> bool {
    matches!(c, '\u{0}'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{7f}' | '\u{9b}')
}

#[cfg(test)]
mod tests {
    use super::{Answer, Answers, Row, Step, checkbox, step};

    fn opts(options: &[&str]) -> Vec<String> {
        options.iter().map(|o| o.to_string()).collect()
    }

    const TWO: [(Option<&str>, &str); 2] = [
        (Some("Language"), "Which language?"),
        (Some("Tools"), "Which tools?"),
    ];
    const FIRST: Step = Step { index: 0, total: 2 };
    const LAST: Step = Step { index: 1, total: 2 };

    #[test]
    fn multi_select_options_are_checkboxes() {
        assert_eq!(checkbox("[x] Rust"), Some((true, "Rust")));
        assert_eq!(checkbox("[ ] Go"), Some((false, "Go")));
        assert_eq!(checkbox("☑ Zig"), Some((true, "Zig")));
        assert_eq!(checkbox("Done"), None);
    }

    #[test]
    fn a_picked_option_answers_its_question() {
        let mut answers = Answers::default();
        answers.follow("q1", 2);
        let picked = answers.select(FIRST, &opts(&["Rust", "Go", "Type something."]), "Go");
        assert_eq!(picked, Some(Answer::Option("Go".into())));
    }

    #[test]
    fn the_free_text_row_waits_for_its_input() {
        let mut answers = Answers::default();
        answers.follow("q1", 2);
        let options = opts(&["Rust", "Type something."]);
        assert_eq!(answers.select(FIRST, &options, "Type something."), None);
        assert_eq!(
            answers.input(FIRST, "Elixir"),
            Some(Answer::Custom {
                text: "Elixir".into(),
                selected: vec![]
            })
        );
    }

    #[test]
    fn a_blank_input_answers_nothing() {
        // Gentle Shell cancels the questionnaire on a blank answer.
        let mut answers = Answers::default();
        answers.follow("q1", 2);
        assert_eq!(answers.input(FIRST, "   "), None);
    }

    #[test]
    fn multi_select_toggles_wait_and_done_answers_the_checked_ones() {
        let mut answers = Answers::default();
        answers.follow("q1", 2);
        let round = opts(&["[x] Git", "[ ] Make", "[ ] Nix", "Done", "Type something."]);
        assert_eq!(answers.select(LAST, &round, "[ ] Make"), None);
        assert_eq!(
            answers.select(LAST, &round, "Done"),
            Some(Answer::Multi(vec!["Git".into()]))
        );
    }

    #[test]
    fn checking_the_last_unchecked_option_answers_the_question() {
        // Gentle Shell finishes a multi-select once every option is on.
        let mut answers = Answers::default();
        answers.follow("q1", 2);
        let round = opts(&["[x] Git", "[ ] Make", "Done", "Type something."]);
        assert_eq!(
            answers.select(LAST, &round, "[ ] Make"),
            Some(Answer::Multi(vec!["Git".into(), "Make".into()]))
        );
        let round = opts(&["[x] Git", "[x] Make", "Done"]);
        assert_eq!(answers.select(LAST, &round, "[x] Make"), None);
    }

    #[test]
    fn free_text_on_a_multi_select_keeps_the_checked_options() {
        let mut answers = Answers::default();
        answers.follow("q1", 2);
        let round = opts(&["[x] Git", "[ ] Make", "Done", "Type something."]);
        assert_eq!(answers.select(LAST, &round, "Type something."), None);
        assert_eq!(
            answers.input(LAST, "Bazel"),
            Some(Answer::Custom {
                text: "Bazel".into(),
                selected: vec!["Git".into()]
            })
        );
    }

    #[test]
    fn an_unknown_pick_answers_nothing() {
        let mut answers = Answers::default();
        answers.follow("q1", 2);
        assert_eq!(answers.select(FIRST, &opts(&["Rust"]), "Cobol"), None);
    }

    #[test]
    fn the_summary_lists_every_question_with_its_answer() {
        let mut answers = Answers::default();
        answers.follow("q1", 2);
        answers.select(FIRST, &opts(&["Rust", "Go"]), "Rust");
        assert_eq!(
            answers.summary(TWO.iter().copied()),
            None,
            "last unanswered"
        );
        answers.select(LAST, &opts(&["[x] Git", "[ ] Make", "Done"]), "Done");
        assert_eq!(
            answers.summary(TWO.iter().copied()),
            Some(vec![
                Row {
                    header: Some("Language".into()),
                    question: "Which language?".into(),
                    answer: Answer::Option("Rust".into()),
                },
                Row {
                    header: Some("Tools".into()),
                    question: "Which tools?".into(),
                    answer: Answer::Multi(vec!["Git".into()]),
                },
            ])
        );
    }

    #[test]
    fn picking_again_replaces_the_answer() {
        let mut answers = Answers::default();
        answers.follow("q1", 2);
        answers.select(FIRST, &opts(&["Rust", "Go"]), "Rust");
        answers.select(LAST, &opts(&["A", "B"]), "A");
        answers.select(LAST, &opts(&["A", "B"]), "B");
        let rows = answers.summary(TWO.iter().copied()).unwrap();
        assert_eq!(rows[1].answer, Answer::Option("B".into()));
    }

    #[test]
    fn another_questionnaire_starts_over() {
        let mut answers = Answers::default();
        answers.follow("q1", 2);
        answers.select(FIRST, &opts(&["Rust"]), "Rust");
        answers.follow("q1", 2);
        answers.select(LAST, &opts(&["A"]), "A");
        assert!(
            answers.summary(TWO.iter().copied()).is_some(),
            "same key keeps"
        );
        answers.follow("q2", 2);
        answers.select(LAST, &opts(&["A"]), "A");
        assert_eq!(
            answers.summary(TWO.iter().copied()),
            None,
            "new key forgets"
        );
    }

    #[test]
    fn a_summary_needs_the_questionnaire_s_size() {
        let mut answers = Answers::default();
        answers.follow("q1", 2);
        answers.select(FIRST, &opts(&["Rust"]), "Rust");
        answers.select(LAST, &opts(&["A"]), "A");
        assert_eq!(answers.summary(TWO[..1].iter().copied()), None);
    }

    fn at(title: &str, questions: &[(Option<&str>, &str)]) -> Option<Step> {
        step(title, questions.iter().copied())
    }

    const THREE: [(Option<&str>, &str); 3] = [
        (Some("Language"), "Which language?"),
        (Some("Database"), "Which database?"),
        (Some("Deploy"), "Where do we deploy?"),
    ];

    #[test]
    fn a_dialog_finds_its_question() {
        assert_eq!(
            at("Database: Which database?", &THREE),
            Some(Step { index: 1, total: 3 })
        );
        assert_eq!(
            at("Deploy: Where do we deploy?", &THREE),
            Some(Step { index: 2, total: 3 })
        );
    }

    #[test]
    fn other_dialogs_have_no_step() {
        assert_eq!(at("Pick a model", &THREE), None);
        // Same question under another header: not this questionnaire's.
        assert_eq!(at("Storage: Which database?", &THREE), None);
        assert_eq!(at("Database: Which database? (current: x)", &THREE), None);
    }

    #[test]
    fn a_single_question_has_no_step() {
        assert_eq!(at("Language: Which language?", &THREE[..1]), None);
    }

    #[test]
    fn duplicate_titles_have_no_step() {
        let twice = [THREE[0], THREE[1], THREE[0]];
        assert_eq!(at("Language: Which language?", &twice), None);
        assert_eq!(
            at("Database: Which database?", &twice),
            Some(Step { index: 1, total: 3 })
        );
    }

    #[test]
    fn titles_match_the_feed_s_cut_and_cleaned_text() {
        let long = "Which of these very long options".to_string() + &"x".repeat(40);
        let questions = [(Some("Long"), "Which of these very…"), THREE[1]];
        assert_eq!(
            at(&format!("Long: {long}"), &questions),
            Some(Step { index: 0, total: 2 })
        );
        let questions = [(Some("Plan"), "Ready?"), THREE[1]];
        assert_eq!(
            at("Plan: Rea\rdy?", &questions),
            Some(Step { index: 0, total: 2 })
        );
        // A missing header in the feed is an empty one in the title.
        let questions = [(None, "Ready?"), THREE[1]];
        assert_eq!(
            at(": Ready?", &questions),
            Some(Step { index: 0, total: 2 })
        );
    }
}
