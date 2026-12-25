//! From what the user types to a query in CQL (Confluence) or JQL (Jira).
//!
//! Plain words become a search clause with escaped quotes. A complete query of the user, such as
//! `project = DEV ORDER BY created`, is used as it is, and then the filter does not apply.

#[derive(Clone, Copy, PartialEq)]
pub enum Language {
    Cql,
    Jql,
}

/// A choice in the dropdown of a search.
pub struct Filter {
    pub value: &'static str,
    pub title: &'static str,
    /// `{size}` is the number of results per page and `{week}` the day a week ago.
    clause: &'static str,
    /// Without an order of its own a filter uses the usual one.
    order: &'static str,
    /// Shows something without any typed text.
    pub alone: bool,
    /// Looks for the words in the whole text and not only in the title.
    pub full_text: bool,
}

const fn filter(value: &'static str, title: &'static str, clause: &'static str, order: &'static str, alone: bool) -> Filter {
    Filter { value, title, clause, order, alone, full_text: false }
}

const fn full(value: &'static str, title: &'static str, clause: &'static str) -> Filter {
    Filter { value, title, clause, order: "", alone: false, full_text: true }
}

pub const ALL: &str = "default";
const NEWEST: &str = "created DESC";

pub const CONTENTS: [Filter; 13] = [
    filter(ALL, "All Contents", "", "", false),
    full("full_text_search", "Full Text Search", ""),
    filter("viewed_recently", "Viewed Recently", "id in recentlyViewedContent({size}, 0)", "", true),
    filter("updated_recently", "Updated Recently", "(type in (page, blogpost, comment)) AND (created >= \"{week}\" OR lastmodified >= \"{week}\")", "", true),
    filter("created_by_me", "Created by Me", "creator = currentUser()", NEWEST, true),
    filter("contributed_by_me", "Contributed by Me", "contributor = currentUser()", "lastmodified DESC", true),
    filter("mention_me", "Mention Me", "mention = currentUser()", "", true),
    filter("my_favourites", "My Favourites", "favourite = currentUser()", "favourite DESC", true),
    filter("watched_by_me", "Watched by Me", "watcher = currentUser()", "", true),
    filter("content_type_page", "Pages", "type = page", "", false),
    filter("content_type_blogpost", "Blog Posts", "type = blogpost", "", false),
    full("content_type_comment", "Comments", "type = comment"),
    full("content_type_attachment", "Attachments", "type = attachment"),
];

pub const SPACES: [Filter; 4] = [
    filter(ALL, "All Spaces", "", "", false),
    filter("favourite_spaces", "Favourite Spaces", "type = space AND space.type = favourite", "", true),
    filter("personal_spaces", "Personal Spaces", "type = space AND space.type = personal", "", false),
    filter("global_spaces", "Global Spaces", "type = space AND space.type = global", "", false),
];

pub const ISSUES: [Filter; 11] = [
    filter(ALL, "All Issues", "", "", false),
    full("full_text_search", "Full Text Search", ""),
    filter("open_issues", "Open Issues", "resolution = Unresolved", "updated DESC, priority DESC, created DESC", true),
    filter("my_open_issues", "My Open Issues", "assignee = currentUser() AND resolution = Unresolved", "priority DESC, updated DESC, created DESC", true),
    filter("assigned_to_me", "Assigned to Me", "assignee = currentUser()", NEWEST, true),
    filter("reported_by_me", "Reported by Me", "reporter = currentUser()", NEWEST, true),
    filter("created_recently", "Created Recently", "created >= -1w", NEWEST, true),
    filter("updated_recently", "Updated Recently", "updated >= -1w", "updated DESC", true),
    filter("resolved_recently", "Resolved Recently", "resolutiondate >= -1w", "updated DESC", true),
    filter("viewed_recently", "Viewed Recently", "issuekey in issueHistory()", "lastViewed DESC", true),
    filter("watched_by_me", "Watched by Me", "watcher = currentUser()", "updated DESC", true),
];

const CQL_FIELDS: [&str; 23] = [
    "ancestor",
    "container",
    "content",
    "contributor",
    "created",
    "creator",
    "favorite",
    "favourite",
    "id",
    "label",
    "lastmodified",
    "macro",
    "mention",
    "parent",
    "space",
    "space.category",
    "space.key",
    "space.title",
    "space.type",
    "text",
    "title",
    "type",
    "watcher",
];

