//! TypeScript, Flow, JavaScript, PropTypes, Python, Ruby, Pike and Elm.
use super::{
    model::{camel, field_names, snake, Class, Model, Type},
    write::{fit, lines, lower_first, named, quote, Escape, Names, BASE},
};

const SCRIPT: Names = Names {
    any: "any",
    bool: "boolean",
    int: "number",
    double: "number",
    text: "string",
    list: "$[]",
    map: "{ [key: string]: $ }",
    opt: "$ | null",
    union: Some(("", " | ", "")),
    ..BASE
};

/// A key of an object, quoted only when it has to be.
fn property(key: &str) -> String {
    let plain = !key.starts_with(|c: char| c.is_ascii_digit()) && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    if plain && !key.is_empty() { key.to_owned() } else { quote(key, Escape::Four, "") }
}

/// `id: number;` for every field, each line with `indent` before and `end` after it.
fn properties(class: &Class, model: &Model, indent: &str, end: &str) -> String {
    lines(class.fields.iter().map(|field| {
        let mark = if field.kind.required().1 { "?" } else { "" };
        format!("{indent}{}{mark}: {}{end}", property(&field.key), SCRIPT.of(&field.kind, model))
    }))
}

pub fn typescript(model: &Model) -> String {
    let root = SCRIPT.of(&model.root, model);
    let mut out = fit("// const value = Convert.to%Top%(json);\n// const json = Convert.%top%ToJson(value);\n\n", model, &root);
    if !model.is_class() {
        out += &fit("export type %Top% = %Root%;\n\n", model, &root);
    }
    for class in model.classes.iter().rev() {
        out += &format!("export interface {} {{\n{}}}\n\n", class.name, properties(class, model, "    ", ";"));
    }
    out + &fit(
        "export class Convert {
    public static to%Top%(json: string): %Top% {
        return JSON.parse(json);
    }

    public static %top%ToJson(value: %Top%): string {
        return JSON.stringify(value);
    }
}
",
        model,
        &root,
    )
}

pub fn flow(model: &Model) -> String {
    let root = SCRIPT.of(&model.root, model);
    let mut out = String::from("// @flow\n\n");
    if !model.is_class() {
        out += &fit("export type %Top% = %Root%;\n\n", model, &root);
    }
    for class in model.classes.iter().rev() {
        out += &format!("export type {} = {{\n{}  ...\n}};\n\n", class.name, properties(class, model, "  ", ","));
    }
    out + &fit(
        "export function to%Top%(json: string): %Top% {
  return JSON.parse(json);
}

export function %top%ToJson(value: %Top%): string {
  return JSON.stringify(value);
}
",
        model,
        &root,
    )
}

pub fn javascript(model: &Model) -> String {
    let root = SCRIPT.of(&model.root, model);
    let mut out = String::new();
    if !model.is_class() {
        out += &fit("/** @typedef {%Root%} %Top% */\n\n", model, &root);
    }
    for class in model.classes.iter().rev() {
        // A key must not end the comment it stands in.
        let fields = properties(class, model, " *   ", ",").replace("*/", "*\\/");
        out += &format!("/**\n * @typedef {{{{\n{fields} * }}}} {}\n */\n\n", class.name);
    }
    out + &fit(
        "/**
 * @param {string} json
 * @returns {%Top%}
 */
function to%Top%(json) {
  return JSON.parse(json);
}

/**
 * @param {%Top%} value
 * @returns {string}
 */
function %top%ToJson(value) {
  return JSON.stringify(value);
}

module.exports = { to%Top%, %top%ToJson };
",
        model,
        &root,
    )
}

