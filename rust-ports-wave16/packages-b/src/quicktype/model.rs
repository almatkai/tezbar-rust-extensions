//! What the samples in a JSON document have in common: classes, lists, maps and plain values,
//! with names that every target language accepts.
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    /// Nothing is known, or the samples have nothing in common.
    Any,
    Bool,
    Int,
    Double,
    Text,
    List(Box<Type>),
    Map(Box<Type>),
    /// An index into `Model::classes`.
    Class(usize),
    /// Missing or null in some samples.
    Opt(Box<Type>),
    /// Different kinds of values in one place.
    Union(Vec<Type>),
}

impl Type {
    /// True when `test` holds for this type or one inside it.
    pub fn has(&self, test: &dyn Fn(&Type) -> bool) -> bool {
        test(self)
            || match self {
                Type::List(inner) | Type::Map(inner) | Type::Opt(inner) => inner.has(test),
                Type::Union(all) => all.iter().any(|t| t.has(test)),
                _ => false,
            }
    }

    /// True when a value of this type has to be converted. A union is passed on as it is.
    pub fn has_class(&self) -> bool {
        match self {
            Type::Class(_) => true,
            Type::List(inner) | Type::Map(inner) | Type::Opt(inner) => inner.has_class(),
            _ => false,
        }
    }

    /// The type without its outer `Opt`, and whether there was one.
    pub fn required(&self) -> (&Type, bool) {
        match self {
            Type::Opt(inner) => (inner, true),
            other => (other, false),
        }
    }
}

#[derive(Debug)]
pub struct Field {
    pub key: String,
    pub kind: Type,
}

#[derive(Debug)]
pub struct Class {
    pub name: String,
    pub fields: Vec<Field>,
}

#[derive(Debug)]
pub struct Model {
    /// The name the user gave.
    pub top: String,
    pub root: Type,
    /// A class comes after all classes that its fields use.
    pub classes: Vec<Class>,
}

impl Model {
    pub fn new(title: &str, sample: &Value) -> Self {
        let top = usable(pascal(&words(title, "EmptyModel")));
        let mut builder = Builder { classes: vec![], shapes: HashMap::new(), taken: HashSet::from([top.to_lowercase()]) };
        let root = match sample {
            Value::Object(object) if !is_map(&[object]) => {
                let fields = builder.fields(&[object], &top);
                builder.classes.push(Class { name: top.clone(), fields });
                Type::Class(builder.classes.len() - 1)
            }
            _ => builder.infer(&[sample], &top, &top),
        };
        Model { top, root, classes: builder.classes }
    }

    /// True when the whole document is one object, so that no alias is needed for the root.
    pub fn is_class(&self) -> bool {
        matches!(self.root, Type::Class(_))
    }

    /// True when `test` holds for any type in use.
    pub fn uses(&self, test: &dyn Fn(&Type) -> bool) -> bool {
        self.root.has(test) || self.classes.iter().any(|class| class.fields.iter().any(|field| field.kind.has(test)))
    }
}

struct Builder {
    classes: Vec<Class>,
    /// Classes by their fields, so that the same shape becomes one class.
    shapes: HashMap<Vec<(String, Type)>, usize>,
    taken: HashSet<String>,
}

type Object = serde_json::Map<String, Value>;

/// Keys that are data, such as dates and numbers, make a map. So does an object without keys.
fn is_map(objects: &[&Object]) -> bool {
    objects.iter().flat_map(|o| o.keys()).all(|key| {
        let hex = key.len() >= 16 && key.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
        key.starts_with(|c: char| c.is_ascii_digit()) || hex
    })
}

impl Builder {
    fn fields(&mut self, objects: &[&Object], owner: &str) -> Vec<Field> {
        let mut order: Vec<(&String, Vec<&Value>)> = vec![];
        let mut places: HashMap<&String, usize> = HashMap::new();
        for (key, value) in objects.iter().flat_map(|o| o.iter()) {
            let place = *places.entry(key).or_insert_with(|| {
                order.push((key, vec![]));
                order.len() - 1
            });
            order[place].1.push(value);
        }
        order
            .into_iter()
            .map(|(key, values)| {
                let missing = values.len() < objects.len();
                let kind = self.infer(&values, key, owner);
                Field { key: key.clone(), kind: if missing { optional(kind) } else { kind } }
            })
            .collect()
    }

