//! Lightweight zero-dependency code block highlighter mapped onto the official
//! `--text-code-*` tokens.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    Plain,
    Keyword,
    Title,
    Namespace,
    String,
    Number,
    Comment,
    Type,
}

impl Token {
    pub fn css_name(self) -> &'static str {
        match self {
            Self::Plain => "--text-code",
            Self::Keyword => "--text-code-keyword",
            Self::Title => "--text-code-title",
            Self::Namespace => "--text-code-namespace",
            Self::String => "--text-code-string",
            Self::Number => "--text-code-number",
            Self::Comment => "--text-code-comment",
            Self::Type => "--text-code-type",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lang {
    Rust,
    Python,
    Js,
    Json,
    Yaml,
    Toml,
    Ini,
    CFamily,
    Go,
    Swift,
    Shell,
    PowerShell,
    Sql,
    Html,
    Css,
    Markdown,
    Diff,
}

fn parse_lang(name: &str) -> Option<Lang> {
    match name.trim().to_ascii_lowercase().as_str() {
        "rust" | "rs" => Some(Lang::Rust),
        "python" | "py" | "py3" => Some(Lang::Python),
        "javascript" | "js" | "jsx" | "mjs" | "cjs" | "typescript" | "ts" | "tsx" | "mts"
        | "cts" => Some(Lang::Js),
        "json" | "jsonc" | "json5" => Some(Lang::Json),
        "yaml" | "yml" => Some(Lang::Yaml),
        "toml" => Some(Lang::Toml),
        "ini" | "conf" | "cfg" => Some(Lang::Ini),
        "c" | "h" | "cpp" | "cc" | "cxx" | "hpp" | "hxx" | "c++" | "csharp" | "cs" | "c#"
        | "java" | "kotlin" | "kt" | "kts" => Some(Lang::CFamily),
        "go" | "golang" => Some(Lang::Go),
        "swift" => Some(Lang::Swift),
        "bash" | "sh" | "zsh" | "shell" | "console" => Some(Lang::Shell),
        "powershell" | "ps1" | "pwsh" | "psm1" => Some(Lang::PowerShell),
        "sql" | "sqlite" | "postgres" | "postgresql" | "mysql" => Some(Lang::Sql),
        "html" | "htm" | "xml" | "svg" => Some(Lang::Html),
        "css" | "scss" | "sass" | "less" => Some(Lang::Css),
        "markdown" | "md" => Some(Lang::Markdown),
        "diff" | "patch" => Some(Lang::Diff),
        _ => None,
    }
}

fn push_span(spans: &mut Vec<(usize, Token)>, len: usize, token: Token) {
    if len == 0 {
        return;
    }
    if let Some((last_len, last_tok)) = spans.last_mut() {
        if *last_tok == token {
            *last_len += len;
            return;
        }
    }
    spans.push((len, token));
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

fn is_ident_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn is_keyword(lang: Lang, word: &str) -> bool {
    match lang {
        Lang::Rust => matches!(
            word,
            "as" | "async"
                | "await"
                | "break"
                | "const"
                | "continue"
                | "crate"
                | "dyn"
                | "else"
                | "enum"
                | "extern"
                | "false"
                | "fn"
                | "for"
                | "if"
                | "impl"
                | "in"
                | "let"
                | "loop"
                | "match"
                | "mod"
                | "move"
                | "mut"
                | "pub"
                | "ref"
                | "return"
                | "self"
                | "static"
                | "struct"
                | "super"
                | "trait"
                | "true"
                | "type"
                | "unsafe"
                | "use"
                | "where"
                | "while"
        ),
        Lang::Python => matches!(
            word,
            "and"
                | "as"
                | "assert"
                | "async"
                | "await"
                | "break"
                | "class"
                | "continue"
                | "def"
                | "del"
                | "elif"
                | "else"
                | "except"
                | "False"
                | "finally"
                | "for"
                | "from"
                | "global"
                | "if"
                | "import"
                | "in"
                | "is"
                | "lambda"
                | "None"
                | "nonlocal"
                | "not"
                | "or"
                | "pass"
                | "raise"
                | "return"
                | "True"
                | "try"
                | "while"
                | "with"
                | "yield"
                | "match"
                | "case"
        ),
        Lang::Js => matches!(
            word,
            "as" | "async"
                | "await"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "continue"
                | "debugger"
                | "default"
                | "delete"
                | "do"
                | "else"
                | "enum"
                | "export"
                | "extends"
                | "false"
                | "finally"
                | "for"
                | "from"
                | "function"
                | "get"
                | "if"
                | "implements"
                | "import"
                | "in"
                | "instanceof"
                | "interface"
                | "let"
                | "new"
                | "null"
                | "of"
                | "package"
                | "private"
                | "protected"
                | "public"
                | "readonly"
                | "return"
                | "set"
                | "static"
                | "super"
                | "switch"
                | "this"
                | "throw"
                | "true"
                | "try"
                | "type"
                | "typeof"
                | "undefined"
                | "var"
                | "void"
                | "while"
                | "with"
                | "yield"
        ),
        Lang::Json => matches!(word, "true" | "false" | "null"),
        Lang::Yaml => matches!(word, "true" | "false" | "null" | "yes" | "no" | "on" | "off"),
        Lang::Toml | Lang::Ini => matches!(word, "true" | "false"),
        Lang::CFamily => matches!(
            word,
            "auto"
                | "bool"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "constexpr"
                | "continue"
                | "default"
                | "delete"
                | "do"
                | "else"
                | "enum"
                | "explicit"
                | "export"
                | "extern"
                | "false"
                | "final"
                | "for"
                | "foreach"
                | "friend"
                | "fun"
                | "goto"
                | "if"
                | "implements"
                | "import"
                | "in"
                | "inline"
                | "interface"
                | "internal"
                | "namespace"
                | "new"
                | "noexcept"
                | "null"
                | "nullptr"
                | "operator"
                | "override"
                | "package"
                | "private"
                | "protected"
                | "public"
                | "return"
                | "sealed"
                | "sizeof"
                | "static"
                | "struct"
                | "super"
                | "switch"
                | "template"
                | "this"
                | "throw"
                | "throws"
                | "true"
                | "try"
                | "typedef"
                | "typename"
                | "union"
                | "unsigned"
                | "using"
                | "val"
                | "var"
                | "virtual"
                | "volatile"
                | "when"
                | "while"
        ),
        Lang::Go => matches!(
            word,
            "break"
                | "case"
                | "chan"
                | "const"
                | "continue"
                | "default"
                | "defer"
                | "else"
                | "fallthrough"
                | "false"
                | "for"
                | "func"
                | "go"
                | "goto"
                | "if"
                | "import"
                | "interface"
                | "map"
                | "nil"
                | "package"
                | "range"
                | "return"
                | "select"
                | "struct"
                | "switch"
                | "true"
                | "type"
                | "var"
        ),
        Lang::Swift => matches!(
            word,
            "as" | "async"
                | "await"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "continue"
                | "default"
                | "defer"
                | "do"
                | "else"
                | "enum"
                | "extension"
                | "false"
                | "for"
                | "func"
                | "guard"
                | "if"
                | "import"
                | "in"
                | "init"
                | "is"
                | "let"
                | "nil"
                | "private"
                | "protocol"
                | "public"
                | "return"
                | "self"
                | "static"
                | "struct"
                | "switch"
                | "throw"
                | "throws"
                | "true"
                | "try"
                | "var"
                | "where"
                | "while"
        ),
        Lang::Shell => matches!(
            word,
            "case"
                | "do"
                | "done"
                | "elif"
                | "else"
                | "esac"
                | "export"
                | "fi"
                | "for"
                | "function"
                | "if"
                | "in"
                | "local"
                | "return"
                | "select"
                | "then"
                | "unset"
                | "until"
                | "while"
                | "true"
                | "false"
        ),
        Lang::PowerShell => {
            let lower = word.to_ascii_lowercase();
            matches!(
                lower.as_str(),
                "begin"
                    | "break"
                    | "catch"
                    | "class"
                    | "continue"
                    | "do"
                    | "else"
                    | "elseif"
                    | "end"
                    | "exit"
                    | "filter"
                    | "finally"
                    | "for"
                    | "foreach"
                    | "function"
                    | "if"
                    | "in"
                    | "param"
                    | "process"
                    | "return"
                    | "switch"
                    | "throw"
                    | "trap"
                    | "try"
                    | "until"
                    | "where"
                    | "while"
            )
        }
        Lang::Sql => {
            let upper = word.to_ascii_uppercase();
            matches!(
                upper.as_str(),
                "ADD"
                    | "ALL"
                    | "ALTER"
                    | "AND"
                    | "AS"
                    | "ASC"
                    | "BEGIN"
                    | "BETWEEN"
                    | "BY"
                    | "CASE"
                    | "CHECK"
                    | "COLUMN"
                    | "COMMIT"
                    | "CONSTRAINT"
                    | "CREATE"
                    | "DATABASE"
                    | "DEFAULT"
                    | "DELETE"
                    | "DESC"
                    | "DISTINCT"
                    | "DROP"
                    | "ELSE"
                    | "END"
                    | "EXISTS"
                    | "FALSE"
                    | "FOREIGN"
                    | "FROM"
                    | "FULL"
                    | "GROUP"
                    | "HAVING"
                    | "IF"
                    | "IN"
                    | "INDEX"
                    | "INNER"
                    | "INSERT"
                    | "INTO"
                    | "IS"
                    | "JOIN"
                    | "KEY"
                    | "LEFT"
                    | "LIKE"
                    | "LIMIT"
                    | "NOT"
                    | "NULL"
                    | "OFFSET"
                    | "ON"
                    | "OR"
                    | "ORDER"
                    | "OUTER"
                    | "PRIMARY"
                    | "REFERENCES"
                    | "RIGHT"
                    | "ROLLBACK"
                    | "SELECT"
                    | "SET"
                    | "TABLE"
                    | "THEN"
                    | "TRANSACTION"
                    | "TRUE"
                    | "UNION"
                    | "UNIQUE"
                    | "UPDATE"
                    | "VALUES"
                    | "VIEW"
                    | "WHEN"
                    | "WHERE"
            )
        }
        Lang::Css => matches!(
            word,
            "important" | "media" | "supports" | "keyframes" | "import" | "from" | "to"
        ),
        Lang::Html | Lang::Markdown | Lang::Diff => false,
    }
}

fn is_builtin_type(lang: Lang, word: &str) -> bool {
    match lang {
        Lang::Rust => matches!(
            word,
            "bool"
                | "char"
                | "f32"
                | "f64"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "isize"
                | "str"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "usize"
                | "Self"
                | "String"
                | "Vec"
                | "Option"
                | "Result"
                | "Box"
                | "Arc"
                | "Rc"
        ),
        Lang::Python => matches!(
            word,
            "int" | "float" | "str" | "bool" | "bytes" | "list" | "dict" | "set" | "tuple" | "object"
        ),
        Lang::Js => matches!(
            word,
            "any" | "boolean" | "bigint" | "never" | "number" | "object" | "string" | "symbol"
                | "unknown"
        ),
        Lang::CFamily => matches!(
            word,
            "char"
                | "double"
                | "float"
                | "int"
                | "long"
                | "short"
                | "size_t"
                | "string"
                | "uint8_t"
                | "uint16_t"
                | "uint32_t"
                | "uint64_t"
                | "int8_t"
                | "int16_t"
                | "int32_t"
                | "int64_t"
                | "void"
        ),
        Lang::Go => matches!(
            word,
            "any"
                | "bool"
                | "byte"
                | "error"
                | "float32"
                | "float64"
                | "int"
                | "int8"
                | "int16"
                | "int32"
                | "int64"
                | "rune"
                | "string"
                | "uint"
                | "uint8"
                | "uint16"
                | "uint32"
                | "uint64"
                | "uintptr"
        ),
        Lang::Sql => matches!(
            word.to_ascii_uppercase().as_str(),
            "BIGINT"
                | "BLOB"
                | "BOOLEAN"
                | "CHAR"
                | "DATE"
                | "DATETIME"
                | "DECIMAL"
                | "FLOAT"
                | "INT"
                | "INTEGER"
                | "JSON"
                | "JSONB"
                | "NUMERIC"
                | "REAL"
                | "TEXT"
                | "TIMESTAMP"
                | "UUID"
                | "VARCHAR"
        ),
        _ => false,
    }
}

fn is_pascal_case(word: &str) -> bool {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_uppercase() && chars.any(|c| c.is_ascii_lowercase())
}

fn is_fn_intro(lang: Lang, word: &str) -> bool {
    matches!(
        (lang, word),
        (Lang::Rust, "fn")
            | (Lang::Python, "def")
            | (Lang::Js, "function")
            | (Lang::Go, "func")
            | (Lang::Swift, "func")
            | (Lang::Shell, "function")
            | (Lang::PowerShell, "function")
            | (Lang::CFamily, "fun")
    )
}

fn supports_slash_comment(lang: Lang) -> bool {
    matches!(
        lang,
        Lang::Rust | Lang::Js | Lang::CFamily | Lang::Go | Lang::Swift | Lang::Json | Lang::Css
    )
}

fn supports_block_comment(lang: Lang) -> bool {
    matches!(
        lang,
        Lang::Rust | Lang::Js | Lang::CFamily | Lang::Go | Lang::Swift | Lang::Css | Lang::Sql
    )
}

fn supports_hash_comment(lang: Lang) -> bool {
    matches!(
        lang,
        Lang::Python | Lang::Yaml | Lang::Toml | Lang::Ini | Lang::Shell | Lang::PowerShell
    )
}

fn highlight_diff_line(line: &str) -> Vec<(usize, Token)> {
    if line.starts_with("@@") {
        vec![(line.len(), Token::Namespace)]
    } else if line.starts_with('+') && !line.starts_with("+++") {
        vec![(line.len(), Token::String)]
    } else if line.starts_with('-') && !line.starts_with("---") {
        vec![(line.len(), Token::Keyword)]
    } else if line.starts_with("+++") || line.starts_with("---") || line.starts_with("diff ") {
        vec![(line.len(), Token::Title)]
    } else {
        vec![(line.len(), Token::Plain)]
    }
}

fn highlight_markdown_line(line: &str) -> Vec<(usize, Token)> {
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') {
        vec![(line.len(), Token::Title)]
    } else if trimmed.starts_with("```") {
        vec![(line.len(), Token::Namespace)]
    } else if trimmed.starts_with('>') {
        vec![(line.len(), Token::Comment)]
    } else {
        vec![(line.len(), Token::Plain)]
    }
}

fn scan_quoted(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }
        if b == quote {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

fn scan_number(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    if bytes[i] == b'0' && i + 1 < bytes.len() {
        match bytes[i + 1] {
            b'x' | b'X' | b'b' | b'B' | b'o' | b'O' => {
                i += 2;
                while i < bytes.len() && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
                    i += 1;
                }
                return i;
            }
            _ => {}
        }
    }
    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
        i += 1;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
            i += 1;
        }
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
            j += 1;
        }
        if j < bytes.len() && bytes[j].is_ascii_digit() {
            i = j;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
        }
    }
    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
        i += 1;
    }
    i
}

