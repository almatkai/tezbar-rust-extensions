//! Works out the types behind a JSON document and writes them down in another language.
use super::literal::{self, Node};
use std::collections::HashSet;

pub enum Language {
    Swift { class: bool },
    ObjectiveC { prefix: String },
    TypeScript,
}

/// Everything that was seen in one place of the document.
#[derive(Debug, Clone, Default, PartialEq)]
struct Shape {
    null: bool,
    boolean: bool,
    integer: bool,
    double: bool,
    text: bool,
    list: Option<Box<Shape>>,
    map: Option<Vec<Field>>,
}

#[derive(Debug, Clone, PartialEq)]
struct Field {
    key: String,
    shape: Shape,
    /// Missing in some of the objects.
    optional: bool,
}

impl Shape {
    fn of(node: &Node) -> Self {
        let mut shape = Self::default();
        match node {
            Node::Plain(word) => match word.as_str() {
                "null" => shape.null = true,
                "true" | "false" => shape.boolean = true,
                number if number.contains(['.', 'e', 'E']) => shape.double = true,
                _ => shape.integer = true,
            },
            Node::Text(_) => shape.text = true,
            Node::List(entries) => shape.list = Some(Box::new(entries.iter().map(Self::of).fold(Self::default(), Self::merge))),
            Node::Map(entries) => {
                let mut fields: Vec<Field> = vec![];
                for (key, node) in entries {
                    let key = literal::value(key);
                    let shape = Self::of(node);
                    // The last one of two equal keys counts, as in every JSON reader.
                    match fields.iter_mut().find(|field| field.key == key) {
                        Some(field) => field.shape = shape,
                        None => fields.push(Field { key, shape, optional: false }),
                    }
                }
                shape.map = Some(fields);
            }
        }
        shape
    }

    fn merge(self, other: Self) -> Self {
        let list = match (self.list, other.list) {
            (Some(a), Some(b)) => Some(Box::new(a.merge(*b))),
            (a, b) => a.or(b),
        };
        let map = match (self.map, other.map) {
            (Some(a), Some(b)) => Some(join(a, b)),
            (a, b) => a.or(b),
        };
        let double = self.double || other.double;
        Self {
            null: self.null || other.null,
            boolean: self.boolean || other.boolean,
            integer: (self.integer || other.integer) && !double,
            double,
            text: self.text || other.text,
            list,
            map,
        }
    }

    /// How many kinds of values there are, without null.
    fn kinds(&self) -> usize {
        [self.boolean, self.integer, self.double, self.text, self.list.is_some(), self.map.is_some()].into_iter().filter(|seen| *seen).count()
    }
}

/// The fields of two objects that stand for the same type.
fn join(mut a: Vec<Field>, b: Vec<Field>) -> Vec<Field> {
    for field in &mut a {
        field.optional |= !b.iter().any(|other| other.key == field.key);
    }
    for mut other in b {
        match a.iter_mut().find(|field| field.key == other.key) {
            Some(field) => {
                field.shape = std::mem::take(&mut field.shape).merge(other.shape);
                field.optional |= other.optional;
            }
            None => {
                other.optional = true;
                a.push(other);
            }
        }
    }
    a
}

const ACRONYMS: [&str; 14] = ["id", "url", "uri", "api", "html", "http", "https", "json", "xml", "uuid", "ip", "ui", "css", "sql"];

