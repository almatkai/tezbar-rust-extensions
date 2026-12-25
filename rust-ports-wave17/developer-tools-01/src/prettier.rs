//! Formats code on the clipboard the way Prettier does. JavaScript and TypeScript go through the
//! formatter of Biome, CSS through malva, HTML and Vue through markup_fmt, JSON through `json.rs`.
mod json;

use crate::kit;
use biome_formatter::{AttributePosition, IndentStyle, IndentWidth, LineWidth, QuoteStyle};
use biome_js_formatter::context::{ArrowParentheses, JsFormatOptions, QuoteProperties, Semicolons, TrailingComma};
use biome_js_parser::JsParserOptions;
use biome_js_syntax::{JsFileSource, ModuleKind};
use json::Dialect;
use serde_json::{json, Map, Value};
use std::{borrow::Cow, path::{Path, PathBuf}};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, text};

const LARGEST: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Commas {
    None,
    Es5,
    All,
}

/// The settings of Prettier that change something here, with the defaults of version 2.
#[derive(Clone, PartialEq, Debug)]
struct Style {
    width: u16,
    indent: u8,
    tabs: bool,
    semicolons: bool,
    single: bool,
    jsx_single: bool,
    keep_quoted_keys: bool,
    commas: Commas,
    bracket_spacing: bool,
    bracket_same_line: bool,
    arrow_parens: bool,
    one_attribute_per_line: bool,
    indent_vue: bool,
    whitespace: String,
    crlf: bool,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            width: 80,
            indent: 2,
            tabs: false,
            semicolons: true,
            single: false,
            jsx_single: false,
            keep_quoted_keys: false,
            commas: Commas::Es5,
            bracket_spacing: true,
            bracket_same_line: false,
            arrow_parens: true,
            one_attribute_per_line: false,
            indent_vue: false,
            whitespace: "css".into(),
            crlf: false,
        }
    }
}

impl Style {
    fn from(config: &Value) -> Self {
        let plain = Self::default();
        let flag = |name: &str, default: bool| config[name].as_bool().unwrap_or(default);
        let number = |name: &str, default: u16, most: u64| {
            config[name].as_u64().filter(|n| (1..=most).contains(n)).map_or(default, |n| n as u16)
        };
        Self {
            width: number("printWidth", plain.width, 320),
            indent: number("tabWidth", plain.indent.into(), 24) as u8,
            tabs: flag("useTabs", false),
            semicolons: flag("semi", true),
            single: flag("singleQuote", false),
            jsx_single: flag("jsxSingleQuote", false),
            keep_quoted_keys: text(config, "quoteProps") == "preserve",
            commas: match text(config, "trailingComma") {
                "none" => Commas::None,
                "all" => Commas::All,
                _ => Commas::Es5,
            },
            bracket_spacing: flag("bracketSpacing", true),
            bracket_same_line: flag("bracketSameLine", flag("jsxBracketSameLine", false)),
            arrow_parens: text(config, "arrowParens") != "avoid",
            one_attribute_per_line: flag("singleAttributePerLine", false),
            indent_vue: flag("vueIndentScriptAndStyle", false),
            whitespace: text(config, "htmlWhitespaceSensitivity").into(),
            crlf: text(config, "endOfLine") == "crlf",
        }
    }
}