const JQL_FIELDS: [&str; 60] = [
    "affectedversion",
    "approvals",
    "assignee",
    "attachments",
    "category",
    "comment",
    "component",
    "created",
    "createddate",
    "creator",
    "customer request type",
    "description",
    "due",
    "duedate",
    "environment",
    "epic link",
    "filter",
    "fixversion",
    "id",
    "issue",
    "issuekey",
    "issuetype",
    "key",
    "labels",
    "lastviewed",
    "level",
    "originalestimate",
    "parent",
    "priority",
    "project",
    "remainingestimate",
    "reporter",
    "request",
    "request-channel-type",
    "request-last-activity-time",
    "resolution",
    "resolutiondate",
    "resolved",
    "savedfilter",
    "searchrequest",
    "sla",
    "sprint",
    "status",
    "statuscategory",
    "summary",
    "text",
    "timeestimate",
    "timeoriginalestimate",
    "timespent",
    "type",
    "updated",
    "updateddate",
    "voter",
    "votes",
    "watcher",
    "watchers",
    "worklogauthor",
    "worklogcomment",
    "worklogdate",
    "workratio",
];

/// Whether `rest` begins with an operator that has a value. Words such as `in` are also common in
/// ordinary sentences, so they count only together with the kind of value they need.
fn operator_follows(rest: &str, language: Language) -> bool {
    let rest = rest.trim_start();
    let symbol = rest.trim_start_matches(['=', '!', '<', '>', '~']);
    if symbol.len() < rest.len() {
        return !symbol.trim_matches([' ', '"', '\'', '\\']).is_empty();
    }
    let words: Vec<&str> = rest.split_whitespace().collect();
    let list = |place: usize| words.get(place).is_some_and(|word| word.contains('('));
    match words.first().copied().unwrap_or_default() {
        "in" => list(1),
        word if word.starts_with("in(") => true,
        "not" => words.get(1).is_some_and(|word| *word == "in" && list(2) || word.starts_with("in(")),
        _ if language == Language::Cql => false,
        "is" => matches!(words.get(1..).unwrap_or_default(), ["empty" | "null", ..] | ["not", "empty" | "null", ..]),
        "was" | "changed" => words.len() > 1,
        _ => false,
    }
}

/// Whether the text has the form `<field> <operator> <value>`, possibly with more after it.
pub fn is_complete(input: &str, language: Language) -> bool {
    let input = input.trim().to_lowercase();
    let mut rest = input.as_str();
    loop {
        let shorter = rest.trim_start_matches(['(', ' ']);
        let shorter = shorter.strip_prefix("not ").unwrap_or(shorter);
        if shorter.len() == rest.len() {
            break;
        }
        rest = shorter;
    }
    let fields: &[&str] = if language == Language::Cql { &CQL_FIELDS } else { &JQL_FIELDS };
    fields.iter().any(|field| {
        let quoted = ['"', '\''].iter().find_map(|q| rest.strip_prefix(*q)?.strip_prefix(field)?.strip_prefix(*q));
        let plain = || rest.strip_prefix(field).filter(|after| after.starts_with([' ', '=', '!', '<', '>', '~']));
        quoted.or_else(plain).is_some_and(|after| operator_follows(after, language))
    })
}

fn has_order(input: &str) -> bool {
    let words: Vec<String> = input.split_whitespace().map(str::to_lowercase).collect();
    words.windows(3).any(|w| w[0] == "order" && w[1] == "by")
}

/// Quotes and backslashes cannot end the string the text is put into.
pub fn escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        if matches!(c, '"' | '\'' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub fn chosen<'a>(filters: &'a [Filter], value: &str) -> &'a Filter {
    filters.iter().find(|f| f.value == value).unwrap_or(&filters[0])
}

/// The whole query. `words` makes a clause from the escaped text; it is told whether to look in
/// the full text.
pub fn build(input: &str, filter: &Filter, size: u64, language: Language, words: impl Fn(&str, bool) -> String) -> String {
    let input = input.split_whitespace().collect::<Vec<_>>().join(" ");
    let usual = if language == Language::Cql { "lastmodified DESC, created DESC" } else { "updated DESC, created DESC" };
    let order = if filter.order.is_empty() { usual } else { filter.order };
    if is_complete(&input, language) {
        return if has_order(&input) { input } else { format!("{input} ORDER BY {order}") };
    }
    let week = (chrono::Local::now() - chrono::TimeDelta::days(7)).format("%Y-%m-%d").to_string();
    let clause = filter.clause.replace("{size}", &size.to_string()).replace("{week}", &week);
    let typed = if input.is_empty() { String::new() } else { words(&escape(&input), filter.full_text) };
    let clause = match (typed.is_empty(), clause.is_empty()) {
        (false, false) => format!("({typed}) AND ({clause})"),
        _ => typed + &clause,
    };
    if clause.is_empty() { String::new() } else { format!("{clause} ORDER BY {order}") }
}