/// The words of a key: `first_name`, `firstName` and `FIRST-NAME` have the same two.
fn words(key: &str) -> Vec<String> {
    let (mut words, mut word) = (vec![], String::new());
    let chars: Vec<char> = key.chars().collect();
    for (at, c) in chars.iter().enumerate() {
        let (before, after) = (at.checked_sub(1).and_then(|at| chars.get(at)), chars.get(at + 1));
        let starts = c.is_uppercase() && (before.is_some_and(|c| !c.is_uppercase()) || after.is_some_and(|c| c.is_lowercase()));
        if (starts || !c.is_alphanumeric()) && !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
        if c.is_alphanumeric() {
            word.extend(c.to_lowercase());
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

fn capital(word: &str) -> String {
    if ACRONYMS.contains(&word) {
        return word.to_uppercase();
    }
    word.chars().take(1).flat_map(char::to_uppercase).chain(word.chars().skip(1)).collect()
}

fn no_digit_first(name: String) -> String {
    if name.starts_with(|c: char| c.is_numeric()) { format!("_{name}") } else { name }
}

fn type_name(key: &str) -> String {
    let name: String = words(key).iter().map(|word| capital(word)).collect();
    if name.is_empty() { "Empty".into() } else { no_digit_first(name) }
}

fn field_name(key: &str) -> String {
    let words = words(key);
    let name: String = words.iter().take(1).cloned().chain(words.iter().skip(1).map(|word| capital(word))).collect();
    if name.is_empty() { "empty".into() } else { no_digit_first(name) }
}

/// One of many: `Categories` holds each `Category`.
fn singular(name: &str) -> String {
    for (end, instead) in [("ies", "y"), ("sses", "ss"), ("shes", "sh"), ("ches", "ch"), ("xes", "x")] {
        if let Some(start) = name.strip_suffix(end).filter(|start| start.chars().count() > 1) {
            return format!("{start}{instead}");
        }
    }
    let one = name.strip_suffix('s').filter(|start| start.chars().count() > 1 && !start.ends_with(['s', 'u', 'i']));
    one.map_or_else(|| format!("{name}Element"), str::to_owned)
}

/// Types that every program has already.
const TAKEN: [&str; 22] = [
    "Any", "Array", "Bool", "Boolean", "Data", "Date", "Dictionary", "Double", "Error", "Float", "Function", "Int", "Map", "Number", "Object", "Promise", "Protocol", "Set", "String", "Symbol", "Type", "URL",
];
const SWIFT_WORDS: [&str; 46] = [
    "as", "associatedtype", "break", "case", "catch", "class", "continue", "default", "defer", "deinit", "do", "else", "enum", "extension", "false", "for", "func", "guard", "if", "import", "in", "init", "inout", "is", "let", "nil",
    "operator", "private", "protocol", "public", "repeat", "rethrows", "return", "self", "static", "struct", "subscript", "super", "switch", "throw", "throws", "true", "try", "typealias", "var", "while",
];
const C_WORDS: [&str; 48] = [
    "alloc", "auto", "autorelease", "bool", "break", "case", "char", "class", "const", "continue", "copy", "dealloc", "debugDescription", "default", "description", "do", "double", "else", "enum", "extern", "float", "for", "goto", "hash", "if",
    "init", "int", "long", "new", "null", "register", "release", "retain", "return", "self", "short", "signed", "sizeof", "static", "struct", "superclass", "switch", "typedef", "union", "unsigned", "void", "volatile", "while",
];

struct Writer<'a> {
    language: &'a Language,
    names: HashSet<String>,
    /// Types that already have a name; the same fields give the same type.
    known: Vec<(Vec<Field>, String)>,
    declared: Vec<String>,
}

impl Writer<'_> {
    /// A name that no other type has.
    fn claim(&mut self, wanted: &str, parent: &str) -> String {
        let prefix = if let Language::ObjectiveC { prefix } = self.language { prefix.as_str() } else { "" };
        let wanted = if prefix.is_empty() && TAKEN.contains(&wanted) { format!("{wanted}Class") } else { format!("{prefix}{wanted}") };
        let longer = format!("{parent}{}", wanted.strip_prefix(prefix).unwrap_or(&wanted));
        let numbered = (2..).map(|number| format!("{longer}{number}"));
        let name = [wanted, longer.clone()].into_iter().chain(numbered).find(|name| !self.names.contains(name)).unwrap_or(longer);
        self.names.insert(name.clone());
        name
    }

    /// The type of a place in the document, without "or null". `boxed` places of Objective-C hold
    /// objects only.
    fn name(&mut self, shape: &Shape, wanted: &str, parent: &str, boxed: bool) -> String {
        if shape.kinds() > 1 {
            return self.union(shape, wanted, parent);
        }
        let pick = |swift: &str, objective: &str, script: &str| match self.language {
            Language::Swift { .. } => swift.to_owned(),
            Language::ObjectiveC { .. } => objective.to_owned(),
            Language::TypeScript => script.to_owned(),
        };
        if shape.boolean {
            return pick("Bool", if boxed { "NSNumber *" } else { "BOOL" }, "boolean");
        }
        if shape.integer {
            return pick("Int", if boxed { "NSNumber *" } else { "NSInteger" }, "number");
        }
        if shape.double {
            return pick("Double", if boxed { "NSNumber *" } else { "double" }, "number");
        }
        if shape.text {
            return pick("String", "NSString *", "string");
        }
        if let Some(entry) = &shape.list {
            let inner = self.name(entry, &singular(wanted), parent, true);
            return match self.language {
                Language::Swift { .. } => format!("[{inner}{}]", if entry.null && inner != "Any" { "?" } else { "" }),
                Language::ObjectiveC { .. } if inner == "id" => "NSArray *".into(),
                Language::ObjectiveC { .. } => format!("NSArray<{inner}> *"),
                Language::TypeScript if entry.null && inner != "null" && inner != "any" => format!("({inner} | null)[]"),
                Language::TypeScript => format!("{inner}[]"),
            };
        }
        if let Some(fields) = &shape.map {
            let known = self.known.iter().find(|(known, _)| known == fields && !fields.is_empty()).map(|(_, name)| name.clone());
            let name = known.unwrap_or_else(|| self.declare(fields, wanted, parent));
            return if matches!(self.language, Language::ObjectiveC { .. }) { format!("{name} *") } else { name };
        }
        pick("Any", "id", if shape.null { "null" } else { "any" })
    }

    /// A place that holds values of several kinds.
    fn union(&mut self, shape: &Shape, wanted: &str, parent: &str) -> String {
        if matches!(self.language, Language::ObjectiveC { .. }) {
            return "id".into();
        }
        let name = self.claim(wanted, parent);
        let slot = self.declared.len();
        self.declared.push(String::new());
        let only = |change: fn(&mut Shape, &Shape)| {
            let mut part = Shape::default();
            change(&mut part, shape);
            part
        };
        let parts = [
            ("bool", only(|part, all| part.boolean = all.boolean)),
            ("integer", only(|part, all| part.integer = all.integer)),
            ("double", only(|part, all| part.double = all.double)),
            ("string", only(|part, all| part.text = all.text)),
            ("array", only(|part, all| part.list.clone_from(&all.list))),
            ("object", only(|part, all| part.map.clone_from(&all.map))),
        ];
        let inner = format!("{wanted}Class");
        let kinds: Vec<(&str, String)> = parts.iter().filter(|(_, part)| part.kinds() == 1).map(|(case, part)| (*case, self.name(part, if *case == "object" { &inner } else { wanted }, parent, true))).collect();
        self.declared[slot] = if matches!(self.language, Language::TypeScript) {
            format!("export type {name} = {};", kinds.into_iter().map(|(_, kind)| kind).collect::<Vec<_>>().join(" | "))
        } else {
            format!("enum {name} {{\n{}}}", kinds.into_iter().map(|(case, kind)| format!("    case {case}({kind})\n")).collect::<String>())
        };
        name
    }

    /// Writes one type down and answers with its name.
    fn declare(&mut self, fields: &[Field], wanted: &str, parent: &str) -> String {
        let name = self.claim(wanted, parent);
        self.known.push((fields.to_vec(), name.clone()));
        // The type itself stands before the types it uses.
        let slot = self.declared.len();
        self.declared.push(String::new());
        let (mut used, mut lines) = (HashSet::new(), vec![]);
        for field in fields {
            let empty = field.shape.kinds() == 0;
            let missing = field.optional || field.shape.null;
            let kind = self.name(&field.shape, &type_name(&field.key), &name, missing);
            let mut title = field_name(&field.key);
            title = match self.language {
                Language::Swift { .. } if SWIFT_WORDS.contains(&title.as_str()) => format!("`{title}`"),
                Language::ObjectiveC { .. } if title == "id" => "identifier".into(),
                Language::ObjectiveC { .. } if C_WORDS.contains(&title.as_str()) || title.starts_with("new") || title.starts_with("init") => format!("the{}", capital(&title)),
                _ => title,
            };
            let base = title.clone();
            let mut number = 2;
            while !used.insert(title.clone()) {
                title = format!("{}{number}", base.trim_matches('`'));
                number += 1;
            }
            lines.push(match self.language {
                Language::Swift { .. } => (title, format!("{kind}{}", if missing { "?" } else { "" })),
                Language::TypeScript => (format!("{title}{}", if field.optional { "?" } else { "" }), format!("{kind}{}", if field.shape.null && !empty { " | null" } else { "" })),
                Language::ObjectiveC { .. } => {
                    let plain = matches!(kind.as_str(), "BOOL" | "NSInteger" | "double");
                    let copied = ["NSString", "NSArray", "NSNumber"].iter().any(|start| kind.starts_with(start));
                    let memory = if plain { "assign" } else if copied { "copy" } else { "strong" };
                    let nullable = if missing { "nullable, " } else { "" };
                    let space = if kind.ends_with('*') { "" } else { " " };
                    (format!("@property (nonatomic, {nullable}{memory}) {kind}{space}{title};"), String::new())
                }
            });
        }
        self.declared[slot] = match self.language {
            Language::Swift { class } => {
                let mut out = format!("{} {name} {{\n", if *class { "class" } else { "struct" });
                out.extend(lines.iter().map(|(title, kind)| format!("    let {title}: {kind}\n")));
                if *class {
                    let given: Vec<String> = lines.iter().map(|(title, kind)| format!("{title}: {kind}")).collect();
                    out.push_str(&format!("\n    init({}) {{\n", given.join(", ")));
                    out.extend(lines.iter().map(|(title, _)| format!("        self.{title} = {title}\n")));
                    out.push_str("    }\n");
                }
                out + "}"
            }
            Language::TypeScript => format!("export interface {name} {{\n{}}}", lines.iter().map(|(title, kind)| format!("    {title}: {kind};\n")).collect::<String>()),
            Language::ObjectiveC { .. } => format!("@interface {name} : NSObject\n{}@end", lines.iter().map(|(line, _)| format!("{line}\n")).collect::<String>()),
        };
        name
    }
}

/// The types of a document. Without a name the first key of the document gives one.
pub fn render(node: &Node, name: &str, language: &Language) -> String {
    let first = match node {
        Node::Map(entries) => entries.first().map(|(key, _)| literal::value(key)),
        _ => None,
    };
    let given = if words(name).is_empty() { first.filter(|key| !words(key).is_empty()).unwrap_or_else(|| "Root".into()) } else { name.to_owned() };
    let shape = Shape::of(node);
    let mut writer = Writer { language, names: HashSet::new(), known: vec![], declared: vec![] };
    let root = type_name(&given);
    let alone = shape.map.is_some();
    if !alone {
        writer.names.insert(root.clone());
    }
    let inner = if alone { root.clone() } else { format!("{root}Element") };
    let kind = match &shape.list {
        // Name what is in the list after the whole.
        Some(entry) if entry.map.is_some() && entry.kinds() == 1 => {
            let entry = writer.name(entry, &inner, "", true);
            match language {
                Language::Swift { .. } => format!("[{entry}]"),
                Language::ObjectiveC { .. } => format!("NSArray<{entry}> *"),
                Language::TypeScript => format!("{entry}[]"),
            }
        }
        _ => writer.name(&shape, &inner, "", false),
    };
    let mut parts = std::mem::take(&mut writer.declared);
    if !alone {
        let line = match language {
            Language::Swift { .. } => format!("typealias {root} = {kind}"),
            Language::ObjectiveC { .. } => format!("typedef {kind}{}{root};", if kind.ends_with('*') { "" } else { " " }),
            Language::TypeScript => format!("export type {root} = {kind};"),
        };
        if matches!(language, Language::ObjectiveC { .. }) { parts.push(line) } else { parts.insert(0, line) }
    }
    if matches!(language, Language::ObjectiveC { .. }) {
        let classes: Vec<String> = writer.known.iter().map(|(_, name)| format!("@class {name};")).collect();
        let mut head = vec!["#import <Foundation/Foundation.h>".to_owned()];
        head.extend((!classes.is_empty()).then(|| classes.join("\n")));
        head.push("NS_ASSUME_NONNULL_BEGIN".into());
        parts.splice(0..0, head);
        parts.push("NS_ASSUME_NONNULL_END".into());
    }
    parts.join("\n\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCUMENT: &str = r#"{"user_id": 1, "class": "a", "score": 1.5, "ok": true, "tags": ["x"], "friends": [{"name": "Аня", "age": 3}, {"name": "Б", "age": null, "url": "u"}], "nothing": null}"#;

    fn made(source: &str, name: &str, language: &Language) -> String {
        render(&literal::parse(source, false).unwrap(), name, language)
    }

    #[test]
    fn swift() {
        let expected = "struct UserID {\n    let userID: Int\n    let `class`: String\n    let score: Double\n    let ok: Bool\n    let tags: [String]\n    let friends: [Friend]\n    let nothing: Any?\n}\n\nstruct Friend {\n    let name: String\n    let age: Int?\n    let url: String?\n}\n";
        assert_eq!(made(DOCUMENT, "", &Language::Swift { class: false }), expected);
        let class = made("{\"a\": 1}", "my model", &Language::Swift { class: true });
        assert_eq!(class, "class MyModel {\n    let a: Int\n\n    init(a: Int) {\n        self.a = a\n    }\n}\n");
    }

    #[test]
    fn typescript() {
        let expected = "export interface User {\n    userID: number;\n    class: string;\n    score: number;\n    ok: boolean;\n    tags: string[];\n    friends: Friend[];\n    nothing: null;\n}\n\nexport interface Friend {\n    name: string;\n    age: number | null;\n    url?: string;\n}\n";
        assert_eq!(made(DOCUMENT, "user", &Language::TypeScript), expected);
        assert_eq!(made("[{\"id\": 1}, {\"id\": \"a\"}]", "", &Language::TypeScript), "export type Root = RootElement[];\n\nexport interface RootElement {\n    id: ID;\n}\n\nexport type ID = number | string;\n");
        assert_eq!(made("[]", "x", &Language::TypeScript), "export type X = any[];\n");
        assert_eq!(made("[1, null, 2.5]", "x", &Language::TypeScript), "export type X = (number | null)[];\n");
    }

    #[test]
    fn objective_c() {
        let made = made(DOCUMENT, "user", &Language::ObjectiveC { prefix: "TZ".into() });
        for line in [
            "@class TZUser;\n@class TZFriend;",
            "@interface TZUser : NSObject",
            "@property (nonatomic, assign) NSInteger userID;",
            "@property (nonatomic, copy) NSString *theClass;",
            "@property (nonatomic, assign) BOOL ok;",
            "@property (nonatomic, copy) NSArray<TZFriend *> *friends;",
            "@property (nonatomic, nullable, copy) NSNumber *age;",
            "@property (nonatomic, nullable, strong) id nothing;",
        ] {
            assert!(made.contains(line), "{line}\n{made}");
        }
    }

    #[test]
    fn equal_objects_share_a_type_and_others_do_not() {
        let same = made(r#"{"home": {"street": "a"}, "work": {"street": "b"}}"#, "p", &Language::TypeScript);
        assert!(same.contains("home: Home;\n    work: Home;") && !same.contains("Work"), "{same}");
        let other = made(r#"{"a": {"data": {"x": 1}}, "b": {"data": {"y": 1}}}"#, "p", &Language::TypeScript);
        assert!(other.contains("interface DataClass {") && other.contains("interface BDataClass {"), "{other}");
    }

    #[test]
    fn odd_keys_become_names() {
        assert_eq!((type_name("🚀"), type_name("1st place"), type_name("имя-друга"), field_name("HTMLUrl")), ("Empty".into(), "_1stPlace".into(), "ИмяДруга".into(), "htmlURL".into()));
        assert_eq!((singular("Categories"), singular("Boxes"), singular("Status"), singular("People"), singular("S")), ("Category".into(), "Box".into(), "StatusElement".into(), "PeopleElement".into(), "SElement".into()));
        let twice = made(r#"{"a_b": 1, "aB": 2, "": 3}"#, "", &Language::Swift { class: false });
        assert!(twice.contains("let aB: Int\n    let aB2: Int\n    let empty: Int"), "{twice}");
    }
}