    fn infer(&mut self, values: &[&Value], hint: &str, owner: &str) -> Type {
        let (mut bools, mut ints, mut doubles, mut texts, mut nulls) = (false, false, false, false, false);
        let (mut lists, mut objects): (Vec<&Vec<Value>>, Vec<&Object>) = (vec![], vec![]);
        for value in values {
            match value {
                Value::Null => nulls = true,
                Value::Bool(_) => bools = true,
                Value::Number(number) if number.is_i64() => ints = true,
                Value::Number(_) => doubles = true,
                Value::String(_) => texts = true,
                Value::Array(list) => lists.push(list),
                Value::Object(object) => objects.push(object),
            }
        }
        let mut found = vec![];
        if !objects.is_empty() {
            found.push(if is_map(&objects) {
                let inner: Vec<&Value> = objects.iter().flat_map(|o| o.values()).collect();
                Type::Map(Box::new(self.infer(&inner, &format!("{} Value", singular(hint)), owner)))
            } else {
                self.class(&objects, hint, owner)
            });
        }
        if !lists.is_empty() {
            let inner: Vec<&Value> = lists.iter().flat_map(|l| l.iter()).collect();
            found.push(Type::List(Box::new(self.infer(&inner, &element(hint, owner), owner))));
        }
        for (seen, kind) in [(doubles, Type::Double), (ints && !doubles, Type::Int), (bools, Type::Bool), (texts, Type::Text)] {
            if seen {
                found.push(kind);
            }
        }
        let kind = match found.len() {
            0 => Type::Any,
            1 => found.remove(0),
            _ => Type::Union(found),
        };
        if nulls { optional(kind) } else { kind }
    }

    fn class(&mut self, objects: &[&Object], hint: &str, owner: &str) -> Type {
        let name = self.name(hint, owner);
        let fields = self.fields(objects, &name);
        let shape: Vec<(String, Type)> = fields.iter().map(|f| (f.key.clone(), f.kind.clone())).collect();
        if let Some(known) = self.shapes.get(&shape) {
            self.taken.remove(&name.to_lowercase());
            return Type::Class(*known);
        }
        self.classes.push(Class { name, fields });
        self.shapes.insert(shape, self.classes.len() - 1);
        Type::Class(self.classes.len() - 1)
    }

    fn name(&mut self, hint: &str, owner: &str) -> String {
        let plain = usable(pascal(&words(hint, "Item")));
        let with_owner = usable(format!("{owner}{}", pascal(&words(hint, "Item"))));
        let numbered = (2..).map(|n| format!("{with_owner}{n}"));
        let name = [plain, with_owner.clone()].into_iter().chain(numbered).find(|n| !self.taken.contains(&n.to_lowercase()));
        let name = name.unwrap_or(with_owner);
        self.taken.insert(name.to_lowercase());
        name
    }
}

fn optional(kind: Type) -> Type {
    if matches!(kind, Type::Opt(_)) { kind } else { Type::Opt(Box::new(kind)) }
}

/// The name of one entry of a list: "users" holds a "user", "data" a "data item".
fn element(hint: &str, owner: &str) -> String {
    let one = singular(hint);
    if hint == owner {
        format!("{hint} Element")
    } else if one == hint {
        format!("{hint} Item")
    } else {
        one
    }
}

fn singular(word: &str) -> String {
    let lower = word.to_lowercase();
    let cut = |count: usize| word.get(..word.len().saturating_sub(count)).unwrap_or(word).to_owned();
    if lower.len() > 4 && lower.ends_with("ies") {
        return format!("{}y", cut(3));
    }
    if ["sses", "shes", "ches", "xes"].iter().any(|end| lower.ends_with(end)) {
        return cut(2);
    }
    let same = ["ss", "us", "is"].iter().any(|end| lower.ends_with(end));
    if lower.len() > 2 && lower.ends_with('s') && !same { cut(1) } else { word.to_owned() }
}

// ---------------------------------------------------------------- Names

