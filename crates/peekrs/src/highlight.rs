//! Lightweight syntax highlighting for source previews.
//!
//! A full parser per language would pull in a large grammar set for little
//! gain in a quick look: the preview only needs comments, strings, numbers,
//! keywords, types and function names to be recognisable at a glance. This
//! module keeps one small lexer with per-language profiles, and carries block
//! comments / Python triple-quoted strings from one line to the next.

use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Rust,
    Python,
    JavaScript,
    TypeScript,
    C,
    Cpp,
    CSharp,
    Go,
    Java,
    Kotlin,
    Shell,
    Json,
    Toml,
    Yaml,
    Markup,
    Css,
    Sql,
    Php,
    Ruby,
    Swift,
    Lua,
    Ini,
    Batch,
    PowerShell,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Plain,
    Keyword,
    Type,
    String,
    Comment,
    Number,
    Function,
}

/// A styled range, in UTF-16 code units within one display line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub kind: TokenKind,
}

/// Picks the highlight profile from the file extension.
pub fn language_for(path: &Path) -> Option<Language> {
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())?;
    let language = match extension.as_str() {
        "rs" => Language::Rust,
        "py" | "pyw" => Language::Python,
        "js" | "jsx" | "mjs" | "cjs" => Language::JavaScript,
        "ts" | "tsx" | "mts" | "cts" => Language::TypeScript,
        "c" | "h" => Language::C,
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => Language::Cpp,
        "cs" => Language::CSharp,
        "go" => Language::Go,
        "java" => Language::Java,
        "kt" | "kts" => Language::Kotlin,
        "sh" | "bash" | "zsh" | "fish" => Language::Shell,
        "json" | "jsonc" | "jsonl" | "ndjson" | "ipynb" => Language::Json,
        "toml" => Language::Toml,
        "yaml" | "yml" => Language::Yaml,
        "html" | "htm" | "xhtml" | "xml" | "svg" | "vue" | "svelte" => Language::Markup,
        "css" | "scss" | "sass" | "less" => Language::Css,
        "sql" => Language::Sql,
        "php" => Language::Php,
        "rb" => Language::Ruby,
        "swift" => Language::Swift,
        "lua" => Language::Lua,
        "ini" | "cfg" | "conf" | "properties" => Language::Ini,
        "bat" | "cmd" => Language::Batch,
        "ps1" | "psm1" | "psd1" => Language::PowerShell,
        _ => return None,
    };
    Some(language)
}

struct Profile {
    line_comments: &'static [&'static str],
    block_comment: Option<(&'static str, &'static str)>,
    quotes: &'static [u8],
    triple_quotes: bool,
    case_insensitive: bool,
    preprocessor: bool,
    markup: bool,
    css: bool,
    key_value: bool,
    toml_like: bool,
    keywords: &'static [&'static str],
    types: &'static [&'static str],
}

