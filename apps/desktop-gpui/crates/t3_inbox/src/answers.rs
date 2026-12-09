//! Question drafts and the answers they submit, ported from
//! `packages/client-runtime/src/state/pendingUserInput.ts` (attachments left out: Tern cannot
//! attach files to an answer yet).

use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::requests::Question;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    pub selected: Vec<String>,
    pub custom: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Text(String),
    Choices(Vec<String>),
}

impl Answer {
    fn to_json(&self) -> Value {
        match self {
            Self::Text(text) => Value::String(text.clone()),
            Self::Choices(values) => values.iter().cloned().map(Value::String).collect(),
        }
    }
}

/// Provider option values stay exact; only options without a value match by label
/// (`resolvePendingUserInputOptionValue`).
fn resolve_option(question: &Question, value: &str) -> Option<String> {
    if question
        .options
        .iter()
        .any(|option| option.value.as_deref() == Some(value))
    {
        return Some(value.to_owned());
    }
    let label = value.trim();
    (!label.is_empty()
        && question
            .options
            .iter()
            .any(|option| option.value.is_none() && option.label.trim() == label))
    .then(|| label.to_owned())
}

/// The draft's selections that name an offered option, deduplicated, in selection order.
pub fn selected(question: &Question, draft: Option<&Draft>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for value in draft.into_iter().flat_map(|draft| &draft.selected) {
        if let Some(value) = resolve_option(question, value)
            && !out.contains(&value)
        {
            out.push(value);
        }
    }
    out
}

/// The answer to submit for one question, or `None` while it is unanswered
/// (`resolvePendingUserInputAnswer`).
pub fn resolve(question: &Question, draft: Option<&Draft>) -> Option<Answer> {
    let selections_required = question.multi_select
        && question.required == Some(true)
        && question.min_selections.is_some();
    let custom = if !question.allow_custom_answer {
        None
    } else if question.initial_answer.is_some() {
        draft.map(|draft| draft.custom.clone())
    } else {
        draft
            .map(|draft| draft.custom.trim().to_owned())
            .filter(|custom| !custom.is_empty())
    };
    if let Some(custom) = &custom
        && !custom.is_empty()
        && !selections_required
    {
        return Some(Answer::Text(custom.clone()));
    }
    if question.required == Some(false) && question.options.is_empty() {
        return Some(Answer::Text(String::new()));
    }
    let chosen = selected(question, draft);
    if question.multi_select {
        if chosen.is_empty() {
            if selections_required {
                return None;
            }
            return match custom {
                Some(custom) => Some(Answer::Text(custom)),
                None if question.required == Some(true) => None,
                None => Some(Answer::Choices(Vec::new())),
            };
        }
        return (chosen.len() >= question.min_selections.unwrap_or(1))
            .then_some(Answer::Choices(chosen));
    }
    chosen
        .into_iter()
        .next()
        .map(Answer::Text)
        .or(custom.map(Answer::Text))
}

/// Toggles an offered option (`togglePendingUserInputOptionSelection`). Choosing clears typed text.
pub fn toggle(question: &Question, draft: &Draft, value: &str) -> Draft {
    let Some(value) = resolve_option(question, value) else {
        return draft.clone();
    };
    if !question.multi_select {
        return Draft {
            selected: vec![value],
            custom: String::new(),
        };
    }
    let mut chosen = selected(question, Some(draft));
    if let Some(at) = chosen.iter().position(|v| *v == value) {
        chosen.remove(at);
    } else {
        chosen.push(value);
    }
    Draft {
        selected: chosen,
        custom: String::new(),
    }
}

/// Typed text replaces choices once it is non-blank (`setPendingUserInputCustomAnswer`).
pub fn set_custom(question: &Question, draft: &Draft, custom: &str) -> Draft {
    if !question.allow_custom_answer {
        return draft.clone();
    }
    let keep_choices = question.initial_answer.is_none() && custom.trim().is_empty();
    Draft {
        selected: if keep_choices {
            selected(question, Some(draft))
        } else {
            Vec::new()
        },
        custom: custom.to_owned(),
    }
}

/// Whether `value` shows as chosen: typed text hides choices (`isPendingUserInputOptionSelected`).
pub fn is_selected(question: &Question, draft: Option<&Draft>, value: &str) -> bool {
    if question.allow_custom_answer && draft.is_some_and(|draft| !draft.custom.trim().is_empty()) {
        return false;
    }
    resolve_option(question, value).is_some_and(|value| selected(question, draft).contains(&value))
}

