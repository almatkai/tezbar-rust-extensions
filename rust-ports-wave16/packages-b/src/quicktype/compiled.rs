//! Swift, C#, C++, Crystal, Dart, Go, Haskell, Java, Kotlin, Objective-C and Rust.
use super::{
    model::{camel, field_names, pascal, snake, Model, Type},
    write::{fit, lines, lower_first, named, quote, Escape, Names, BASE},
};

// ---------------------------------------------------------------- Swift

pub fn swift(model: &Model) -> String {
    const NAMES: Names = Names {
        any: "JSONValue",
        bool: "Bool",
        int: "Int",
        double: "Double",
        text: "String",
        list: "[$]",
        map: "[String: $]",
        opt: "$?",
        loose: false,
        ..BASE
    };
    const RESERVED: &str = "as associatedtype break case catch class continue default defer deinit do else enum extension fallthrough \
        false fileprivate for func guard if import in init inout internal is let nil open operator private protocol public repeat rethrows \
        return self static struct subscript super switch throw throws true try typealias var where while";
    let mut out = String::from("import Foundation\n\n");
    let root = NAMES.of(&model.root, model);
    if !model.is_class() {
        out += &fit("typealias %Top% = %Root%\n\n", model, &root);
    }
    for class in model.classes.iter().rev() {
        let names = field_names(class, camel, RESERVED);
        let fields = lines(named(&names, &class.fields).map(|(name, f)| format!("    var {name}: {}", NAMES.of(&f.kind, model))));
        let keys = lines(named(&names, &class.fields).map(|(name, field)| {
            if *name == field.key { format!("        case {name}") } else { format!("        case {name} = {}", quote(&field.key, Escape::Braces, "")) }
        }));
        out += &format!("struct {}: Codable {{\n{fields}\n    enum CodingKeys: String, CodingKey {{\n{keys}    }}\n}}\n\n", class.name);
    }
    out += &fit(
        "func decode%Top%(_ json: String) throws -> %Top% {
    try JSONDecoder().decode(%Top%.self, from: Data(json.utf8))
}

func encode%Top%(_ value: %Top%) throws -> String {
    String(decoding: try JSONEncoder().encode(value), as: UTF8.self)
}
",
        model,
        &root,
    );
    if model.uses(&|t| matches!(t, Type::Any | Type::Union(_))) {
        out += "
/// A value that has no fixed type in the JSON.
enum JSONValue: Codable {
    case null
    case bool(Bool)
    case number(Double)
    case string(String)
    case array([JSONValue])
    case object([String: JSONValue])

    init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        if container.decodeNil() {
            self = .null
        } else if let value = try? container.decode(Bool.self) {
            self = .bool(value)
        } else if let value = try? container.decode(Double.self) {
            self = .number(value)
        } else if let value = try? container.decode(String.self) {
            self = .string(value)
        } else if let value = try? container.decode([JSONValue].self) {
            self = .array(value)
        } else {
            self = .object(try container.decode([String: JSONValue].self))
        }
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        switch self {
        case .null: try container.encodeNil()
        case .bool(let value): try container.encode(value)
        case .number(let value): try container.encode(value)
        case .string(let value): try container.encode(value)
        case .array(let value): try container.encode(value)
        case .object(let value): try container.encode(value)
        }
    }
}
";
    }
    out
}

// ---------------------------------------------------------------- C#