const RUST_KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type",
    "unsafe", "use", "where", "while", "yield",
];
const RUST_TYPES: &[&str] = &[
    "bool", "char", "str", "String", "Vec", "Option", "Result", "Box", "Rc", "Arc", "HashMap",
    "HashSet", "BTreeMap", "BTreeSet", "Path", "PathBuf", "OsStr", "OsString", "u8", "u16", "u32",
    "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize", "f32", "f64",
];
const PYTHON_KEYWORDS: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
    "else", "except", "False", "finally", "for", "from", "global", "if", "import", "in", "is",
    "lambda", "None", "nonlocal", "not", "or", "pass", "raise", "return", "True", "try", "while",
    "with", "yield", "match", "case",
];
const PYTHON_TYPES: &[&str] = &[
    "int", "float", "str", "bool", "list", "dict", "set", "tuple", "bytes", "object", "range",
    "len", "print", "Any", "Optional", "List", "Dict", "Tuple", "Set",
];
const JS_KEYWORDS: &[&str] = &[
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "let",
    "new",
    "null",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
    "async",
    "await",
    "of",
    "static",
    "get",
    "set",
];
const TS_KEYWORDS: &[&str] = &[
    "interface",
    "type",
    "enum",
    "implements",
    "public",
    "private",
    "protected",
    "readonly",
    "namespace",
    "declare",
    "abstract",
    "as",
    "unknown",
    "keyof",
    "infer",
    "is",
    "override",
    "satisfies",
];
const JS_TYPES: &[&str] = &[
    "string", "number", "boolean", "any", "void", "never", "unknown", "object", "symbol", "bigint",
    "Array", "Promise", "Map", "Set", "Date", "RegExp", "Error", "Record", "Partial", "Readonly",
];
const C_KEYWORDS: &[&str] = &[
    "auto",
    "break",
    "case",
    "char",
    "const",
    "continue",
    "default",
    "do",
    "double",
    "else",
    "enum",
    "extern",
    "float",
    "for",
    "goto",
    "if",
    "inline",
    "int",
    "long",
    "register",
    "restrict",
    "return",
    "short",
    "signed",
    "sizeof",
    "static",
    "struct",
    "switch",
    "typedef",
    "union",
    "unsigned",
    "void",
    "volatile",
    "while",
    "_Bool",
    "_Alignas",
    "_Alignof",
    "_Atomic",
    "_Generic",
    "_Noreturn",
    "_Static_assert",
    "_Thread_local",
];
const CPP_KEYWORDS: &[&str] = &[
    "class",
    "namespace",
    "template",
    "typename",
    "public",
    "private",
    "protected",
    "virtual",
    "override",
    "final",
    "constexpr",
    "consteval",
    "constinit",
    "decltype",
    "noexcept",
    "nullptr",
    "true",
    "false",
    "using",
    "new",
    "delete",
    "throw",
    "try",
    "catch",
    "operator",
    "friend",
    "mutable",
    "explicit",
    "export",
    "co_await",
    "co_return",
    "co_yield",
    "this",
    "concept",
    "requires",
];
const C_TYPES: &[&str] = &[
    "bool",
    "int8_t",
    "int16_t",
    "int32_t",
    "int64_t",
    "uint8_t",
    "uint16_t",
    "uint32_t",
    "uint64_t",
    "size_t",
    "ssize_t",
    "ptrdiff_t",
    "FILE",
    "std",
    "string",
    "vector",
    "map",
    "unordered_map",
    "set",
    "unordered_set",
    "unique_ptr",
    "shared_ptr",
    "weak_ptr",
    "optional",
    "variant",
    "pair",
    "tuple",
    "array",
];
const CSHARP_KEYWORDS: &[&str] = &[
    "abstract",
    "as",
    "base",
    "bool",
    "break",
    "byte",
    "case",
    "catch",
    "char",
    "checked",
    "class",
    "const",
    "continue",
    "decimal",
    "default",
    "delegate",
    "do",
    "double",
    "else",
    "enum",
    "event",
    "explicit",
    "extern",
    "false",
    "finally",
    "fixed",
    "float",
    "for",
    "foreach",
    "goto",
    "if",
    "implicit",
    "in",
    "int",
    "interface",
    "internal",
    "is",
    "lock",
    "long",
    "namespace",
    "new",
    "null",
    "object",
    "operator",
    "out",
    "override",
    "params",
    "private",
    "protected",
    "public",
    "readonly",
    "ref",
    "return",
    "sbyte",
    "sealed",
    "short",
    "sizeof",
    "stackalloc",
    "static",
    "string",
    "struct",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "uint",
    "ulong",
    "unchecked",
    "unsafe",
    "ushort",
    "using",
    "virtual",
    "void",
    "volatile",
    "while",
    "async",
    "await",
    "var",
    "record",
    "init",
    "with",
    "get",
    "set",
    "required",
    "file",
    "global",
    "partial",
    "yield",
    "when",
];
const CSHARP_TYPES: &[&str] = &[
    "dynamic",
    "Task",
    "List",
    "Dictionary",
    "IEnumerable",
    "HashSet",
    "Span",
    "Memory",
    "String",
    "Object",
    "Int32",
    "Int64",
    "Double",
    "Boolean",
    "DateTime",
    "Exception",
];
const GO_KEYWORDS: &[&str] = &[
    "break",
    "default",
    "func",
    "interface",
    "select",
    "case",
    "defer",
    "go",
    "map",
    "struct",
    "chan",
    "else",
    "goto",
    "package",
    "switch",
    "const",
    "fallthrough",
    "if",
    "range",
    "type",
    "continue",
    "for",
    "import",
    "return",
    "var",
];
const GO_TYPES: &[&str] = &[
    "bool",
    "byte",
    "complex64",
    "complex128",
    "error",
    "float32",
    "float64",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "rune",
    "string",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uintptr",
    "any",
    "comparable",
];
const JAVA_KEYWORDS: &[&str] = &[
    "abstract",
    "assert",
    "boolean",
    "break",
    "byte",
    "case",
    "catch",
    "char",
    "class",
    "const",
    "continue",
    "default",
    "do",
    "double",
    "else",
    "enum",
    "extends",
    "false",
    "final",
    "finally",
    "float",
    "for",
    "goto",
    "if",
    "implements",
    "import",
    "instanceof",
    "int",
    "interface",
    "long",
    "native",
    "new",
    "null",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "short",
    "static",
    "strictfp",
    "super",
    "switch",
    "synchronized",
    "this",
    "throw",
    "throws",
    "transient",
    "true",
    "try",
    "void",
    "volatile",
    "while",
    "var",
    "record",
    "sealed",
    "permits",
    "yield",
];
const JAVA_TYPES: &[&str] = &[
    "String",
    "Object",
    "List",
    "Map",
    "Set",
    "Integer",
    "Long",
    "Double",
    "Boolean",
    "Character",
    "Optional",
    "Stream",
    "ArrayList",
    "HashMap",
    "HashSet",
    "Exception",
    "Throwable",
];
const KOTLIN_KEYWORDS: &[&str] = &[
    "package",
    "import",
    "class",
    "interface",
    "object",
    "fun",
    "val",
    "var",
    "if",
    "else",
    "when",
    "for",
    "while",
    "do",
    "return",
    "break",
    "continue",
    "in",
    "is",
    "as",
    "typeof",
    "null",
    "true",
    "false",
    "this",
    "super",
    "throw",
    "try",
    "catch",
    "finally",
    "override",
    "open",
    "abstract",
    "final",
    "sealed",
    "data",
    "enum",
    "companion",
    "lateinit",
    "by",
    "init",
    "constructor",
    "private",
    "protected",
    "public",
    "internal",
    "inline",
    "noinline",
    "crossinline",
    "reified",
    "suspend",
    "operator",
    "infix",
    "tailrec",
    "external",
    "vararg",
    "out",
    "typealias",
    "where",
    "get",
    "set",
    "const",
    "annotation",
];
const KOTLIN_TYPES: &[&str] = &[
    "Int",
    "Long",
    "Double",
    "Float",
    "Boolean",
    "Char",
    "String",
    "Any",
    "Unit",
    "Nothing",
    "List",
    "MutableList",
    "Map",
    "MutableMap",
    "Set",
    "Array",
    "Byte",
    "Short",
];
const SHELL_KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "case", "esac", "for", "select", "while", "until", "do",
    "done", "in", "function", "time", "coproc", "return", "exit", "break", "continue", "local",
    "export", "readonly", "declare", "typeset", "unset", "shift", "source", "alias", "echo",
    "printf", "test", "true", "false",
];
const JSON_KEYWORDS: &[&str] = &["true", "false", "null"];
const TOML_KEYWORDS: &[&str] = &["true", "false"];
const SQL_KEYWORDS: &[&str] = &[
    "select",
    "from",
    "where",
    "insert",
    "into",
    "values",
    "update",
    "set",
    "delete",
    "create",
    "table",
    "drop",
    "alter",
    "add",
    "column",
    "index",
    "view",
    "join",
    "inner",
    "left",
    "right",
    "full",
    "outer",
    "on",
    "as",
    "and",
    "or",
    "not",
    "null",
    "is",
    "in",
    "like",
    "between",
    "order",
    "by",
    "group",
    "having",
    "limit",
    "offset",
    "union",
    "all",
    "distinct",
    "case",
    "when",
    "then",
    "else",
    "end",
    "begin",
    "commit",
    "rollback",
    "primary",
    "key",
    "foreign",
    "references",
    "unique",
    "default",
    "check",
    "constraint",
    "if",
    "exists",
    "asc",
    "desc",
    "count",
    "sum",
    "avg",
    "min",
    "max",
];
const SQL_TYPES: &[&str] = &[
    "int",
    "integer",
    "bigint",
    "smallint",
    "tinyint",
    "varchar",
    "char",
    "text",
    "date",
    "datetime",
    "timestamp",
    "boolean",
    "float",
    "double",
    "decimal",
    "numeric",
];
const PHP_KEYWORDS: &[&str] = &[
    "abstract",
    "and",
    "array",
    "as",
    "break",
    "callable",
    "case",
    "catch",
    "class",
    "clone",
    "const",
    "continue",
    "declare",
    "default",
    "do",
    "echo",
    "else",
    "elseif",
    "empty",
    "enddeclare",
    "endfor",
    "endforeach",
    "endif",
    "endswitch",
    "endwhile",
    "enum",
    "extends",
    "final",
    "finally",
    "fn",
    "for",
    "foreach",
    "function",
    "global",
    "goto",
    "if",
    "implements",
    "include",
    "include_once",
    "instanceof",
    "insteadof",
    "interface",
    "isset",
    "list",
    "match",
    "namespace",
    "new",
    "or",
    "print",
    "private",
    "protected",
    "public",
    "readonly",
    "require",
    "require_once",
    "return",
    "static",
    "switch",
    "throw",
    "trait",
    "try",
    "unset",
    "use",
    "var",
    "while",
    "xor",
    "yield",
    "true",
    "false",
    "null",
    "self",
    "parent",
    "__construct",
    "__destruct",
];
const PHP_TYPES: &[&str] = &[
    "int",
    "float",
    "string",
    "bool",
    "array",
    "object",
    "mixed",
    "void",
    "never",
    "iterable",
    "callable",
    "DateTime",
    "Exception",
    "Throwable",
];
const RUBY_KEYWORDS: &[&str] = &[
    "BEGIN",
    "END",
    "alias",
    "and",
    "begin",
    "break",
    "case",
    "class",
    "def",
    "defined?",
    "do",
    "else",
    "elsif",
    "end",
    "ensure",
    "false",
    "for",
    "if",
    "in",
    "module",
    "next",
    "nil",
    "not",
    "or",
    "redo",
    "rescue",
    "retry",
    "return",
    "self",
    "super",
    "then",
    "true",
    "undef",
    "unless",
    "until",
    "when",
    "while",
    "yield",
    "require",
    "include",
    "extend",
    "attr_accessor",
    "puts",
];
const RUBY_TYPES: &[&str] = &[
    "String", "Integer", "Float", "Array", "Hash", "Symbol", "Object", "Class", "Module", "Kernel",
    "Range", "Regexp", "Time",
];
const SWIFT_KEYWORDS: &[&str] = &[
    "associatedtype",
    "class",
    "deinit",
    "enum",
    "extension",
    "fileprivate",
    "func",
    "import",
    "init",
    "inout",
    "internal",
    "let",
    "open",
    "operator",
    "private",
    "protocol",
    "public",
    "rethrows",
    "static",
    "struct",
    "subscript",
    "typealias",
    "var",
    "break",
    "case",
    "continue",
    "default",
    "defer",
    "do",
    "else",
    "fallthrough",
    "for",
    "guard",
    "if",
    "in",
    "repeat",
    "return",
    "switch",
    "where",
    "while",
    "as",
    "Any",
    "catch",
    "false",
    "is",
    "nil",
    "super",
    "self",
    "Self",
    "throw",
    "throws",
    "true",
    "try",
    "async",
    "await",
    "some",
    "any",
];
const SWIFT_TYPES: &[&str] = &[
    "Bool",
    "Int",
    "Double",
    "Float",
    "String",
    "Character",
    "Array",
    "Dictionary",
    "Set",
    "Optional",
    "Result",
    "Date",
    "URL",
    "Data",
    "Error",
];
const LUA_KEYWORDS: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "goto", "if", "in",
    "local", "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];