/// The `answers` payload keyed by question id, or `None` while a question still needs one. An
/// optional question left unanswered gets no entry (`buildPendingUserInputAnswers`).
pub fn build(
    questions: &[Question],
    drafts: &HashMap<String, Draft>,
) -> Option<Map<String, Value>> {
    let mut answers = Map::new();
    for question in questions {
        match resolve(question, drafts.get(&question.id)) {
            Some(answer) => {
                answers.insert(question.id.clone(), answer.to_json());
            }
            None if question.required == Some(false) => {}
            None => return None,
        }
    }
    Some(answers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::requests::QuestionOption;
    use serde_json::json;

    fn question(multi: bool) -> Question {
        Question {
            id: "q".into(),
            header: "H".into(),
            question: "Which?".into(),
            options: vec![
                QuestionOption {
                    label: "Alpha".into(),
                    description: String::new(),
                    value: None,
                },
                QuestionOption {
                    label: "Beta".into(),
                    description: String::new(),
                    value: Some(" b ".into()),
                },
            ],
            multi_select: multi,
            min_selections: None,
            allow_custom_answer: true,
            initial_answer: None,
            required: None,
        }
    }

    fn draft(selected: &[&str], custom: &str) -> Draft {
        Draft {
            selected: selected.iter().map(|s| (*s).to_owned()).collect(),
            custom: custom.into(),
        }
    }

    #[test]
    fn validation_table() {
        let single = question(false);
        let mut multi = question(true);
        let mut required_multi = question(true);
        required_multi.required = Some(true);
        required_multi.min_selections = Some(2);
        let mut no_custom = question(false);
        no_custom.allow_custom_answer = false;
        multi.required = None;
        let cases: [(&str, &Question, Option<Draft>, Option<Answer>); 11] = [
            ("unanswered single", &single, None, None),
            (
                "label answer",
                &single,
                Some(draft(&["Alpha"], "")),
                Some(Answer::Text("Alpha".into())),
            ),
            (
                "value kept exact",
                &single,
                Some(draft(&[" b "], "")),
                Some(Answer::Text(" b ".into())),
            ),
            ("unknown option", &single, Some(draft(&["Gamma"], "")), None),
            (
                "typed text wins",
                &single,
                Some(draft(&["Alpha"], "  mine ")),
                Some(Answer::Text("mine".into())),
            ),
            (
                "blank text is unanswered",
                &single,
                Some(draft(&[], "   ")),
                None,
            ),
            (
                "custom text not allowed",
                &no_custom,
                Some(draft(&[], "x")),
                None,
            ),
            (
                "multi: nothing checked means none of these",
                &multi,
                Some(draft(&[], "")),
                Some(Answer::Choices(vec![])),
            ),
            (
                "multi: checked in order, deduped",
                &multi,
                Some(draft(&[" b ", "Alpha", " b "], "")),
                Some(Answer::Choices(vec![" b ".into(), "Alpha".into()])),
            ),
            (
                "required minimum not met, text cannot stand in",
                &required_multi,
                Some(draft(&["Alpha"], "text")),
                None,
            ),
            (
                "required minimum met",
                &required_multi,
                Some(draft(&["Alpha", " b "], "")),
                Some(Answer::Choices(vec!["Alpha".into(), " b ".into()])),
            ),
        ];
        for (name, question, draft, expected) in cases {
            assert_eq!(resolve(question, draft.as_ref()), expected, "{name}");
        }
    }

    #[test]
    fn toggle_and_typing() {
        let single = question(false);
        let multi = question(true);
        let picked = toggle(&single, &draft(&[], "typed"), "Alpha");
        assert_eq!(picked, draft(&["Alpha"], ""), "choosing clears typed text");
        assert_eq!(
            toggle(&single, &picked, "Beta"),
            picked,
            "label of a valued option"
        );
        let both = toggle(&multi, &toggle(&multi, &Draft::default(), "Alpha"), " b ");
        assert_eq!(both.selected, vec!["Alpha", " b "]);
        assert_eq!(toggle(&multi, &both, "Alpha").selected, vec![" b "]);
        let typed = set_custom(&multi, &both, "other");
        assert!(typed.selected.is_empty());
        assert!(!is_selected(&multi, Some(&typed), " b "));
        assert_eq!(set_custom(&multi, &both, " ").selected, both.selected);
    }

    #[test]
    fn build_skips_optional_and_waits_for_required() {
        let first = question(false);
        let mut optional = question(false);
        optional.id = "opt".into();
        optional.required = Some(false);
        let questions = [first, optional];
        let mut drafts = HashMap::new();
        assert_eq!(build(&questions, &drafts), None);
        drafts.insert("q".into(), draft(&["Alpha"], ""));
        assert_eq!(
            build(&questions, &drafts).map(Value::Object),
            Some(json!({"q": "Alpha"}))
        );
    }
}
