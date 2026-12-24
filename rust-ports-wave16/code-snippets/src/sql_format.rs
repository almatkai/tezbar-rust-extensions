//! Format SQL: from the clipboard, the selection or a form.
mod layout;
mod tokens;

use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// Any text can be cut into tokens, so a text without one of these words is not taken for SQL.
const STARTS: &[&str] = &[
    "select", "insert", "update", "delete", "create", "alter", "drop", "truncate", "with", "merge", "replace", "values", "grant",
    "revoke", "explain", "declare", "begin", "commit", "rollback", "set", "use", "show", "describe", "call", "exec", "execute", "from",
    "where", "join", "table",
];

async fn format(ctx: &ExtensionContext, payload: &Value, sql: &str) -> Result<String, String> {
    if sql.trim().is_empty() {
        return Err("There is no SQL to format".into());
    }
    if sql.len() > shared::FIELD {
        return Err("This text is too long. The limit is 300 KB.".into());
    }
    let mut words = sql.split(|c: char| !c.is_alphanumeric() && c != '_');
    if !words.any(|word| STARTS.contains(&word.to_ascii_lowercase().as_str())) {
        return Err("This text does not look like SQL".into());
    }
    let set = &payload["preferences"];
    let unit = " ".repeat(match ui::text(set, "tabWidth") {
        "4" => 4,
        "tab" => 8,
        _ => 2,
    });
    let case = ui::text(set, "keywordCase").to_owned();
    let dialect = match ui::text(set, "language") {
        "" => "sql".to_owned(),
        dialect => dialect.to_owned(),
    };
    let sql = sql.replace("\r\n", "\n");
    let work = tokio::task::spawn_blocking(move || layout::format(&sql, &dialect, &unit, &case));
    tokio::select! {
        done = work => done.map_err(|_| "This SQL could not be formatted".to_owned())?,
        _ = ctx.cancelled() => Err("Cancelled".into()),
    }
}

fn auto_paste(payload: &Value) -> bool {
    payload["preferences"]["autoPaste"] == true
}

async fn deliver(ctx: &ExtensionContext, payload: &Value, sql: &str) -> CoreResult {
    if auto_paste(payload) {
        shared::paste(ctx, sql).await?;
        return Ok(sdk::no_view("Formatted and pasted"));
    }
    shared::copy(ctx, sql).await?;
    Ok(sdk::no_view("Formatted SQL copied to the clipboard"))
}

fn form(state: &mut Value, error: Option<&str>, fill: bool) -> Value {
    let mut view = View::default();
    let actions = [shared::fixed(&mut view, "format", "Format and Copy"), shared::fixed(&mut view, "view", "View Result")];
    let mut props = json!({"id": "input", "title": "SQL", "placeholder": "Paste your SQL here"});
    if let Some(error) = error {
        props["error"] = json!(error);
    }
    if fill {
        props["value"] = state["values"]["input"].clone();
    }
    let field = ui::node("Form.TextArea", props, vec![]);
    let root = ui::node("Form", json!({"navigationTitle": "Format SQL", "actionIds": actions}), vec![field]);
    shared::finish(view, state, "Format SQL", root)
}

fn result(state: &mut Value, payload: &Value, sql: &str, back: bool) -> Value {
    let mut view = View::default();
    let mut actions = vec![view.action("Copy", "copy", sql), view.action("Paste to App", "paste", sql)];
    if auto_paste(payload) {
        actions.reverse();
    }
    let shown = shared::head(sql, 100_000);
    let mut markdown = shared::fence(shown, "sql");
    if shown.len() < sql.len() {
        markdown.push_str("\n\n*Only the beginning is shown. The actions use all of it.*");
    }
    let mut props = json!({"markdown": markdown, "navigationTitle": "Formatted SQL"});
    if back {
        let id = view.action("Go Back", "back", Value::Null);
        props["backActionId"] = json!(id);
        actions.push(id);
    }
    props["actionIds"] = json!(actions);
    shared::finish(view, state, "Formatted SQL", ui::node("Detail", props, vec![]))
}