pub fn csharp(model: &Model) -> String {
    const NAMES: Names = Names {
        any: "JsonElement",
        bool: "bool",
        int: "long",
        double: "double",
        text: "string",
        list: "List<$>",
        map: "Dictionary<string, $>",
        opt: "$?",
        loose: false,
        ..BASE
    };
    const RESERVED: &str = "Equals Finalize GetHashCode GetType MemberwiseClone ReferenceEquals ToString";
    let mut out = String::from(
        "#nullable enable\n\nusing System.Collections.Generic;\nusing System.Text.Json;\nusing System.Text.Json.Serialization;\n\nnamespace JsonModels;\n\n",
    );
    for class in model.classes.iter().rev() {
        let names = field_names(class, pascal, RESERVED);
        let fields: Vec<String> = named(&names, &class.fields)
            .map(|(name, field)| {
                let (kind, optional) = field.kind.required();
                let skip = "    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]\n";
                let value = matches!(kind, Type::Bool | Type::Int | Type::Double | Type::Any | Type::Union(_));
                format!(
                    "    [JsonPropertyName({})]\n{}    public {} {name} {{ get; set; }}{}\n",
                    quote(&field.key, Escape::Four, ""),
                    if optional { skip } else { "" },
                    NAMES.of(&field.kind, model),
                    if optional || value { "" } else { " = default!;" }
                )
            })
            .collect();
        out += &format!("public class {}\n{{\n{}}}\n\n", class.name, fields.join("\n"));
    }
    out + &fit(
        "public static class %Top%Json
{
    public static %Root% Parse(string json) => JsonSerializer.Deserialize<%Root%>(json)!;

    public static string Write(%Root% value) => JsonSerializer.Serialize(value);
}
",
        model,
        &NAMES.of(&model.root, model),
    )
}

// ---------------------------------------------------------------- C++

/// Entries that can be null become `Any`, for containers that hold no empty values.
fn without_empty_entries(kind: &Type) -> Type {
    let inside = |inner: &Type| match inner {
        Type::Opt(_) => Box::new(Type::Any),
        other => Box::new(without_empty_entries(other)),
    };
    match kind {
        Type::List(inner) => Type::List(inside(inner)),
        Type::Map(inner) => Type::Map(inside(inner)),
        Type::Opt(inner) => Type::Opt(Box::new(without_empty_entries(inner))),
        other => other.clone(),
    }
}

pub fn cpp(model: &Model) -> String {
    const NAMES: Names = Names {
        any: "nlohmann::json",
        bool: "bool",
        int: "std::int64_t",
        double: "double",
        text: "std::string",
        list: "std::vector<$>",
        map: "std::map<std::string, $>",
        opt: "std::optional<$>",
        ..BASE
    };
    const RESERVED: &str = "alignas alignof and asm auto bitand bitor bool break case catch char class compl concept const consteval \
        constexpr constinit continue decltype default delete do double else enum explicit export extern false final float for friend goto \
        if inline int long mutable namespace new noexcept not nullptr operator or private protected public register requires return short \
        signed sizeof static struct switch template this throw true try typedef typeid typename union unsigned using virtual void volatile \
        while xor linux unix";
    let mut out = String::from(
        "#pragma once\n\n#include <cstdint>\n#include <map>\n#include <optional>\n#include <string>\n#include <vector>\n\n#include <nlohmann/json.hpp>\n\nnamespace json_models {\n\n",
    );
    for class in &model.classes {
        let names = field_names(class, snake, RESERVED);
        let (mut fields, mut reads, mut writes) = (String::new(), String::new(), String::new());
        for (name, field) in named(&names, &class.fields) {
            let kind = without_empty_entries(&field.kind);
            let (inner, optional) = kind.required();
            let (key, any) = (quote(&field.key, Escape::Octal, ""), matches!(inner, Type::Any | Type::Union(_)));
            let start = if matches!(kind, Type::Bool | Type::Int | Type::Double) { "{}" } else { "" };
            fields += &format!("    {} {name}{start};\n", NAMES.of(&kind, model));
            reads += &match (optional, any) {
                (false, true) => format!("    value.{name} = json.at({key});\n"),
                (false, false) => format!("    json.at({key}).get_to(value.{name});\n"),
                (true, true) => format!("    if (json.contains({key})) value.{name} = json.at({key});\n"),
                (true, false) => format!(
                    "    if (json.contains({key}) && !json.at({key}).is_null()) value.{name} = json.at({key}).get<{}>();\n",
                    NAMES.of(inner, model)
                ),
            };
            writes += &match (optional, any) {
                (false, _) => format!("    json[{key}] = value.{name};\n"),
                (true, true) => format!("    if (!value.{name}.is_null()) json[{key}] = value.{name};\n"),
                (true, false) => format!("    if (value.{name}) json[{key}] = *value.{name};\n"),
            };
        }
        let name = &class.name;
        out += &format!(
            "struct {name} {{
{fields}}};

inline void from_json(const nlohmann::json& json, {name}& value) {{
{reads}}}

inline void to_json(nlohmann::json& json, const {name}& value) {{
    json = nlohmann::json::object();
{writes}}}

"
        );
    }
    let root = NAMES.of(&without_empty_entries(&model.root), model);
    if !model.is_class() {
        out += &fit("using %Top% = %Root%;\n\n", model, &root);
    }
    out + &fit(
        "inline %Top% parse_%snake%(const std::string& text) {
    return nlohmann::json::parse(text).get<%Top%>();
}