pub fn prop_types(model: &Model) -> String {
    const NAMES: Names = Names {
        any: "PropTypes.any",
        bool: "PropTypes.bool",
        int: "PropTypes.number",
        double: "PropTypes.number",
        text: "PropTypes.string",
        list: "PropTypes.arrayOf($)",
        map: "PropTypes.objectOf($)",
        union: Some(("PropTypes.oneOfType([", ", ", "])")),
        ..BASE
    };
    let mut out = String::from("import PropTypes from \"prop-types\";\n\n");
    for class in &model.classes {
        let fields = lines(class.fields.iter().map(|field| {
            let mark = if field.kind.required().1 { "" } else { ".isRequired" };
            format!("  {}: {}{mark},", property(&field.key), NAMES.of(&field.kind, model))
        }));
        out += &format!("export const {} = PropTypes.shape({{\n{fields}}});\n\n", class.name);
    }
    let root = NAMES.of(&model.root, model);
    if !model.is_class() {
        out += &fit("export const %Top% = %Root%;\n\n", model, &root);
    }
    out + &fit("export default %Top%;\n", model, &root)
}

// ---------------------------------------------------------------- Python

pub fn python(model: &Model) -> String {
    const NAMES: Names = Names {
        any: "Any",
        bool: "bool",
        int: "int",
        double: "float",
        text: "str",
        list: "List[$]",
        map: "Dict[str, $]",
        opt: "Optional[$]",
        union: Some(("Union[", ", ", "]")),
        plain_unions_only: true,
        ..BASE
    };
    const RESERVED: &str = "False None True and as assert async await break class continue def del elif else except finally for from \
        global if import in is lambda nonlocal not or pass raise return try while with yield from_dict to_dict";
    fn read(kind: &Type, value: &str, depth: usize, model: &Model) -> String {
        let item = format!("item{depth}");
        match kind {
            _ if !kind.has_class() => value.to_owned(),
            Type::Class(index) => format!("{}.from_dict({value})", model.classes[*index].name),
            Type::List(inner) => format!("[{} for {item} in {value}]", read(inner, &item, depth + 1, model)),
            Type::Map(inner) => {
                format!("{{key: {} for key, {item} in {value}.items()}}", read(inner, &item, depth + 1, model))
            }
            Type::Opt(inner) => format!("None if {value} is None else {}", read(inner, value, depth, model)),
            _ => value.to_owned(),
        }
    }
    fn write(kind: &Type, value: &str, depth: usize) -> String {
        let item = format!("item{depth}");
        match kind {
            _ if !kind.has_class() => value.to_owned(),
            Type::Class(_) => format!("{value}.to_dict()"),
            Type::List(inner) => format!("[{} for {item} in {value}]", write(inner, &item, depth + 1)),
            Type::Map(inner) => format!("{{key: {} for key, {item} in {value}.items()}}", write(inner, &item, depth + 1)),
            Type::Opt(inner) => format!("None if {value} is None else {}", write(inner, value, depth)),
            _ => value.to_owned(),
        }
    }
    let mut out = String::from(
        "from __future__ import annotations\n\nimport json\nfrom dataclasses import dataclass\nfrom typing import Any, Dict, List, Optional, Union\n\n\n",
    );
    for class in &model.classes {
        let names = field_names(class, snake, RESERVED);
        let all: Vec<_> = named(&names, &class.fields).collect();
        // A field with a default has to stand after the ones without.
        let (optional, required): (Vec<_>, Vec<_>) = all.iter().partition(|(_, f)| f.kind.required().1);
        let mut fields = lines(required.iter().map(|(name, f)| format!("    {name}: {}", NAMES.of(&f.kind, model))));
        fields += &lines(optional.iter().map(|(name, f)| format!("    {name}: {} = None", NAMES.of(&f.kind, model))));
        let reads = lines(all.iter().map(|(name, field)| {
            let key = quote(&field.key, Escape::Four, "");
            let value = if field.kind.required().1 { format!("data.get({key})") } else { format!("data[{key}]") };
            format!("            {name}={},", read(&field.kind, &value, 1, model))
        }));
        let writes = lines(all.iter().map(|(name, field)| {
            let (kind, optional) = field.kind.required();
            let line = format!("data[{}] = {}", quote(&field.key, Escape::Four, ""), write(kind, &format!("self.{name}"), 1));
            if optional { format!("        if self.{name} is not None:\n            {line}") } else { format!("        {line}") }
        }));
        let name = &class.name;
        out += &format!(
            "@dataclass
class {name}:
{fields}
    @staticmethod
    def from_dict(data: Any) -> {name}:
        return {name}(
{reads}        )

    def to_dict(self) -> Dict[str, Any]:
        data: Dict[str, Any] = {{}}
{writes}        return data


"
        );
    }
    let root = NAMES.of(&model.root, model);
    if !model.is_class() {
        out += &fit("%Top% = %Root%\n\n\n", model, &root);
    }
    let body = "def %snake%_from_json(text: str) -> %Top%:
    data = json.loads(text)
    return %read%


def %snake%_to_json(value: %Top%) -> str:
    return json.dumps(%write%, ensure_ascii=False)
";
    let body = body.replace("%read%", &read(&model.root, "data", 1, model)).replace("%write%", &write(&model.root, "value", 1));
    out + &fit(&body, model, &root)
}