async fn preview(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Value {
    let selected = shared::selection(ctx).await;
    shared::show_window(ctx).await;
    let error = match format(ctx, payload, &selected).await {
        Ok(sql) => return result(state, payload, &sql, false),
        Err(_) if selected.trim().is_empty() => "Select some SQL in another app, then try again.".to_owned(),
        Err(error) => error,
    };
    let mut view = View::default();
    let again = view.action("Read the Selection Again", "again", Value::Null);
    let markdown = format!("# Nothing to Show\n\n{}", ui::escape_markdown(&error));
    let props = json!({"markdown": markdown, "navigationTitle": "Formatted SQL", "actionIds": [again]});
    shared::finish(view, state, "Formatted SQL", ui::node("Detail", props, vec![]))
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    shared::keep_values(state, &payload["formValues"], &["input"]);
    let input = ui::text(&state["values"], "input").to_owned();
    let text = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "format" | "view" => {
            let sql = match format(ctx, payload, &input).await {
                Ok(sql) => sql,
                Err(error) => return Ok(form(state, Some(&error), false)),
            };
            if verb == "view" {
                return Ok(result(state, payload, &sql, true));
            }
            shared::copy(ctx, &sql).await?;
            Ok(shared::with_notice(form(state, None, false), "Formatted SQL copied to the clipboard", true))
        }
        "copy" => ui::copy_text(ctx, text, "Copied to the clipboard").await,
        "paste" => shared::paste(ctx, text).await,
        "back" => Ok(form(state, None, true)),
        "again" => Ok(preview(ctx, payload, state).await),
        _ => Ok(sdk::unchanged()),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match (op, command) {
        ("extension:run-command", "formatClipboard") => {
            let sql = format(ctx, payload, &shared::clipboard(ctx).await?).await?;
            deliver(ctx, payload, &sql).await
        }
        ("extension:run-command", "formatSelection") => {
            let selected = shared::selection(ctx).await;
            if selected.trim().is_empty() {
                return Err("Select some SQL in another app first".into());
            }
            let sql = format(ctx, payload, &selected).await?;
            deliver(ctx, payload, &sql).await
        }
        ("extension:run-command", "formatSelectionAndPreview") => Ok(preview(ctx, payload, state).await),
        ("extension:run-command", _) => {
            *state = json!({"values": {"input": ""}});
            Ok(form(state, None, true))
        }
        ("extension:invoke-action", _) => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::layout::format;

    fn sql(text: &str, dialect: &str) -> String {
        format(text, dialect, "  ", "preserve").unwrap_or_else(|error| panic!("{error}: {text}"))
    }

    /// `lines` holds the expected lines with `|` between them.
    fn check(dialect: &str, text: &str, lines: &str) {
        let done = sql(text, dialect);
        assert_eq!(done, lines.replace(" | ", "\n"), "{text}");
        assert_eq!(sql(&done, dialect), done, "a second time: {text}");
    }

    #[test]
    fn clauses_stand_on_their_own_lines() {
        let text = "select a, b.c as d, count(*), sum(x+1) total from t left join u on t.id = u.id and u.x > 3 inner join v using (id) where a=1 and (b = 2 or c in (1,2,3)) group by a, b having count(*) > 1 order by a desc limit 5,10";
        let expected = "SELECT\n    a,\n    b.c AS d,\n    count(*),\n    sum(x + 1) total\nFROM\n    t\n    LEFT JOIN u ON t.id = u.id\n    AND u.x > 3\n    INNER JOIN v USING (id)\nWHERE\n    a = 1\n    AND (\n        b = 2\n        OR c IN (1, 2, 3)\n    )\nGROUP BY\n    a,\n    b\nHAVING\n    count(*) > 1\nORDER BY\n    a DESC\nLIMIT\n    5, 10";
        assert_eq!(format(text, "sql", "    ", "upper").unwrap(), expected);
        assert_eq!(format(&text.to_uppercase(), "sql", "    ", "lower").unwrap().lines().next(), Some("select"));
    }

    #[test]
    fn queries_nest() {
        check(
            "sql",
            "with x as (select id from t where a between 1 and 5 and b = 2), y as (select 2) select * from x union all select (select max(x) from t2) from y",
            "with |   x as ( |     select |       id |     from |       t |     where |       a between 1 and 5 |       and b = 2 |   ), |   y as ( |     select |       2 |   ) | select |   * | from |   x | union all | select |   ( |     select |       max(x) |     from |       t2 |   ) | from |   y",
        );
        check(
            "sql",
            "select case when a=1 and b=2 then 'one' else case a when 1 then 2 end end as word from t",
            "select |   case |     when a = 1 and b = 2 then 'one' |     else case |       a |     end |   end as word | from |   t".replace(" |     else case |       a |     end", " |     else case a |       when 1 then 2 |     end").as_str(),
        );
    }

    #[test]
    fn statements_that_change_data() {
        check("sql", "insert into users(id, name) values (1, 'a;b'), (2, 'it''s')", "insert into |   users (id, name) | values |   (1, 'a;b'), |   (2, 'it''s')".replace("users (", "users(").as_str());
        check("sql", "update users set a = 1, b = 'x' where id = 3; delete from users where id = 4;", "update users | set |   a = 1, |   b = 'x' | where |   id = 3; |  | delete from users | where |   id = 4;".replace(" |  | ", " | \n").replace("; | \n", ";\n\n").as_str());
        check("postgresql", "insert into t (a) values (1) on conflict (a) do update set a = excluded.a returning *", "insert into |   t (a) | values |   (1) | on conflict (a) do update | set |   a = excluded.a | returning |   *");
        check("mysql", "insert into t (a) values (1) on duplicate key update a = values(a), b = 3", "insert into |   t (a) | values |   (1) | on duplicate key update |   a = values(a), |   b = 3");
        check("sql", "merge into t using s on t.id = s.id when matched then update set a = 1 when not matched then insert (a) values (1)", "merge into t | using s on t.id = s.id | when matched then update | set |   a = 1 | when not matched then insert (a) | values |   (1)");
    }

    #[test]
    fn statements_that_change_tables() {
        check("sql", "create table if not exists people(id int primary key, at timestamp default now() on update set null)", "create table if not exists people ( |   id int primary key, |   at timestamp default now() on update set null | )");
        check("sql", "alter table t add column a int, drop column b, alter column c drop not null", "alter table t | add column a int, | drop column b, | alter column c drop not null");
        check("sql", "create view v as select 1", "create view v as | select |   1");
        check("sql", "grant select, update on t to bob", "grant select, update on t to bob");
        check("sql", "drop table if exists t", "drop table if exists t");
    }

    #[test]
    fn brackets_break_only_when_long() {
        check("sql", "select row_number() over (partition by a order by b desc) from t", "select |   row_number() over (partition by a order by b desc) | from |   t");
        check(
            "sql",
            "select sum(a) over (partition by first_column, second_column order by third_column rows between 1 preceding and current row)",
            "select |   sum(a) over ( |     partition by |       first_column, |       second_column |     order by |       third_column |     rows between 1 preceding and current row |   )",
        );
        check("sql", "select extract(year from d), trim(both 'x' from y) from t for update", "select |   extract(year from d), |   trim(both 'x' from y) | from |   t | for update");
        check("sql", "select f(argument_number_one, argument_number_two, argument_number_three)", "select |   f( |     argument_number_one, |     argument_number_two, |     argument_number_three |   )");
    }

    #[test]
    fn comments_stay_where_they_are() {
        check("sql", "-- top\nselect a, -- first\nb /* in */ , c -- last\n, d\n-- own\nfrom t -- end", "-- top | select |   a, -- first |   b /* in */, |   c -- last |   , |   d |   -- own | from |   t -- end");
        check("mysql", "select 5--3, `a b` from t # note\nwhere a <=> b", "select |   5 - -3, |   `a b` | from |   t # note | where |   a <=> b");
        check("sql", "select 1; -- one\nselect 2", "select |   1; -- one |  | select |   2".replace(" |  | ", " | \n").replace("one | \n", "one\n\n").as_str());
        check("postgresql", "select 1 /* a /* b */ c */ + 2", "select |   1 /* a /* b */ c */ + 2");
    }

    #[test]
    fn dialects_have_their_own_signs() {
        check("postgresql", "select data->>'name', tags::text[], $1, $q$ body ; $q$, arr[1], E'it\\'s', x @> '{}', -a, a - -1, U&\"d\\0061\"", "select |   data ->> 'name', |   tags::text[], |   $1, |   $q$ body ; $q$, |   arr[1], |   E'it\\'s', |   x @> '{}', |   -a, |   a - -1, |   U&\"d\\0061\"");
        check("transactsql", "select top 10 [My Col], @x, #tmp.a from [dbo].[T] t with (nolock) cross apply f(t.id)", "select |   top 10 [My Col], |   @x, |   #tmp.a | from |   [dbo].[T] t with (nolock) |   cross apply f(t.id)");
        check("bigquery", "select * except (a), array<struct<a int64, b string>>[1,2] from `p.d.t`, my-project.d.t qualify a = 1", "select |   * except (a), |   array<struct<a int64, b string>>[1, 2] | from |   `p.d.t`, |   my-project.d.t | qualify |   a = 1");
        check("plsql", "select q'[it's]', a.id(+) from t where a = :name and b := 1", "select |   q'[it's]', |   a.id(+) | from |   t | where |   a = :name |   and b := 1");
        check("snowflake", "select src:items[0].name::string from t // note", "select |   src:items[0].name::string | from |   t // note");
        check("sql", "select tbl_{{ x }}, %s, %(name)s, ${v}, ? from {{ ref('t') }}", "select |   tbl_{{ x }}, |   %s, |   %(name)s, |   ${v}, |   ? | from |   {{ ref('t') }}");
        check("sql", "select 1.5e-3, .5, a<~>b, a*-1, 'Привет 👋', имя", "select |   1.5e-3, |   .5, |   a <~> b, |   a * -1, |   'Привет 👋', |   имя");
    }

    #[test]
    fn broken_sql_is_an_error_and_never_a_crash() {
        for (text, reason) in [
            ("select 'open", "The text that starts on line 1"),
            ("select 1\n/* open", "The comment that starts on line 2"),
            ("select (1", "is not closed"),
            ("select 1)", "has no beginning"),
            ("select (1]", "has no beginning"),
        ] {
            let error = format(text, "sql", "  ", "preserve").unwrap_err();
            assert!(error.contains(reason), "{text}: {error}");
        }
        assert!(format(&format!("select {}1{}", "(".repeat(5000), ")".repeat(5000)), "sql", " ", "").unwrap_err().contains("too many"));
        assert!(format(&"case ".repeat(5000), "sql", " ", "").is_err());
        let odd = ["", ";", ";;", ",", ".", "case", "end", "select", "from from", "select case a from t", "and or between and", "a.select.b", "with", "union all", "'", "$", "@", "?|", "((select 1) union (select 2))", "limit , offset ;", "💥 -- x", "{{", "[a", "1..2", "<<<", "/*/", "set set", "end end case"];
        for dialect in ["sql", "postgresql", "mysql", "transactsql", "bigquery", "plsql", "sqlite", "snowflake", "clickhouse"] {
            for one in odd {
                for other in odd {
                    let text = format!("{one} {other}");
                    if let Ok(done) = format(&text, dialect, "  ", "upper") {
                        let squeeze = |text: &str| text.split_whitespace().collect::<String>().to_uppercase();
                        assert_eq!(squeeze(&done), squeeze(&text), "{dialect}: {text}");
                    }
                }
            }
        }
        let long = format!("select {} from t", vec!["(a + 1) * 2"; 20_000].join(", "));
        assert_eq!(sql(&long, "sql").lines().count(), 20_003);
    }
}
