//! Leitner Box: questions wait longer after every right answer and come back sooner after a wrong one.
use crate::shared::{self, array, list, ACT, RUN};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "leitnerbox";
/// Days a question waits in each box. A right answer in the last box means it is learned.
const WAIT: [i64; 5] = [1, 2, 4, 8, 10];
const DAY: f64 = 86_400_000.0;

const INFORMATION: &str = "# The Leitner system

Sebastian Leitner described this way of studying with flashcards in 1972. It uses *spaced repetition*: \
what you know well is repeated rarely, what you forget is repeated often.

## The boxes

A new question starts in box 1. Each box has its own waiting time.

| Box | Repeated after |
| --- | --- |
| 1 | 1 day |
| 2 | 2 days |
| 3 | 4 days |
| 4 | 8 days |
| 5 | 10 days |

- **Right answer:** the question moves up one box.
- **Wrong answer:** it moves down one box.
- **Right answer in box 5:** the question is learned and does not come back.

## How to use it

1. Write questions with **Create a Question**.
2. Open **Daily Question** every day. It shows the questions that are due.
3. Say the answer in your own words, as if you explained it to someone, then show the stored one.
4. Decide yourself whether you were right. The wording may differ; the meaning counts.

After a wrong answer, read that part of your material again. That helps more than seeing the answer once.
";

/// Days until a question is due, zero or less when it is. `None` once it is learned.
fn days_left(question: &Value, now: i64) -> Option<i64> {
    let wait = WAIT.get(usize::try_from(question["box"].as_u64()?).ok()?)?;
    let passed = (now - question["date"].as_i64().unwrap_or(0)) as f64 / DAY;
    Some(wait - passed.round() as i64)
}

fn answer(question: &mut Value, right: bool, now: i64) {
    let current = question["box"].as_u64().unwrap_or(0);
    question["box"] = json!(if right { current + 1 } else { current.saturating_sub(1) });
    question["date"] = json!(now);
}

fn create_view(state: &mut Value) -> Value {
    let mut view = View::default();
    let submit = view.submit("Save Question", "create", Value::Null);
    let fields = vec![
        shared::field("TextField", "question", "Question", json!({"required": true, "placeholder": "What is the capital of Kazakhstan?"})),
        shared::field("TextArea", "answer", "Answer", json!({"required": true, "placeholder": "Astana"})),
    ];
    shared::finish(view, state, "Create a Question", shared::form(None, &[submit], fields))
}

async fn create(ctx: &ExtensionContext, state: &mut Value, values: &Value) -> CoreResult {
    let question = ui::bounded(ui::text(values, "question"), 10_000).trim().to_owned();
    let answer = ui::bounded(ui::text(values, "answer"), 50_000).trim().to_owned();
    if question.is_empty() || answer.is_empty() {
        return Err("Enter both a question and an answer".into());
    }
    let item = json!({"id": shared::new_id(), "question": question, "answer": answer, "date": shared::now(), "box": 0});
    let total = shared::change(ctx, STORE, move |data| {
        let questions = array(data, "questions");
        questions.push(item);
        Ok(questions.len())
    })
    .await?;
    let mut view = View::default();
    let another = view.action("Create Another Question", "another", Value::Null);
    let body = format!("It is in box 1 and comes up tomorrow in Daily Question.\n\nYou have {} now.", shared::count(total, "question"));
    Ok(shared::finish(view, state, "Create a Question", shared::page("Question saved", &body, &[another])))
}

fn schedule(questions: &[Value], now: i64) -> String {
    if questions.is_empty() {
        return "There are no questions yet. Write one with **Create a Question**.".into();
    }
    let mut days: BTreeMap<i64, usize> = BTreeMap::new();
    let mut learned = 0;
    for question in questions {
        match days_left(question, now) {
            Some(left) => *days.entry(left.max(0)).or_default() += 1,
            None => learned += 1,
        }
    }
    let mut out = String::from("## Coming up\n");
    for (day, amount) in &days {
        let when = match day {
            0 => "today".to_owned(),
            1 => "tomorrow".to_owned(),
            n => format!("in {n} days"),
        };
        out.push_str(&format!("\n- {} {when}", shared::count(*amount, "question")));
    }
    if learned > 0 {
        out.push_str(&format!("\n- {} learned", shared::count(learned, "question")));
    }
    out
}

