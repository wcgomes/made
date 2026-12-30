//! The task list of an agent, which Claude Code changes one task at a time.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::tools::{flag, list, step_state, string};
use crate::{ItemKind, Plan, PlanStep, StepState, Text};

/// Whether a call reads or changes the list. The list shows in its place.
pub(super) fn is_of_list(name: &str) -> bool {
    matches!(name, "TaskCreate" | "TaskUpdate" | "TaskGet" | "TaskList")
}

/// The tasks as the calls so far left them.
#[derive(Clone, Default)]
pub(super) struct Todos {
    tasks: Vec<(String, PlanStep)>,
    /// The user wrote since a task was added.
    is_earlier: bool,
}

impl Todos {
    /// A message of the user came. A list that is over then ends with the
    /// answer it was for.
    pub(super) fn answer_begins(&mut self) {
        self.is_earlier = true;
    }

    /// Takes over what a call did, and tells the whole list when it changed
    /// something.
    pub(super) fn ended(
        &mut self,
        name: &str,
        input: &Value,
        block: &Value,
        result: &Value,
    ) -> Option<ItemKind> {
        if flag(block, "is_error") {
            return None;
        }
        match name {
            "TaskCreate" => {
                let id = string(result.get("task")?, "id")?;
                let is_over =
                    |step: &PlanStep| matches!(step.state, StepState::Done | StepState::Dropped);
                let is_known = self.tasks.iter().any(|(known, _)| known == id);
                let was_over = self.is_earlier && self.tasks.iter().all(|(_, it)| is_over(it));
                if is_known || was_over {
                    self.tasks.clear();
                }
                self.is_earlier = false;
                let step = PlanStep {
                    text: string(input, "subject").unwrap_or_default().into(),
                    state: StepState::Open,
                };
                self.tasks.push((id.to_owned(), step));
            }
            "TaskUpdate" => {
                if result.get("success").and_then(Value::as_bool) == Some(false) {
                    return None;
                }
                let id = string(input, "taskId")?;
                let (_, step) = self.tasks.iter_mut().find(|(known, _)| known == id)?;
                let before = step.clone();
                if let Some(status) = string(input, "status") {
                    step.state = step_state(Some(status));
                }
                if let Some(subject) = string(input, "subject") {
                    step.text = subject.into();
                }
                if *step == before {
                    return None;
                }
            }
            _ => return None,
        }
        let steps = self.tasks.iter().map(|(_, step)| step.clone()).collect();
        let text = Text::default();
        Some(ItemKind::Plan(Plan { text, steps }))
    }
}

/// The lists of a stored conversation, read from its beginning.
#[derive(Default)]
pub(super) struct Stored {
    /// The list after each call that changed it.
    pub after: HashMap<String, ItemKind>,
    /// As the last one left it.
    pub todos: Todos,
    calls: HashMap<String, (String, Value)>,
    seen: HashSet<String>,
    /// How far the file was read.
    pub read: u64,
}

impl Stored {
    /// Takes the next line. Few are of a list, and only those are parsed.
    pub(super) fn take(&mut self, line: &[u8]) {
        let has = |part: &[u8]| line.windows(part.len()).any(|at| at == part);
        if has(b"\"role\":\"user\"") && !has(b"\"tool_use_id\"") && !has(b"\"isMeta\":true") {
            self.todos.answer_begins();
            return;
        }
        let of_list = has(b"\"TaskCreate\"") || has(b"\"TaskUpdate\"");
        if !of_list && (self.calls.is_empty() || !has(b"\"tool_use_id\"")) {
            return;
        }
        let Ok(line) = serde_json::from_slice::<Value>(line) else {
            return;
        };
        let content = line.get("message").unwrap_or(&Value::Null);
        for block in list(content, "content") {
            let call = string(block, "id").unwrap_or_default();
            let name = string(block, "name").unwrap_or_default();
            if string(block, "type") == Some("tool_use")
                && is_of_list(name)
                && self.seen.insert(call.to_owned())
            {
                let input = block.get("input").cloned().unwrap_or_default();
                self.calls.insert(call.to_owned(), (name.to_owned(), input));
            }
            let Some(call) = string(block, "tool_use_id") else {
                continue;
            };
            if let Some((name, input)) = self.calls.remove(call) {
                let result = line.get("toolUseResult").unwrap_or(&Value::Null);
                if let Some(list) = self.todos.ended(&name, &input, block, result) {
                    self.after.insert(call.to_owned(), list);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn told(list: Option<ItemKind>) -> Vec<(String, StepState)> {
        let Some(ItemKind::Plan(plan)) = list else {
            return Vec::new();
        };
        let steps = plan.steps.into_iter();
        steps
            .map(|step| (step.text.as_str().to_owned(), step.state))
            .collect()
    }

    fn create(todos: &mut Todos, id: &str, subject: &str) -> Vec<(String, StepState)> {
        let result = json!({ "task": { "id": id, "subject": subject } });
        let input = json!({ "subject": subject });
        told(todos.ended("TaskCreate", &input, &Value::Null, &result))
    }

    fn update(todos: &mut Todos, input: Value) -> Vec<(String, StepState)> {
        let result = json!({ "success": true });
        told(todos.ended("TaskUpdate", &input, &Value::Null, &result))
    }

    #[test]
    fn a_list_grows_and_begins_anew_when_all_of_it_is_over() {
        use StepState::{Done, Dropped, Open, Running};
        let mut todos = Todos::default();
        create(&mut todos, "1", "red");
        let two = create(&mut todos, "2", "blue");
        assert_eq!(two, [("red".into(), Open), ("blue".into(), Open)]);
        let input = json!({ "taskId": "1", "status": "in_progress" });
        let begun = update(&mut todos, input.clone());
        assert_eq!(begun, [("red".into(), Running), ("blue".into(), Open)]);
        assert!(update(&mut todos, input).is_empty(), "nothing changed");
        assert!(update(&mut todos, json!({ "taskId": "9", "status": "completed" })).is_empty());
        update(&mut todos, json!({ "taskId": "1", "status": "completed" }));
        let input = json!({ "taskId": "2", "status": "deleted", "subject": "green" });
        let over = update(&mut todos, input);
        assert_eq!(over, [("red".into(), Done), ("green".into(), Dropped)]);
        // One task after the other in one answer is still one list.
        assert_eq!(create(&mut todos, "3", "next").len(), 3);
        update(&mut todos, json!({ "taskId": "3", "status": "completed" }));
        todos.answer_begins();
        assert_eq!(create(&mut todos, "4", "new"), [("new".into(), Open)]);
        todos.answer_begins();
        assert_eq!(create(&mut todos, "5", "more").len(), 2);
    }

    #[test]
    fn what_failed_changes_nothing() {
        let mut todos = Todos::default();
        let input = json!({ "subject": "red" });
        let result = json!({ "task": { "id": "1" } });
        let failed = json!({ "is_error": true });
        let told = todos.ended("TaskCreate", &input, &failed, &result);
        assert!(told.is_none());
        assert!(todos.tasks.is_empty());
    }
}
