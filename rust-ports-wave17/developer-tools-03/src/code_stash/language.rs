//! A guess at the language of a piece of code. The person can always choose another one.

pub const UNKNOWN: &str = "Unknown";

/// The languages of the filter, with their names in Markdown code blocks.
pub const LANGUAGES: [(&str, &str); 21] = [
    ("C", "c"),
    ("C++", "cpp"),
    ("C#", "csharp"),
    ("CSS", "css"),
    ("Elixir", "elixir"),
    ("ENV", "bash"),
    ("Go", "go"),
    ("HTML", "html"),
    ("Java", "java"),
    ("JavaScript", "javascript"),
    ("JSON", "json"),
    ("Kotlin", "kotlin"),
    ("PHP", "php"),
    ("Properties", "properties"),
    ("Python", "python"),
    ("Ruby", "ruby"),
    ("Rust", "rust"),
    ("Scala", "scala"),
    ("SQL", "sql"),
    ("Swift", "swift"),
    ("TypeScript", "typescript"),
];

pub fn mark(language: &str) -> &'static str {
    LANGUAGES.iter().find(|(name, _)| *name == language).map_or("", |(_, mark)| mark)
}

/// Signs of a language and how much each of them says.
const SIGNS: [(&str, &[(&str, u32)]); 16] = [
    ("C", &[("#include <st", 4), ("#include <", 2), ("printf(", 2), ("int main(", 2), ("malloc(", 3), ("->", 1), ("typedef struct", 4)]),
    ("C++", &[("#include <iostream>", 5), ("std::", 4), ("cout <<", 4), ("template <", 3), ("template<", 3), ("nullptr", 3), ("#include <", 2), ("int main(", 1)]),
    ("C#", &[("using System", 5), ("namespace ", 2), ("Console.Write", 5), ("public class ", 1), ("string ", 1), ("{ get;", 4), ("var ", 1)]),
    ("CSS", &[("@media", 4), ("px;", 2), ("color:", 2), ("margin:", 2), ("padding:", 2), ("display:", 3), ("font-", 1), ("@import url", 3)]),
    ("Elixir", &[("defmodule ", 6), ("defp ", 4), ("|>", 2), ("def ", 1), (" do\n", 1), ("IO.puts", 4), ("%{", 2)]),
    ("Go", &[("package ", 3), ("func ", 3), (":= ", 2), ("fmt.", 3), ("import (", 3), ("interface{}", 2), ("err != nil", 4)]),
    ("Java", &[("public static void main", 6), ("System.out.", 5), ("import java", 5), ("public class ", 2), ("private ", 1), ("@Override", 3), ("new ArrayList", 3)]),
    ("JavaScript", &[("const ", 2), ("let ", 1), ("=> ", 2), ("console.log(", 4), ("function ", 2), ("require(", 3), ("===", 2), ("document.", 3), ("import ", 1), ("export ", 1), ("async ", 1)]),
    ("Kotlin", &[("fun ", 4), ("val ", 2), ("println(", 1), ("data class ", 5), ("var ", 1), ("?: ", 2), ("when (", 2), ("import kotlin", 5)]),
    ("Python", &[("def ", 2), ("):\n", 3), ("import ", 1), ("from ", 1), ("self.", 2), ("elif ", 4), ("print(", 2), ("if __name__", 6), ("None", 2), ("lambda ", 1)]),
    ("Ruby", &[("def ", 1), ("\nend", 3), ("puts ", 4), ("require '", 4), (".each do", 5), ("attr_", 5), ("@", 1), ("nil", 1), ("module ", 1)]),
    ("Rust", &[("fn ", 4), ("let mut ", 5), ("impl ", 4), ("println!", 5), ("pub ", 2), ("use std::", 5), ("&str", 3), ("match ", 1), ("let ", 1), ("-> ", 1), ("::<", 2)]),
    ("Scala", &[("object ", 3), ("def ", 1), ("val ", 2), ("extends App", 6), ("case class ", 6), ("import scala", 6), ("trait ", 2), ("=> ", 1), (": Unit", 3)]),
    ("Swift", &[("func ", 2), ("let ", 1), ("var ", 1), ("import Foundation", 6), ("import SwiftUI", 6), ("guard ", 4), ("print(", 1), ("if let ", 2), ("-> ", 1), ("some View", 5)]),
    ("TypeScript", &[("interface ", 3), (": string", 4), (": number", 4), (": boolean", 4), ("const ", 1), ("=> ", 1), ("type ", 1), ("import ", 1), ("export ", 1), (" as const", 4), ("enum ", 1), ("Promise<", 3), ("readonly ", 2)]),
    ("PHP", &[("<?php", 10), ("$this->", 5), ("echo ", 2), ("function ", 1), ("<?=", 6)]),
];