/// The words of a name: `userID2`, `user-id` and `user_id` all begin with "user". Letters other
/// than A to Z separate words, because not every language takes them in a name.
pub fn words(name: &str, fallback: &str) -> Vec<String> {
    let characters: Vec<char> = name.chars().take(200).collect();
    let (mut all, mut current) = (vec![], String::new());
    for (index, c) in characters.iter().enumerate() {
        if !c.is_ascii_alphanumeric() {
            all.push(std::mem::take(&mut current));
            continue;
        }
        let before = index.checked_sub(1).and_then(|i| characters.get(i));
        let next_is_lower = characters.get(index + 1).is_some_and(char::is_ascii_lowercase);
        let starts = c.is_ascii_uppercase() && before.is_some_and(|b| !b.is_ascii_uppercase() || next_is_lower);
        if starts {
            all.push(std::mem::take(&mut current));
        }
        current.push(c.to_ascii_lowercase());
    }
    all.push(current);
    all.retain(|word| !word.is_empty());
    match all.first_mut() {
        None => return words(fallback, "field"),
        Some(first) if first.starts_with(|c: char| c.is_ascii_digit()) => first.insert(0, 'x'),
        _ => {}
    }
    all
}

fn capital(word: &str) -> String {
    let mut characters = word.chars();
    characters.next().map(|c| c.to_ascii_uppercase()).into_iter().chain(characters).collect()
}

pub fn pascal(words: &[String]) -> String {
    words.iter().map(|w| capital(w)).collect()
}

pub fn camel(words: &[String]) -> String {
    words.iter().enumerate().map(|(i, w)| if i == 0 { w.clone() } else { capital(w) }).collect()
}

pub fn snake(words: &[String]) -> String {
    words.join("_")
}

/// Class names that some language or its JSON library already uses.
const TYPE_NAMES: &[&str] = &[
    "Any", "Array", "Bool", "Boolean", "Buffer", "Byte", "Char", "Class", "Codable", "Convert", "Data", "Date", "Datetime", "Decimal", "Decoder",
    "Default", "Deserialize", "Dict", "Dictionary", "Double", "Either", "Encoder", "Enum", "Eq", "Error", "Exception", "False", "Field", "File", "Float", "Foundation", "Function", "Hash", "HashMap",
    "Id", "Int", "Integer", "Iterable", "Json", "JsonElement", "JsonNode", "JsonProperty", "JsonSerializer", "JsonValue", "Just", "Left", "List", "Long", "Map",
    "Maybe", "Module", "None", "Nothing", "Null", "Number", "Object", "Option", "Optional", "Ordering", "Package", "Prelude", "Process", "Program",
    "Promise", "Protocol", "PropTypes", "Range", "Record", "Result", "Right", "Self", "Serializable", "Serialize", "Set", "Show", "Some", "Standards", "String", "Struct",
    "Symbol", "System", "Task", "Text", "Thread", "True", "Tuple", "Type", "Union", "Unit", "Url", "Uuid", "Value", "Val", "Vec", "Vector", "Void",
];

fn usable(name: String) -> String {
    if TYPE_NAMES.iter().any(|taken| taken.eq_ignore_ascii_case(&name)) { format!("{name}Model") } else { name }
}