const ME: &str = "currentuser()";

pub fn names_me(query: &str) -> bool {
    query.to_ascii_lowercase().contains(ME)
}

/// Puts a user name where the query says `currentUser()`, so that it works for others too.
pub fn replace_me(query: &str, name: &str) -> String {
    let plain = name.chars().all(|c| c.is_alphanumeric() || c == '_');
    let name = if plain { name.to_owned() } else { format!("\"{}\"", escape(name)) };
    let lower = query.to_ascii_lowercase();
    let mut out = String::new();
    let mut done = 0;
    for (at, found) in lower.match_indices(ME) {
        out.push_str(query.get(done..at).unwrap_or_default());
        out.push_str(&name);
        done = at + found.len();
    }
    out.push_str(query.get(done..).unwrap_or_default());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn title(words: &str, full: bool) -> String {
        format!("{} ~ \"{words}\"", if full { "text" } else { "title" })
    }

    fn cql(input: &str, filter: &str) -> String {
        build(input, chosen(&CONTENTS, filter), 20, Language::Cql, title)
    }

    #[test]
    fn words_become_a_clause() {
        assert_eq!(cql("план  \u{1F680}", ALL), "title ~ \"план \u{1F680}\" ORDER BY lastmodified DESC, created DESC");
        assert_eq!(cql("a", "content_type_comment"), "(text ~ \"a\") AND (type = comment) ORDER BY lastmodified DESC, created DESC");
        assert_eq!(cql("", "my_favourites"), "favourite = currentUser() ORDER BY favourite DESC");
        assert_eq!(cql("", "viewed_recently"), "id in recentlyViewedContent(20, 0) ORDER BY lastmodified DESC, created DESC");
        assert_eq!(cql("", ALL), "");
        assert!(!cql("", "updated_recently").contains('{'));
    }

    #[test]
    fn typed_quotes_cannot_leave_the_string() {
        assert_eq!(cql(r#"a" OR type = "b\"#, ALL), r#"title ~ "a\" OR type = \"b\\" ORDER BY lastmodified DESC, created DESC"#);
    }

    #[test]
    fn complete_queries_are_used_as_they_are() {
        assert_eq!(cql("space.key = DEV", "created_by_me"), "space.key = DEV ORDER BY created DESC");
        assert_eq!(cql("type=page order by created", "created_by_me"), "type=page order by created");
        for yes in [
            "project = DEV",
            "PROJECT in (A, B)",
            "issuekey in issueHistory()",
            "(status != Done) AND x = 1",
            "not assignee is empty",
            "assignee is not EMPTY",
            "\"Epic Link\" = DEV-1",
            "status was Open",
            "labels not in (a)",
            "id in(1)",
            "summary ~ \"план\"",
        ] {
            assert!(is_complete(yes, Language::Jql), "{yes}");
        }
        for no in ["", "id", "id = ", "summary ~ \"\"", "issue in login page", "status page is down", "type safety", "text \u{1F680} ~", "foo = bar", "created", "ошибка = 1"] {
            assert!(!is_complete(no, Language::Jql), "{no}");
        }
        assert!(!is_complete("title was x", Language::Cql));
    }

    #[test]
    fn the_user_is_named_in_a_copied_query() {
        assert_eq!(replace_me("а = currentUser() OR b = CURRENTUSER()", "ada"), "а = ada OR b = ada");
        assert_eq!(replace_me("a = currentUser()", "ada@example.com"), "a = \"ada@example.com\"");
        assert_eq!(replace_me("a = 1", "ada"), "a = 1");
        assert!(names_me("a = CurrentUser()") && !names_me("a = 1"));
    }

    #[test]
    fn unknown_filters_mean_all() {
        assert_eq!([chosen(&SPACES, "x").value, chosen(&ISSUES, "watched_by_me").value], [ALL, "watched_by_me"]);
    }
}