inline std::string dump_%snake%(const %Top%& value) {
    return nlohmann::json(value).dump();
}

}  // namespace json_models
",
        model,
        &root,
    )
}

// ---------------------------------------------------------------- Crystal

pub fn crystal(model: &Model) -> String {
    const NAMES: Names = Names {
        any: "JSON::Any",
        bool: "Bool",
        int: "Int64",
        double: "Float64",
        text: "String",
        list: "Array($)",
        map: "Hash(String, $)",
        opt: "$ | Nil",
        union: Some(("", " | ", "")),
        loose: false,
        ..BASE
    };
    const RESERVED: &str = "abstract alias annotation as asm begin break case class clone def do dup else elsif end ensure enum extend \
        false for fun hash if in include initialize inspect instance_sizeof lib macro module next nil object_id of offsetof out \
        pointerof private protected require rescue responds_to return select self sizeof struct super then to_json to_s true type typeof \
        uninitialized union unless until verbatim when while with yield";
    let mut out =
        fit("# value = %Top%Json.parse(json)\n# json = value.to_json\n\nrequire \"json\"\n\nmodule %Top%Json\n", model, "");
    for class in &model.classes {
        let names = field_names(class, snake, RESERVED);
        let fields: Vec<String> = named(&names, &class.fields)
            .map(|(name, field)| {
                let key = quote(&field.key, Escape::Four, "#");
                let mark = if *name == field.key { String::new() } else { format!("    @[JSON::Field(key: {key})]\n") };
                format!("{mark}    property {name} : {}\n", NAMES.of(&field.kind, model))
            })
            .collect();
        out += &format!("  class {}\n    include JSON::Serializable\n\n{}  end\n\n", class.name, fields.join("\n"));
    }
    let root = NAMES.of(&model.root, model);
    if !model.is_class() {
        out += &fit("  alias %Top% = %Root%\n\n", model, &root);
    }
    out + &fit("  def self.parse(text : String) : %Top%\n    %Top%.from_json(text)\n  end\nend\n", model, &root)
}

// ---------------------------------------------------------------- Dart

pub fn dart(model: &Model) -> String {
    const NAMES: Names = Names {
        any: "dynamic",
        bool: "bool",
        int: "int",
        double: "double",
        text: "String",
        list: "List<$>",
        map: "Map<String, $>",
        opt: "$?",
        ..BASE
    };
    const RESERVED: &str = "assert async await break case catch class const continue default do else enum extends false final finally for \
        hashCode if in is new noSuchMethod null rethrow return runtimeType super switch sync this throw toJson toString true try var void \
        while with yield";
    fn read(kind: &Type, value: &str, depth: usize, model: &Model) -> String {
        let item = format!("item{depth}");
        match kind {
            Type::Any | Type::Union(_) => value.to_owned(),
            Type::Double => format!("({value} as num).toDouble()"),
            Type::Class(index) => format!("{}.fromJson({value} as Map<String, dynamic>)", model.classes[*index].name),
            Type::List(inner) => format!("({value} as List).map(({item}) => {}).toList()", read(inner, &item, depth + 1, model)),
            Type::Map(inner) => format!(
                "({value} as Map<String, dynamic>).map((key, {item}) => MapEntry(key, {}))",
                read(inner, &item, depth + 1, model)
            ),
            Type::Opt(inner) => match **inner {
                Type::Any | Type::Union(_) => value.to_owned(),
                Type::Bool | Type::Int | Type::Text => format!("{value} as {}?", NAMES.of(inner, model)),
                _ => format!("{value} == null ? null : {}", read(inner, value, depth, model)),
            },
            _ => format!("{value} as {}", NAMES.of(kind, model)),
        }
    }
    /// `dot` is `?.` when the value can be null.
    fn write(kind: &Type, value: &str, dot: &str, depth: usize) -> String {
        let item = format!("item{depth}");
        match kind {
            _ if !kind.has_class() => value.to_owned(),
            Type::Class(_) => format!("{value}{dot}toJson()"),
            Type::List(inner) => format!("{value}{dot}map(({item}) => {}).toList()", write(inner, &item, ".", depth + 1)),
            Type::Map(inner) => format!("{value}{dot}map((key, {item}) => MapEntry(key, {}))", write(inner, &item, ".", depth + 1)),
            Type::Opt(inner) => write(inner, value, "?.", depth),
            _ => value.to_owned(),
        }
    }
    let root = NAMES.of(&model.root, model);
    let mut out = String::from("import 'dart:convert';\n\n");
    if !model.is_class() {
        out += &fit("typedef %Top% = %Root%;\n\n", model, &root);
    }
    let body = "%Top% %top%FromJson(String text) {
  final dynamic json = jsonDecode(text);
  return %read%;
}