// ---------------------------------------------------------------- Command

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let (name, setting, usual) = match command {
        "formatJavaScript" => ("JavaScript", "jsParser", "babel"),
        "formatTypeScript" => ("TypeScript", "tsParser", "babel-ts"),
        "formatJSON" => ("JSON", "jsonParser", "json"),
        "formatCSS" => ("CSS", "cssParser", "css"),
        "formatHTML" => ("HTML", "htmlParser", "html"),
        _ => return Err("Unknown command".into()),
    };
    let on = |name: &str, default: bool| payload["preferences"][name].as_bool().unwrap_or(default);
    let (copy, paste, fence) = (on("copyImmediately", true), on("pasteImmediately", true), on("formatAsMarkdownCodeBlock", false));
    if !copy && !paste {
        return Err("Copying and pasting are both turned off. Turn one of them on in the extension settings.".into());
    }
    let parser = Some(kit::pref(payload, setting)).filter(|p| !p.is_empty()).unwrap_or_else(|| usual.into());
    let code = kit::clipboard(ctx).await;
    if code.trim().is_empty() {
        return Ok(sdk::no_view("The clipboard is empty"));
    }
    if code.len() > LARGEST {
        return Err("The text on the clipboard is too long to format (more than 2 MB)".into());
    }
    let home = home();
    let picked = parser.clone();
    let formatted = compute(move || -> Result<Option<String>, String> {
        let style = home.map_or(Ok(Style::default()), |home| config(&home))?;
        Ok(format(&code, &picked, &style))
    })
    .await??;
    let Some(mut formatted) = formatted else {
        return Err(format!("This is not {name} that the parser \"{parser}\" can read. The clipboard was not changed."));
    };
    if fence {
        formatted = format!("```{}\n{formatted}```\n", fence_name(&parser));
    }
    if copy {
        ui::checked(sdk::copy(ctx, &formatted).await?, "Tezbar could not write to the clipboard")?;
    }
    if paste {
        let reply = ctx.host("host.clipboard.pasteText", json!({"text": formatted})).await?;
        ui::checked(reply, "Tezbar could not paste the code")?;
    }
    Ok(sdk::no_view(&format!("{name} formatted and {}", if paste { "pasted" } else { "copied" })))
}

/// Runs work that nests deeply away from the protocol loop, on a large stack.
async fn compute<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    const FAILED: &str = "The code could not be formatted";
    let (done, result) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(move || drop(done.send(work())))
        .map_err(|_| FAILED)?;
    result.await.map_err(|_| FAILED.into())
}

fn fence_name(parser: &str) -> &'static str {
    match parser {
        "babel-ts" | "typescript" => "ts",
        "css" | "scss" | "less" => "css",
        "json" | "json5" | "json-stringify" => "json",
        "html" => "html",
        _ => "jsx",
    }
}

// ---------------------------------------------------------------- Settings in the home folder

fn home() -> Option<PathBuf> {
    #[cfg(feature = "fixture-network")]
    if std::env::var_os("TEZBAR_PORT_FIXTURE_ORIGIN").is_some() {
        // Tests never read the real home folder.
        return std::env::var_os("TEZBAR_W17_HOME").map(PathBuf::from);
    }
    dirs::home_dir()
}

/// The Prettier settings in the home folder, as the original looked for them.
fn config(home: &Path) -> Result<Style, String> {
    let read = |name: &str| std::fs::read_to_string(home.join(name)).ok();
    if let Some(found) = read("package.json").and_then(|raw| serde_json::from_str::<Value>(&raw).ok()) {
        if found["prettier"].is_object() {
            return Ok(Style::from(&found["prettier"]));
        }
    }
    for name in [".prettierrc", ".prettierrc.json", ".prettierrc.yaml", ".prettierrc.yml", ".prettierrc.json5", ".prettierrc.toml"] {
        let Some(raw) = read(name) else { continue };
        return settings(&raw).map(|found| Style::from(&found)).ok_or_else(|| {
            format!("The Prettier settings in {name} in your home folder could not be read. Correct the file and try again.")
        });
    }
    Ok(Style::default())
}

/// JSON with or without comments, or flat `name: value` and `name = value` lines.
fn settings(raw: &str) -> Option<Value> {
    if raw.trim_start_matches('\u{feff}').trim_start().starts_with(['{', '/']) {
        let plain = json::format(raw, Dialect::Stringify, &Style::default())
            .or_else(|| json::format(&without_comments(raw), Dialect::Stringify, &Style::default()))?;
        return serde_json::from_str(&plain).ok();
    }
    let mut found = Map::new();
    for line in raw.lines() {
        let line = line.trim_start_matches('\u{feff}');
        // Nested lines belong to `overrides`, which are for file names, and the clipboard has none.
        if line.trim().is_empty() || line.starts_with([' ', '\t', '#', '-', '[']) {
            continue;
        }
        let (name, value) = line.split_once([':', '='])?;
        let value = value.split(" #").next().unwrap_or_default().trim();
        let bare = value.trim_matches(['"', '\'']);
        let value = if bare.len() < value.len() { json!(bare) } else { serde_json::from_str(value).unwrap_or(json!(bare)) };
        found.insert(name.trim().trim_matches(['"', '\'']).into(), value);
    }
    Some(Value::Object(found))
}