const INI_KEYWORDS: &[&str] = &["true", "false", "yes", "no", "on", "off"];
const BATCH_KEYWORDS: &[&str] = &[
    "echo", "set", "if", "else", "for", "in", "do", "goto", "call", "exit", "start", "cd", "pushd",
    "popd", "dir", "copy", "move", "del", "ren", "setlocal", "endlocal", "shift", "timeout",
    "choice", "pause", "type", "findstr", "where", "title", "color", "cls", "rem",
];
const POWERSHELL_KEYWORDS: &[&str] = &[
    "begin",
    "break",
    "catch",
    "class",
    "continue",
    "data",
    "define",
    "do",
    "dynamicparam",
    "else",
    "elseif",
    "end",
    "enum",
    "exit",
    "filter",
    "finally",
    "for",
    "foreach",
    "from",
    "function",
    "if",
    "in",
    "param",
    "process",
    "return",
    "switch",
    "throw",
    "trap",
    "try",
    "until",
    "using",
    "var",
    "while",
    "workflow",
    "true",
    "false",
    "null",
];
const POWERSHELL_TYPES: &[&str] = &[
    "string",
    "int",
    "long",
    "double",
    "bool",
    "object",
    "array",
    "hashtable",
    "pscustomobject",
    "void",
    "switch",
    "datetime",
    "regex",
];