/// `state["queue"]` holds the ids that were due when the command opened.
async fn daily(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let data = sdk::read_store(ctx, STORE).await?;
    let questions = list(&data["questions"]);
    let total = list(&state["queue"]).len();
    let position = state["position"].as_u64().unwrap_or(0) as usize;
    let mut view = View::default();
    let current = state["queue"][position].as_str().and_then(|id| questions.iter().find(|q| q["id"] == id));
    let Some(question) = current else {
        let title = if total > 0 { "Done for today" } else { "Nothing is due today" };
        let refresh = view.action("Refresh", "restart", Value::Null);
        let markdown = format!("# {title}\n\n{}", schedule(questions, shared::now()));
        return Ok(shared::finish(view, state, "Daily Question", shared::detail(&markdown, &[refresh])));
    };
    let id = ui::text(question, "id");
    let revealed = state["revealed"] == true;
    let toggle = view.action(if revealed { "Hide Answer" } else { "Show Answer" }, "toggle", Value::Null);
    let right = view.action("I Was Right", "right", id);
    let wrong = view.action("I Was Wrong", "wrong", id);
    shared::shortcut(&mut view, &right, false, "right");
    shared::shortcut(&mut view, &wrong, false, "left");
    let actions = if revealed { [right, wrong, toggle] } else { [toggle, right, wrong] };
    let mut markdown = format!("# Question {} of {total}\n\n{}\n", position + 1, ui::text(question, "question"));
    if revealed {
        markdown.push_str(&format!("\n---\n\n{}\n", ui::text(question, "answer")));
    }
    // A Detail offers its actions in the order of the reply.
    view.actions.sort_by_key(|action| actions.iter().position(|id| action["id"] == **id));
    let mut root = shared::detail(&markdown, &actions);
    let facts = vec![
        shared::label("Detail", "Box", &format!("{} of 5", question["box"].as_u64().unwrap_or(0) + 1)),
        shared::label("Detail", "Last seen", &shared::local_time(question["date"].as_i64().unwrap_or(0), "%Y-%m-%d")),
    ];
    root["metadata"] = ui::node("Detail.Metadata", json!({}), facts);
    Ok(shared::finish(view, state, "Daily Question", root))
}

async fn start(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let data = sdk::read_store(ctx, STORE).await?;
    let now = shared::now();
    let due = list(&data["questions"]).iter().filter(|q| days_left(q, now).is_some_and(|left| left <= 0));
    *state = json!({"queue": due.map(|q| q["id"].clone()).collect::<Vec<_>>(), "position": 0});
    daily(ctx, state).await
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let route = match op {
        RUN => None,
        ACT => ui::route(state, payload),
        _ => return Ok(sdk::unchanged()),
    };
    let (verb, data) = route.unwrap_or_default();
    match (command, verb.as_str()) {
        ("create-a-question", "create") => create(ctx, state, &payload["formValues"]).await,
        ("create-a-question", _) => Ok(create_view(state)),
        ("daily-question", "toggle") => {
            state["revealed"] = json!(state["revealed"] != true);
            daily(ctx, state).await
        }
        ("daily-question", "right" | "wrong") => {
            let (id, right) = (data, verb == "right");
            shared::change(ctx, STORE, move |data| {
                if let Some(question) = array(data, "questions").iter_mut().find(|q| q["id"] == id) {
                    answer(question, right, shared::now());
                }
                Ok(())
            })
            .await?;
            state["position"] = json!(state["position"].as_u64().unwrap_or(0) + 1);
            state["revealed"] = json!(false);
            daily(ctx, state).await
        }
        ("daily-question", "restart") => start(ctx, state).await,
        ("daily-question", _) if op == RUN => start(ctx, state).await,
        ("daily-question", _) => daily(ctx, state).await,
        _ => Ok(shared::finish(View::default(), state, "The Leitner System", shared::detail(INFORMATION, &[]))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;

    fn question(place: u64, days_ago: f64) -> Value {
        json!({"box": place, "date": NOW - (days_ago * DAY) as i64})
    }

    #[test]
    fn each_box_has_its_waiting_time() {
        let left: Vec<_> = (0..6).map(|place| days_left(&question(place, 0.0), NOW)).collect();
        assert_eq!(left, [Some(1), Some(2), Some(4), Some(8), Some(10), None]);
        assert_eq!(days_left(&question(2, 3.4), NOW), Some(1));
        assert_eq!(days_left(&question(2, 3.6), NOW), Some(0));
        assert_eq!(days_left(&question(0, 30.0), NOW), Some(-29));
        assert_eq!(days_left(&json!({"box": "x"}), NOW), None);
    }

    #[test]
    fn answers_move_a_question_and_restart_its_wait() {
        let mut item = question(0, 5.0);
        answer(&mut item, false, NOW);
        assert_eq!((&item["box"], &item["date"]), (&json!(0), &json!(NOW)));
        for _ in 0..5 {
            answer(&mut item, true, NOW);
        }
        assert_eq!(days_left(&item, NOW), None);
        answer(&mut item, false, NOW);
        assert_eq!(item["box"], 4);
    }

    #[test]
    fn the_schedule_counts_every_question() {
        let text = schedule(&[question(0, 0.0), question(0, 0.0), question(4, 1.0), question(5, 0.0), question(1, 9.0)], NOW);
        for line in ["- 2 questions tomorrow", "- 1 question in 9 days", "- 1 question learned", "- 1 question today"] {
            assert!(text.contains(line), "{text}");
        }
        assert!(schedule(&[], NOW).contains("no questions yet"));
    }
}