// ---------------------------------------------------------------- Ruby

pub fn ruby(model: &Model) -> String {
    const RESERVED: &str = "class clone display dup extend freeze hash initialize inspect itself method methods object_id self send tap \
        then to_data";
    fn read(kind: &Type, value: &str, depth: usize, model: &Model) -> String {
        let item = format!("item{depth}");
        match kind {
            _ if !kind.has_class() => value.to_owned(),
            Type::Class(index) => format!("{}.from_data({value})", model.classes[*index].name),
            Type::List(inner) => format!("{value}.map {{ |{item}| {} }}", read(inner, &item, depth + 1, model)),
            Type::Map(inner) => format!("{value}.transform_values {{ |{item}| {} }}", read(inner, &item, depth + 1, model)),
            Type::Opt(inner) => format!("({value} && {})", read(inner, value, depth, model)),
            _ => value.to_owned(),
        }
    }
    fn write(kind: &Type, value: &str, depth: usize) -> String {
        let item = format!("item{depth}");
        match kind {
            _ if !kind.has_class() => value.to_owned(),
            Type::Class(_) => format!("{value}.to_data"),
            Type::List(inner) => format!("{value}.map {{ |{item}| {} }}", write(inner, &item, depth + 1)),
            Type::Map(inner) => format!("{value}.transform_values {{ |{item}| {} }}", write(inner, &item, depth + 1)),
            Type::Opt(inner) => format!("({value} && {})", write(inner, value, depth)),
            _ => value.to_owned(),
        }
    }
    const HEAD: &str = "# value = %Top%Json.parse(json)\n# json = %Top%Json.dump(value)\n\nrequire \"json\"\n\nmodule %Top%Json\n";
    let mut out = fit(HEAD, model, "");
    for class in &model.classes {
        let names = field_names(class, snake, RESERVED);
        let fields = lines(names.iter().map(|name| format!("    attr_accessor :{name}")));
        let reads = lines(named(&names, &class.fields).map(|(name, field)| {
            let value = format!("data[{}]", quote(&field.key, Escape::Four, "#"));
            format!("      value.{name} = {}", read(&field.kind, &value, 1, model))
        }));
        let writes = lines(named(&names, &class.fields).map(|(name, field)| {
            format!("        {} => {},", quote(&field.key, Escape::Four, "#"), write(&field.kind, &format!("@{name}"), 1))
        }));
        out += &format!(
            "  class {}
{fields}
    def self.from_data(data)
      value = new
{reads}      value
    end

    def to_data
      {{
{writes}      }}.compact
    end
  end

",
            class.name
        );
    }
    out + &format!(
        "  def self.parse(text)
    data = JSON.parse(text)
    {}
  end

  def self.dump(value)
    JSON.generate({})
  end
end
",
        read(&model.root, "data", 1, model),
        write(&model.root, "value", 1)
    )
}

