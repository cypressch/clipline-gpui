use super::*;
use super::rules::RULES;


    fn code_lang(text: &str) -> Option<String> {
        match detect(Kind::Text, text) {
            Detection::Code(language) => Some(language.unwrap_or_default()),
            Detection::Text => None,
        }
    }

    fn assert_lang(text: &str, expected: &str) {
        assert_eq!(code_lang(text).as_deref(), Some(expected), "{text}");
    }

    fn assert_code_unknown(text: &str) {
        assert_eq!(code_lang(text).as_deref(), Some(""), "{text}");
    }

    fn assert_text(text: &str) {
        assert_eq!(detect(Kind::Text, text), Detection::Text, "{text}");
    }

    #[test]
    fn common_languages_are_recognized() {
        assert_lang("pub fn show() {\r\n\tprintln!(\"中文🧪\");\r\n}\r\n", "rust");
        assert_lang("def total(values):\n    return sum(values)\n", "python");
        assert_lang("package main\nfunc main() {\n}\n", "go");
        assert_lang("#include <stdio.h>\nint main(void) {\n    return 0;\n}\n", "c");
        assert_lang("#include <iostream>\nint main() {\n    std::cout << 1;\n}\n", "cpp");
        assert_lang("public class App {\n    public static void main(String[] args) {\n    }\n}\n", "java");
        assert_lang("<?php\nfunction title() {\n    return '中文';\n}\n", "php");
        assert_lang("#!/usr/bin/env bash\nset -eu\nprintf '%s\\n' '中文'\n", "bash");
        assert_lang("SELECT id, name FROM users WHERE active = 1 ORDER BY id;", "sql");
        assert_lang("<entry key=\"demo\">值</entry>", "xml");
        assert_lang("<config>\n  <entry key=\"a\">1</entry>\n  <entry key=\"b\">2</entry>\n</config>", "xml");
        assert_lang("<div class=\"card\">\n  <span>hello</span>\n</div>", "html");
        assert_lang("const total = items.reduce((a, b) => a + b, 0);\nconsole.log(total);", "javascript");
        assert_lang("interface User { name: string; }\nconst greet = (u: User): string => `Hi ${u.name}`;", "typescript");
        assert_lang("fun main() {\n    val message = \"hello\"\n    println(message)\n}", "kotlin");
        assert_lang("struct Demo {\n    let name: String\n}", "swift");
        assert_lang("public class Demo {\n    public int Value { get; set; }\n}", "csharp");
        assert_lang("server:\n  host: 127.0.0.1\n  port: 8080\n", "yaml");
        assert_lang("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n", "toml");
    }

    #[test]
    fn broader_languages_and_rules_resolve() {
        let syntaxes = syntax_set();
        for id in RULES.iter().map(|rule| rule.id).chain(["yaml", "toml", "ini", "make", "dockerfile"]) {
            assert!(resolve_syntax(&syntaxes, id).is_some(), "规则语言 {id} 没有对应语法");
        }
        assert_lang("def total(values)\n  values.sum\nend\n", "ruby");
        assert_lang("-- note\nlocal x = 1\nif x then print(x) end\n", "lua");
        assert_lang("project(demo)\nadd_executable(demo main.cpp)\ntarget_link_libraries(demo PRIVATE foo)\n", "cmake");
        assert_lang("FROM rust:1.100 AS build\nWORKDIR /app\nCOPY . .\nRUN cargo build --release\n", "dockerfile");
        assert_lang("all:\n\t@echo hello\n", "make");
        assert_lang("[section]\nkey=value\nother=2\n", "ini");
        assert_lang(".card {\n  color: #333;\n  padding: 8px;\n}\n", "css");
        assert_lang("$color: #333;\n.card {\n  color: $color;\n}\n", "scss");
        assert_lang("x <- c(1, 2, 3)\nprint(mean(x))\n", "r");
        assert_lang("use strict;\nmy $x = 1;\nprint \"$x\\n\";\n", "perl");
        assert_lang("module Main where\nmain :: IO ()\nmain = putStrLn \"hi\"\n", "haskell");
        assert_lang("(defn total [xs]\n  (reduce + xs))\n", "clojure");
        assert_lang("query GetUser {\n  user(id: 1) { name }\n}\n", "graphql");
        assert_lang("syntax = \"proto3\";\nmessage User {\n  string name = 1;\n}\n", "protobuf");
        assert_lang("const std = @import(\"std\");\npub fn main() void {\n    std.debug.print(\"hi\", .{});\n}\n", "zig");
        assert_lang("object Demo {\n  def total(xs: List[Int]): Int = xs.sum\n}\n", "scala");
        assert_lang("defmodule Demo do\n  def total(xs), do: Enum.sum(xs)\nend\n", "elixir");
        assert_lang("<entry key=\"demo\">", "xml");
    }

    #[test]
    fn java_without_main_and_fragments_are_code() {
        assert_lang("package demo.app;\npublic abstract class Example extends Base {\n    protected abstract void run();\n}", "java");
        assert_lang("public String label()\n{\n    return \"demo\";\n}", "java");
        assert_lang("@Override\npublic int size() { return 1; }", "java");
        assert_lang("void run() {\n    System.out.println(\"demo\");\n}", "java");
        assert_code_unknown("int size() { return 1; }");
        assert_lang("fn main() {}", "rust");
        assert_lang("let mut x = 5;\nprintln!(\"{}\", x);", "rust");
        assert_code_unknown("x = 1;\ny = x + 2;");
        assert_code_unknown("if (ready) {\n    go();\n}");
    }

    #[test]
    fn xml_fragments_without_declaration_are_recognized_and_lookalikes_rejected() {
        for text in [
            "<?xml version=\"1.0\"?>\n<config><entry/></config>",
            "<entry key=\"demo\">值</entry>",
            "<entry key=\"a>b\"/>",
            "<a/><b/>",
        ] {
            assert!(matches!(detect(Kind::Text, text), Detection::Code(Some(ref lang)) if lang == "xml" || lang == "html"), "{text}");
        }
        for text in ["<name>", "<entry></other>", "<entry/> followed by prose", "x < y > z", "<!DOCTYPE entry><entry/>"] {
            assert_text(text);
        }
    }

    #[test]
    fn prose_logs_notes_links_colors_and_json_stay_text() {
        for text in [
            "今天天气很好，我们去公园散步吧。记得带上水和伞。",
            "Please return this book to the library before Friday. The weather is nice today.",
            "I think the function should return the value and then call the next step.",
            "Meeting notes:\n- discuss roadmap\n- review design\n- follow up next week",
            "2026-12-13 10:20:30 INFO server started on port 8080\n2026-12-13 10:20:31 WARN slow request",
            "2026-12-13 INFO package main\n2026-12-13 INFO fn main() {\n2026-12-13 INFO }",
            "讨论分号 ;、括号 (x) 和缩进\n    return 这个词出现在正文里",
            "def demo():\n    passenger count unknown",
            "print(x)", "echo hello\ncd /tmp", "https://example.test/code", "#ffeeaa",
            "{\n\"snippet\": \"fn run() {\\n}\"\n}", "[\n{\"a\": 1}\n]",
        ] {
            assert_text(text);
        }
        let rust = "fn show() {\n}\n";
        for kind in [Kind::Link, Kind::Color, Kind::Image, Kind::File] {
            assert_eq!(detect(kind, rust), Detection::Text);
        }
        assert_eq!(detect(Kind::Text, &rust.repeat(MAX_DETECT_BYTES)), Detection::Text);
    }

    #[test]
    fn detection_is_bounded_and_never_panics_on_unicode() {
        for text in ["", "   \n\t", "\u{feff}", "fn 中文() {\n    let 值 = \"🧪\";\n}", "<entry 属性=\"值\">中文🧪</entry>"] {
            let _ = detect(Kind::Text, text);
        }
        let mut big = String::from("fn show() {\n}\n");
        while big.len() <= MAX_DETECT_BYTES {
            big.push_str("// 中文注释 🧪\n");
        }
        assert_eq!(detect(Kind::Text, &big), Detection::Text);
    }
