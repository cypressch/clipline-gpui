use super::Features;

pub(super) struct Rule {
    pub(super) id: &'static str,
    strong: &'static [&'static str],
    weak: &'static [&'static str],
}

pub(super) const RULES: &[Rule] = &[
    Rule { id: "rust", strong: &["fn ", "pub fn ", "let mut ", "impl ", "println!", "use std::", "#[derive", "match ", "unwrap()"], weak: &["-> ", "let ", "pub ", "struct ", "enum ", "trait ", "mut ", "use ", "#[", "result<"] },
    Rule { id: "java", strong: &["public class", "public interface", "public enum", "public record", "private ", "protected ", "system.out", "@override", "public static void main", "implements ", "throws ", "string[]"], weak: &["class ", "interface ", "enum ", "new ", "void ", "return ", "final ", "import ", "package ", "extends ", "public ", "static ", "string "] },
    Rule { id: "csharp", strong: &["using system", "namespace ", "console.writeline", "get; set;", "{ get; set; }", "async task", "#region", "string[] args"], weak: &["class ", "interface ", "enum ", "new ", "void ", "return ", "public ", "private ", "static "] },
    Rule { id: "kotlin", strong: &["fun ", "val ", "var ", "data class", "println(", "!!."], weak: &["class ", "interface ", "object ", "when (", "import ", "package ", "override ", "listof(", "mutablelistof("] },
    Rule { id: "swift", strong: &["import foundation", "import uikit", "import swiftui", "func ", "guard let", "if let ", "protocol ", "extension ", "struct "], weak: &["let ", "var ", "enum ", "class ", "print(", "return ", "init("] },
    Rule { id: "go", strong: &["package main", "func ", "import (", "fmt.", " := ", "defer ", "go func", "chan "], weak: &["package ", "import ", "type ", "struct ", "interface ", "return ", "var ", "const "] },
    Rule { id: "python", strong: &["def ", "class ", "elif ", "if __name__", "print(", "self.", "async def ", "try:", "except "], weak: &["import ", "from ", "return ", "for ", "while ", "lambda ", "none", "true", "false", "yield ", "with "] },
    Rule { id: "ruby", strong: &["def ", "puts ", "require ", "do |", "elsif ", "module ", ".each do", "\nend"], weak: &["end", "class ", "module ", "return ", "self.", "attr_", "unless ", "yield "] },
    Rule { id: "php", strong: &["<?php", "$this", "echo $", "function "], weak: &["->", "=>", "echo ", "namespace ", "array(", "public function", "private function"] },
    Rule { id: "javascript", strong: &["function ", "console.log", "require(", "module.exports", "document.", "window.", "=>", "const ", "let ", "json.stringify"], weak: &["var ", "return ", "async ", "await ", "new ", "class ", "import ", "export ", "if (", "for (", "while ("] },
    Rule { id: "typescript", strong: &["interface ", ": string", ": number", ": boolean", "implements ", "readonly ", "import type"], weak: &["type ", "enum ", "public ", "private ", "protected ", "const ", "let ", "function ", "=>", "export "] },
    Rule { id: "scala", strong: &["object ", "case class", "trait ", "def ", "val "], weak: &["package ", "import ", "class ", "extends ", "override ", "match ", "=>", "with "] },
    Rule { id: "lua", strong: &["local ", "then", "elseif ", "function ", "print("], weak: &["end", "--", "for ", "while ", "return ", "repeat", "until "] },
    Rule { id: "elixir", strong: &["defmodule ", "defp ", "def ", "|>", "%{", "@moduledoc", "@doc"], weak: &[" do", "end", "fn ", "case ", "cond ", "true", "false", "nil"] },
    Rule { id: "erlang", strong: &["-module(", "-export(", "receive ", "after "], weak: &["->", "fun(", "case ", "of ", "end", "when "] },
    Rule { id: "haskell", strong: &["module ", "main ::", "data ", "instance ", "import qualified"], weak: &["import ", "let ", "in ", "case ", "of ", "deriving ", "::", "->"] },
    Rule { id: "clojure", strong: &["(defn ", "(def ", "(ns ", "(println ", "(map ", "(reduce "], weak: &["(let ", "(if ", "(fn ", "(require ", "))"] },
    Rule { id: "r", strong: &["<-", "library(", "data.frame(", "function(", "print("], weak: &["#", "true", "false", "null", "na"] },
    Rule { id: "perl", strong: &["use strict", "use warnings", "my $", "sub ", "print \""], weak: &["$", "@", "%", "->", "=>", "foreach ", "unless "] },
    Rule { id: "dart", strong: &["import 'package:", "void main()", "statelesswidget", "statefulwidget", "widget build"], weak: &["final ", "const ", "class ", "extends ", "void ", "async ", "await ", "return ", "var "] },
    Rule { id: "sql", strong: &["select ", "insert into", "update ", "delete from", "create table", "alter table", "drop table", "from ", "where ", "group by", "order by", "join "], weak: &[" set ", " values", " limit ", " count(", "sum("] },
    Rule { id: "bash", strong: &["#!/", "set -e", "set -eu", "case ", "esac", "echo \"", "export ", "$(", "${", "fi\n", "done\n", "then\n"], weak: &["if ", "then", "fi", "for ", "do", "done", "echo ", "cd ", "function "] },
    Rule { id: "c", strong: &["#include <", "#define ", "stdio.h", "stdlib.h", "string.h", "printf(", "scanf(", "malloc(", "sizeof("], weak: &["int ", "void ", "char ", "struct ", "return ", "const ", "static ", "typedef "] },
    Rule { id: "cpp", strong: &["#include <iostream>", "#include <vector>", "#include <string>", "#include <memory>", "#include <algorithm>", "std::", "cout <<", "cin >>", "template<", "public:", "private:"], weak: &["namespace ", "class ", "vector<", "string ", "auto ", "new ", "delete ", "nullptr", "using namespace"] },
    Rule { id: "css", strong: &["@media", "display:", "padding:", "margin:", "background:", "font-size:", "border:", "color:", "px;", "rem;", "flex:"], weak: &["#", "rgba(", "var(--"] },
    Rule { id: "scss", strong: &["@mixin", "@include", "@extend", "&", "$", ": $"], weak: &["px;", "color:", "padding:", "margin:", "font-size:"] },
    Rule { id: "cmake", strong: &["cmake_minimum_required", "project(", "add_executable(", "add_library(", "target_link_libraries", "set(", "find_package("], weak: &["if(", "endif()", "include(", "message("] },
    Rule { id: "graphql", strong: &["query ", "mutation ", "subscription ", "fragment ", "schema {", "type query", "type mutation", "input ", "scalar "], weak: &["type ", "enum ", "implements ", "... on "] },
    Rule { id: "protobuf", strong: &["syntax = \"proto", "syntax = 'proto", "message ", "service ", "rpc ", "repeated ", "reserved "], weak: &["package ", "import ", "enum ", "oneof ", "map<", "string ", "int32 "] },
    Rule { id: "zig", strong: &["pub fn ", "const ", "var ", "comptime ", "std.", "try ", "errdefer ", "orelse "], weak: &["fn ", "struct ", "enum ", "union ", "@import", "return ", "while ", "for "] },
    Rule { id: "nim", strong: &["proc ", "func ", "template ", "macro ", "echo "], weak: &["import ", "var ", "let ", "const ", "type ", "object", "enum", "seq[", "string"] },
    Rule { id: "nix", strong: &["{ pkgs", "pkgs.", "buildrustpackage", "buildpackage", "mkderivation", "import <nixpkgs>"], weak: &["let ", "in ", "inherit ", "rec {", "stdenv"] },
    Rule { id: "ocaml", strong: &["let rec ", "match ", "module ", "open "], weak: &["let ", "with ", "->", "type ", "val ", "struct", "sig", "in "] },
    Rule { id: "pascal", strong: &["program ", "procedure ", "function ", "begin", "end.", "uses ", "writeln("], weak: &["var ", "if ", "then", "else", "for ", "while ", "repeat", "until "] },
    Rule { id: "fortran", strong: &["program ", "subroutine ", "implicit none", "integer ::", "real ::", "end do", "end program"], weak: &["module ", "contains", "call ", "print *,", "write(*,"] },
    Rule { id: "julia", strong: &["mutable struct", "function ", "using ", "println(", "struct ", "end"], weak: &["for ", "in ", "if ", "elseif ", "while ", "return ", "nothing", "true", "false"] },
    Rule { id: "matlab", strong: &["clc", "disp(", "fprintf(", "zeros(", "ones(", "plot(", "function "], weak: &["end", "%", "if ", "for ", "while ", "switch ", "case ", "break"] },
    Rule { id: "groovy", strong: &["println ", "gradle", "repositories {", "dependencies {", "plugins {"], weak: &["def ", "task ", "class ", "extends ", "implements ", "import ", "package "] },
    Rule { id: "solidity", strong: &["pragma solidity", "contract ", "modifier ", "mapping(", "msg.sender", "constructor("], weak: &["function ", "event ", "uint256", "address ", "public ", "private ", "external ", "returns ("] },
    Rule { id: "terraform", strong: &["resource \"", "data \"", "variable \"", "output \"", "provider \"", "module \""], weak: &["terraform {", "locals {", "count =", "for_each", "depends_on"] },
    Rule { id: "verilog", strong: &["module ", "endmodule", "always @(", "assign ", "wire ", "reg ", "input ", "output "], weak: &["logic ", "always_ff", "always_comb", "begin", "end"] },
    Rule { id: "systemverilog", strong: &["always_ff", "always_comb", "logic ", "class ", "interface ", "package "], weak: &["module ", "endmodule", "assign ", "typedef ", "enum ", "struct "] },
    Rule { id: "vim", strong: &["function!", "let g:", "autocmd ", "nnoremap ", "vnoremap ", "mapleader"], weak: &["set ", "let ", "if ", "endif", "call ", "echo ", "return "] },
    Rule { id: "awk", strong: &["begin {", "end {", "awk ", "print $", "-f '"], weak: &["nr ", "nf ", "print ", "printf ", "getline", "split("] },
    Rule { id: "assembly", strong: &["section .", "global ", "extern ", ".globl", "mov ", "jmp "], weak: &["push ", "pop ", "ret", "lea ", "call ", "%rax", "rax,"] },
    Rule { id: "glsl", strong: &["#version", "gl_position", "gl_fragcolor", "layout(location", "uniform ", "varying "], weak: &["attribute ", "vec2", "vec3", "vec4", "mat4", "sampler2d", "texture(", "void main()"] },
    Rule { id: "wgsl", strong: &["@vertex", "@fragment", "@group", "@binding", "var<"], weak: &["fn main", "vec2<", "vec3<", "vec4<", "f32", "u32", "texture_2d"] },
    Rule { id: "nginx", strong: &["proxy_pass", "worker_processes", "server_name", "upstream ", "location ", "listen "], weak: &["server {", "http {", "events {", "root ", "index "] },
    Rule { id: "qml", strong: &["import qtquick", "item {", "rectangle {", "anchors.", "property "], weak: &["signal ", "component ", "text: ", "width: ", "height: "] },
    Rule { id: "puppet", strong: &["ensure =>", "require =>", "before =>", "include "], weak: &["class ", "define ", "notify {", "package {", "service {", "file {"] },
    Rule { id: "ada", strong: &["procedure ", "with ada.", "package body", "is begin"], weak: &["function ", "begin", "end ", "declare", "return", "then", "else"] },
    Rule { id: "d", strong: &["import std.", "void main()", "writeln(", "unittest {", "immutable "], weak: &["module ", "struct ", "class ", "auto ", "foreach (", "alias "] },
];

