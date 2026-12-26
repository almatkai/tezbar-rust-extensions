//! Short quiz questions about a topic of the user, written by the AI set up in Tezbar.
use crate::kit::{self, text, After, App, Fault, View, ASIDE};
use chrono::Local;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "snacks";
const MOST: usize = 50;
const LABELS: [&str; 7] = ["Title:", "Question:", "Option 1:", "Option 2:", "Option 3:", "Correct Option:", "Detailed Answer:"];
const DIGITS: [&str; 3] = ["1️⃣", "2️⃣", "3️⃣"];
const PRAISE: [&str; 5] = ["Great job!", "Well done!", "Nice work!", "Yes!", "Absolutely!"];
const COMFORT: [&str; 4] = ["No, sorry 🙂", "Not quite 🤷", "Oops, that's wrong 🤷", "That's not it 🙂"];

/// The topic from the settings, at most 150 characters, with a capital first letter.
fn topic(raw: &str) -> String {
    let mut letters = raw.trim().chars().take(150);
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

fn prompt(topic: &str, past: &[Value]) -> String {
    let mut prompt = format!(
        "Write one quiz question that helps a person learn about this topic: {topic}\n\n\
         - The question has fewer than 30 words and is also interesting for people who know the field.\n\
         - Give three possible answers of fewer than 40 words each. Exactly one is right.\n\
         - Write a detailed answer of fewer than 80 words, which is shown after the guess. Put its most important parts in bold (markdown), \
         use an emoji where it fits, and link terms that may be unclear to Wikipedia or another standard source.\n\
         - The title has one or two words, names the subject without giving the answer away, and is not generic.\n"
    );
    let known: Vec<String> = past.iter().map(|snack| format!("- {}: {}", text(snack, "title"), text(snack, "question"))).collect();
    if !known.is_empty() {
        prompt.push_str(&format!("\nThese were asked before. Repeat none of them and vary the kind of question:\n{}\n", known.join("\n")));
    }
    prompt.push_str("\nAnswer in exactly this form and add nothing else:\nTitle: ...\nQuestion: ...\nOption 1: ...\nOption 2: ...\nOption 3: ...\nCorrect Option: 1, 2 or 3\nDetailed Answer: ...");
    prompt
}

/// Markdown from the AI. Pictures would be loaded without a click, so they become links.
fn harmless(raw: &str) -> String {
    kit::plain(raw, 4000).replace("![", "[").trim().to_owned()
}

/// Reads the answer by its labels, which some models put in bold.
fn quiz(answer: &str) -> Option<Value> {
    let mut rest = answer;
    let mut parts = vec![];
    for label in LABELS {
        let at = rest.find(label)?;
        parts.push(&rest[..at]);
        rest = &rest[at + label.len()..];
    }
    parts.push(rest);
    // What stands before the first label says nothing.
    let part = |index: usize| {
        let found = parts[index].trim();
        // The start of the next label and the end of this one, when they are bold.
        let found = found.strip_suffix("**").filter(|rest| rest.ends_with(char::is_whitespace)).unwrap_or(found);
        let found = found.trim_end().trim_end_matches("\n-").trim_end_matches(',');
        let half = found.matches("**").count() % 2 == 1;
        harmless(found.strip_prefix("**").filter(|_| half).unwrap_or(found))
    };
    let single = |index: usize| part(index).replace("**", "").split_whitespace().collect::<Vec<_>>().join(" ");
    let options = [single(3), single(4), single(5)];
    let right = parts[6].chars().find_map(|c| c.to_digit(10)).filter(|digit| (1..=3).contains(digit))?;
    let question = single(2);
    if question.is_empty() || options.iter().any(String::is_empty) {
        return None;
    }
    Some(json!({"title": kit::line(&single(1)), "question": question, "options": options, "right": right, "answer": part(7)}))
}

/// 1, 2 or 3, also as a word.
fn guess(raw: &str) -> Option<u64> {
    match raw.trim().to_lowercase().as_str() {
        "1" | "one" => Some(1),
        "2" | "two" => Some(2),
        "3" | "three" => Some(3),
        _ => None,
    }
}

fn accuracy(stats: &Value) -> String {
    let number = |name: &str| stats[name].as_f64().unwrap_or(0.0);
    let all = number("answers");
    format!("{:.1}", if all > 0.0 { number("correct") / all * 100.0 } else { 0.0 })
}

fn statistics(stats: &Value) -> String {
    let number = |name: &str| stats[name].as_u64().unwrap_or(0);
    format!(
        "# 📊 Your Snack Statistics\n\n## Answers\n\n- **Correct Answers**: {}\n- **Total Answers**: {}\n- **Accuracy**: {}%\n\n## Learning\n\n- **Days Played**: {}\n- **Total Snacks**: {}\n\nEvery snack makes you a little smarter. 🍫🧠\n",
        number("correct"), number("answers"), accuracy(stats), kit::array(&stats["days"]).len(), number("snacks"),
    )
}

/// Markdown as text for sharing.
fn shared(markdown: &str) -> String {
    markdown.replace('#', "").replace("\n\n", "\n").trim().to_owned()
}

fn page(question: &str, result: &str, answer: &str) -> String {
    let result = if result.is_empty() { String::new() } else { format!("{result}\n\n") };
    format!("# 🍩 {question}\n\n{result}{answer}\n")
}

struct Snacks(String);

impl Snacks {
    fn quiz_page(&self, screen: &Value) -> (String, String) {
        let quiz = &screen["quiz"];
        let title = text(quiz, "title");
        let title = if title.is_empty() { &self.0 } else { title };
        if let Some(why) = screen["trouble"].as_str() {
            return ("New Snack".into(), format!("# No snack this time 💔\n\n{}\n", ui::escape_markdown(why)));
        }
        if let Some(result) = screen["result"].as_str() {
            return (format!("Snacked: {title}"), page(text(quiz, "question"), result, text(quiz, "answer")));
        }
        let chosen = guess(text(screen, "query"));
        let mut markdown = format!("# 🍩 {}\n\n---\n", text(quiz, "question"));
        for (number, option) in (1..).zip(kit::array(&quiz["options"])) {
            let option = option.as_str().unwrap_or_default();
            let option = if chosen == Some(number) { format!("**{option}**") } else { option.to_owned() };
            markdown.push_str(&format!("\n> {} {option}\n\n---\n", DIGITS[number as usize - 1]));
        }
        (format!("New Snack: {title}"), markdown)
    }

    async fn submit(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<After, Fault> {
        let Some(chosen) = guess(text(screen, "query")) else {
            return Err(Fault::titled("Please Enter 1, 2, or 3", "Type the number of your answer in the search bar."));
        };
        let quiz = screen["quiz"].clone();
        let right = quiz["right"] == chosen;
        let result = if right {
            PRAISE[kit::random(PRAISE.len())].to_owned()
        } else {
            let option = quiz["options"][chosen as usize - 1].as_str().unwrap_or_default().trim_end_matches('.');
            format!("*{option}?* {}", COMFORT[kit::random(COMFORT.len())])
        };
        let today = Local::now().format("%Y-%m-%d").to_string();
        let snack = json!({"title": quiz["title"], "question": quiz["question"], "answer": quiz["answer"]});
        kit::change(ctx, STORE, move |store| {
            let past: Vec<Value> = std::iter::once(snack).chain(kit::array(&store["past"]).iter().cloned()).take(MOST).collect();
            let old = &store["stats"];
            let number = |name: &str| old[name].as_u64().unwrap_or(0);
            let mut days = kit::array(&old["days"]).to_vec();
            if !days.iter().any(|day| *day == today.as_str()) {
                days.push(json!(today));
            }
            let stats = json!({"correct": number("correct") + u64::from(right), "answers": number("answers") + 1, "snacks": number("snacks") + 1, "days": days});
            *store = json!({"past": past, "stats": stats});
            Ok(())
        })
        .await?;
        kit::set(screen, "saved", sdk::read_store(ctx, STORE).await?);
        kit::set(screen, "result", result);
        kit::set(screen, "query", "");
        if right { Ok(After::Said("Correct!".into(), String::new())) } else { Err(Fault::titled("Incorrect!", format!("The right answer is {}.", quiz["right"]))) }
    }
}

impl App for Snacks {
    fn home(&self) -> Value {
        json!({"query": ""})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.0.is_empty() {
            return Err(Fault::setup("Choose a Topic", "Enter the topic you want to learn about in the extension settings."));
        }
        let saved = sdk::read_store(ctx, STORE).await?;
        for field in ["quiz", "result", "trouble"] {
            kit::set(screen, field, Value::Null);
        }
        kit::set(screen, "query", "");
        let prompt = prompt(&self.0, kit::array(&saved["past"]));
        kit::set(screen, "saved", saved);
        let mut why = String::new();
        for _ in 0..2 {
            match ctx.host("host.ai.ask", json!({"prompt": prompt, "options": {"creativity": "high"}})).await {
                Ok(answer) => match quiz(answer.as_str().unwrap_or_default()) {
                    Some(quiz) => {
                        kit::set(screen, "quiz", quiz);
                        return Ok(());
                    }
                    None => why = "The AI did not answer with a question and three options.".into(),
                },
                Err(error) => why = kit::clip(&kit::line(&error), 300),
            }
        }
        // The statistics and the earlier snacks can still be read.
        kit::set(screen, "trouble", why);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let mut rows = vec![];
        let mut add = |view: &mut View, id: &str, title: &str, icon: &str, markdown: &str, first: Vec<String>| {
            let mut ids = first;
            ids.push(view.action("Change Topic", "settings", Value::Null));
            let mut row = kit::row(id, title, "", icon, &[], ids);
            row["children"] = json!([ui::node(ASIDE, json!({"markdown": markdown}), vec![])]);
            rows.push(row);
        };
        let (title, markdown) = self.quiz_page(screen);
        let answered = screen["result"].is_string();
        let first = if screen["trouble"].is_string() {
            view.action("Try Again", "refresh", Value::Null)
        } else if answered {
            view.action("Next Snack", "refresh", Value::Null)
        } else {
            view.action("Submit Guess", "submit", Value::Null)
        };
        add(view, "quiz", &title, "raycast-star", &markdown, vec![first]);
        let numbers = statistics(&screen["saved"]["stats"]);
        let share = kit::copy(view, "Share", &shared(&numbers), "Copied to clipboard");
        add(view, "stats", "Statistics", "🏆", &numbers, vec![share]);
        for (index, snack) in kit::array(&screen["saved"]["past"]).iter().enumerate() {
            let markdown = page(text(snack, "question"), "", text(snack, "answer"));
            let share = kit::copy(view, "Share", &shared(&markdown), "Copied to clipboard");
            add(view, &format!("past-{index}"), &format!("Snacked: {}", text(snack, "title")), "raycast-circle", &markdown, vec![share]);
        }
        let hint = if answered { "Press Enter for the next learning snack" } else { "Enter 1, 2, or 3 here" };
        let props = json!({"__hasServerSearch": true, "filtering": false, "searchText": screen["query"], "searchBarPlaceholder": hint, "isShowingDetail": true});
        ("Learning Snacks".into(), ui::node("List", props, rows))
    }

    async fn act(&self, ctx: &ExtensionContext, _: &str, _: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        // A second press of the same key must not count twice.
        if screen["result"].is_string() || !screen["quiz"].is_object() { Ok(After::Redraw) } else { self.submit(ctx, screen).await }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Snacks(topic(&kit::preference(payload, "topic"))), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_read_by_their_labels() {
        let plain = "Sure!\nTitle: Closures\nQuestion: What is kept?\nOption 1: A\nOption 2: **B**\nOption 3: C\nCorrect Option: Option 2\nDetailed Answer: **Scope** 🍩 ![x](https://a.example/x.png)";
        let read = quiz(plain).unwrap();
        assert_eq!((text(&read, "title"), &read["options"], &read["right"]), ("Closures", &json!(["A", "B", "C"]), &json!(2)));
        assert_eq!(text(&read, "answer"), "**Scope** 🍩 [x](https://a.example/x.png)");
        let bold = "**Title:** Фалафель\n\n**Question:** Из чего?\n\n**Option 1:** Нут\n\n**Option 2:** Рис\n\n**Option 3:** Мясо\n\n**Correct Option:** 1\n\n**Detailed Answer:** Из **нута**.";
        let read = quiz(bold).unwrap();
        assert_eq!((text(&read, "title"), text(&read, "question"), &read["options"]), ("Фалафель", "Из чего?", &json!(["Нут", "Рис", "Мясо"])));
        assert_eq!(text(&read, "answer"), "Из **нута**.");
        let one_line = quiz("Title: T, Question: Q?, Option 1: a, Option 2: b, Option 3: c, Correct Option: 3, Detailed Answer: d").unwrap();
        assert_eq!((text(&one_line, "title"), &one_line["options"], &one_line["right"]), ("T", &json!(["a", "b", "c"]), &json!(3)));
        for bad in ["", "Title: only", &plain.replace("Option 3: C", "Option 3:"), &plain.replace("Option: Option 2", "Option: none")] {
            assert!(quiz(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn guesses_and_topics() {
        assert_eq!([guess("1"), guess(" Two "), guess("THREE"), guess("4"), guess("")], [Some(1), Some(2), Some(3), None, None]);
        assert_eq!((topic(" javaScript "), topic("ёлки"), topic("")), ("JavaScript".into(), "Ёлки".into(), String::new()));
        assert_eq!(topic(&"я".repeat(400)).chars().count(), 150);
    }

    #[test]
    fn numbers_are_counted() {
        assert_eq!(accuracy(&json!({"correct": 1, "answers": 3})), "33.3");
        assert_eq!(accuracy(&Value::Null), "0.0");
        assert!(shared(&statistics(&json!({"days": ["a", "b"]}))).contains("**Days Played**: 2"));
        assert!(!shared("# a\n\nb").contains('#'));
        assert!(!prompt("X", &[]).contains("asked before"));
        assert!(prompt("X", &[json!({"title": "T", "question": "Q"})]).contains("- T: Q"));
    }
}