fn profile(language: Language) -> Profile {
    match language {
        Language::Rust => Profile {
            line_comments: &["//"],
            block_comment: Some(("/*", "*/")),
            quotes: b"\"",
            triple_quotes: false,
            case_insensitive: false,
            preprocessor: false,
            markup: false,
            css: false,
            key_value: false,
            toml_like: false,
            keywords: RUST_KEYWORDS,
            types: RUST_TYPES,
        },
        Language::Python => Profile {
            line_comments: &["#"],
            block_comment: None,
            quotes: b"\"'",
            triple_quotes: true,
            case_insensitive: false,
            preprocessor: false,
            markup: false,
            css: false,
            key_value: false,
            toml_like: false,
            keywords: PYTHON_KEYWORDS,
            types: PYTHON_TYPES,
        },
        Language::JavaScript => Profile {
            line_comments: &["//"],
            block_comment: Some(("/*", "*/")),
            quotes: b"\"'`",
            triple_quotes: false,
            case_insensitive: false,
            preprocessor: false,
            markup: false,
            css: false,
            key_value: false,
            toml_like: false,
            keywords: JS_KEYWORDS,
            types: JS_TYPES,
        },
        Language::TypeScript => Profile {
            line_comments: &["//"],
            block_comment: Some(("/*", "*/")),
            quotes: b"\"'`",
            triple_quotes: false,
            case_insensitive: false,
            preprocessor: false,
            markup: false,
            css: false,
            key_value: false,
            toml_like: false,
            keywords: TS_KEYWORDS,
            types: JS_TYPES,
        },
        Language::C => Profile {
            line_comments: &["//"],
            block_comment: Some(("/*", "*/")),
            quotes: b"\"'",
            triple_quotes: false,
            case_insensitive: false,
            preprocessor: true,
            markup: false,
            css: false,
            key_value: false,
            toml_like: false,
            keywords: C_KEYWORDS,
            types: C_TYPES,
        },
        Language::Cpp => Profile {
            line_comments: &["//"],
            block_comment: Some(("/*", "*/")),
            quotes: b"\"'",
            triple_quotes: false,
            case_insensitive: false,
            preprocessor: true,
            markup: false,
            css: false,
            key_value: false,
            toml_like: false,
            keywords: CPP_KEYWORDS,
            types: C_TYPES,
        },
        Language::CSharp => Profile {
            line_comments: &["//"],
            block_comment: Some(("/*", "*/")),
            quotes: b"\"'",
            triple_quotes: false,
            case_insensitive: false,
            preprocessor: true,
            markup: false,
            css: false,
            key_value: false,
            toml_like: false,
            keywords: CSHARP_KEYWORDS,
            types: CSHARP_TYPES,
        },
        Language::Go => Profile {
            line_comments: &["//"],
            block_comment: Some(("/*", "*/")),
            quotes: b"\"'`",
            triple_quotes: false,
            case_insensitive: false,
            preprocessor: false,
            markup: false,
            css: false,
            key_value: false,
            toml_like: false,
            keywords: GO_KEYWORDS,
            types: GO_TYPES,
        },
        Language::Java => Profile {
            line_comments: &["//"],
            block_comment: Some(("/*", "*/")),
            quotes: b"\"'",
            triple_quotes: false,
            case_insensitive: false,
            preprocessor: false,
            markup: false,
            css: false,
            key_value: false,
            toml_like: false,
            keywords: JAVA_KEYWORDS,
            types: JAVA_TYPES,
        },
        Language::Kotlin => Profile {
            line_comments: &["//"],
            block_comment: Some(("/*", "*/")),
            quotes: b"\"'",
            triple_quotes: false,
            case_insensitive: false,
            preprocessor: false,
            markup: false,
            css: false,
            key_value: false,
            toml_like: false,
            keywords: KOTLIN_KEYWORDS,
            types: KOTLIN_TYPES,
        },
        Language::Shell => Profile {
            line_comments: &["#"],
            block_comment: None,
            quotes: b"\"'`",
            triple_quotes: false,
            case_insensitive: false,
            preprocessor: false,
            markup: false,
            css: false,
            key_value: false,
            toml_like: false,
            keywords: SHELL_KEYWORDS,
            types: &[],
        },
        Language::Json => Profile {
            line_comments: &[],
            block_comment: None,
            quotes: b"\"",
            triple_quotes: false,
            case_insensitive: false,
            preprocessor: false,
            markup: false,
            css: false,
            key_value: true,
            toml_like: false,
            keywords: JSON_KEYWORDS,
            types: &[],
        },
        Language::Toml => Profile {
            line_comments: &["#"],
            block_comment: None,
            quotes: b"\"'",
            triple_quotes: false,
            case_insensitive: false,
            preprocessor: false,
            markup: false,
            css: false,
            key_value: true,
            toml_like: true,
            keywords: TOML_KEYWORDS,
            types: &[],
        },
        Language::Yaml => Profile {
            line_comments: &["#"],
            block_comment: None,
            quotes: b"\"'",
            triple_quotes: false,
            case_insensitive: false,
            preprocessor: false,
            markup: false,
            css: false,
            key_value: true,
            toml_like: false,
            keywords: JSON_KEYWORDS,
            types: &[],
        },
        Language::Markup => Profile {
            line_comments: &[],
            block_comment: Some(("<!--", "-->")),
            quotes: b"\"'",
            triple_quotes: false,
            case_insensitive: true,
            preprocessor: false,
            markup: true,
            css: false,
            key_value: false,
            toml_like: false,
            keywords: &[],
            types: &[],
        },
        Language::Css => Profile {
            line_comments: &["//"],
            block_comment: Some(("/*", "*/")),
            quotes: b"\"'",
            triple_quotes: false,
            case_insensitive: true,
            preprocessor: false,
            markup: false,
            css: true,
            key_value: false,
            toml_like: false,
            keywords: &[
                "media",
                "import",
                "charset",
                "keyframes",
                "font-face",
                "supports",
                "page",
                "namespace",
                "layer",
                "container",
                "property",
                "scope",
            ],
            types: &[],
        },
        Language::Sql => Profile {
            line_comments: &["--"],
            block_comment: Some(("/*", "*/")),
            quotes: b"\"'`",
            triple_quotes: false,
            case_insensitive: true,
            preprocessor: false,
            markup: false,
            css: false,
            key_value: false,
            toml_like: false,
            keywords: SQL_KEYWORDS,
            types: SQL_TYPES,
        },
        Language::Php => Profile {
            line_comments: &["//", "#"],
            block_comment: Some(("/*", "*/")),
            quotes: b"\"'",
            triple_quotes: false,
            case_insensitive: false,
            preprocessor: false,
            markup: false,
            css: false,
            key_value: false,
            toml_like: false,
            keywords: PHP_KEYWORDS,
            types: PHP_TYPES,
        },
        Language::Ruby => Profile {
            line_comments: &["#"],
            block_comment: None,
            quotes: b"\"'",
            triple_quotes: false,
            case_insensitive: false,
            preprocessor: false,
            markup: false,
            css: false,
            key_value: false,
            toml_like: false,
            keywords: RUBY_KEYWORDS,
            types: RUBY_TYPES,
        },
        Language::Swift => Profile {
            line_comments: &["//"],
            block_comment: Some(("/*", "*/")),
            quotes: b"\"",
            triple_quotes: false,
            case_insensitive: false,
            preprocessor: false,
            markup: false,
            css: false,
            key_value: false,
            toml_like: false,
            keywords: SWIFT_KEYWORDS,
            types: SWIFT_TYPES,
        },
        Language::Lua => Profile {
            line_comments: &["--"],
            block_comment: Some(("--[[", "]]")),
            quotes: b"\"'",
            triple_quotes: false,
            case_insensitive: false,
            preprocessor: false,
            markup: false,
            css: false,
            key_value: false,
            toml_like: false,
            keywords: LUA_KEYWORDS,
            types: &[],
        },
        Language::Ini => Profile {
            line_comments: &["#", ";"],
            block_comment: None,
            quotes: b"\"'",
            triple_quotes: false,
            case_insensitive: true,
            preprocessor: false,
            markup: false,
            css: false,
            key_value: true,
            toml_like: true,
            keywords: INI_KEYWORDS,
            types: &[],
        },
        Language::Batch => Profile {
            line_comments: &["::"],
            block_comment: None,
            quotes: b"\"",
            triple_quotes: false,
            case_insensitive: true,
            preprocessor: false,
            markup: false,
            css: false,
            key_value: false,
            toml_like: false,
            keywords: BATCH_KEYWORDS,
            types: &[],
        },
        Language::PowerShell => Profile {
            line_comments: &["#"],
            block_comment: Some(("<#", "#>")),
            quotes: b"\"'",
            triple_quotes: false,
            case_insensitive: true,
            preprocessor: false,
            markup: false,
            css: false,
            key_value: false,
            toml_like: false,
            keywords: POWERSHELL_KEYWORDS,
            types: POWERSHELL_TYPES,
        },
    }
}