/// One name per field of `class`: written with `style`, away from the words in `reserved`, never twice.
pub fn field_names(class: &Class, style: fn(&[String]) -> String, reserved: &str) -> Vec<String> {
    let mut taken = HashSet::new();
    class
        .fields
        .iter()
        .map(|field| {
            let mut name = style(&words(&field.key, "field"));
            if reserved.split_whitespace().any(|word| word == name) || name == class.name {
                name.push('_');
            }
            let unique = std::iter::once(name.clone()).chain((2..).map(|n| format!("{name}{n}"))).find(|n| !taken.contains(n));
            let unique = unique.unwrap_or(name);
            taken.insert(unique.clone());
            unique
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn shape(model: &Model) -> Vec<(String, Vec<(String, Type)>)> {
        model.classes.iter().map(|c| (c.name.clone(), c.fields.iter().map(|f| (f.key.clone(), f.kind.clone())).collect())).collect()
    }

    #[test]
    fn samples_are_merged() {
        let model = Model::new("weather model", &json!([{"id": 1, "temp": 2, "tags": []}, {"id": 2, "temp": 2.5, "tags": ["a", null]}, {"id": null, "temp": 1}]));
        assert_eq!(model.top, "WeatherModel");
        assert_eq!(model.root, Type::List(Box::new(Type::Class(0))));
        let opt = |t| Type::Opt(Box::new(t));
        assert_eq!(shape(&model), [("WeatherModelElement".to_owned(), vec![
            ("id".to_owned(), opt(Type::Int)),
            ("temp".to_owned(), Type::Double),
            ("tags".to_owned(), opt(Type::List(Box::new(opt(Type::Text))))),
        ])]);
    }

    #[test]
    fn equal_shapes_share_a_class_and_names_stay_apart() {
        let model = Model::new("Trip", &json!({"from": {"lat": 1.5}, "to": {"lat": 2.5}, "items": [{"name": "a"}], "trip": {"x": 1}, "data": [{"y": 1}]}));
        let names: Vec<_> = model.classes.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["From", "Item", "TripTrip", "DataItem", "Trip"]);
        assert_eq!(model.classes[4].fields[1].kind, Type::Class(0));
    }

    #[test]
    fn data_keys_make_a_map() {
        let model = Model::new("Rates", &json!({"2026-01-01": {"usd": 1}, "2026-01-02": {"usd": 2, "eur": 3}}));
        assert_eq!(model.root, Type::Map(Box::new(Type::Class(0))));
        assert_eq!(model.classes[0].name, "RateValue");
        assert_eq!(Model::new("x", &json!({})).root, Type::Map(Box::new(Type::Any)));
        assert_eq!(Model::new("x", &json!({"a": {}})).classes[0].fields[0].kind, Type::Map(Box::new(Type::Any)));
    }

    #[test]
    fn different_kinds_make_a_union() {
        let model = Model::new("x", &json!({"v": [1, "a", null], "n": 18446744073709551615u64}));
        let union = Type::Union(vec![Type::Int, Type::Text]);
        assert_eq!(model.classes[0].fields[0].kind, Type::List(Box::new(Type::Opt(Box::new(union)))));
        assert_eq!(model.classes[0].fields[1].kind, Type::Double);
    }

    #[test]
    fn names_are_legal() {
        let split = |name| words(name, "Fallback").join(" ");
        for (name, expected) in [("userID", "user id"), ("HTTPServer2", "http server2"), ("user-id_x", "user id x"), ("2fa", "x2fa"),
            ("\u{0438}\u{043C}\u{044F}", "fallback"), ("", "fallback"), ("\u{1F389}a", "a"), ("ID", "id"), ("A B", "a b")] {
            assert_eq!(split(name), expected, "{name}");
        }
        let class = Class { name: "X".into(), fields: ["type", "a_b", "aB", "\u{0438}", "\u{044F}", "x"].iter().map(|k| Field { key: (*k).into(), kind: Type::Any }).collect() };
        assert_eq!(field_names(&class, camel, "class type"), ["type_", "aB", "aB2", "field", "field2", "x"]);
        assert_eq!(field_names(&class, pascal, ""), ["Type", "AB", "AB2", "Field", "Field2", "X_"]);
        for title in ["", "\u{043C}\u{043E}\u{0434}\u{0435}\u{043B}\u{044C}", "!!!"] {
            assert_eq!(Model::new(title, &json!(1)).top, "EmptyModel");
        }
        assert_eq!(Model::new("list", &json!(1)).top, "ListModel");
        assert_eq!(["users", "categories", "boxes", "status", "address", "data"].map(singular), ["user", "category", "box", "status", "address", "data"]);
    }

    #[test]
    fn deep_and_wide_documents_are_fine() {
        let mut deep = json!({"end": 1});
        for _ in 0..100 {
            deep = json!({"child": deep});
        }
        assert_eq!(Model::new("Deep", &deep).classes.len(), 102 - 1);
        let wide: Vec<Value> = (0..3000).map(|n| json!({format!("k{n}"): {"v": n}})).collect();
        let model = Model::new("Wide", &Value::Array(wide));
        assert_eq!((model.classes.len(), model.classes[1].fields.len()), (2, 3000));
    }
}