// ---------------------------------------------------------------- Pike

pub fn pike(model: &Model) -> String {
    // true, false and null are objects in Pike's JSON module, so fields that hold them are mixed.
    const NAMES: Names = Names {
        any: "mixed",
        bool: "mixed",
        int: "int",
        double: "int|float",
        text: "string",
        list: "array($)",
        map: "mapping(string:$)",
        ..BASE
    };
    const RESERVED: &str = "array break case catch class constant continue default do else enum extern final float for foreach function \
        gauge global if import inherit inline int lambda local mapping mixed multiset nomask object optional predef private program \
        protected public return sscanf static string switch typedef typeof variant void while encode_json json";
    fn read(kind: &Type, value: &str, depth: usize, model: &Model) -> String {
        let item = format!("item{depth}");
        match kind {
            _ if !kind.has_class() => value.to_owned(),
            Type::Class(index) => format!("{}_from_json({value})", model.classes[*index].name),
            Type::List(inner) | Type::Map(inner) => {
                format!("map({value}, lambda(mixed {item}) {{ return {}; }})", read(inner, &item, depth + 1, model))
            }
            Type::Opt(inner) => format!("{value} == Val.null ? Val.null : {}", read(inner, value, depth, model)),
            _ => value.to_owned(),
        }
    }
    let mut out = String::new();
    for class in &model.classes {
        let (name, names) = (&class.name, field_names(class, snake, RESERVED));
        let fields = lines(named(&names, &class.fields).map(|(field_name, field)| match field.kind.required() {
            (_, true) => format!("    mixed {field_name} = Val.null;"),
            // An entry can be null, which only `mixed` holds.
            (kind, _) if kind.has(&|t| matches!(t, Type::Opt(_))) => format!("    mixed {field_name};"),
            (kind, _) => format!("    {} {field_name};", NAMES.of(kind, model)),
        }));
        let writes = lines(named(&names, &class.fields).map(|(field_name, field)| {
            format!("            {} : {field_name},", quote(&field.key, Escape::Four, ""))
        }));
        let reads = lines(named(&names, &class.fields).map(|(field_name, field)| {
            let key = quote(&field.key, Escape::Four, "");
            match field.kind.required() {
                (_, true) => {
                    let value = read(&field.kind, &format!("json[{key}]"), 1, model);
                    format!("    if (has_index(json, {key}))\n        value->{field_name} = {value};")
                }
                (kind, _) => format!("    value->{field_name} = {};", read(kind, &format!("json[{key}]"), 1, model)),
            }
        }));
        out += &format!(
            "class {name} {{
{fields}
    string encode_json(int|void flags) {{
        return Standards.JSON.encode(([
{writes}        ]), flags);
    }}
}}

{name} {name}_from_json(mixed json) {{
    {name} value = {name}();
{reads}    return value;
}}

"
        );
    }
    out + &fit(
        &format!(
            "%Root% parse_%snake%(string text) {{
    mixed data = Standards.JSON.decode(text);
    return {};
}}

string dump_%snake%(%Root% value) {{
    return Standards.JSON.encode(value);
}}
",
            read(&model.root, "data", 1, model)
        ),
        model,
        &NAMES.of(&model.root, model),
    )
}

// ---------------------------------------------------------------- Elm