struct LexState {
    block_comment: Option<&'static str>,
    triple_quote: Option<&'static str>,
    markup_tag: bool,
}

/// Highlights every line of `lines`, returning one contiguous list of spans per
/// line. Line indexes match the caller's wrapped/display line indexes.
pub fn highlight_lines(lines: &[&str], language: Language) -> Vec<Vec<Span>> {
    let spec = profile(language);
    let mut state = LexState {
        block_comment: None,
        triple_quote: None,
        markup_tag: false,
    };
    lines
        .iter()
        .map(|line| {
            let mut spans = Vec::new();
            highlight_line(line, &spec, &mut state, &mut spans);
            spans
        })
        .collect()
}

fn highlight_line(line: &str, spec: &Profile, state: &mut LexState, out: &mut Vec<Span>) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut index = 0usize;
    let mut cursor = 0usize;
    let mut raw: Vec<(usize, usize, TokenKind)> = Vec::new();

    if spec.toml_like && line.trim_start().starts_with('[') {
        let start = line.len() - line.trim_start().len();
        raw.push((start, len, TokenKind::Keyword));
        emit_converted(line, raw, out);
        return;
    }

    while index < len {
        // Continuation of a block comment / triple-quoted string from a
        // previous display line.
        if let Some(end_marker) = state.block_comment {
            if let Some(found) = line[index..].find(end_marker) {
                let end = index + found + end_marker.len();
                raw.push((index, end, TokenKind::Comment));
                index = end;
                cursor = end;
                state.block_comment = None;
            } else {
                raw.push((index, len, TokenKind::Comment));
                cursor = len;
                break;
            }
            continue;
        }
        if let Some(end_marker) = state.triple_quote {
            if let Some(found) = line[index..].find(end_marker) {
                let end = index + found + end_marker.len();
                raw.push((index, end, TokenKind::String));
                index = end;
                cursor = end;
                state.triple_quote = None;
            } else {
                raw.push((index, len, TokenKind::String));
                cursor = len;
                break;
            }
            continue;
        }

        let rest = &line[index..];
        let Some(ch) = rest.chars().next() else {
            break;
        };

        // Block comment start.
        if let Some((open, close)) = spec.block_comment {
            if let Some(after_open) = rest.strip_prefix(open) {
                if let Some(found) = after_open.find(close) {
                    let end = index + open.len() + found + close.len();
                    raw.push((index, end, TokenKind::Comment));
                    index = end;
                    cursor = end;
                } else {
                    raw.push((index, len, TokenKind::Comment));
                    index = len;
                    cursor = len;
                    state.block_comment = Some(close);
                }
                continue;
            }
        }

        // Line comment start. Rust's `#[...]` attribute is not a comment, and
        // SQL's `--` / Lua's `--[[` were already handled above.
        if !(spec.preprocessor && rest.starts_with('#'))
            && !(spec.markup && rest.starts_with("</"))
            && spec
                .line_comments
                .iter()
                .any(|marker| rest.starts_with(marker))
        {
            raw.push((index, len, TokenKind::Comment));
            cursor = len;
            break;
        }

        // Python triple-quoted strings.
        if spec.triple_quotes && (rest.starts_with("\"\"\"") || rest.starts_with("'''")) {
            let quote = if rest.starts_with("\"\"\"") {
                "\"\"\""
            } else {
                "'''"
            };
            if let Some(found) = rest[quote.len()..].find(quote) {
                let end = index + quote.len() + found + quote.len();
                raw.push((index, end, TokenKind::String));
                index = end;
                cursor = end;
            } else {
                raw.push((index, len, TokenKind::String));
                index = len;
                cursor = len;
                state.triple_quote = Some(quote);
            }
            continue;
        }

        // Strings.
        if spec.quotes.contains(&bytes[index]) {
            let quote = bytes[index];
            let mut end = index + 1;
            while end < len {
                let byte = bytes[end];
                if byte == b'\\' && !(spec.case_insensitive && matches!(quote, b'\'' | b'"')) {
                    end += 1;
                    if end < len {
                        end += line[end..].chars().next().map_or(1, char::len_utf8);
                    }
                    continue;
                }
                if byte == quote {
                    // SQL escapes a quote by doubling it.
                    if spec.case_insensitive
                        && matches!(quote, b'\'' | b'"')
                        && bytes.get(end + 1) == Some(&quote)
                    {
                        end += 2;
                        continue;
                    }
                    end += 1;
                    break;
                }
                end += line[end..].chars().next().map_or(1, char::len_utf8);
            }
            let trimmed = line[end..].trim_start();
            let kind = if spec.key_value && trimmed.starts_with(':') {
                TokenKind::Type
            } else {
                TokenKind::String
            };
            raw.push((index, end, kind));
            index = end;
            cursor = end;
            continue;
        }

        // Shell / PHP / PowerShell variables.
        if ch == '$'
            && (same_words(spec.keywords, SHELL_KEYWORDS)
                || same_words(spec.keywords, PHP_KEYWORDS)
                || same_words(spec.keywords, POWERSHELL_KEYWORDS))
        {
            let mut end = index + 1;
            if end < len && bytes[end] == b'{' {
                end += 1;
                while end < len && bytes[end] != b'}' {
                    end += 1;
                }
                if end < len {
                    end += 1;
                }
            } else {
                while end < len {
                    let b = bytes[end];
                    if b.is_ascii_alphanumeric() || b == b'_' {
                        end += 1;
                    } else {
                        break;
                    }
                }
            }
            if end > index + 1 {
                raw.push((index, end, TokenKind::Type));
                index = end;
                cursor = end;
                continue;
            }
        }

        // C/C++/C# preprocessor directives.
        if spec.preprocessor && ch == '#' {
            let mut end = index + 1;
            while end < len && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            raw.push((index, end, TokenKind::Keyword));
            index = end;
            cursor = end;
            continue;
        }

        // Markup tags and attributes.
        if spec.markup {
            if ch == '<' {
                let mut end = index + 1;
                while end < len && matches!(bytes[end], b'/' | b'!' | b'?') {
                    end += 1;
                }
                while end < len
                    && (bytes[end].is_ascii_alphanumeric()
                        || matches!(bytes[end], b'-' | b'_' | b':'))
                {
                    end += 1;
                }
                if end > index + 1 {
                    raw.push((index, end, TokenKind::Keyword));
                    index = end;
                    cursor = end;
                    state.markup_tag = true;
                    continue;
                }
                raw.push((index, index + 1, TokenKind::Plain));
                index += 1;
                cursor = index;
                continue;
            }
            if ch == '>' {
                state.markup_tag = false;
                raw.push((index, index + 1, TokenKind::Plain));
                index += 1;
                cursor = index;
                continue;
            }
            if state.markup_tag && (ch.is_ascii_alphabetic() || matches!(ch, '_' | ':' | '@')) {
                let start = index;
                let mut end = index + 1;
                while end < len
                    && (bytes[end].is_ascii_alphanumeric()
                        || matches!(bytes[end], b'-' | b'_' | b':' | b'.'))
                {
                    end += 1;
                }
                raw.push((start, end, TokenKind::Type));
                index = end;
                cursor = end;
                continue;
            }
        }

        // Numbers.
        if ch.is_ascii_digit() {
            let start = index;
            let mut end = index + 1;
            while end < len {
                let b = bytes[end];
                let exponent_sign =
                    matches!(b, b'+' | b'-') && matches!(bytes[end - 1], b'e' | b'E' | b'p' | b'P');
                if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.') || exponent_sign {
                    end += 1;
                } else {
                    break;
                }
            }
            raw.push((start, end, TokenKind::Number));
            index = end;
            cursor = end;
            continue;
        }

        // CSS at-rules and custom properties.
        if spec.css && ch == '@' {
            let mut end = index + 1;
            while end < len
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'-' | b'_'))
            {
                end += 1;
            }
            raw.push((index, end, TokenKind::Keyword));
            index = end;
            cursor = end;
            continue;
        }
        if spec.css && ch == '-' && rest.starts_with("--") {
            let mut end = index + 2;
            while end < len
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'-' | b'_'))
            {
                end += 1;
            }
            raw.push((index, end, TokenKind::Type));
            index = end;
            cursor = end;
            continue;
        }

        // Identifiers: keywords, types, function calls, and config keys.
        if ch.is_ascii_alphabetic()
            || ch == '_'
            || (ch == '@'
                && (same_words(spec.keywords, PYTHON_KEYWORDS)
                    || same_words(spec.keywords, JAVA_KEYWORDS)
                    || same_words(spec.keywords, KOTLIN_KEYWORDS)
                    || same_words(spec.keywords, CSHARP_KEYWORDS)
                    || same_words(spec.keywords, RUBY_KEYWORDS)
                    || same_words(spec.keywords, SWIFT_KEYWORDS)))
        {
            let start = index;
            let mut end = index + 1;
            while end < len && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            let word = &line[start..end];
            let after = line[end..].trim_start();
            let next_char = after.chars().next();
            let is_key = (spec.css && next_char == Some(':') && !after.starts_with("::"))
                || (spec.key_value && matches!(next_char, Some(':') | Some('=')));
            let is_function = next_char == Some('(')
                || (word.len() > 1
                    && word
                        .chars()
                        .all(|c| !c.is_ascii_alphabetic() || c.is_ascii_uppercase())
                    && after.starts_with('!'));
            let kind = if is_key {
                TokenKind::Type
            } else if in_words(word, spec.keywords, spec.case_insensitive) {
                TokenKind::Keyword
            } else if in_words(word, spec.types, spec.case_insensitive) {
                TokenKind::Type
            } else if is_function {
                TokenKind::Function
            } else {
                TokenKind::Plain
            };
            raw.push((start, end, kind));
            index = end;
            cursor = end;
            continue;
        }

        // Anything else is punctuation or whitespace.
        let width = ch.len_utf8();
        index += width;
        let _ = cursor;
        cursor = index;
    }

    if cursor < len && state.block_comment.is_none() && state.triple_quote.is_none() {
        raw.push((cursor, len, TokenKind::Plain));
    }
    emit_converted(line, raw, out);
}