String %top%ToJson(%Top% value) => jsonEncode(%write%);
";
    let body = body.replace("%read%", &read(&model.root, "json", 1, model)).replace("%write%", &write(&model.root, "value", ".", 1));
    out += &fit(&body, model, &root);
    for class in model.classes.iter().rev() {
        let names = field_names(class, camel, RESERVED);
        let all: Vec<_> = named(&names, &class.fields).collect();
        let key = |raw: &str| quote(raw, Escape::Braces, "$");
        let optional = |kind: &Type| kind.required().1;
        let fields = lines(all.iter().map(|(name, f)| format!("  final {} {name};", NAMES.of(&f.kind, model))));
        let takes = lines(all.iter().map(|(name, f)| format!("    {}this.{name},", if optional(&f.kind) { "" } else { "required " })));
        let reads = lines(all.iter().map(|(name, f)| format!("        {name}: {},", read(&f.kind, &format!("json[{}]", key(&f.key)), 1, model))));
        let writes = lines(all.iter().map(|(name, field)| {
            let test = if optional(&field.kind) { format!("if ({name} != null) ") } else { String::new() };
            format!("        {test}{}: {},", key(&field.key), write(&field.kind, name, ".", 1))
        }));
        let name = &class.name;
        out += &format!(
            "
class {name} {{
{fields}
  const {name}({{
{takes}  }});

  factory {name}.fromJson(Map<String, dynamic> json) => {name}(
{reads}      );

  Map<String, dynamic> toJson() => {{
{writes}      }};
}}
"
        );
    }
    out
}

// ---------------------------------------------------------------- Go

pub fn go(model: &Model) -> String {
    const NAMES: Names = Names {
        any: "interface{}",
        bool: "bool",
        int: "int64",
        double: "float64",
        text: "string",
        list: "[]$",
        map: "map[string]$",
        opt: "*$",
        ..BASE
    };
    /// Lists, maps and interfaces can be nil without a pointer.
    fn direct(kind: &Type) -> Type {
        match kind {
            Type::List(inner) => Type::List(Box::new(direct(inner))),
            Type::Map(inner) => Type::Map(Box::new(direct(inner))),
            Type::Opt(inner) if matches!(**inner, Type::List(_) | Type::Map(_)) => direct(inner),
            other => other.clone(),
        }
    }
    /// The names that a struct tag of encoding/json can hold.
    fn fits_tag(key: &str) -> bool {
        !key.is_empty() && key.chars().all(|c| c.is_alphanumeric() || "!#$%&()*+-./:;<=>?@[]^_{|}~ ".contains(c))
    }
    let root = NAMES.of(&direct(&model.root), model);
    let mut out = String::from("package models\n\nimport \"encoding/json\"\n\n");
    if !model.is_class() {
        out += &fit("type %Top% %Root%\n\n", model, &root);
    }
    for class in model.classes.iter().rev() {
        let names = field_names(class, pascal, "");
        let rows: Vec<(&String, String, String)> = named(&names, &class.fields)
            .map(|(name, field)| {
                let skip = if field.kind.required().1 { ",omitempty" } else { "" };
                let tag = match field.key.as_str() {
                    key if !fits_tag(key) => format!("`json:\"-\"` // a tag cannot hold the key {}", quote(key, Escape::Four, "")),
                    "-" => format!("`json:\"-,{}\"`", skip.trim_start_matches(',')),
                    key => format!("`json:\"{key}{skip}\"`"),
                };
                (name, NAMES.of(&direct(&field.kind), model), tag)
            })
            .collect();
        let widest = |length: fn(&(&String, String, String)) -> usize| rows.iter().map(length).max().unwrap_or_default();
        let (a, b) = (widest(|r| r.0.len()), widest(|r| r.1.len()));
        let fields = lines(rows.iter().map(|(name, kind, tag)| format!("\t{name:a$} {kind:b$} {tag}")));
        out += &format!("type {} struct {{\n{fields}}}\n\n", class.name);
    }
    out + &fit(
        "func Parse%Top%(data []byte) (%Top%, error) {
\tvar value %Top%
\terr := json.Unmarshal(data, &value)
\treturn value, err
}

func Dump%Top%(value %Top%) ([]byte, error) {
\treturn json.Marshal(value)
}
",
        model,
        &root,
    )
}

