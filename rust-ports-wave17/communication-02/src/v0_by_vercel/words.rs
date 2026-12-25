//! What v0 writes: Markdown with elements of its own for thoughts, code and tasks.
use crate::kit;

/// Replaces every `<name …>…</name>` by what `with` makes of it. Without an end it stays.
fn blocks(text: &str, name: &str, with: impl Fn(&str) -> String) -> String {
    let (begin, end) = (format!("<{name}"), format!("</{name}>"));
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(&begin) {
        let inside = &rest[at + begin.len()..];
        // `<ActionsX>` is another element.
        let whole = inside.starts_with(|c: char| c == '>' || c.is_whitespace());
        let Some(length) = inside.find(&end) else { break };
        if !whole {
            out.push_str(&rest[..at + begin.len()]);
            rest = inside;
            continue;
        }
        out.push_str(&rest[..at]);
        out.push_str(&with(&inside[..length]));
        rest = &inside[length + end.len()..];
    }
    out.push_str(rest);
    out
}

/// The value of an attribute in an element.
fn attribute<'a>(element: &'a str, name: &str) -> Option<&'a str> {
    let (_, rest) = element.split_once(&format!("{name}=\""))?;
    rest.split_once('"').map(|(value, _)| value)
}

fn tasks(block: &str) -> String {
    if let Some(task) = attribute(block, "taskNameActive") {
        return format!("**v0 is working on:** {task}\n");
    }
    attribute(block, "taskNameComplete").map(|task| format!("**v0 has completed:** {task}\n")).unwrap_or_default()
}

fn without_elements(text: &str) -> String {
    let text = blocks(text, "CodeProject", |_| String::new());
    let text = blocks(&text, "Actions", |_| String::new());
    blocks(&text, "V0LaunchTasks", tasks)
}

/// A whole message.
pub fn full(content: &str) -> String {
    let text = without_elements(&content.replace("<Thinking>", "🧠\n").replace("</Thinking>", "\n\n"));
    kit::tame(text.trim())
}

/// A message as one line.
pub fn preview(content: &str) -> String {
    let text = without_elements(&content.replace("<Thinking>", "").replace("</Thinking>", " "));
    kit::short(&text.replace("**", ""), 100)
}

/// Code in a fence that is longer than any in the code itself.
pub fn code(content: &str) -> String {
    let longest = content.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}\n{}\n{fence}", content.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elements_of_v0_are_translated() {
        let raw = "<Thinking>Plan</Thinking>Here:\n<CodeProject id=\"x\">let secret</CodeProject>\n<V0LaunchTasks><V0Task taskNameActive=\"Building\" taskNameComplete=\"Built\" /></V0LaunchTasks><Actions><Action/></Actions>Done";
        assert_eq!(full(raw), "🧠\nPlan\n\nHere:\n\n**v0 is working on:** Building\nDone");
        assert_eq!(preview(raw), "Plan Here: v0 is working on: Building Done");
        assert_eq!(full("<V0LaunchTasks><V0Task taskNameComplete=\"Built\"/></V0LaunchTasks>"), "**v0 has completed:** Built");
        assert_eq!(full("<V0LaunchTasks></V0LaunchTasks>"), "");
    }

    #[test]
    fn odd_elements_do_no_harm() {
        assert_eq!(full("<CodeProject>open"), "\\<CodeProject>open");
        assert_eq!(full("<ActionsX>a</ActionsX><Actions>b</Actions>"), "\\<ActionsX>a\\</ActionsX>");
        assert_eq!(full("![x](https://t.example/?a)"), "! [x](https://t.example/?a)");
        assert_eq!(preview(&"я".repeat(300)).chars().count(), 101);
        assert_eq!(code("a ``` b"), "````\na ``` b\n````");
    }
}