fn emit_converted(line: &str, raw: Vec<(usize, usize, TokenKind)>, out: &mut Vec<Span>) {
    if line.is_empty() {
        return;
    }
    let mut map = vec![0usize; line.len() + 1];
    let mut units = 0usize;
    let mut byte = 0usize;
    for ch in line.chars() {
        let next = byte + ch.len_utf8();
        for slot in &mut map[byte..next] {
            *slot = units;
        }
        units += ch.len_utf16();
        byte = next;
    }
    map[line.len()] = units;

    let mut cursor = 0usize;
    for (start, end, kind) in raw {
        if start > cursor {
            push_span(out, map[cursor], map[start], TokenKind::Plain);
        }
        if end > start {
            push_span(out, map[start], map[end], kind);
        }
        cursor = cursor.max(end);
    }
    if cursor < line.len() {
        push_span(out, map[cursor], map[line.len()], TokenKind::Plain);
    }
}

fn push_span(out: &mut Vec<Span>, start: usize, end: usize, kind: TokenKind) {
    if end <= start {
        return;
    }
    if let Some(last) = out.last_mut() {
        if last.end == start && last.kind == kind {
            last.end = end;
            return;
        }
    }
    out.push(Span { start, end, kind });
}

fn same_words(left: &[&str], right: &[&str]) -> bool {
    std::ptr::eq(left.as_ptr(), right.as_ptr())
}