fn without_comments(raw: &str) -> String {
    raw.lines().filter(|line| !line.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n")
}

// ---------------------------------------------------------------- Formatting

/// `None` when `parser` cannot read the code.
fn format(code: &str, parser: &str, style: &Style) -> Option<String> {
    let code = code.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let formatted = match parser {
        "json" => json::format(&code, Dialect::Json, style),
        "json5" => json::format(&code, Dialect::Json5, style),
        "json-stringify" => json::format(&code, Dialect::Stringify, style),
        "css" => css(&code, malva::Syntax::Css, style, style.width.into()),
        "scss" => css(&code, malva::Syntax::Scss, style, style.width.into()),
        "less" => css(&code, malva::Syntax::Less, style, style.width.into()),
        "html" | "lwc" => html(&code, markup_fmt::Language::Html, style),
        "vue" => html(&open_template(&code), markup_fmt::Language::Vue, style),
        "angular" => html(&code, markup_fmt::Language::Angular, style),
        "babel-ts" | "typescript" => script(&code, &[JsFileSource::tsx(), JsFileSource::ts()], style, style.width),
        // Flow is close enough to TypeScript to read its annotations.
        "flow" | "babel-flow" => script(&code, &[JsFileSource::jsx(), JsFileSource::tsx(), JsFileSource::ts()], style, style.width),
        _ => script(&code, &[JsFileSource::jsx(), JsFileSource::jsx().with_module_kind(ModuleKind::Script), JsFileSource::tsx()], style, style.width),
    }?;
    Some(if style.crlf { formatted.replace('\n', "\r\n") } else { formatted })
}

/// Formats with the first of `sources` that can read the code.
fn script(code: &str, sources: &[JsFileSource], style: &Style, width: u16) -> Option<String> {
    let quotes = |single| if single { QuoteStyle::Single } else { QuoteStyle::Double };
    sources.iter().find_map(|source| {
        let parsed = biome_js_parser::parse(code, *source, JsParserOptions::default().with_parse_class_parameter_decorators());
        if parsed.has_errors() {
            return None;
        }
        let options = JsFormatOptions::new(*source)
            .with_line_width(LineWidth::try_from(width.max(1)).unwrap_or_default())
            .with_indent_style(if style.tabs { IndentStyle::Tab } else { IndentStyle::Space })
            .with_indent_width(IndentWidth::from(style.indent))
            .with_quote_style(quotes(style.single))
            .with_jsx_quote_style(quotes(style.jsx_single))
            .with_quote_properties(if style.keep_quoted_keys { QuoteProperties::Preserve } else { QuoteProperties::AsNeeded })
            .with_semicolons(if style.semicolons { Semicolons::Always } else { Semicolons::AsNeeded })
            .with_arrow_parentheses(if style.arrow_parens { ArrowParentheses::Always } else { ArrowParentheses::AsNeeded })
            .with_trailing_comma(match style.commas {
                Commas::None => TrailingComma::None,
                Commas::Es5 => TrailingComma::Es5,
                Commas::All => TrailingComma::All,
            })
            .with_bracket_spacing(style.bracket_spacing.into())
            .with_bracket_same_line(style.bracket_same_line.into())
            .with_attribute_position(if style.one_attribute_per_line { AttributePosition::Multiline } else { AttributePosition::Auto });
        let formatted = biome_js_formatter::format_node(options, &parsed.syntax()).ok()?;
        Some(formatted.print().ok()?.into_code())
    })
}

fn css(code: &str, syntax: malva::Syntax, style: &Style, width: usize) -> Option<String> {
    use malva::config::{BlockSelectorLineBreak, FormatOptions, LanguageOptions, LayoutOptions, Quotes};
    let options = FormatOptions {
        layout: LayoutOptions { print_width: width, use_tabs: style.tabs, indent_width: style.indent.into(), ..LayoutOptions::default() },
        language: LanguageOptions {
            quotes: if style.single { Quotes::AlwaysSingle } else { Quotes::AlwaysDouble },
            block_selector_linebreak: BlockSelectorLineBreak::Always,
            ..LanguageOptions::default()
        },
    };
    malva::format_text(code, syntax, &options).ok().map(|css| open_empty_rules(&css))
}

/// Prettier puts the closing brace of an empty rule on its own line.
fn open_empty_rules(css: &str) -> String {
    let mut comment = false;
    let mut result = String::with_capacity(css.len());
    for line in css.split_inclusive('\n') {
        let rule = line.trim_end_matches('\n').strip_suffix(" {}").filter(|rule| !comment && !rule.contains("/*") && !rule.contains("//"));
        comment = match (line.rfind("/*"), line.rfind("*/")) {
            (Some(start), Some(end)) => start > end,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => comment,
        };
        match rule {
            Some(rule) => {
                let indent = &rule[..rule.len() - rule.trim_start().len()];
                result.push_str(&format!("{rule} {{\n{indent}}}"));
                result.push_str(&line[rule.len() + 3..]);
            }
            None => result.push_str(line),
        }
    }
    result
}

/// Prettier puts the content of a Vue template on its own lines, the formatter only when it was
/// there before. Only a template at the start of the file is touched, never code in a script.
fn open_template(code: &str) -> Cow<'_, str> {
    let start = code.len() - code.trim_start().len();
    let rest = &code[start..];
    let end = ["<script", "<style"].iter().filter_map(|tag| rest.find(tag)).min().unwrap_or(rest.len());
    let head = &rest[..end];
    let (Some(open), Some(close)) = (head.find('>'), head.rfind("</template>")) else {
        return code.into();
    };
    // `<template>` or `<template functional>`; one with a value may hold another language.
    if !head.starts_with("<template") || head[..open].contains('=') || head[..open].ends_with('/') || open >= close {
        return code.into();
    }
    let inner = head[open + 1..close].trim();
    if inner.is_empty() {
        return code.into();
    }
    format!("{}{}>\n{inner}\n{}", &code[..start], &head[..open], &rest[close..]).into()
}