pub(super) fn ranked_candidates(features: &Features<'_>) -> Vec<(&'static str, usize)> {
    let mut candidates: Vec<(&'static str, usize)> = RULES
        .iter()
        .map(|rule| {
            let strong = rule.strong.iter().filter(|marker| has_marker(features, marker)).count();
            let weak = rule.weak.iter().filter(|marker| has_marker(features, marker)).count();
            (rule.id, strong * 3 + weak)
        })
        .filter(|(_, score)| *score >= 2)
        .collect();
    // 稳定排序：同分时保留规则表的常用语言顺序，避免被字母序抢走。
    candidates.sort_by(|a, b| b.1.cmp(&a.1));
    candidates.truncate(4);
    candidates
}

fn has_marker(features: &Features<'_>, marker: &str) -> bool {
    let ident_only = marker.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if ident_only {
        return features.words.contains(marker);
    }
    let lower = &features.lower;
    let bytes = lower.as_bytes();
    let first_ident = marker.as_bytes().first().is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
    let last_ident = marker.as_bytes().last().is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
    let mut from = 0usize;
    while let Some(found) = lower[from..].find(marker) {
        let start = from + found;
        let end = start + marker.len();
        let before_ok = !first_ident || start == 0 || !bytes[start - 1].is_ascii_alphanumeric() && bytes[start - 1] != b'_';
        let after_ok = !last_ident || end == bytes.len() || !bytes[end].is_ascii_alphanumeric() && bytes[end] != b'_';
        if before_ok && after_ok {
            return true;
        }
        from = start + marker.len().max(1);
    }
    false
}