// ---------------------------------------------------------------- Haskell

pub fn haskell(model: &Model) -> String {
    const NAMES: Names = Names {
        any: "Value",
        bool: "Bool",
        int: "Int",
        double: "Double",
        text: "Text",
        list: "[$]",
        map: "(Map Text $)",
        opt: "(Maybe $)",
        loose: false,
        ..BASE
    };
    fn outer(text: String) -> String {
        text.strip_prefix('(').and_then(|t| t.strip_suffix(')')).map(str::to_owned).unwrap_or(text)
    }
    let root = outer(NAMES.of(&model.root, model));
    let mut out = fit(
        "{-# LANGUAGE OverloadedStrings #-}

module %Top% where

import Data.Aeson (FromJSON (..), ToJSON (..), Value, eitherDecode, encode, object, withObject, (.:), (.:?), (.=))
import Data.ByteString.Lazy (ByteString)
import Data.Map.Strict (Map)
import Data.Text (Text)

decode%Top% :: ByteString -> Either String %Top%
decode%Top% = eitherDecode

encode%Top% :: %Top% -> ByteString
encode%Top% = encode
",
        model,
        &root,
    );
    if !model.is_class() {
        out += &fit("\ntype %Top% = %Root%\n", model, &root);
    }
    // Field names are functions of the module, so they have to differ between the types too.
    let mut taken = std::collections::HashSet::new();
    for class in model.classes.iter().rev() {
        let (name, prefix) = (&class.name, lower_first(&class.name));
        let names: Vec<String> = field_names(class, pascal, "")
            .into_iter()
            .map(|field| {
                let mut field = format!("{prefix}{field}");
                while !taken.insert(field.clone()) {
                    field.push('\'');
                }
                field
            })
            .collect();
        let (mut fields, mut reads, mut writes) = (String::new(), String::new(), String::new());
        for (index, (field_name, field)) in named(&names, &class.fields).enumerate() {
            let first = index == 0;
            let key = quote(&field.key, Escape::Decimal, "");
            fields += &format!("  {} {field_name} :: {}\n", if first { "{" } else { "," }, outer(NAMES.of(&field.kind, model)));
            let take = if field.kind.required().1 { ".:?" } else { ".:" };
            reads += &format!("    {} o {take} {key}\n", if first { "<$>" } else { "<*>" });
            writes += &format!("    {} {key} .= {field_name} value\n", if first { "[" } else { "," });
        }
        out += &format!(
            "
data {name} = {name}
{fields}  }} deriving (Eq, Show)

instance FromJSON {name} where
  parseJSON = withObject \"{name}\" $ \\o -> {name}
{reads}
instance ToJSON {name} where
  toJSON value = object
{writes}    ]
"
        );
    }
    out
}

// ---------------------------------------------------------------- Java