fn html(code: &str, language: markup_fmt::Language, style: &Style) -> Option<String> {
    use markup_fmt::config::{DoctypeKeywordCase, FormatOptions, LanguageOptions, LayoutOptions, Quotes, WhitespaceSensitivity};
    let options = FormatOptions {
        layout: LayoutOptions { print_width: style.width.into(), use_tabs: style.tabs, indent_width: style.indent.into(), ..LayoutOptions::default() },
        language: LanguageOptions {
            quotes: if style.single { Quotes::Single } else { Quotes::Double },
            script_indent: true,
            style_indent: true,
            vue_script_indent: Some(style.indent_vue),
            vue_style_indent: Some(style.indent_vue),
            closing_bracket_same_line: style.bracket_same_line,
            max_attrs_per_line: if style.one_attribute_per_line { std::num::NonZeroUsize::new(1) } else { None },
            html_void_self_closing: Some(true),
            whitespace_sensitivity: match style.whitespace.as_str() {
                "strict" => WhitespaceSensitivity::Strict,
                "ignore" => WhitespaceSensitivity::Ignore,
                _ => WhitespaceSensitivity::Css,
            },
            doctype_keyword_case: DoctypeKeywordCase::Upper,
            ..LanguageOptions::default()
        },
    };
    markup_fmt::format_text(code, language, &options, |code, hints| {
        let width = hints.print_width.min(320);
        // Scripts and styles that cannot be read stay as they are, like in Prettier.
        let formatted = match hints.ext {
            "css" => css(code, malva::Syntax::Css, style, width),
            "scss" => css(code, malva::Syntax::Scss, style, width),
            "less" => css(code, malva::Syntax::Less, style, width),
            "json" => json::format(code, Dialect::Json, &Style { width: width as u16, ..style.clone() }),
            "ts" | "mts" | "tsx" => script(code, &[JsFileSource::ts(), JsFileSource::tsx()], style, width as u16),
            "js" | "mjs" | "jsx" => script(code, &[JsFileSource::jsx(), JsFileSource::jsx().with_module_kind(ModuleKind::Script)], style, width as u16),
            _ => None,
        };
        Ok(formatted.map_or(Cow::Borrowed(code), Cow::Owned))
    })
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(code: &str, parser: &str) -> String {
        let (code, parser) = (code.to_owned(), parser.to_owned());
        // The parsers need more stack than a test thread has.
        std::thread::Builder::new().stack_size(64 * 1024 * 1024).spawn(move || format(&code, &parser, &Style::default()).unwrap_or_else(|| "ERROR".into())).unwrap().join().unwrap()
    }

    /// Texts and what Prettier 2.8.8 makes of them, one `[parser, text, result]` per line.
    const CASES: &str = include_str!("../tests/prettier-code.txt");

    /// Where the result is known to differ, with the result here. The README lists them.
    const DIFFERENT: [(&str, &str, &str); 2] = [
        // Flow's `?type` is refused and the clipboard stays as it was.
        ("function f(a:?string)", "function f(a: ?string): number {\n  return 1;\n}\n", "ERROR"),
        ("URL(x.png)", "URL(x.png)", "url(x.png)"),
    ];

    #[test]
    fn output_is_the_same_as_that_of_prettier() {
        let mut wrong = vec![];
        for case in CASES.lines() {
            let case: Vec<String> = serde_json::from_str(case).unwrap();
            let result = plain(&case[1], &case[0]);
            let known = DIFFERENT.iter().find(|(code, ..)| case[1].contains(code));
            if result != known.map_or(case[2].clone(), |(_, theirs, ours)| case[2].replace(theirs, ours)) {
                wrong.push(format!("---- {}\n{}\n---- Prettier\n{}", case[0], result, case[2]));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn code_that_cannot_be_read_is_refused() {
        for (code, parser) in [("let = = 1", "babel"), ("a {", "css"), ("const a: = 1", "typescript"), ("<div", "html"), ("{\"a\"", "json")] {
            assert_eq!(plain(code, parser), "ERROR", "{parser}");
        }
        assert_eq!(plain("let имя='😀'", "babel"), "let имя = \"😀\";\n");
        assert_eq!(plain("a{b:c}\r\nd{e:f}", "css"), "a {\n  b: c;\n}\nd {\n  e: f;\n}\n");
    }

    #[test]
    fn empty_rules_and_templates_are_opened() {
        assert_eq!(open_empty_rules("a {}\n  b {}\n/* c {}\nd {} */\ne { f: g; } // h {}\n"), "a {\n}\n  b {\n  }\n/* c {}\nd {} */\ne { f: g; } // h {}\n");
        assert_eq!(open_template("<template><p>a</p></template>\n<script>x</script>"), "<template>\n<p>a</p>\n</template>\n<script>x</script>");
        for same in ["<script>\nlet a = '<template>a</template>'\n</script>", "<template lang=\"pug\">p a</template>", "<template></template>", "<template", ""] {
            assert_eq!(open_template(same), same);
        }
        assert_eq!(plain("<template>\n  <p>a</p>\n</template>\n", "vue"), "<template>\n  <p>a</p>\n</template>\n");
        assert_eq!(plain(".a{.b{}}", "scss"), ".a {\n  .b {\n  }\n}\n");
    }

    #[test]
    fn settings_come_from_the_home_folder() {
        let home = tempfile::tempdir().unwrap();
        let put = |name: &str, raw: &str| std::fs::write(home.path().join(name), raw).unwrap();
        assert_eq!(config(home.path()), Ok(Style::default()));
        put(".prettierrc.toml", "tabWidth = 3\n");
        assert_eq!(config(home.path()).unwrap().indent, 3);
        put(".prettierrc", "# mine\nsemi: false\nsingleQuote: true # yes\ntrailingComma: \"all\"\noverrides:\n  - files: \"*.md\"\n    options:\n      semi: true\n");
        let style = config(home.path()).unwrap();
        assert_eq!((style.semicolons, style.single, style.commas, style.indent), (false, true, Commas::All, 2));
        put(".prettierrc", "{\n  // mine\n  \"printWidth\": 100, \"useTabs\": true, \"tabWidth\": 900,\n}");
        let style = config(home.path()).unwrap();
        assert_eq!((style.width, style.tabs, style.indent), (100, true, 2));
        put(".prettierrc", "{ broken");
        assert!(config(home.path()).unwrap_err().contains(".prettierrc in your home folder"));
        put("package.json", "{\"prettier\": {\"tabWidth\": 4}}");
        assert_eq!(config(home.path()).unwrap().indent, 4);
    }

    #[test]
    fn a_style_reaches_every_formatter() {
        let style = Style::from(&json!({"singleQuote": true, "semi": false, "tabWidth": 4, "endOfLine": "crlf"}));
        assert_eq!(format("a=\"x\"", "babel", &style).unwrap(), "a = 'x'\r\n");
        assert_eq!(format("a{content:\"x\"}", "css", &style).unwrap(), "a {\r\n    content: 'x';\r\n}\r\n");
        assert_eq!(format("{\"a\":\n[1]}", "json", &style).unwrap(), "{ \"a\": [1] }\r\n");
    }
}