fn in_words(word: &str, words: &[&str], case_insensitive: bool) -> bool {
    if words.is_empty() {
        return false;
    }
    if case_insensitive {
        words
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(word))
    } else {
        words.contains(&word)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind_at<'a>(line: &str, spans: &'a [Span], needle: &str) -> &'a TokenKind {
        let start: usize = line[..line.find(needle).unwrap()].encode_utf16().count();
        &spans
            .iter()
            .find(|span| span.start <= start && start < span.end)
            .unwrap()
            .kind
    }

    fn all_text(line: &str, spans: &[Span]) -> Vec<(String, TokenKind)> {
        let units: Vec<u16> = line.encode_utf16().collect();
        spans
            .iter()
            .map(|span| {
                (
                    String::from_utf16_lossy(&units[span.start..span.end]),
                    span.kind,
                )
            })
            .collect()
    }

    #[test]
    fn detects_languages_by_extension() {
        assert_eq!(language_for(Path::new("src/main.rs")), Some(Language::Rust));
        assert_eq!(
            language_for(Path::new("app.tsx")),
            Some(Language::TypeScript)
        );
        assert_eq!(language_for(Path::new("README.md")), None);
        assert_eq!(
            language_for(Path::new("tailwind.config.js")),
            Some(Language::JavaScript)
        );
        assert_eq!(
            language_for(Path::new("analysis.ipynb")),
            Some(Language::Json)
        );
    }

    #[test]
    fn rust_keyword_string_and_comment_are_distinct() {
        let line = "let msg = \"fn main // not a comment\"; // real comment";
        let spans = highlight_lines(&[line], Language::Rust).pop().unwrap();
        assert_eq!(*kind_at(line, &spans, "let"), TokenKind::Keyword);
        assert_eq!(*kind_at(line, &spans, "msg"), TokenKind::Plain);
        assert_eq!(*kind_at(line, &spans, "\"fn main"), TokenKind::String);
        assert_eq!(
            *kind_at(line, &spans, "// real comment"),
            TokenKind::Comment
        );
        assert_eq!(
            all_text(line, &spans)
                .iter()
                .map(|(t, _)| t.as_str())
                .collect::<String>(),
            line
        );
    }

    #[test]
    fn function_calls_and_types_are_recognised() {
        let line = "fn run(items: Vec<String>) -> usize { items.len() }";
        let spans = highlight_lines(&[line], Language::Rust).pop().unwrap();
        assert_eq!(*kind_at(line, &spans, "fn"), TokenKind::Keyword);
        assert_eq!(*kind_at(line, &spans, "run"), TokenKind::Function);
        assert_eq!(*kind_at(line, &spans, "Vec"), TokenKind::Type);
        assert_eq!(*kind_at(line, &spans, "len"), TokenKind::Function);
    }

    #[test]
    fn block_comments_carry_across_lines() {
        let lines = ["let a = 1; /* open", "still comment", "close */ let b = 2;"];
        let spans = highlight_lines(&lines, Language::Rust);
        assert_eq!(kind_at(lines[1], &spans[1], "still"), &TokenKind::Comment);
        assert_eq!(kind_at(lines[2], &spans[2], "let"), &TokenKind::Keyword);
        assert_eq!(kind_at(lines[2], &spans[2], "2"), &TokenKind::Number);
    }

    #[test]
    fn utf16_offsets_keep_chinese_comments_aligned() {
        let line = "let 名称 = \"中文\"; // 注释";
        let spans = highlight_lines(&[line], Language::Rust).pop().unwrap();
        assert_eq!(*kind_at(line, &spans, "中文"), TokenKind::String);
        assert_eq!(*kind_at(line, &spans, "注释"), TokenKind::Comment);
        assert_eq!(spans.last().unwrap().end, line.encode_utf16().count());
    }

    #[test]
    fn python_triple_quotes_span_lines() {
        let lines = ["text = \"\"\"first", "second", "third\"\"\" + run()"];
        let spans = highlight_lines(&lines, Language::Python);
        assert_eq!(kind_at(lines[1], &spans[1], "second"), &TokenKind::String);
        assert_eq!(kind_at(lines[2], &spans[2], "run"), &TokenKind::Function);
    }

    #[test]
    fn config_keys_and_markup_tags_are_coloured() {
        let json = "  \"name\": \"peekrs\",";
        let spans = highlight_lines(&[json], Language::Json).pop().unwrap();
        assert_eq!(*kind_at(json, &spans, "name"), TokenKind::Type);
        assert_eq!(*kind_at(json, &spans, "peekrs"), TokenKind::String);

        let html = "<div class=\"card\">";
        let spans = highlight_lines(&[html], Language::Markup).pop().unwrap();
        assert_eq!(*kind_at(html, &spans, "div"), TokenKind::Keyword);
        assert_eq!(*kind_at(html, &spans, "class"), TokenKind::Type);
        assert_eq!(*kind_at(html, &spans, "card"), TokenKind::String);
    }

    #[test]
    fn sql_is_case_insensitive() {
        let line = "SELECT name FROM users WHERE id = 1";
        let spans = highlight_lines(&[line], Language::Sql).pop().unwrap();
        assert_eq!(*kind_at(line, &spans, "SELECT"), TokenKind::Keyword);
        assert_eq!(*kind_at(line, &spans, "FROM"), TokenKind::Keyword);
        assert_eq!(*kind_at(line, &spans, "users"), TokenKind::Plain);
        assert_eq!(*kind_at(line, &spans, "1"), TokenKind::Number);
    }
}