pub fn java(model: &Model) -> String {
    const NAMES: Names = Names {
        any: "JsonNode",
        bool: "Boolean",
        int: "Long",
        double: "Double",
        text: "String",
        list: "List<$>",
        map: "Map<String, $>",
        ..BASE
    };
    const RESERVED: &str = "abstract assert boolean break byte case catch char class clone const continue default do double else enum \
        extends false final finalize finally float for getClass goto hashCode if implements import instanceof int interface long native new \
        notify notifyAll null package private protected public return short static strictfp super switch synchronized this throw throws \
        toString transient true try void volatile wait while";
    let root = NAMES.of(&model.root, model);
    let mut out = fit(
        "// %Top%Json.java, needs com.fasterxml.jackson.core:jackson-databind
import com.fasterxml.jackson.annotation.JsonInclude;
import com.fasterxml.jackson.annotation.JsonProperty;
import com.fasterxml.jackson.core.JsonProcessingException;
import com.fasterxml.jackson.core.type.TypeReference;
import com.fasterxml.jackson.databind.DeserializationFeature;
import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;
import java.util.List;
import java.util.Map;

public final class %Top%Json {
    private static final ObjectMapper MAPPER =
        new ObjectMapper().configure(DeserializationFeature.FAIL_ON_UNKNOWN_PROPERTIES, false);

    private %Top%Json() {}

    public static %Root% parse(String json) throws JsonProcessingException {
        return MAPPER.readValue(json, new TypeReference<%Root%>() {});
    }

    public static String write(%Root% value) throws JsonProcessingException {
        return MAPPER.writeValueAsString(value);
    }
",
        model,
        &root,
    );
    for class in model.classes.iter().rev() {
        let names = field_names(class, camel, RESERVED);
        let fields: Vec<String> = named(&names, &class.fields)
            .map(|(name, field)| {
                let skip = if field.kind.required().1 { "@JsonInclude(JsonInclude.Include.NON_NULL) " } else { "" };
                let kind = match field.kind {
                    Type::Bool => "boolean".into(),
                    Type::Int => "long".into(),
                    Type::Double => "double".into(),
                    ref other => NAMES.of(other, model),
                };
                format!("        {skip}@JsonProperty({}) {kind} {name}", quote(&field.key, Escape::Four, ""))
            })
            .collect();
        out += &format!("\n    public record {}(\n{}\n    ) {{}}\n", class.name, fields.join(",\n"));
    }
    out + "}\n"
}

// ---------------------------------------------------------------- Kotlin

pub fn kotlin(model: &Model) -> String {
    const NAMES: Names = Names {
        any: "JsonElement",
        bool: "Boolean",
        int: "Long",
        double: "Double",
        text: "String",
        list: "List<$>",
        map: "Map<String, $>",
        opt: "$?",
        loose: false,
        ..BASE
    };
    const RESERVED: &str = "as break class continue do else false for fun if in interface is null object package return super this throw \
        true try typealias typeof val var when while hashCode toString";
    let root = NAMES.of(&model.root, model);
    let mut out = String::from(
        "// Needs the Kotlin serialization plugin and kotlinx-serialization-json\nimport kotlinx.serialization.*\nimport kotlinx.serialization.json.*\n\n",
    );
    if !model.is_class() {
        out += &fit("typealias %Top% = %Root%\n\n", model, &root);
    }
    out += &fit(
        "private val format = Json {
    ignoreUnknownKeys = true
    explicitNulls = false
}

fun %top%FromJson(text: String): %Top% = format.decodeFromString<%Top%>(text)

fun %top%ToJson(value: %Top%): String = format.encodeToString<%Top%>(value)
",
        model,
        &root,
    );
    for class in model.classes.iter().rev() {
        let names = field_names(class, camel, RESERVED);
        let fields = lines(named(&names, &class.fields).map(|(name, field)| {
            let key = if *name == field.key { String::new() } else { format!("@SerialName({}) ", quote(&field.key, Escape::Four, "$")) };
            let empty = if field.kind.required().1 { " = null" } else { "" };
            format!("    {key}val {name}: {}{empty},", NAMES.of(&field.kind, model))
        }));
        out += &format!("\n@Serializable\ndata class {}(\n{fields})\n", class.name);
    }
    out
}

// ---------------------------------------------------------------- Objective-C