fn highlight_line(lang: Lang, line: &str, in_block_comment: &mut bool) -> Vec<(usize, Token)> {
    match lang {
        Lang::Diff => return highlight_diff_line(line),
        Lang::Markdown => return highlight_markdown_line(line),
        _ => {}
    }

    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut spans = Vec::new();
    let mut i = 0;
    let mut expect_fn_name = false;

    while i < len {
        // Inside multi-line block comment
        if *in_block_comment {
            if lang == Lang::Html {
                if let Some(pos) = line[i..].find("-->") {
                    let end = i + pos + 3;
                    push_span(&mut spans, end - i, Token::Comment);
                    i = end;
                    *in_block_comment = false;
                } else {
                    push_span(&mut spans, len - i, Token::Comment);
                    return spans;
                }
            } else if let Some(pos) = line[i..].find("*/") {
                let end = i + pos + 2;
                push_span(&mut spans, end - i, Token::Comment);
                i = end;
                *in_block_comment = false;
            } else {
                push_span(&mut spans, len - i, Token::Comment);
                return spans;
            }
            continue;
        }

        let b = bytes[i];

        // Block comment starts
        if lang == Lang::Html && bytes[i..].starts_with(b"<!--") {
            *in_block_comment = true;
            if let Some(pos) = line[i + 4..].find("-->") {
                let end = i + 4 + pos + 3;
                push_span(&mut spans, end - i, Token::Comment);
                i = end;
                *in_block_comment = false;
            } else {
                push_span(&mut spans, len - i, Token::Comment);
                return spans;
            }
            continue;
        }
        if supports_block_comment(lang) && bytes[i..].starts_with(b"/*") {
            *in_block_comment = true;
            if let Some(pos) = line[i + 2..].find("*/") {
                let end = i + 2 + pos + 2;
                push_span(&mut spans, end - i, Token::Comment);
                i = end;
                *in_block_comment = false;
            } else {
                push_span(&mut spans, len - i, Token::Comment);
                return spans;
            }
            continue;
        }

        // Line comments
        if supports_slash_comment(lang) && bytes[i..].starts_with(b"//") {
            push_span(&mut spans, len - i, Token::Comment);
            return spans;
        }
        if lang == Lang::Sql && bytes[i..].starts_with(b"--") {
            push_span(&mut spans, len - i, Token::Comment);
            return spans;
        }
        if lang == Lang::Ini && b == b';' {
            push_span(&mut spans, len - i, Token::Comment);
            return spans;
        }
        if supports_hash_comment(lang) && b == b'#' {
            push_span(&mut spans, len - i, Token::Comment);
            return spans;
        }

        // Rust attributes (#[...] / #![...]) and C/C++ preprocessor directives (#include)
        if lang == Lang::Rust && (bytes[i..].starts_with(b"#[") || bytes[i..].starts_with(b"#![")) {
            let mut j = i + 1;
            let mut depth = 0usize;
            while j < len {
                match bytes[j] {
                    b'[' => depth += 1,
                    b']' => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            j += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            push_span(&mut spans, j - i, Token::Namespace);
            i = j;
            continue;
        }
        if lang == Lang::CFamily && b == b'#' && line[..i].trim().is_empty() {
            let mut j = i + 1;
            while j < len && (bytes[j].is_ascii_whitespace()) {
                j += 1;
            }
            while j < len && is_ident_cont(bytes[j]) {
                j += 1;
            }
            push_span(&mut spans, j - i, Token::Namespace);
            i = j;
            continue;
        }

        // Decorators (@foo) in Python / JS / TS / Java
        if b == b'@'
            && matches!(lang, Lang::Python | Lang::Js | Lang::CFamily)
            && i + 1 < len
            && is_ident_start(bytes[i + 1])
        {
            let mut j = i + 2;
            while j < len && (is_ident_cont(bytes[j]) || bytes[j] == b'.') {
                j += 1;
            }
            push_span(&mut spans, j - i, Token::Namespace);
            i = j;
            continue;
        }

        // HTML / XML tags
        if lang == Lang::Html && b == b'<' {
            let mut j = i + 1;
            if j < len && (bytes[j] == b'/' || bytes[j] == b'!') {
                j += 1;
            }
            let name_start = j;
            while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-' || bytes[j] == b':' || bytes[j] == b'_') {
                j += 1;
            }
            if j > name_start {
                push_span(&mut spans, name_start - i, Token::Plain);
                push_span(&mut spans, j - name_start, Token::Keyword);
                i = j;
                continue;
            }
        }

        // Strings
        if b == b'"' || b == b'`' {
            let end = scan_quoted(bytes, i, b);
            let mut tok = Token::String;
            if lang == Lang::Json && b == b'"' {
                let rest = line[end..].trim_start();
                if rest.starts_with(':') {
                    tok = Token::Title;
                }
            }
            push_span(&mut spans, end - i, tok);
            i = end;
            expect_fn_name = false;
            continue;
        }
        if b == b'\'' {
            if lang == Lang::Rust {
                // Distinguish char literal ('a', '\n') from lifetime ('static)
                if i + 2 < len && bytes[i + 1] != b'\\' && bytes[i + 2] == b'\'' {
                    push_span(&mut spans, 3, Token::String);
                    i += 3;
                    continue;
                }
                if i + 3 < len && bytes[i + 1] == b'\\' && bytes[i + 3] == b'\'' {
                    push_span(&mut spans, 4, Token::String);
                    i += 4;
                    continue;
                }
                if i + 1 < len && is_ident_start(bytes[i + 1]) {
                    let mut j = i + 2;
                    while j < len && is_ident_cont(bytes[j]) {
                        j += 1;
                    }
                    push_span(&mut spans, j - i, Token::Type);
                    i = j;
                    continue;
                }
            }
            let end = scan_quoted(bytes, i, b'\'');
            push_span(&mut spans, end - i, Token::String);
            i = end;
            expect_fn_name = false;
            continue;
        }

        // Numbers
        if b.is_ascii_digit() {
            let end = scan_number(bytes, i);
            push_span(&mut spans, end - i, Token::Number);
            i = end;
            expect_fn_name = false;
            continue;
        }

        // Identifiers / keywords / macros / function names / types
        if is_ident_start(b) {
            let mut j = i + 1;
            while j < len && is_ident_cont(bytes[j]) {
                j += 1;
            }
            let word = &line[i..j];

            if lang == Lang::Rust && j < len && bytes[j] == b'!' && bytes.get(j + 1) != Some(&b'=')
            {
                push_span(&mut spans, j + 1 - i, Token::Namespace);
                i = j + 1;
                expect_fn_name = false;
                continue;
            }

            let tok = if expect_fn_name {
                expect_fn_name = false;
                Token::Title
            } else if is_keyword(lang, word) {
                expect_fn_name = is_fn_intro(lang, word);
                Token::Keyword
            } else if is_builtin_type(lang, word) {
                Token::Type
            } else if bytes.get(j) == Some(&b'(')
                && !matches!(lang, Lang::Json | Lang::Yaml | Lang::Toml | Lang::Ini)
            {
                Token::Title
            } else if is_pascal_case(word)
                && !matches!(lang, Lang::Shell | Lang::Yaml | Lang::Toml | Lang::Ini | Lang::Json)
            {
                Token::Type
            } else {
                Token::Plain
            };
            push_span(&mut spans, j - i, tok);
            i = j;
            continue;
        }

        // Whitespace keeps expect_fn_name pending; other chars advance one UTF-8 char
        if !b.is_ascii_whitespace() {
            expect_fn_name = false;
        }
        let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
        push_span(&mut spans, ch_len, Token::Plain);
        i += ch_len;
    }

    spans
}

/// One line of source as `(byte length, token)` pairs. Unknown languages come back plain.
pub fn highlight(language: Option<&str>, code: &str) -> Vec<Vec<(usize, Token)>> {
    let Some(lang) = language.and_then(parse_lang) else {
        return code
            .lines()
            .map(|line| vec![(line.len(), Token::Plain)])
            .collect();
    };
    let mut in_block_comment = false;
    code.lines()
        .map(|line| highlight_line(lang, line, &mut in_block_comment))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(line: &str, spans: &[(usize, Token)]) -> Vec<(String, Token)> {
        let mut at = 0;
        spans
            .iter()
            .map(|(length, token)| {
                let text = line[at..at + length].to_owned();
                at += length;
                (text, *token)
            })
            .collect()
    }

    #[test]
    fn rust_sample_gets_the_colors_the_official_client_shows() {
        let code = "fn main() {\n    println!(\"hello\");\n}";
        let lines = highlight(Some("rust"), code);
        let first = tokens("fn main() {", &lines[0]);
        assert!(
            first
                .iter()
                .any(|(text, token)| text.trim() == "fn" && *token == Token::Keyword),
            "{first:?}"
        );
        assert!(
            first
                .iter()
                .any(|(text, token)| text == "main" && *token == Token::Title),
            "{first:?}"
        );
        let second = tokens("    println!(\"hello\");", &lines[1]);
        assert!(
            second
                .iter()
                .any(|(text, token)| text.contains("println") && *token == Token::Namespace),
            "{second:?}"
        );
        assert!(
            second
                .iter()
                .any(|(text, token)| text.contains("hello") && *token == Token::String),
            "{second:?}"
        );
    }

    #[test]
    fn spans_cover_every_byte() {
        let code = "let é = \"ü\"; // ç\nlet x = 1;";
        let lines = highlight(Some("rust"), code);
        for (line, spans) in code.lines().zip(&lines) {
            assert_eq!(
                spans.iter().map(|(length, _)| length).sum::<usize>(),
                line.len()
            );
        }
    }

    #[test]
    fn unknown_language_is_plain() {
        assert_eq!(
            highlight(Some("nonsense"), "abc"),
            [vec![(3, Token::Plain)]]
        );
        assert_eq!(highlight(None, "abc"), [vec![(3, Token::Plain)]]);
    }

    #[test]
    fn json_and_python_and_diff_highlight_cleanly() {
        let json = "{\"name\": \"shadowcord\", \"ok\": true, \"n\": 42}";
        let jlines = highlight(Some("json"), json);
        let jt = tokens(json, &jlines[0]);
        assert!(jt.iter().any(|(t, k)| t == "\"name\"" && *k == Token::Title));
        assert!(jt.iter().any(|(t, k)| t == "\"shadowcord\"" && *k == Token::String));
        assert!(jt.iter().any(|(t, k)| t == "true" && *k == Token::Keyword));
        assert!(jt.iter().any(|(t, k)| t == "42" && *k == Token::Number));

        let py = "@dec\ndef greet(x):\n    # hi\n    return x";
        let plines = highlight(Some("py"), py);
        assert_eq!(tokens("@dec", &plines[0])[0].1, Token::Namespace);
        assert!(tokens("def greet(x):", &plines[1])
            .iter()
            .any(|(t, k)| t == "greet" && *k == Token::Title));
        assert_eq!(tokens("    # hi", &plines[2]).last().unwrap().1, Token::Comment);

        let diff = "@@ -1 +1 @@\n-old\n+new";
        let dlines = highlight(Some("diff"), diff);
        assert_eq!(dlines[0], vec![(11, Token::Namespace)]);
        assert_eq!(dlines[1], vec![(4, Token::Keyword)]);
        assert_eq!(dlines[2], vec![(4, Token::String)]);
    }

    #[test]
    fn multiline_block_comment_persists_across_lines() {
        let code = "/* line1\nline2 */\nlet x = 1;";
        let lines = highlight(Some("js"), code);
        assert_eq!(lines[0], vec![(8, Token::Comment)]);
        assert_eq!(lines[1], vec![(8, Token::Comment)]);
        let third = tokens("let x = 1;", &lines[2]);
        assert!(third.iter().any(|(t, k)| t == "let" && *k == Token::Keyword));
    }
}
