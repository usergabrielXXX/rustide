use eframe::egui::text::LayoutJob;
use eframe::egui::{self, Color32, TextFormat};

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Lang {
    C,
    Cpp,
    Rust,
    Other,
}

fn detect_lang(path: &str) -> Lang {
    let lower = path.to_lowercase();
    if lower.ends_with(".rs") {
        Lang::Rust
    } else if lower.ends_with(".c") || lower.ends_with(".h") {
        Lang::C
    } else if lower.ends_with(".cpp")
        || lower.ends_with(".cc")
        || lower.ends_with(".cxx")
        || lower.ends_with(".hpp")
        || lower.ends_with(".hh")
        || lower.ends_with(".hxx")
    {
        Lang::Cpp
    } else {
        Lang::Other
    }
}

fn is_keyword(word: &str, lang: Lang) -> bool {
    matches!(
        (lang, word),
        (
            Lang::C | Lang::Cpp,
            "if" | "else"
                | "for"
                | "while"
                | "do"
                | "switch"
                | "case"
                | "break"
                | "continue"
                | "return"
                | "struct"
                | "enum"
                | "union"
                | "typedef"
                | "sizeof"
                | "static"
                | "const"
                | "volatile"
                | "extern"
                | "inline"
                | "void"
                | "int"
                | "char"
                | "float"
                | "double"
                | "long"
                | "short"
                | "signed"
                | "unsigned"
                | "bool"
                | "true"
                | "false"
                | "NULL"
                | "include"
                | "define"
                | "ifdef"
                | "ifndef"
                | "endif"
                | "pragma"
        ) | (
            Lang::Cpp,
            "class"
                | "public"
                | "private"
                | "protected"
                | "virtual"
                | "override"
                | "template"
                | "typename"
                | "namespace"
                | "using"
                | "new"
                | "delete"
                | "try"
                | "catch"
                | "throw"
                | "nullptr"
                | "auto"
                | "constexpr"
                | "consteval"
                | "concept"
                | "requires"
                | "co_await"
                | "co_return"
                | "co_yield"
        ) | (
            Lang::Rust,
            "fn" | "let"
                | "mut"
                | "pub"
                | "struct"
                | "enum"
                | "impl"
                | "trait"
                | "use"
                | "mod"
                | "if"
                | "else"
                | "match"
                | "while"
                | "for"
                | "loop"
                | "break"
                | "continue"
                | "return"
                | "async"
                | "await"
                | "move"
                | "ref"
                | "self"
                | "Self"
                | "super"
                | "crate"
                | "where"
                | "as"
                | "in"
                | "const"
                | "static"
                | "type"
                | "unsafe"
                | "true"
                | "false"
                | "Some"
                | "None"
                | "Ok"
                | "Err"
        )
    )
}

pub fn highlight(ui: &egui::Ui, text: &str, path: &str, wrap_width: f32) -> LayoutJob {
    let lang = detect_lang(path);
    let font_id = egui::TextStyle::Monospace.resolve(ui.style());
    let visuals = ui.visuals();
    let text_color = visuals.text_color();
    let comment = Color32::from_rgb(100, 160, 100);
    let string = Color32::from_rgb(206, 145, 120);
    let keyword = Color32::from_rgb(86, 156, 214);
    let number = Color32::from_rgb(181, 206, 168);

    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap_width;

    if lang == Lang::Other {
        job.append(text, 0.0, TextFormat::simple(font_id, text_color));
        return job;
    }

    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        // line comment
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            let start = i;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            let s: String = chars[start..i].iter().collect();
            job.append(&s, 0.0, TextFormat::simple(font_id.clone(), comment));
            continue;
        }
        // block comment
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            let start = i;
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            if i + 1 < chars.len() {
                i += 2;
            }
            let s: String = chars[start..i].iter().collect();
            job.append(&s, 0.0, TextFormat::simple(font_id.clone(), comment));
            continue;
        }
        // string
        if c == '"' {
            let start = i;
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 2;
                    continue;
                }
                if chars[i] == '"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            let s: String = chars[start..i].iter().collect();
            job.append(&s, 0.0, TextFormat::simple(font_id.clone(), string));
            continue;
        }
        // char literal
        if c == '\'' {
            let start = i;
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 2;
                    continue;
                }
                if chars[i] == '\'' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            let s: String = chars[start..i].iter().collect();
            job.append(&s, 0.0, TextFormat::simple(font_id.clone(), string));
            continue;
        }
        // number
        if c.is_ascii_digit() {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '.' || chars[i] == '_')
            {
                i += 1;
            }
            let s: String = chars[start..i].iter().collect();
            job.append(&s, 0.0, TextFormat::simple(font_id.clone(), number));
            continue;
        }
        // identifier / keyword
        if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let s: String = chars[start..i].iter().collect();
            let color = if is_keyword(&s, lang) {
                keyword
            } else {
                text_color
            };
            job.append(&s, 0.0, TextFormat::simple(font_id.clone(), color));
            continue;
        }
        // whitespace / other
        let start = i;
        i += 1;
        let s: String = chars[start..i].iter().collect();
        job.append(&s, 0.0, TextFormat::simple(font_id.clone(), text_color));
    }

    job
}