/// Names that begin with these words would change who owns the value.
fn objc_name(words: &[String]) -> String {
    let owned = words.first().is_some_and(|w| ["alloc", "copy", "init", "mutable", "new"].contains(&w.as_str()));
    if owned { format!("the{}", pascal(words)) } else { camel(words) }
}

pub fn objective_c(model: &Model) -> String {
    const NAMES: Names = Names {
        any: "id",
        bool: "NSNumber *",
        int: "NSNumber *",
        double: "NSNumber *",
        text: "NSString *",
        list: "NSArray<$> *",
        map: "NSDictionary<NSString *, $> *",
        ..BASE
    };
    const RESERVED: &str = "auto autorelease bool break bycopy byref case char class const continue dealloc debugDescription default \
        description do double else enum extern float for goto hash id if in inline inout int isProxy jsonDictionary long nil nonnull \
        nullable oneway out register release restrict retain retainCount return self short signed sizeof static struct super superclass \
        switch typedef union unsigned void volatile while zone";
    fn type_name(kind: &Type, model: &Model) -> String {
        match kind {
            Type::Class(index) => format!("{} *", model.classes[*index].name),
            Type::List(inner) => NAMES.list.replace('$', &type_name(inner, model)),
            Type::Map(inner) => NAMES.map.replace('$', &type_name(inner, model)),
            Type::Opt(inner) => type_name(inner, model),
            other => NAMES.of(other, model),
        }
    }
    /// `convert` turns one object into another; the helpers apply it to every entry.
    fn change(kind: &Type, value: &str, depth: usize, convert: &dyn Fn(usize, &str) -> String) -> String {
        let item = format!("item{depth}");
        let each = |inner: &Type| format!("^id(id {item}) {{ return {}; }}", change(inner, &item, depth + 1, convert));
        match kind {
            _ if !kind.has_class() => value.to_owned(),
            Type::Class(index) => convert(*index, value),
            Type::List(inner) => format!("MapArray({value}, {})", each(inner)),
            Type::Map(inner) => format!("MapDictionary({value}, {})", each(inner)),
            Type::Opt(inner) => format!("{value} == NSNull.null ? {value} : {}", change(inner, value, depth, convert)),
            _ => value.to_owned(),
        }
    }
    let read = |index: usize, value: &str| format!("[[{} alloc] initWithDictionary:{value}]", model.classes[index].name);
    let write = |_: usize, value: &str| format!("[{value} jsonDictionary]");
    let flat = type_name(&without_empty_entries(&model.root), model);
    // `NSArray<Item *> *` ends with a star, `id` does not.
    let space = if flat.ends_with('*') { "" } else { " " };
    let mut out = String::from("#import <Foundation/Foundation.h>\n\nNS_ASSUME_NONNULL_BEGIN\n\n");
    let mut bodies = String::new();
    for class in &model.classes {
        let names = field_names(class, objc_name, RESERVED);
        let (mut fields, mut reads, mut writes) = (String::new(), String::new(), String::new());
        for (name, field) in named(&names, &class.fields) {
            let (kind, optional) = field.kind.required();
            let shown = type_name(&without_empty_entries(kind), model);
            let gap = if shown.ends_with('*') { "" } else { " " };
            let how = if matches!(kind, Type::Text) { "copy" } else { "strong" };
            fields += &format!("@property (nonatomic, {how}{}) {shown}{gap}{name};\n", if optional { ", nullable" } else { "" });
            let raw = format!("dictionary[@{}]", quote(&field.key, Escape::Octal, ""));
            let value = if optional { format!("ValueOrNil({raw})") } else { raw };
            reads += &match (optional, kind.has_class()) {
                (true, true) => format!("        _{name} = {value} ? {} : nil;\n", change(kind, &value, 1, &read)),
                _ => format!("        _{name} = {};\n", change(kind, &value, 1, &read)),
            };
            let own = format!("self.{name}");
            let value = change(kind, &own, 1, &write);
            let key = quote(&field.key, Escape::Octal, "");
            writes += &match optional {
                true => format!("    if ({own}) dictionary[@{key}] = {value};\n"),
                false => format!("    dictionary[@{key}] = {value};\n"),
            };
        }
        let name = &class.name;
        out += &format!(
            "@interface {name} : NSObject\n{fields}- (instancetype)initWithDictionary:(NSDictionary<NSString *, id> *)dictionary;\n- (NSDictionary<NSString *, id> *)jsonDictionary;\n@end\n\n"
        );
        bodies += &format!(
            "
@implementation {name}

- (instancetype)initWithDictionary:(NSDictionary<NSString *, id> *)dictionary {{
    if (self = [super init]) {{
{reads}    }}
    return self;
}}

- (NSDictionary<NSString *, id> *)jsonDictionary {{
    NSMutableDictionary<NSString *, id> *dictionary = [NSMutableDictionary dictionary];
{writes}    return dictionary;
}}

@end
"
        );
    }
    let helpers = "
static id _Nullable ValueOrNil(id _Nullable value) {
    return value == NSNull.null ? nil : value;
}

static NSArray *MapArray(NSArray *list, id (^convert)(id)) {
    NSMutableArray *result = [NSMutableArray arrayWithCapacity:list.count];
    for (id item in list) [result addObject:convert(item)];
    return result;
}

static NSDictionary *MapDictionary(NSDictionary *dictionary, id (^convert)(id)) {
    NSMutableDictionary *result = [NSMutableDictionary dictionaryWithCapacity:dictionary.count];
    for (id key in dictionary) result[key] = convert(dictionary[key]);
    return result;
}
";
    let root = "
%Root%_Nullable %Top%FromJSON(NSData *data, NSError **error) {
    id object = [NSJSONSerialization JSONObjectWithData:data options:NSJSONReadingFragmentsAllowed error:error];
    return object ? %read% : nil;
}

NSData *_Nullable %Top%ToJSON(%Root%value, NSError **error) {
    return [NSJSONSerialization dataWithJSONObject:%write% options:NSJSONWritingFragmentsAllowed error:error];
}
"
    .replace("%read%", &change(&model.root, "object", 1, &read))
    .replace("%write%", &change(&model.root, "value", 1, &write));
    let root = fit(&root, model, &format!("{flat}{space}"));
    format!("{out}NS_ASSUME_NONNULL_END\n\n#pragma clang diagnostic ignored \"-Wunused-function\"\n{helpers}{bodies}{root}")
}