const SQL: [&str; 8] = ["select ", "insert into ", "update ", "delete from ", "create table ", "alter table ", "drop table ", "with "];

/// `KEY=value` or `key.name = value` on every line that says something.
fn settings(code: &str) -> Option<&'static str> {
    let mut lines = code.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#') && !line.starts_with('!')).peekable();
    lines.peek()?;
    let mut shouting = true;
    for line in lines {
        let (key, _) = line.split_once('=')?;
        let key = key.trim();
        let key = key.strip_prefix("export ").unwrap_or(key);
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) {
            return None;
        }
        shouting &= key.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    }
    Some(if shouting { "ENV" } else { "Properties" })
}

pub fn detect(code: &str) -> &'static str {
    let code = code.trim();
    if code.is_empty() {
        return UNKNOWN;
    }
    if code.starts_with(['{', '[']) && serde_json::from_str::<serde_json::Value>(code).is_ok() {
        return "JSON";
    }
    // The first part is enough and keeps imports of large files quick.
    let head = tezbar_port_kit::ui::bounded(code, 20_000);
    let small = head.to_lowercase();
    if small.starts_with("<?php") {
        return "PHP";
    }
    if small.starts_with("<!doctype html") || ["<html", "<div", "<body", "<head", "<script", "<p>", "<span", "<ul"].iter().any(|tag| small.starts_with(tag)) {
        return "HTML";
    }
    if let Some(found) = settings(&head) {
        return found;
    }
    let sentence = small.lines().find(|line| !line.trim().is_empty() && !line.trim().starts_with("--")).unwrap_or_default().trim().to_owned() + " ";
    let asks = [" from ", " set ", " values", "(", " as ", " table ", " into ", "* "].iter().any(|word| small.replace('\n', " ").contains(word));
    if SQL.iter().any(|start| sentence.starts_with(start)) && asks && !sentence.contains("open(") {
        return "SQL";
    }
    let head = head + "\n";
    let mut best = (UNKNOWN, 2);
    for (language, signs) in SIGNS {
        let score: u32 = signs.iter().filter(|(sign, _)| head.contains(sign)).map(|(_, weight)| weight).sum();
        if score > best.1 {
            best = (language, score);
        }
    }
    best.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typical_code_is_recognized() {
        for (language, code) in [
            ("C", "#include <stdio.h>\nint main(void) {\n  printf(\"hi\");\n}"),
            ("C++", "#include <iostream>\nint main() { std::cout << 1; }"),
            ("C#", "using System;\nclass A { static void Main() { Console.WriteLine(1); } }"),
            ("CSS", ".card {\n  display: flex;\n  margin: 0 4px;\n}"),
            ("Elixir", "defmodule A do\n  def b(c), do: c |> IO.puts\nend"),
            ("ENV", "# keys\nAPI_KEY=abc\nexport PORT=3000"),
            ("Go", "package main\n\nfunc main() {\n\tfmt.Println(1)\n}"),
            ("HTML", "<!DOCTYPE html>\n<html></html>"),
            ("Java", "public class A {\n  public static void main(String[] a) { System.out.println(1); }\n}"),
            ("JavaScript", "const a = (b) => { console.log(b) }"),
            ("JSON", "{\"a\": [1, 2]}"),
            ("Kotlin", "data class A(val b: Int)\nfun main() { println(1) }"),
            ("PHP", "<?php echo $this->name;"),
            ("Properties", "server.port = 80\napp.name=Привет"),
            ("Python", "def a(self):\n    print(1)\n"),
            ("Ruby", "[1].each do |a|\n  puts a\nend"),
            ("Rust", "fn main() {\n    let mut a = 1;\n    println!(\"{a}\");\n}"),
            ("Scala", "object A extends App {\n  val b = 1\n}"),
            ("SQL", "-- all\nselect *\nfrom users"),
            ("Swift", "import SwiftUI\nstruct A: View { var body: some View { Text(\"a\") } }"),
            ("TypeScript", "interface A { name: string }\nexport const a = (b: number): boolean => true"),
        ] {
            assert_eq!(detect(code), language, "{code}");
            assert!(!mark(language).is_empty());
        }
    }

    #[test]
    fn plain_text_has_no_language() {
        for text in ["", "Привет 👋", "just a few words", "{not json"] {
            assert_eq!(detect(text), UNKNOWN, "{text}");
        }
        detect(&"я = 1\n".repeat(20_000));
    }
}