pub fn elm(model: &Model) -> String {
    const NAMES: Names = Names {
        any: "E.Value",
        bool: "Bool",
        int: "Int",
        double: "Float",
        text: "String",
        list: "(List $)",
        map: "(Dict String $)",
        opt: "(Maybe $)",
        loose: false,
        ..BASE
    };
    const RESERVED: &str = "as case else exposing if import in let module of port then type where";
    fn decoder(kind: &Type, model: &Model) -> String {
        match kind {
            Type::Any | Type::Union(_) => "D.value".into(),
            Type::Bool => "D.bool".into(),
            Type::Int => "D.int".into(),
            Type::Double => "D.float".into(),
            Type::Text => "D.string".into(),
            Type::List(inner) => format!("(D.list {})", decoder(inner, model)),
            Type::Map(inner) => format!("(D.dict {})", decoder(inner, model)),
            Type::Opt(inner) => format!("(D.nullable {})", decoder(inner, model)),
            Type::Class(index) => format!("{}Decoder", lower_first(&model.classes[*index].name)),
        }
    }
    fn encoder(kind: &Type, model: &Model) -> String {
        match kind {
            Type::Any | Type::Union(_) => "identity".into(),
            Type::Bool => "E.bool".into(),
            Type::Int => "E.int".into(),
            Type::Double => "E.float".into(),
            Type::Text => "E.string".into(),
            Type::List(inner) => format!("(E.list {})", encoder(inner, model)),
            Type::Map(inner) => format!("(E.dict identity {})", encoder(inner, model)),
            Type::Opt(inner) => format!("(encodeMaybe {})", encoder(inner, model)),
            Type::Class(index) => format!("encode{}", model.classes[*index].name),
        }
    }
    /// Without the brackets that are only needed inside another type.
    fn outer(text: String) -> String {
        text.strip_prefix('(').and_then(|t| t.strip_suffix(')')).map(str::to_owned).unwrap_or(text)
    }
    let root = outer(NAMES.of(&model.root, model));
    let mut out = fit(
        "-- Needs: elm install elm/json, elm install NoRedInk/elm-json-decode-pipeline
-- Read with D.decodeString %top%Decoder text, write with E.encode 0 (encode%Top% value)


module %Top% exposing (..)

import Dict exposing (Dict)
import Json.Decode as D
import Json.Decode.Pipeline exposing (optional, required)
import Json.Encode as E
",
        model,
        &root,
    );
    if !model.is_class() {
        let text = format!(
            "\n\ntype alias %Top% =\n    %Root%\n\n\n%top%Decoder : D.Decoder %Top%\n%top%Decoder =\n    {}\n\n\nencode%Top% : %Top% -> E.Value\nencode%Top% =\n    {}\n",
            outer(decoder(&model.root, model)),
            outer(encoder(&model.root, model))
        );
        out += &fit(&text, model, &root);
    }
    for class in model.classes.iter().rev() {
        let names = field_names(class, camel, RESERVED);
        let (name, lower) = (&class.name, lower_first(&class.name));
        let row = |index: usize, open: &str, text: String| format!("{}{text}\n", if index == 0 { open } else { ", " });
        let (mut fields, mut reads, mut writes) = (String::new(), String::new(), String::new());
        for (index, (field_name, field)) in named(&names, &class.fields).enumerate() {
            let key = quote(&field.key, Escape::Braces, "");
            fields += &format!("    {}", row(index, "{ ", format!("{field_name} : {}", outer(NAMES.of(&field.kind, model)))));
            reads += &match field.kind.required().1 {
                true => format!("        |> optional {key} {} Nothing\n", decoder(&field.kind, model)),
                false => format!("        |> required {key} {}\n", decoder(&field.kind, model)),
            };
            let call = format!("{} value.{field_name}", outer(encoder(&field.kind, model)));
            writes += &format!("        {}", row(index, "[ ", format!("( {key}, {call} )")));
        }
        out += &format!(
            "

type alias {name} =
{fields}    }}


{lower}Decoder : D.Decoder {name}
{lower}Decoder =
    D.succeed {name}
{reads}

encode{name} : {name} -> E.Value
encode{name} value =
    E.object
{writes}        ]
"
        );
    }
    if model.uses(&|t| matches!(t, Type::Opt(_))) {
        out += "

encodeMaybe : (a -> E.Value) -> Maybe a -> E.Value
encodeMaybe encode value =
    Maybe.withDefault E.null (Maybe.map encode value)
";
    }
    out
}