// ---------------------------------------------------------------- Rust

pub fn rust(model: &Model) -> String {
    const NAMES: Names = Names {
        any: "serde_json::Value",
        bool: "bool",
        int: "i64",
        double: "f64",
        text: "String",
        list: "Vec<$>",
        map: "HashMap<String, $>",
        opt: "Option<$>",
        loose: false,
        ..BASE
    };
    const RESERVED: &str = "abstract as async await become box break const continue crate do dyn else enum extern false final fn for gen if \
        impl in let loop macro match mod move mut override priv pub ref return self static struct super trait true try type typeof unsafe \
        unsized use virtual where while yield";
    let root = NAMES.of(&model.root, model);
    let mut out = String::from("use serde::{Deserialize, Serialize};\n");
    if model.uses(&|t| matches!(t, Type::Map(_))) {
        out += "use std::collections::HashMap;\n";
    }
    if !model.is_class() {
        out += &fit("\npub type %Top% = %Root%;\n", model, &root);
    }
    for class in model.classes.iter().rev() {
        let names = field_names(class, snake, RESERVED);
        let fields = lines(named(&names, &class.fields).map(|(name, field)| {
            let mut marks = vec![];
            if *name != field.key {
                marks.push(format!("rename = {}", quote(&field.key, Escape::Braces, "")));
            }
            if field.kind.required().1 {
                marks.push("skip_serializing_if = \"Option::is_none\"".into());
            }
            let mark = if marks.is_empty() { String::new() } else { format!("    #[serde({})]\n", marks.join(", ")) };
            format!("{mark}    pub {name}: {},", NAMES.of(&field.kind, model))
        }));
        out += &format!("\n#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]\npub struct {} {{\n{fields}}}\n", class.name);
    }
    out + &fit(
        "
pub fn parse_%snake%(json: &str) -> serde_json::Result<%Top%> {
    serde_json::from_str(json)
}

pub fn write_%snake%(value: &%Top%) -> serde_json::Result<String> {
    serde_json::to_string(value)
}
",
        model,
        &root,
    )
}
