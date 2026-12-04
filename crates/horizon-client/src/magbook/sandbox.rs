//! Strictly sandboxed PHP + HTML/CSS + JavaScript live execution engine for Mag Book v2.1+.
//!
//! Ported from `PhpSandboxInterpreter.java`, `JsSandboxInterpreter.java`, and `HtmlBookEngine.java`
//! in `OnekkYt/mag-book` v2.1.1 with zero OS/filesystem/network access and strict step/time/depth limits.

use std::{
    collections::HashMap,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MAX_STEPS: usize = 25_000;
const MAX_TIME_MS: u64 = 1200;
const MAX_OUTPUT_CHARS: usize = 65_536;
const MAX_CALL_DEPTH: usize = 48;

const BLOCKED_PHP_FUNCTIONS: &[&str] = &[
    "exec",
    "shell_exec",
    "system",
    "passthru",
    "popen",
    "proc_open",
    "pcntl_exec",
    "eval",
    "assert",
    "file_get_contents",
    "file_put_contents",
    "fopen",
    "fread",
    "fwrite",
    "unlink",
    "rmdir",
    "mkdir",
    "rename",
    "copy",
    "chmod",
    "chown",
    "scandir",
    "glob",
    "readfile",
    "include",
    "include_once",
    "require",
    "require_once",
    "curl_init",
    "curl_exec",
    "fsockopen",
    "mail",
    "phpinfo",
    "getenv",
    "putenv",
];

#[derive(Clone, Debug)]
pub struct RuntimeContext {
    pub player_name: String,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub dimension: String,
}

impl Default for RuntimeContext {
    fn default() -> Self {
        Self {
            player_name: "Player".to_owned(),
            x: 0,
            y: 64,
            z: 0,
            dimension: "overworld".to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleEntry {
    pub level: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockKind {
    Heading1,
    Heading2,
    Heading3,
    Text,
    CodePre,
    Button,
    Rule,
    ListItem,
    Link,
}

#[derive(Clone, Debug)]
pub struct DomElement {
    pub tag: String,
    pub id: String,
    pub css_class: String,
    pub kind: BlockKind,
    pub onclick: String,
    pub href: String,
    pub styles: Vec<(String, String)>,
    pub text: String,
    pub value: String,
    pub bold: bool,
    pub centered: bool,
}

impl DomElement {
    fn new(
        tag: String,
        id: String,
        css_class: String,
        kind: BlockKind,
        text: String,
        onclick: String,
        href: String,
    ) -> Self {
        Self {
            tag,
            id,
            css_class,
            kind,
            onclick,
            href,
            styles: Vec::new(),
            value: text.clone(),
            text,
            bold: false,
            centered: false,
        }
    }

    pub fn get_style(&self, prop: &str) -> Option<&str> {
        let key = normalize_css_prop(prop);
        self.styles
            .iter()
            .rev()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn set_style(&mut self, prop: &str, val: &str) {
        let key = normalize_css_prop(prop);
        if key.is_empty() {
            return;
        }
        if let Some((_, existing)) = self.styles.iter_mut().find(|(k, _)| *k == key) {
            *existing = val.trim().to_owned();
        } else {
            self.styles.push((key, val.trim().to_owned()));
        }
    }
}

pub fn is_executable_language(lang: &str) -> bool {
    matches!(
        super::code::normalize_language(lang).as_str(),
        "php" | "html" | "js"
    )
}

// =============================================================================
// PHP SANDBOX INTERPRETER
// =============================================================================

#[derive(Clone, Debug)]
pub struct PhpResult {
    pub output: String,
    pub errors: Vec<String>,
    pub halted_by_limit: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum PhpKey {
    Num(i64),
    Str(String),
}

impl PhpKey {
    fn to_php_string(&self) -> String {
        match self {
            Self::Num(n) => n.to_string(),
            Self::Str(s) => s.clone(),
        }
    }
}

#[derive(Clone, Debug)]
enum PhpVal {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Array(Vec<(PhpKey, PhpVal)>),
}

impl PhpVal {
    fn is_truthy(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(b) => *b,
            Self::Num(n) => *n != 0.0 && !n.is_nan(),
            Self::Str(s) => !s.is_empty() && s != "0",
            Self::Array(a) => !a.is_empty(),
        }
    }

    fn to_f64(&self) -> f64 {
        match self {
            Self::Null | Self::Array(_) => 0.0,
            Self::Bool(b) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Num(n) => *n,
            Self::Str(s) => s.trim().parse::<f64>().unwrap_or(0.0),
        }
    }

    fn to_php_string(&self) -> String {
        match self {
            Self::Null => String::new(),
            Self::Bool(b) => {
                if *b {
                    "1".to_owned()
                } else {
                    String::new()
                }
            }
            Self::Num(n) => format_number(*n),
            Self::Str(s) => s.clone(),
            Self::Array(_) => "Array".to_owned(),
        }
    }

    fn to_key(&self) -> PhpKey {
        match self {
            Self::Num(n) if n.is_finite() && n.fract() == 0.0 => PhpKey::Num(*n as i64),
            other => PhpKey::Str(other.to_php_string()),
        }
    }

    fn php_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::Null, _) | (_, Self::Null) => false,
            (Self::Num(a), Self::Num(b)) => (a - b).abs() < 1e-9,
            _ => self.to_php_string() == other.to_php_string(),
        }
    }

    fn format_debug(&self) -> String {
        match self {
            Self::Array(items) => {
                let mut s = String::from("Array ( ");
                for (i, (k, v)) in items.iter().enumerate() {
                    if i > 0 {
                        s.push_str(", ");
                    }
                    s.push('[');
                    s.push_str(&k.to_php_string());
                    s.push_str("] => ");
                    s.push_str(&v.format_debug());
                }
                s.push_str(" )");
                s
            }
            _ => self.to_php_string(),
        }
    }

    fn to_json(&self) -> String {
        match self {
            Self::Null => "null".to_owned(),
            Self::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
            Self::Num(n) => format_number(*n),
            Self::Array(items) => {
                let mut s = String::from("{");
                for (i, (k, v)) in items.iter().enumerate() {
                    if i > 0 {
                        s.push(',');
                    }
                    s.push('"');
                    s.push_str(&k.to_php_string().replace('"', "\\\""));
                    s.push_str("\":");
                    s.push_str(&v.to_json());
                }
                s.push('}');
                s
            }
            Self::Str(st) => {
                let esc = st
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('\n', "\\n");
                format!("\"{esc}\"")
            }
        }
    }
}

fn format_number(n: f64) -> String {
    if n.is_nan() {
        return "NaN".to_owned();
    }
    if n.is_infinite() {
        return if n.is_sign_positive() {
            "Infinity".to_owned()
        } else {
            "-Infinity".to_owned()
        };
    }
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

fn arr_get<'a>(arr: &'a [(PhpKey, PhpVal)], key: &PhpKey) -> Option<&'a PhpVal> {
    arr.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn arr_set(arr: &mut Vec<(PhpKey, PhpVal)>, key: PhpKey, val: PhpVal) {
    if let Some((_, slot)) = arr.iter_mut().find(|(k, _)| *k == key) {
        *slot = val;
    } else {
        arr.push((key, val));
    }
}

fn arr_next_num_key(arr: &[(PhpKey, PhpVal)]) -> i64 {
    let mut max = -1i64;
    for (k, _) in arr {
        if let PhpKey::Num(n) = k {
            max = max.max(*n);
        }
    }
    max + 1
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PhpTokKind {
    Eof,
    Number,
    StrSingle,
    StrDouble,
    Var,
    Ident,
    Op,
    Punct,
}

#[derive(Clone, Debug)]
struct PhpTok {
    kind: PhpTokKind,
    text: String,
}

fn php_tokenize(code: &str) -> Vec<PhpTok> {
    let mut out = Vec::new();
    let chars: Vec<char> = code.chars().collect();
    let n = chars.len();
    let mut i = 0;

    while i < n {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        // Comments //, #, /* */
        if (c == '/' && i + 1 < n && chars[i + 1] == '/') || c == '#' {
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < n && chars[i + 1] == '*' {
            i += 2;
            while i < n {
                if chars[i] == '*' && i + 1 < n && chars[i + 1] == '/' {
                    i += 2;
                    break;
                }
                i += 1;
            }
            continue;
        }
        // Strings
        if c == '\'' || c == '"' {
            let quote = c;
            i += 1;
            let mut sb = String::new();
            while i < n {
                let sc = chars[i];
                i += 1;
                if sc == '\\' && i < n {
                    let esc = chars[i];
                    i += 1;
                    if quote == '"' {
                        match esc {
                            'n' => sb.push('\n'),
                            'r' => sb.push('\r'),
                            't' => sb.push('\t'),
                            '"' => sb.push('"'),
                            '\\' => sb.push('\\'),
                            '$' => sb.push_str("\\$"),
                            other => {
                                sb.push('\\');
                                sb.push(other);
                            }
                        }
                    } else if esc == '\'' || esc == '\\' {
                        sb.push(esc);
                    } else {
                        sb.push('\\');
                        sb.push(esc);
                    }
                } else if sc == quote {
                    break;
                } else {
                    sb.push(sc);
                }
            }
            out.push(PhpTok {
                kind: if quote == '"' {
                    PhpTokKind::StrDouble
                } else {
                    PhpTokKind::StrSingle
                },
                text: sb,
            });
            continue;
        }
        // Variable $name
        if c == '$' && i + 1 < n && (chars[i + 1].is_alphabetic() || chars[i + 1] == '_') {
            i += 1;
            let start = i;
            while i < n && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            out.push(PhpTok {
                kind: PhpTokKind::Var,
                text: chars[start..i].iter().collect(),
            });
            continue;
        }
        // Numbers
        if c.is_ascii_digit() || (c == '.' && i + 1 < n && chars[i + 1].is_ascii_digit()) {
            let start = i;
            i += 1;
            while i < n && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            out.push(PhpTok {
                kind: PhpTokKind::Number,
                text: chars[start..i].iter().collect(),
            });
            continue;
        }
        // Identifiers
        if c.is_alphabetic() || c == '_' {
            let start = i;
            i += 1;
            while i < n && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            out.push(PhpTok {
                kind: PhpTokKind::Ident,
                text: chars[start..i].iter().collect(),
            });
            continue;
        }
        // 3-char ops
        if i + 2 < n {
            let s3: String = chars[i..i + 3].iter().collect();
            if matches!(s3.as_str(), "===" | "!==" | "<=>") {
                out.push(PhpTok {
                    kind: PhpTokKind::Op,
                    text: s3,
                });
                i += 3;
                continue;
            }
        }
        // 2-char ops
        if i + 1 < n {
            let s2: String = chars[i..i + 2].iter().collect();
            if matches!(
                s2.as_str(),
                "==" | "!="
                    | "<="
                    | ">="
                    | "&&"
                    | "||"
                    | "++"
                    | "--"
                    | "+="
                    | "-="
                    | "*="
                    | "/="
                    | ".="
                    | "=>"
                    | "??"
                    | "**"
                    | "->"
            ) {
                out.push(PhpTok {
                    kind: PhpTokKind::Op,
                    text: s2,
                });
                i += 2;
                continue;
            }
        }
        let kind = if "(){}[];,:?".contains(c) {
            PhpTokKind::Punct
        } else {
            PhpTokKind::Op
        };
        out.push(PhpTok {
            kind,
            text: c.to_string(),
        });
        i += 1;
    }
    out.push(PhpTok {
        kind: PhpTokKind::Eof,
        text: String::new(),
    });
    out
}

#[derive(Clone)]
struct PhpUserFn {
    params: Vec<(String, PhpVal)>,
    body: Vec<PhpTok>,
}

enum PhpFlow {
    Break,
    Continue,
    Return(PhpVal),
    Limit(String),
    Error(String),
}

struct PhpRunner {
    ctx: RuntimeContext,
    out: String,
    errors: Vec<String>,
    deadline: Instant,
    steps: usize,
    call_depth: usize,
    rng_state: u64,
    globals: HashMap<String, PhpVal>,
    locals: Option<HashMap<String, PhpVal>>,
    functions: HashMap<String, PhpUserFn>,
    tokens: Vec<PhpTok>,
    pos: usize,
}

impl PhpRunner {
    fn new(ctx: RuntimeContext) -> Self {
        let mut globals = HashMap::new();
        let server_arr = vec![
            (
                PhpKey::Str("PLAYER".to_owned()),
                PhpVal::Str(ctx.player_name.clone()),
            ),
            (PhpKey::Str("POS_X".to_owned()), PhpVal::Num(ctx.x as f64)),
            (PhpKey::Str("POS_Y".to_owned()), PhpVal::Num(ctx.y as f64)),
            (PhpKey::Str("POS_Z".to_owned()), PhpVal::Num(ctx.z as f64)),
            (
                PhpKey::Str("DIMENSION".to_owned()),
                PhpVal::Str(ctx.dimension.clone()),
            ),
            (
                PhpKey::Str("SOFTWARE".to_owned()),
                PhpVal::Str("MagBook-Sandbox/2.1".to_owned()),
            ),
        ];
        globals.insert("_SERVER".to_owned(), PhpVal::Array(server_arr));

        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9e3779b97f4a7c15);

        Self {
            ctx,
            out: String::new(),
            errors: Vec::new(),
            deadline: Instant::now() + Duration::from_millis(MAX_TIME_MS),
            steps: 0,
            call_depth: 0,
            rng_state: seed ^ 0x517cc1b727220a95,
            globals,
            locals: None,
            functions: HashMap::new(),
            tokens: Vec::new(),
            pos: 0,
        }
    }

    fn next_rand_u64(&mut self) -> u64 {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        x
    }

    fn get_var(&self, name: &str) -> PhpVal {
        if let Some(loc) = &self.locals {
            if let Some(v) = loc.get(name) {
                return v.clone();
            }
            if name == "_SERVER" {
                return self.globals.get(name).cloned().unwrap_or(PhpVal::Null);
            }
            return PhpVal::Null;
        }
        self.globals.get(name).cloned().unwrap_or(PhpVal::Null)
    }

    fn set_var(&mut self, name: String, val: PhpVal) {
        if let Some(loc) = &mut self.locals {
            loc.insert(name, val);
        } else {
            self.globals.insert(name, val);
        }
    }

    fn emit(&mut self, text: &str) -> Result<(), PhpFlow> {
        if text.is_empty() {
            return Ok(());
        }
        if self.out.len() + text.len() > MAX_OUTPUT_CHARS {
            let rem = MAX_OUTPUT_CHARS.saturating_sub(self.out.len());
            if rem > 0 {
                let mut end = rem.min(text.len());
                while end > 0 && !text.is_char_boundary(end) {
                    end -= 1;
                }
                self.out.push_str(&text[..end]);
            }
            return Err(PhpFlow::Limit(format!(
                "Output limit exceeded ({MAX_OUTPUT_CHARS} chars)."
            )));
        }
        self.out.push_str(text);
        Ok(())
    }

    fn tick(&mut self) -> Result<(), PhpFlow> {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return Err(PhpFlow::Limit(
                "Execution limit exceeded (infinite loop protection).".to_owned(),
            ));
        }
        if (self.steps & 255) == 0 && Instant::now() > self.deadline {
            return Err(PhpFlow::Limit(format!(
                "Execution timed out ({MAX_TIME_MS}ms limit)."
            )));
        }
        Ok(())
    }

    fn peek(&self) -> PhpTok {
        self.tokens.get(self.pos).cloned().unwrap_or(PhpTok {
            kind: PhpTokKind::Eof,
            text: String::new(),
        })
    }

    fn peek_at(&self, off: usize) -> PhpTok {
        self.tokens.get(self.pos + off).cloned().unwrap_or(PhpTok {
            kind: PhpTokKind::Eof,
            text: String::new(),
        })
    }

    fn next_tok(&mut self) -> PhpTok {
        let t = self.peek();
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
        t
    }

    fn is_eof(&self) -> bool {
        self.peek().kind == PhpTokKind::Eof
    }

    fn match_tok(&mut self, kind: PhpTokKind, text: &str) -> bool {
        let t = self.peek();
        if t.kind == kind && t.text == text {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn match_ident(&mut self, kw: &str) -> bool {
        let t = self.peek();
        if t.kind == PhpTokKind::Ident && t.text.eq_ignore_ascii_case(kw) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: PhpTokKind, text: &str) -> Result<(), PhpFlow> {
        if self.match_tok(kind, text) {
            Ok(())
        } else {
            Err(PhpFlow::Error(format!(
                "Expected '{text}' but found '{}'",
                self.peek().text
            )))
        }
    }

    fn run_code(&mut self, code: &str) -> Result<(), PhpFlow> {
        let prev_tokens = std::mem::replace(&mut self.tokens, php_tokenize(code));
        let prev_pos = std::mem::replace(&mut self.pos, 0);
        let mut res = Ok(());
        while !self.is_eof() {
            match self.exec_stmt() {
                Ok(()) => {}
                Err(flow) => {
                    res = Err(flow);
                    break;
                }
            }
        }
        self.tokens = prev_tokens;
        self.pos = prev_pos;
        res
    }

    fn exec_stmt(&mut self) -> Result<(), PhpFlow> {
        self.tick()?;
        if self.is_eof() || self.match_tok(PhpTokKind::Punct, ";") {
            return Ok(());
        }
        if self.match_tok(PhpTokKind::Punct, "{") {
            while !self.is_eof() && !self.match_tok(PhpTokKind::Punct, "}") {
                self.exec_stmt()?;
            }
            return Ok(());
        }
        if self.match_ident("echo") || self.match_ident("print") {
            loop {
                let v = self.parse_expr()?;
                self.emit(&v.to_php_string())?;
                if !self.match_tok(PhpTokKind::Punct, ",") {
                    break;
                }
            }
            self.match_tok(PhpTokKind::Punct, ";");
            return Ok(());
        }
        if self.match_ident("if") {
            return self.exec_if();
        }
        if self.match_ident("while") {
            return self.exec_while();
        }
        if self.match_ident("do") {
            return self.exec_do_while();
        }
        if self.match_ident("for") {
            return self.exec_for();
        }
        if self.match_ident("foreach") {
            return self.exec_foreach();
        }
        if self.match_ident("switch") {
            return self.exec_switch();
        }
        if self.match_ident("function") {
            return self.parse_fn_def();
        }
        if self.match_ident("return") {
            let val = if !self.is_eof() && self.peek().text != ";" {
                self.parse_expr()?
            } else {
                PhpVal::Null
            };
            self.match_tok(PhpTokKind::Punct, ";");
            return Err(PhpFlow::Return(val));
        }
        if self.match_ident("break") {
            self.match_tok(PhpTokKind::Punct, ";");
            return Err(PhpFlow::Break);
        }
        if self.match_ident("continue") {
            self.match_tok(PhpTokKind::Punct, ";");
            return Err(PhpFlow::Continue);
        }
        if self.match_ident("global") {
            loop {
                if self.peek().kind == PhpTokKind::Var {
                    let name = self.next_tok().text;
                    if let Some(v) = self.globals.get(&name).cloned()
                        && let Some(loc) = &mut self.locals
                    {
                        loc.insert(name, v);
                    }
                }
                if !self.match_tok(PhpTokKind::Punct, ",") {
                    break;
                }
            }
            self.match_tok(PhpTokKind::Punct, ";");
            return Ok(());
        }
        let _ = self.parse_expr()?;
        self.match_tok(PhpTokKind::Punct, ";");
        Ok(())
    }

    fn skip_stmt(&mut self) {
        if self.is_eof() {
            return;
        }
        if self.match_tok(PhpTokKind::Punct, "{") {
            let mut depth = 1i32;
            while !self.is_eof() && depth > 0 {
                let t = self.next_tok();
                if t.kind == PhpTokKind::Punct && t.text == "{" {
                    depth += 1;
                } else if t.kind == PhpTokKind::Punct && t.text == "}" {
                    depth -= 1;
                }
            }
            return;
        }
        if self.match_ident("if") {
            self.skip_parens();
            self.skip_stmt();
            while self.match_ident("elseif") {
                self.skip_parens();
                self.skip_stmt();
            }
            if self.match_ident("else") {
                self.skip_stmt();
            }
            return;
        }
        if self.match_ident("while")
            || self.match_ident("for")
            || self.match_ident("foreach")
            || self.match_ident("switch")
        {
            self.skip_parens();
            self.skip_stmt();
            return;
        }
        while !self.is_eof() {
            let t = self.next_tok();
            if t.kind == PhpTokKind::Punct && t.text == ";" {
                break;
            }
            if t.kind == PhpTokKind::Punct && t.text == "{" {
                let mut depth = 1i32;
                while !self.is_eof() && depth > 0 {
                    let inner = self.next_tok();
                    if inner.kind == PhpTokKind::Punct && inner.text == "{" {
                        depth += 1;
                    } else if inner.kind == PhpTokKind::Punct && inner.text == "}" {
                        depth -= 1;
                    }
                }
                break;
            }
        }
    }

    fn skip_parens(&mut self) {
        if !self.match_tok(PhpTokKind::Punct, "(") {
            return;
        }
        let mut depth = 1i32;
        while !self.is_eof() && depth > 0 {
            let t = self.next_tok();
            if t.kind == PhpTokKind::Punct && t.text == "(" {
                depth += 1;
            } else if t.kind == PhpTokKind::Punct && t.text == ")" {
                depth -= 1;
            }
        }
    }

    fn exec_if(&mut self) -> Result<(), PhpFlow> {
        self.expect(PhpTokKind::Punct, "(")?;
        let cond = self.parse_expr()?.is_truthy();
        self.expect(PhpTokKind::Punct, ")")?;
        let mut executed = false;
        if cond {
            self.exec_stmt()?;
            executed = true;
        } else {
            self.skip_stmt();
        }
        loop {
            let is_elseif = if self.match_ident("elseif") {
                true
            } else if self.peek().kind == PhpTokKind::Ident
                && self.peek().text.eq_ignore_ascii_case("else")
                && self.peek_at(1).kind == PhpTokKind::Ident
                && self.peek_at(1).text.eq_ignore_ascii_case("if")
            {
                self.next_tok();
                self.next_tok();
                true
            } else {
                false
            };
            if !is_elseif {
                break;
            }
            self.expect(PhpTokKind::Punct, "(")?;
            if !executed {
                let c2 = self.parse_expr()?.is_truthy();
                self.expect(PhpTokKind::Punct, ")")?;
                if c2 {
                    self.exec_stmt()?;
                    executed = true;
                } else {
                    self.skip_stmt();
                }
            } else {
                let mut depth = 1i32;
                while !self.is_eof() && depth > 0 {
                    let t = self.next_tok();
                    if t.kind == PhpTokKind::Punct && t.text == "(" {
                        depth += 1;
                    } else if t.kind == PhpTokKind::Punct && t.text == ")" {
                        depth -= 1;
                    }
                }
                self.skip_stmt();
            }
        }
        if self.match_ident("else") {
            if !executed {
                self.exec_stmt()?;
            } else {
                self.skip_stmt();
            }
        }
        Ok(())
    }

    fn exec_while(&mut self) -> Result<(), PhpFlow> {
        self.expect(PhpTokKind::Punct, "(")?;
        let cond_pos = self.pos;
        loop {
            self.tick()?;
            self.pos = cond_pos;
            let cond = self.parse_expr()?.is_truthy();
            self.expect(PhpTokKind::Punct, ")")?;
            if !cond {
                self.skip_stmt();
                break;
            }
            match self.exec_stmt() {
                Ok(()) | Err(PhpFlow::Continue) => {}
                Err(PhpFlow::Break) => {
                    self.pos = cond_pos;
                    let mut d = 1i32;
                    while !self.is_eof() && d > 0 {
                        let t = self.next_tok();
                        if t.kind == PhpTokKind::Punct && t.text == "(" {
                            d += 1;
                        } else if t.kind == PhpTokKind::Punct && t.text == ")" {
                            d -= 1;
                        }
                    }
                    self.skip_stmt();
                    break;
                }
                Err(other) => return Err(other),
            }
        }
        Ok(())
    }

    fn exec_do_while(&mut self) -> Result<(), PhpFlow> {
        let body_pos = self.pos;
        loop {
            self.tick()?;
            self.pos = body_pos;
            let mut broke = false;
            match self.exec_stmt() {
                Ok(()) => {}
                Err(PhpFlow::Break) => {
                    broke = true;
                    self.pos = body_pos;
                    self.skip_stmt();
                }
                Err(PhpFlow::Continue) => {
                    self.pos = body_pos;
                    self.skip_stmt();
                }
                Err(other) => return Err(other),
            }
            self.match_ident("while");
            self.expect(PhpTokKind::Punct, "(")?;
            let cond = !broke && self.parse_expr()?.is_truthy();
            self.expect(PhpTokKind::Punct, ")")?;
            self.match_tok(PhpTokKind::Punct, ";");
            if !cond {
                break;
            }
        }
        Ok(())
    }

    fn exec_for(&mut self) -> Result<(), PhpFlow> {
        self.expect(PhpTokKind::Punct, "(")?;
        if self.peek().text != ";" {
            let _ = self.parse_expr()?;
            while self.match_tok(PhpTokKind::Punct, ",") {
                let _ = self.parse_expr()?;
            }
        }
        self.expect(PhpTokKind::Punct, ";")?;
        let cond_pos = self.pos;
        while !self.is_eof() && self.peek().text != ";" {
            self.next_tok();
        }
        self.expect(PhpTokKind::Punct, ";")?;
        let step_pos = self.pos;
        let mut depth = 0i32;
        while !self.is_eof() {
            if self.peek().kind == PhpTokKind::Punct && self.peek().text == "(" {
                depth += 1;
            } else if self.peek().kind == PhpTokKind::Punct && self.peek().text == ")" {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            self.next_tok();
        }
        self.expect(PhpTokKind::Punct, ")")?;
        let body_pos = self.pos;

        loop {
            self.tick()?;
            self.pos = cond_pos;
            let cond = if self.peek().text != ";" {
                self.parse_expr()?.is_truthy()
            } else {
                true
            };
            if !cond {
                self.pos = body_pos;
                self.skip_stmt();
                break;
            }
            self.pos = body_pos;
            match self.exec_stmt() {
                Ok(()) | Err(PhpFlow::Continue) => {}
                Err(PhpFlow::Break) => {
                    self.pos = body_pos;
                    self.skip_stmt();
                    break;
                }
                Err(other) => return Err(other),
            }
            self.pos = step_pos;
            if self.peek().text != ")" {
                let _ = self.parse_expr()?;
                while self.match_tok(PhpTokKind::Punct, ",") {
                    let _ = self.parse_expr()?;
                }
            }
        }
        Ok(())
    }

    fn exec_foreach(&mut self) -> Result<(), PhpFlow> {
        self.expect(PhpTokKind::Punct, "(")?;
        let iterable = self.parse_expr()?;
        if !self.match_ident("as") {
            return Err(PhpFlow::Error("Expected 'as' in foreach".to_owned()));
        }
        let first_var = self.next_tok();
        if first_var.kind != PhpTokKind::Var {
            return Err(PhpFlow::Error("Expected variable in foreach".to_owned()));
        }
        let mut key_var: Option<String> = None;
        let mut val_var = first_var.text.clone();
        if self.match_tok(PhpTokKind::Op, "=>") {
            key_var = Some(first_var.text);
            let second_var = self.next_tok();
            if second_var.kind != PhpTokKind::Var {
                return Err(PhpFlow::Error(
                    "Expected value variable in foreach".to_owned(),
                ));
            }
            val_var = second_var.text;
        }
        self.expect(PhpTokKind::Punct, ")")?;
        let body_pos = self.pos;

        if let PhpVal::Array(entries) = iterable {
            for (k, v) in entries {
                self.tick()?;
                if let Some(kv) = &key_var {
                    let kval = match k {
                        PhpKey::Num(n) => PhpVal::Num(n as f64),
                        PhpKey::Str(s) => PhpVal::Str(s),
                    };
                    self.set_var(kv.clone(), kval);
                }
                self.set_var(val_var.clone(), v);
                self.pos = body_pos;
                match self.exec_stmt() {
                    Ok(()) | Err(PhpFlow::Continue) => {}
                    Err(PhpFlow::Break) => break,
                    Err(other) => return Err(other),
                }
            }
        }
        self.pos = body_pos;
        self.skip_stmt();
        Ok(())
    }

    fn exec_switch(&mut self) -> Result<(), PhpFlow> {
        self.expect(PhpTokKind::Punct, "(")?;
        let target = self.parse_expr()?;
        self.expect(PhpTokKind::Punct, ")")?;
        self.expect(PhpTokKind::Punct, "{")?;
        let mut matched = false;
        while !self.is_eof() && !self.match_tok(PhpTokKind::Punct, "}") {
            if self.match_ident("case") {
                let cv = self.parse_expr()?;
                self.expect(PhpTokKind::Punct, ":")?;
                if target.php_eq(&cv) {
                    matched = true;
                }
            } else if self.match_ident("default") {
                self.expect(PhpTokKind::Punct, ":")?;
                matched = true;
            } else if matched {
                match self.exec_stmt() {
                    Ok(()) => {}
                    Err(PhpFlow::Break) => {
                        let mut depth = 1i32;
                        while !self.is_eof() && depth > 0 {
                            let t = self.next_tok();
                            if t.kind == PhpTokKind::Punct && t.text == "{" {
                                depth += 1;
                            } else if t.kind == PhpTokKind::Punct && t.text == "}" {
                                depth -= 1;
                            }
                        }
                        break;
                    }
                    Err(other) => return Err(other),
                }
            } else {
                self.skip_stmt();
            }
        }
        Ok(())
    }

    fn parse_fn_def(&mut self) -> Result<(), PhpFlow> {
        let name_tok = self.next_tok();
        if name_tok.kind != PhpTokKind::Ident {
            return Err(PhpFlow::Error("Expected function name".to_owned()));
        }
        let fn_name = name_tok.text.to_ascii_lowercase();
        self.expect(PhpTokKind::Punct, "(")?;
        let mut params = Vec::new();
        while !self.is_eof() && !self.match_tok(PhpTokKind::Punct, ")") {
            let p = self.next_tok();
            if p.kind != PhpTokKind::Var {
                return Err(PhpFlow::Error("Expected parameter variable".to_owned()));
            }
            let def = if self.match_tok(PhpTokKind::Op, "=") {
                self.parse_expr()?
            } else {
                PhpVal::Null
            };
            params.push((p.text, def));
            self.match_tok(PhpTokKind::Punct, ",");
        }
        self.expect(PhpTokKind::Punct, "{")?;
        let mut body = Vec::new();
        let mut depth = 1i32;
        while !self.is_eof() && depth > 0 {
            let t = self.next_tok();
            if t.kind == PhpTokKind::Punct && t.text == "{" {
                depth += 1;
            } else if t.kind == PhpTokKind::Punct && t.text == "}" {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            body.push(t);
        }
        body.push(PhpTok {
            kind: PhpTokKind::Eof,
            text: String::new(),
        });
        self.functions.insert(fn_name, PhpUserFn { params, body });
        Ok(())
    }

    fn parse_expr(&mut self) -> Result<PhpVal, PhpFlow> {
        self.parse_assignment()
    }

    fn is_assign_op(op: &str) -> bool {
        matches!(op, "=" | "+=" | "-=" | "*=" | "/=" | ".=")
    }

    fn apply_assign(op: &str, cur: PhpVal, rhs: PhpVal) -> PhpVal {
        match op {
            "=" => rhs,
            "+=" => PhpVal::Num(cur.to_f64() + rhs.to_f64()),
            "-=" => PhpVal::Num(cur.to_f64() - rhs.to_f64()),
            "*=" => PhpVal::Num(cur.to_f64() * rhs.to_f64()),
            "/=" => {
                let d = rhs.to_f64();
                PhpVal::Num(if d == 0.0 { 0.0 } else { cur.to_f64() / d })
            }
            ".=" => PhpVal::Str(format!("{}{}", cur.to_php_string(), rhs.to_php_string())),
            _ => rhs,
        }
    }

    fn parse_assignment(&mut self) -> Result<PhpVal, PhpFlow> {
        if self.peek().kind == PhpTokKind::Var {
            let saved = self.pos;
            let var_name = self.next_tok().text;
            if self.match_tok(PhpTokKind::Punct, "[") {
                let append = self.match_tok(PhpTokKind::Punct, "]");
                let key = if !append {
                    let k = self.parse_expr()?;
                    self.expect(PhpTokKind::Punct, "]")?;
                    Some(k)
                } else {
                    None
                };
                if self.peek().kind == PhpTokKind::Op && Self::is_assign_op(&self.peek().text) {
                    let op = self.next_tok().text;
                    let rhs = self.parse_assignment()?;
                    let mut arr = match self.get_var(&var_name) {
                        PhpVal::Array(a) => a,
                        _ => Vec::new(),
                    };
                    if append {
                        let k = PhpKey::Num(arr_next_num_key(&arr));
                        arr.push((k, rhs.clone()));
                    } else if let Some(kval) = key {
                        let k = kval.to_key();
                        let cur = arr_get(&arr, &k).cloned().unwrap_or(PhpVal::Null);
                        arr_set(&mut arr, k, Self::apply_assign(&op, cur, rhs.clone()));
                    }
                    self.set_var(var_name, PhpVal::Array(arr));
                    return Ok(rhs);
                }
                self.pos = saved;
            } else if self.peek().kind == PhpTokKind::Op && Self::is_assign_op(&self.peek().text) {
                let op = self.next_tok().text;
                let rhs = self.parse_assignment()?;
                let cur = self.get_var(&var_name);
                let updated = Self::apply_assign(&op, cur, rhs);
                self.set_var(var_name, updated.clone());
                return Ok(updated);
            } else {
                self.pos = saved;
            }
        }
        self.parse_ternary()
    }

    fn parse_ternary(&mut self) -> Result<PhpVal, PhpFlow> {
        let left = self.parse_null_coalesce()?;
        if self.match_tok(PhpTokKind::Punct, "?") {
            let t = self.parse_expr()?;
            self.expect(PhpTokKind::Punct, ":")?;
            let f = self.parse_ternary()?;
            return Ok(if left.is_truthy() { t } else { f });
        }
        Ok(left)
    }

    fn parse_null_coalesce(&mut self) -> Result<PhpVal, PhpFlow> {
        let mut left = self.parse_or()?;
        while self.match_tok(PhpTokKind::Op, "??") {
            let right = self.parse_or()?;
            if matches!(left, PhpVal::Null) {
                left = right;
            }
        }
        Ok(left)
    }

    fn parse_or(&mut self) -> Result<PhpVal, PhpFlow> {
        let mut left = self.parse_and()?;
        while self.match_tok(PhpTokKind::Op, "||") || self.match_ident("or") {
            let right = self.parse_and()?;
            left = PhpVal::Bool(left.is_truthy() || right.is_truthy());
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<PhpVal, PhpFlow> {
        let mut left = self.parse_equality()?;
        while self.match_tok(PhpTokKind::Op, "&&") || self.match_ident("and") {
            let right = self.parse_equality()?;
            left = PhpVal::Bool(left.is_truthy() && right.is_truthy());
        }
        Ok(left)
    }

    fn parse_equality(&mut self) -> Result<PhpVal, PhpFlow> {
        let mut left = self.parse_comparison()?;
        while self.peek().kind == PhpTokKind::Op
            && matches!(self.peek().text.as_str(), "==" | "===" | "!=" | "!==")
        {
            let op = self.next_tok().text;
            let right = self.parse_comparison()?;
            let eq = left.php_eq(&right);
            left = PhpVal::Bool(if op.starts_with('!') { !eq } else { eq });
        }
        Ok(left)
    }

    fn parse_comparison(&mut self) -> Result<PhpVal, PhpFlow> {
        let mut left = self.parse_additive()?;
        while self.peek().kind == PhpTokKind::Op
            && matches!(self.peek().text.as_str(), "<" | "<=" | ">" | ">=")
        {
            let op = self.next_tok().text;
            let right = self.parse_additive()?;
            let a = left.to_f64();
            let b = right.to_f64();
            left = PhpVal::Bool(match op.as_str() {
                "<" => a < b,
                "<=" => a <= b,
                ">" => a > b,
                _ => a >= b,
            });
        }
        Ok(left)
    }

    fn parse_additive(&mut self) -> Result<PhpVal, PhpFlow> {
        let mut left = self.parse_multiplicative()?;
        while self.peek().kind == PhpTokKind::Op
            && matches!(self.peek().text.as_str(), "+" | "-" | ".")
        {
            let op = self.next_tok().text;
            let right = self.parse_multiplicative()?;
            left = match op.as_str() {
                "." => PhpVal::Str(format!("{}{}", left.to_php_string(), right.to_php_string())),
                "+" => PhpVal::Num(left.to_f64() + right.to_f64()),
                _ => PhpVal::Num(left.to_f64() - right.to_f64()),
            };
        }
        Ok(left)
    }

    fn parse_multiplicative(&mut self) -> Result<PhpVal, PhpFlow> {
        let mut left = self.parse_unary()?;
        while self.peek().kind == PhpTokKind::Op
            && matches!(self.peek().text.as_str(), "*" | "/" | "%" | "**")
        {
            let op = self.next_tok().text;
            let right = self.parse_unary()?;
            let a = left.to_f64();
            let b = right.to_f64();
            left = PhpVal::Num(match op.as_str() {
                "*" => a * b,
                "/" => {
                    if b == 0.0 {
                        0.0
                    } else {
                        a / b
                    }
                }
                "%" => {
                    if b == 0.0 {
                        0.0
                    } else {
                        (a as i64 % b as i64) as f64
                    }
                }
                _ => a.powf(b),
            });
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<PhpVal, PhpFlow> {
        if self.match_tok(PhpTokKind::Op, "!") {
            return Ok(PhpVal::Bool(!self.parse_unary()?.is_truthy()));
        }
        if self.match_tok(PhpTokKind::Op, "-") {
            return Ok(PhpVal::Num(-self.parse_unary()?.to_f64()));
        }
        if self.match_tok(PhpTokKind::Op, "+") {
            return Ok(PhpVal::Num(self.parse_unary()?.to_f64()));
        }
        if self.match_tok(PhpTokKind::Op, "++") && self.peek().kind == PhpTokKind::Var {
            let name = self.next_tok().text;
            let v = self.get_var(&name).to_f64() + 1.0;
            self.set_var(name, PhpVal::Num(v));
            return Ok(PhpVal::Num(v));
        }
        if self.match_tok(PhpTokKind::Op, "--") && self.peek().kind == PhpTokKind::Var {
            let name = self.next_tok().text;
            let v = self.get_var(&name).to_f64() - 1.0;
            self.set_var(name, PhpVal::Num(v));
            return Ok(PhpVal::Num(v));
        }
        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> Result<PhpVal, PhpFlow> {
        if self.peek().kind == PhpTokKind::Var
            && self.peek_at(1).kind == PhpTokKind::Op
            && matches!(self.peek_at(1).text.as_str(), "++" | "--")
        {
            let name = self.next_tok().text;
            let op = self.next_tok().text;
            let old = self.get_var(&name).to_f64();
            let next = if op == "++" { old + 1.0 } else { old - 1.0 };
            self.set_var(name, PhpVal::Num(next));
            return Ok(PhpVal::Num(old));
        }
        let mut val = self.parse_primary()?;
        while self.match_tok(PhpTokKind::Punct, "[") {
            let key = self.parse_expr()?;
            self.expect(PhpTokKind::Punct, "]")?;
            val = match val {
                PhpVal::Array(arr) => arr_get(&arr, &key.to_key())
                    .cloned()
                    .unwrap_or(PhpVal::Null),
                PhpVal::Str(s) => {
                    let idx = key.to_f64() as isize;
                    if idx >= 0 {
                        s.chars()
                            .nth(idx as usize)
                            .map(|c| PhpVal::Str(c.to_string()))
                            .unwrap_or_else(|| PhpVal::Str(String::new()))
                    } else {
                        PhpVal::Str(String::new())
                    }
                }
                _ => PhpVal::Null,
            };
        }
        Ok(val)
    }

    fn parse_primary(&mut self) -> Result<PhpVal, PhpFlow> {
        self.tick()?;
        let t = self.peek();
        match t.kind {
            PhpTokKind::Number => {
                self.next_tok();
                Ok(PhpVal::Num(t.text.parse::<f64>().unwrap_or(0.0)))
            }
            PhpTokKind::StrSingle => {
                self.next_tok();
                Ok(PhpVal::Str(t.text))
            }
            PhpTokKind::StrDouble => {
                self.next_tok();
                let s = self.interpolate_double(&t.text)?;
                Ok(PhpVal::Str(s))
            }
            PhpTokKind::Var => {
                self.next_tok();
                Ok(self.get_var(&t.text))
            }
            PhpTokKind::Punct if t.text == "(" => {
                self.next_tok();
                let inner = self.parse_expr()?;
                self.expect(PhpTokKind::Punct, ")")?;
                Ok(inner)
            }
            PhpTokKind::Punct if t.text == "[" => {
                self.next_tok();
                self.parse_array_literal("]")
            }
            PhpTokKind::Ident => {
                self.next_tok();
                let low = t.text.to_ascii_lowercase();
                if low == "true" {
                    return Ok(PhpVal::Bool(true));
                }
                if low == "false" {
                    return Ok(PhpVal::Bool(false));
                }
                if low == "null" {
                    return Ok(PhpVal::Null);
                }
                if low == "array" && self.match_tok(PhpTokKind::Punct, "(") {
                    return self.parse_array_literal(")");
                }
                if self.match_tok(PhpTokKind::Punct, "(") {
                    let mut args = Vec::new();
                    while !self.is_eof() && !self.match_tok(PhpTokKind::Punct, ")") {
                        args.push(self.parse_expr()?);
                        self.match_tok(PhpTokKind::Punct, ",");
                    }
                    return self.call_function(&low, args);
                }
                Ok(PhpVal::Str(t.text))
            }
            _ => {
                self.next_tok();
                Ok(PhpVal::Null)
            }
        }
    }

    fn parse_array_literal(&mut self, close_delim: &str) -> Result<PhpVal, PhpFlow> {
        let mut arr = Vec::new();
        let mut next_idx = 0i64;
        while !self.is_eof() && !self.match_tok(PhpTokKind::Punct, close_delim) {
            let first = self.parse_expr()?;
            if self.match_tok(PhpTokKind::Op, "=>") {
                let val = self.parse_expr()?;
                arr_set(&mut arr, first.to_key(), val);
            } else {
                arr.push((PhpKey::Num(next_idx), first));
                next_idx += 1;
            }
            self.match_tok(PhpTokKind::Punct, ",");
        }
        Ok(PhpVal::Array(arr))
    }

    fn interpolate_double(&mut self, raw: &str) -> Result<String, PhpFlow> {
        let chars: Vec<char> = raw.chars().collect();
        let n = chars.len();
        let mut i = 0;
        let mut sb = String::new();
        while i < n {
            let c = chars[i];
            if c == '\\' && i + 1 < n && chars[i + 1] == '$' {
                sb.push('$');
                i += 2;
                continue;
            }
            if c == '{' && i + 1 < n && chars[i + 1] == '$' {
                if let Some(rel) = chars[i + 2..].iter().position(|&ch| ch == '}') {
                    let close = i + 2 + rel;
                    let expr: String = chars[i + 1..close].iter().collect();
                    let val = self.eval_sub_expr(&expr)?;
                    sb.push_str(&val.to_php_string());
                    i = close + 1;
                    continue;
                }
            }
            if c == '$' && i + 1 < n && (chars[i + 1].is_alphabetic() || chars[i + 1] == '_') {
                i += 1;
                let start = i;
                while i < n && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let vname: String = chars[start..i].iter().collect();
                sb.push_str(&self.get_var(&vname).to_php_string());
                continue;
            }
            sb.push(c);
            i += 1;
        }
        Ok(sb)
    }

    fn eval_sub_expr(&mut self, expr: &str) -> Result<PhpVal, PhpFlow> {
        let prev_tokens = std::mem::replace(&mut self.tokens, php_tokenize(expr));
        let prev_pos = std::mem::replace(&mut self.pos, 0);
        let res = self.parse_expr();
        self.tokens = prev_tokens;
        self.pos = prev_pos;
        res
    }

    fn call_function(&mut self, name: &str, args: Vec<PhpVal>) -> Result<PhpVal, PhpFlow> {
        self.tick()?;
        if BLOCKED_PHP_FUNCTIONS.contains(&name) {
            self.errors
                .push(format!("Sandbox blocked unsafe PHP function: {name}()"));
            return Ok(PhpVal::Str(String::new()));
        }

        if let Some(uf) = self.functions.get(name).cloned() {
            self.call_depth += 1;
            if self.call_depth > MAX_CALL_DEPTH {
                self.call_depth -= 1;
                return Err(PhpFlow::Limit(format!(
                    "Max recursion depth exceeded ({MAX_CALL_DEPTH})."
                )));
            }
            let mut local = HashMap::new();
            for (i, (pname, def)) in uf.params.into_iter().enumerate() {
                let v = args.get(i).cloned().unwrap_or(def);
                local.insert(pname, v);
            }
            let prev_locals = std::mem::replace(&mut self.locals, Some(local));
            let prev_tokens = std::mem::replace(&mut self.tokens, uf.body);
            let prev_pos = std::mem::replace(&mut self.pos, 0);

            let mut ret = Ok(PhpVal::Null);
            while !self.is_eof() {
                match self.exec_stmt() {
                    Ok(()) => {}
                    Err(PhpFlow::Return(v)) => {
                        ret = Ok(v);
                        break;
                    }
                    Err(other) => {
                        ret = Err(other);
                        break;
                    }
                }
            }
            self.locals = prev_locals;
            self.tokens = prev_tokens;
            self.pos = prev_pos;
            self.call_depth -= 1;
            return ret;
        }

        let arg_str =
            |idx: usize| -> String { args.get(idx).map(PhpVal::to_php_string).unwrap_or_default() };
        let arg_f64 = |idx: usize| -> f64 { args.get(idx).map(PhpVal::to_f64).unwrap_or(0.0) };

        let result = match name {
            "mc_player" => PhpVal::Str(self.ctx.player_name.clone()),
            "mc_pos" => PhpVal::Str(format!("{}, {}, {}", self.ctx.x, self.ctx.y, self.ctx.z)),
            "mc_dimension" => PhpVal::Str(self.ctx.dimension.clone()),
            "strlen" => PhpVal::Num(arg_str(0).chars().count() as f64),
            "strtoupper" => PhpVal::Str(arg_str(0).to_uppercase()),
            "strtolower" => PhpVal::Str(arg_str(0).to_lowercase()),
            "ucfirst" => {
                let s = arg_str(0);
                let mut chs = s.chars();
                match chs.next() {
                    Some(c) => PhpVal::Str(format!("{}{}", c.to_uppercase(), chs.as_str())),
                    None => PhpVal::Str(String::new()),
                }
            }
            "trim" => PhpVal::Str(arg_str(0).trim().to_owned()),
            "substr" => {
                if args.len() < 2 {
                    PhpVal::Str(String::new())
                } else {
                    let s: Vec<char> = arg_str(0).chars().collect();
                    let mut start = arg_f64(1) as isize;
                    if start < 0 {
                        start = (s.len() as isize + start).max(0);
                    }
                    let start = start as usize;
                    if start >= s.len() {
                        PhpVal::Str(String::new())
                    } else if args.len() >= 3 {
                        let len = (arg_f64(2) as isize).max(0) as usize;
                        PhpVal::Str(s[start..(start + len).min(s.len())].iter().collect())
                    } else {
                        PhpVal::Str(s[start..].iter().collect())
                    }
                }
            }
            "str_replace" => {
                if args.len() < 3 {
                    PhpVal::Str(String::new())
                } else {
                    PhpVal::Str(arg_str(2).replace(&arg_str(0), &arg_str(1)))
                }
            }
            "str_repeat" => {
                if args.len() < 2 {
                    PhpVal::Str(String::new())
                } else {
                    let times = (arg_f64(1) as isize).clamp(0, 200) as usize;
                    PhpVal::Str(arg_str(0).repeat(times))
                }
            }
            "str_contains" => PhpVal::Bool(args.len() >= 2 && arg_str(0).contains(&arg_str(1))),
            "str_starts_with" => {
                PhpVal::Bool(args.len() >= 2 && arg_str(0).starts_with(&arg_str(1)))
            }
            "str_ends_with" => PhpVal::Bool(args.len() >= 2 && arg_str(0).ends_with(&arg_str(1))),
            "strpos" => {
                if args.len() < 2 {
                    PhpVal::Bool(false)
                } else if let Some(pos) = arg_str(0).find(&arg_str(1)) {
                    PhpVal::Num(pos as f64)
                } else {
                    PhpVal::Bool(false)
                }
            }
            "htmlspecialchars" => PhpVal::Str(
                arg_str(0)
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
                    .replace('"', "&quot;"),
            ),
            "nl2br" => PhpVal::Str(arg_str(0).replace('\n', "<br>\n")),
            "count" | "sizeof" => match args.first() {
                Some(PhpVal::Array(a)) => PhpVal::Num(a.len() as f64),
                _ => PhpVal::Num(0.0),
            },
            "implode" | "join" => match args.get(1) {
                Some(PhpVal::Array(a)) => {
                    let sep = arg_str(0);
                    let joined = a
                        .iter()
                        .map(|(_, v)| v.to_php_string())
                        .collect::<Vec<_>>()
                        .join(&sep);
                    PhpVal::Str(joined)
                }
                _ => PhpVal::Str(String::new()),
            },
            "explode" => {
                let mut arr = Vec::new();
                if args.len() >= 2 {
                    let sep = arg_str(0);
                    let st = arg_str(1);
                    if sep.is_empty() {
                        arr.push((PhpKey::Num(0), PhpVal::Str(st)));
                    } else {
                        for (i, part) in st.split(&sep).enumerate() {
                            arr.push((PhpKey::Num(i as i64), PhpVal::Str(part.to_owned())));
                        }
                    }
                }
                PhpVal::Array(arr)
            }
            "range" => {
                let mut arr = Vec::new();
                if args.len() >= 2 {
                    let a = arg_f64(0) as i64;
                    let b = arg_f64(1) as i64;
                    let step = if args.len() >= 3 {
                        (arg_f64(2) as i64).abs().max(1)
                    } else {
                        1
                    };
                    let mut idx = 0i64;
                    if a <= b {
                        let mut x = a;
                        while x <= b && idx < 500 {
                            arr.push((PhpKey::Num(idx), PhpVal::Num(x as f64)));
                            idx += 1;
                            x += step;
                        }
                    } else {
                        let mut x = a;
                        while x >= b && idx < 500 {
                            arr.push((PhpKey::Num(idx), PhpVal::Num(x as f64)));
                            idx += 1;
                            x -= step;
                        }
                    }
                }
                PhpVal::Array(arr)
            }
            "array_keys" => {
                let mut arr = Vec::new();
                if let Some(PhpVal::Array(a)) = args.first() {
                    for (i, (k, _)) in a.iter().enumerate() {
                        let kv = match k {
                            PhpKey::Num(n) => PhpVal::Num(*n as f64),
                            PhpKey::Str(s) => PhpVal::Str(s.clone()),
                        };
                        arr.push((PhpKey::Num(i as i64), kv));
                    }
                }
                PhpVal::Array(arr)
            }
            "array_values" => {
                let mut arr = Vec::new();
                if let Some(PhpVal::Array(a)) = args.first() {
                    for (i, (_, v)) in a.iter().enumerate() {
                        arr.push((PhpKey::Num(i as i64), v.clone()));
                    }
                }
                PhpVal::Array(arr)
            }
            "array_reverse" => {
                let mut arr = Vec::new();
                if let Some(PhpVal::Array(a)) = args.first() {
                    for (i, (_, v)) in a.iter().rev().enumerate() {
                        arr.push((PhpKey::Num(i as i64), v.clone()));
                    }
                }
                PhpVal::Array(arr)
            }
            "in_array" => match (args.first(), args.get(1)) {
                (Some(needle), Some(PhpVal::Array(a))) => {
                    PhpVal::Bool(a.iter().any(|(_, v)| needle.php_eq(v)))
                }
                _ => PhpVal::Bool(false),
            },
            "abs" => PhpVal::Num(arg_f64(0).abs()),
            "floor" => PhpVal::Num(arg_f64(0).floor()),
            "ceil" => PhpVal::Num(arg_f64(0).ceil()),
            "round" => {
                let v = arg_f64(0);
                let dec = if args.len() >= 2 {
                    (arg_f64(1) as i32).clamp(0, 8)
                } else {
                    0
                };
                let m = 10f64.powi(dec);
                PhpVal::Num((v * m).round() / m)
            }
            "sqrt" => PhpVal::Num(arg_f64(0).max(0.0).sqrt()),
            "pow" => PhpVal::Num(if args.len() < 2 {
                0.0
            } else {
                arg_f64(0).powf(arg_f64(1))
            }),
            "min" => PhpVal::Num(
                args.iter()
                    .map(PhpVal::to_f64)
                    .fold(f64::INFINITY, f64::min)
                    .min(if args.is_empty() { 0.0 } else { f64::INFINITY }),
            ),
            "max" => PhpVal::Num(if args.is_empty() {
                0.0
            } else {
                args.iter()
                    .map(PhpVal::to_f64)
                    .fold(f64::NEG_INFINITY, f64::max)
            }),
            "sin" => PhpVal::Num(arg_f64(0).sin()),
            "cos" => PhpVal::Num(arg_f64(0).cos()),
            "pi" => PhpVal::Num(std::f64::consts::PI),
            "rand" | "mt_rand" => {
                let mut lo = if args.len() >= 2 {
                    arg_f64(0) as i64
                } else {
                    0
                };
                let mut hi = if args.len() >= 2 {
                    arg_f64(1) as i64
                } else {
                    100
                };
                if hi < lo {
                    std::mem::swap(&mut lo, &mut hi);
                }
                let span = (hi - lo + 1).max(1) as u64;
                let r = (self.next_rand_u64() % span) as i64;
                PhpVal::Num((lo + r) as f64)
            }
            "number_format" => {
                let v = arg_f64(0);
                let dec = if args.len() >= 2 {
                    (arg_f64(1) as usize).clamp(0, 8)
                } else {
                    0
                };
                PhpVal::Str(format!("{v:.dec$}"))
            }
            "time" => {
                let secs = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                PhpVal::Num(secs as f64)
            }
            "date" => {
                let secs = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let fmt = if args.is_empty() {
                    "Y-m-d H:i:s".to_owned()
                } else {
                    arg_str(0)
                };
                PhpVal::Str(format_utc_date(&fmt, secs))
            }
            "isset" => PhpVal::Bool(args.first().is_some_and(|v| !matches!(v, PhpVal::Null))),
            "empty" => PhpVal::Bool(args.first().is_none_or(|v| !v.is_truthy())),
            "intval" => PhpVal::Num((arg_f64(0) as i64) as f64),
            "floatval" => PhpVal::Num(arg_f64(0)),
            "strval" => PhpVal::Str(arg_str(0)),
            "print_r" | "var_dump" => {
                let s = args
                    .first()
                    .map(PhpVal::format_debug)
                    .unwrap_or_else(|| "NULL".to_owned());
                let ret_flag = args.get(1).is_some_and(PhpVal::is_truthy);
                if !ret_flag {
                    self.emit(&format!("{s}\n"))?;
                }
                PhpVal::Str(s)
            }
            "json_encode" => PhpVal::Str(
                args.first()
                    .map(PhpVal::to_json)
                    .unwrap_or_else(|| "null".to_owned()),
            ),
            other => {
                self.errors.push(format!("Unknown PHP function: {other}()"));
                PhpVal::Null
            }
        };
        Ok(result)
    }
}

fn format_utc_date(fmt: &str, unix_secs: u64) -> String {
    // Civil date conversion (Howard Hinnant algorithm) so we need zero external date crates.
    let days = (unix_secs / 86_400) as i64;
    let sod = unix_secs % 86_400;
    let hh = sod / 3600;
    let mm = (sod % 3600) / 60;
    let ss = sod % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }

    let mut out = String::new();
    for ch in fmt.chars() {
        match ch {
            'Y' => out.push_str(&format!("{y:04}")),
            'm' => out.push_str(&format!("{m:02}")),
            'd' => out.push_str(&format!("{d:02}")),
            'H' => out.push_str(&format!("{hh:02}")),
            'i' => out.push_str(&format!("{mm:02}")),
            's' => out.push_str(&format!("{ss:02}")),
            other => out.push(other),
        }
    }
    out
}

/// Converts a mixed HTML + `<?php ... ?>` + `<?= expr ?>` template into one unified PHP script
/// (handling both brace blocks `{ ... }` and alternative template blocks `foreach (...): ... endforeach;`,
/// `if (...): ... endif;`, `for (...): ... endfor;`, `while (...): ... endwhile;`).
fn preprocess_php_template(src: &str) -> String {
    let mut script = String::with_capacity(src.len() + 128);
    let mut i = 0usize;
    let n = src.len();
    while i < n {
        let rest = &src[i..];
        let open_short = rest.find("<?=");
        let open_full = rest.find("<?php");
        let (next_rel, is_echo) = match (open_short, open_full) {
            (Some(a), Some(b)) if a < b => (Some(a), true),
            (Some(a), None) => (Some(a), true),
            (_, Some(b)) => (Some(b), false),
            (None, None) => (None, false),
        };
        let Some(rel) = next_rel else {
            push_php_literal_echo(&mut script, rest);
            break;
        };
        if rel > 0 {
            push_php_literal_echo(&mut script, &rest[..rel]);
        }
        let code_start = i + rel + if is_echo { 3 } else { 5 };
        let close_opt = src[code_start..].find("?>").map(|r| code_start + r);
        let block = match close_opt {
            Some(c) => &src[code_start..c],
            None => &src[code_start..],
        };
        if is_echo {
            script.push_str("echo ");
            script.push_str(block.trim());
            script.push_str(";\n");
        } else {
            let normalized = normalize_alt_php_syntax(block);
            script.push_str(&normalized);
            script.push('\n');
        }
        let Some(close) = close_opt else {
            break;
        };
        i = close + 2;
        if i < n && src.as_bytes()[i] == b'\r' {
            i += 1;
        }
        if i < n && src.as_bytes()[i] == b'\n' {
            i += 1;
        }
    }
    script
}

fn push_php_literal_echo(script: &mut String, literal: &str) {
    if literal.is_empty() {
        return;
    }
    script.push_str("echo '");
    for ch in literal.chars() {
        match ch {
            '\\' => script.push_str("\\\\"),
            '\'' => script.push_str("\\'"),
            other => script.push(other),
        }
    }
    script.push_str("';\n");
}

fn normalize_alt_php_syntax(block: &str) -> String {
    let trimmed = block.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower == "endforeach;" || lower == "endif;" || lower == "endfor;" || lower == "endwhile;" {
        return "}".to_owned();
    }
    if lower == "else:" {
        return "} else {".to_owned();
    }
    if trimmed.ends_with(':') {
        let head = trimmed[..trimmed.len() - 1].trim();
        let hl = head.to_ascii_lowercase();
        if hl.starts_with("foreach")
            || hl.starts_with("if")
            || hl.starts_with("for")
            || hl.starts_with("while")
        {
            return format!("{head} {{");
        }
        if hl.starts_with("elseif") {
            return format!("}} {head} {{");
        }
    }
    block.to_owned()
}

pub fn execute_php(source: &str, ctx: &RuntimeContext) -> PhpResult {
    let mut runner = PhpRunner::new(ctx.clone());
    let script = if source.contains("<?php") || source.contains("<?=") {
        preprocess_php_template(source)
    } else {
        source.to_owned()
    };
    let mut halted = false;
    match runner.run_code(&script) {
        Ok(()) | Err(PhpFlow::Return(_)) => {}
        Err(PhpFlow::Limit(msg)) => {
            runner.errors.push(msg);
            halted = true;
        }
        Err(PhpFlow::Error(msg)) => runner.errors.push(format!("PHP Error: {msg}")),
        Err(PhpFlow::Break) | Err(PhpFlow::Continue) => {}
    }
    PhpResult {
        output: runner.out,
        errors: runner.errors,
        halted_by_limit: halted,
    }
}

// =============================================================================
// JAVASCRIPT SANDBOX INTERPRETER + LIVE DOM BRIDGE
// =============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JsTokKind {
    Eof,
    Number,
    Str,
    Template,
    Ident,
    Op,
    Punct,
}

#[derive(Clone, Debug)]
struct JsTok {
    kind: JsTokKind,
    text: String,
}

fn js_tokenize(code: &str) -> Vec<JsTok> {
    let mut out = Vec::new();
    let chars: Vec<char> = code.chars().collect();
    let n = chars.len();
    let mut i = 0;

    while i < n {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '/' && i + 1 < n && chars[i + 1] == '/' {
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < n && chars[i + 1] == '*' {
            i += 2;
            while i < n {
                if chars[i] == '*' && i + 1 < n && chars[i + 1] == '/' {
                    i += 2;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if c == '\'' || c == '"' || c == '`' {
            let q = c;
            i += 1;
            let mut sb = String::new();
            while i < n {
                let sc = chars[i];
                i += 1;
                if sc == '\\' && i < n {
                    let esc = chars[i];
                    i += 1;
                    match esc {
                        'n' => sb.push('\n'),
                        'r' => sb.push('\r'),
                        't' => sb.push('\t'),
                        '\\' => sb.push('\\'),
                        '\'' => sb.push('\''),
                        '"' => sb.push('"'),
                        '`' => sb.push('`'),
                        other => sb.push(other),
                    }
                } else if sc == q {
                    break;
                } else {
                    sb.push(sc);
                }
            }
            out.push(JsTok {
                kind: if q == '`' {
                    JsTokKind::Template
                } else {
                    JsTokKind::Str
                },
                text: sb,
            });
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < n && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            out.push(JsTok {
                kind: JsTokKind::Number,
                text: chars[start..i].iter().collect(),
            });
            continue;
        }
        if c.is_alphabetic() || c == '_' || c == '$' {
            let start = i;
            i += 1;
            while i < n && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$') {
                i += 1;
            }
            out.push(JsTok {
                kind: JsTokKind::Ident,
                text: chars[start..i].iter().collect(),
            });
            continue;
        }
        if i + 2 < n {
            let s3: String = chars[i..i + 3].iter().collect();
            if matches!(s3.as_str(), "===" | "!==") {
                out.push(JsTok {
                    kind: JsTokKind::Op,
                    text: s3,
                });
                i += 3;
                continue;
            }
        }
        if i + 1 < n {
            let s2: String = chars[i..i + 2].iter().collect();
            if matches!(
                s2.as_str(),
                "==" | "!="
                    | "<="
                    | ">="
                    | "&&"
                    | "||"
                    | "++"
                    | "--"
                    | "+="
                    | "-="
                    | "*="
                    | "/="
                    | "=>"
                    | "**"
                    | "??"
            ) {
                out.push(JsTok {
                    kind: JsTokKind::Op,
                    text: s2,
                });
                i += 2;
                continue;
            }
        }
        let kind = if "(){}[];,:?.".contains(c) {
            JsTokKind::Punct
        } else {
            JsTokKind::Op
        };
        out.push(JsTok {
            kind,
            text: c.to_string(),
        });
        i += 1;
    }
    out.push(JsTok {
        kind: JsTokKind::Eof,
        text: String::new(),
    });
    out
}

#[derive(Clone, Debug)]
struct JsUserFn {
    params: Vec<String>,
    body: Vec<JsTok>,
}

#[derive(Clone, Debug)]
enum JsVal {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Array(Vec<JsVal>),
    Object(Vec<(String, JsVal)>),
    BuiltinObj(&'static str),
    DomElem(usize),
    StyleProxy(usize),
    UserFn(JsUserFn),
    BuiltinFn(&'static str),
    BoundMethod {
        receiver: Box<JsVal>,
        method: String,
    },
}

impl JsVal {
    fn is_truthy(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(b) => *b,
            Self::Num(n) => *n != 0.0 && !n.is_nan(),
            Self::Str(s) => !s.is_empty(),
            _ => true,
        }
    }

    fn to_f64(&self) -> f64 {
        match self {
            Self::Null => 0.0,
            Self::Bool(b) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Num(n) => *n,
            Self::Str(s) => s.trim().parse::<f64>().unwrap_or(f64::NAN),
            _ => f64::NAN,
        }
    }

    fn to_js_string(&self) -> String {
        match self {
            Self::Null => "undefined".to_owned(),
            Self::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
            Self::Num(n) => format_number(*n),
            Self::Str(s) => s.clone(),
            Self::Array(_) | Self::Object(_) => self.to_json(),
            Self::DomElem(i) => format!("[DomElement #{i}]"),
            Self::StyleProxy(_) => "[CSSStyleDeclaration]".to_owned(),
            Self::BuiltinObj(name) => format!("[object {name}]"),
            Self::UserFn(_) | Self::BuiltinFn(_) | Self::BoundMethod { .. } => {
                "[Function]".to_owned()
            }
        }
    }

    fn js_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::Null, _) | (_, Self::Null) => false,
            (Self::Num(a), Self::Num(b)) => (a - b).abs() < 1e-9,
            _ => self.to_js_string() == other.to_js_string(),
        }
    }

    fn to_json(&self) -> String {
        match self {
            Self::Null => "null".to_owned(),
            Self::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
            Self::Num(n) => format_number(*n),
            Self::Array(items) => {
                let inner = items
                    .iter()
                    .map(JsVal::to_json)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("[{inner}]")
            }
            Self::Object(pairs) => {
                let inner = pairs
                    .iter()
                    .map(|(k, v)| format!("\"{}\": {}", k, v.to_json()))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{{{inner}}}")
            }
            other => format!("\"{}\"", other.to_js_string().replace('"', "\\\"")),
        }
    }
}

enum JsFlow {
    Break,
    Continue,
    Return(JsVal),
    Limit(String),
    Error(String),
}

struct JsState {
    console_logs: Vec<ConsoleEntry>,
    globals: HashMap<String, JsVal>,
    functions: HashMap<String, JsUserFn>,
    locals: Option<HashMap<String, JsVal>>,
    rng_state: u64,
    steps: usize,
    call_depth: usize,
    deadline: Instant,
    tokens: Vec<JsTok>,
    pos: usize,
}

impl JsState {
    fn new(ctx: &RuntimeContext) -> Self {
        let mut globals = HashMap::new();
        let mc_obj = JsVal::Object(vec![
            ("player".to_owned(), JsVal::Str(ctx.player_name.clone())),
            ("x".to_owned(), JsVal::Num(ctx.x as f64)),
            ("y".to_owned(), JsVal::Num(ctx.y as f64)),
            ("z".to_owned(), JsVal::Num(ctx.z as f64)),
            ("dimension".to_owned(), JsVal::Str(ctx.dimension.clone())),
        ]);
        globals.insert("minecraft".to_owned(), mc_obj.clone());
        globals.insert("mc".to_owned(), mc_obj);
        globals.insert("console".to_owned(), JsVal::BuiltinObj("console"));
        globals.insert("document".to_owned(), JsVal::BuiltinObj("document"));
        globals.insert("Math".to_owned(), JsVal::BuiltinObj("Math"));
        globals.insert("JSON".to_owned(), JsVal::BuiltinObj("JSON"));
        globals.insert("Date".to_owned(), JsVal::BuiltinObj("Date"));

        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x123456789abcdef);

        Self {
            console_logs: Vec::new(),
            globals,
            functions: HashMap::new(),
            locals: None,
            rng_state: seed ^ 0xa0761d6478bd642f,
            steps: 0,
            call_depth: 0,
            deadline: Instant::now() + Duration::from_millis(MAX_TIME_MS),
            tokens: Vec::new(),
            pos: 0,
        }
    }

    fn next_rand_f64(&mut self) -> f64 {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        ((x >> 11) as f64) / ((1u64 << 53) as f64)
    }

    fn tick(&mut self) -> Result<(), JsFlow> {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return Err(JsFlow::Limit(
                "JS execution limit exceeded (infinite loop protection).".to_owned(),
            ));
        }
        if (self.steps & 255) == 0 && Instant::now() > self.deadline {
            return Err(JsFlow::Limit(format!(
                "JS execution timed out ({MAX_TIME_MS}ms limit)."
            )));
        }
        Ok(())
    }

    fn peek(&self) -> JsTok {
        self.tokens.get(self.pos).cloned().unwrap_or(JsTok {
            kind: JsTokKind::Eof,
            text: String::new(),
        })
    }

    fn peek_at(&self, off: usize) -> JsTok {
        self.tokens.get(self.pos + off).cloned().unwrap_or(JsTok {
            kind: JsTokKind::Eof,
            text: String::new(),
        })
    }

    fn next_tok(&mut self) -> JsTok {
        let t = self.peek();
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
        t
    }

    fn is_eof(&self) -> bool {
        self.peek().kind == JsTokKind::Eof
    }

    fn match_tok(&mut self, kind: JsTokKind, text: &str) -> bool {
        let t = self.peek();
        if t.kind == kind && t.text == text {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: JsTokKind, text: &str) -> Result<(), JsFlow> {
        if self.match_tok(kind, text) {
            Ok(())
        } else {
            Err(JsFlow::Error(format!(
                "Expected '{text}', found '{}'",
                self.peek().text
            )))
        }
    }

    fn lookup_var(&self, name: &str) -> JsVal {
        if let Some(loc) = &self.locals
            && let Some(v) = loc.get(name)
        {
            return v.clone();
        }
        if let Some(v) = self.globals.get(name) {
            return v.clone();
        }
        if let Some(f) = self.functions.get(name) {
            return JsVal::UserFn(f.clone());
        }
        JsVal::Null
    }

    fn store_var(&mut self, name: &str, val: JsVal) {
        if let Some(loc) = &mut self.locals {
            if !loc.contains_key(name) && self.globals.contains_key(name) {
                self.globals.insert(name.to_owned(), val);
            } else {
                loc.insert(name.to_owned(), val);
            }
        } else {
            self.globals.insert(name.to_owned(), val);
        }
    }

    fn declare_var(&mut self, name: String, val: JsVal) {
        if let Some(loc) = &mut self.locals {
            loc.insert(name, val);
        } else {
            self.globals.insert(name, val);
        }
    }
}

// =============================================================================
// HTML BOOK ENGINE (UNIFIED PHP + HTML/CSS + INTERACTIVE JS DOM)
// =============================================================================

pub struct HtmlBookEngine {
    pub language: String,
    pub has_html_view: bool,
    pub body_bg_color: u32,
    pub body_text_color: u32,
    pub elements: Vec<DomElement>,
    elements_by_id: HashMap<String, usize>,
    css_rules: HashMap<String, Vec<(String, String)>>,
    pub plain_output_lines: Vec<String>,
    pub errors: Vec<String>,
    pub last_alert: String,
    js: JsState,
}

impl HtmlBookEngine {
    pub fn run(language: &str, source: &str, ctx: &RuntimeContext) -> Self {
        let lang = super::code::normalize_language(language);
        let mut engine = Self {
            language: lang.clone(),
            has_html_view: false,
            body_bg_color: 0xFF0F141E,
            body_text_color: 0xFFE6EDF3,
            elements: Vec::new(),
            elements_by_id: HashMap::new(),
            css_rules: HashMap::new(),
            plain_output_lines: Vec::new(),
            errors: Vec::new(),
            last_alert: String::new(),
            js: JsState::new(ctx),
        };

        match lang.as_str() {
            "php" => {
                let res = execute_php(source, ctx);
                engine.errors.extend(res.errors);
                if looks_like_html(&res.output) {
                    engine.has_html_view = true;
                    engine.parse_and_run_html(&res.output);
                } else {
                    engine.append_plain_output(&res.output);
                }
            }
            "html" => {
                engine.has_html_view = true;
                engine.parse_and_run_html(source);
            }
            "js" => {
                engine.exec_js(source);
            }
            _ => {
                engine.append_plain_output(source);
            }
        }
        engine
    }

    pub fn console_logs(&self) -> &[ConsoleEntry] {
        &self.js.console_logs
    }

    pub fn clear_alert(&mut self) {
        self.last_alert.clear();
    }

    pub fn trigger_element_click(&mut self, index: usize) -> bool {
        let Some(el) = self.elements.get(index) else {
            return false;
        };
        let onclick = el.onclick.clone();
        let href = el.href.clone();
        if !onclick.trim().is_empty() {
            self.exec_js(&onclick);
            return true;
        }
        if !href.trim().is_empty() {
            let lower = href.to_ascii_lowercase();
            if lower.starts_with("javascript:") {
                self.exec_js(&href["javascript:".len()..]);
            } else {
                self.last_alert = format!("Link: {href}");
            }
            return true;
        }
        false
    }

    fn append_plain_output(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let norm = text.replace("\r\n", "\n").replace('\r', "\n");
        for line in norm.split('\n') {
            self.plain_output_lines.push(line.to_owned());
        }
    }

    fn parse_and_run_html(&mut self, html: &str) {
        // 1. Extract <style> blocks
        let (without_style, styles) = extract_tag_blocks(html, "style");
        for css in styles {
            self.parse_css_block(&css);
        }

        if let Some(body_rule) = self.css_rules.get("body").cloned() {
            let bg_val = body_rule
                .iter()
                .rev()
                .find(|(k, _)| k == "background-color" || k == "background")
                .map(|(_, v)| v.as_str());
            if let Some(bg) = bg_val.and_then(parse_color) {
                self.body_bg_color = bg;
            }
            let fg_val = body_rule
                .iter()
                .rev()
                .find(|(k, _)| k == "color")
                .map(|(_, v)| v.as_str());
            if let Some(fg) = fg_val.and_then(parse_color) {
                self.body_text_color = fg;
            }
        }

        // 2. Extract <script> blocks (run after DOM is built)
        let (without_scripts, scripts) = extract_tag_blocks(&without_style, "script");
        // Strip <head>...</head> and <!-- ... -->
        let (without_head, _) = extract_tag_blocks(&without_scripts, "head");
        let body_html = strip_html_comments(&without_head);

        // 3. Parse DOM elements
        self.parse_html_fragment(&body_html);

        // 4. Execute <script> blocks in order
        for script in scripts {
            self.exec_js(&script);
        }
    }

    fn parse_html_fragment(&mut self, html: &str) {
        if html.trim().is_empty() {
            return;
        }
        let mut active_tag = "p".to_owned();
        let mut active_id = String::new();
        let mut active_class = String::new();
        let mut active_onclick = String::new();
        let mut active_href = String::new();
        let mut active_inline_styles: Vec<(String, String)> = Vec::new();
        let mut in_pre = false;
        let mut in_bold = false;
        let mut in_center = false;
        let mut ol_counter = 0usize;
        let mut in_ol = false;
        let mut buf = String::new();

        let bytes = html.as_bytes();
        let mut pos = 0usize;

        while pos < bytes.len() {
            let Some(lt_rel) = html[pos..].find('<') else {
                append_text_segment(&mut buf, &html[pos..], in_pre);
                break;
            };
            let lt = pos + lt_rel;
            if lt > pos {
                append_text_segment(&mut buf, &html[pos..lt], in_pre);
            }
            let Some(gt_rel) = find_tag_end(&html[lt..]) else {
                append_text_segment(&mut buf, &html[lt..], in_pre);
                break;
            };
            let gt = lt + gt_rel;
            let inside = html[lt + 1..gt].trim();
            pos = gt + 1;

            if inside.is_empty() || inside.starts_with('!') || inside.starts_with('?') {
                continue;
            }

            let closing = inside.starts_with('/');
            let after_slash = if closing { inside[1..].trim() } else { inside };
            let name_end = after_slash
                .find(|c: char| c.is_whitespace() || c == '/')
                .unwrap_or(after_slash.len());
            let tag = after_slash[..name_end].to_ascii_lowercase();
            let raw_attrs = after_slash[name_end..].trim_end_matches('/').trim();
            let attrs = parse_attributes(raw_attrs);

            if tag == "body" {
                if !closing && let Some(st) = attrs.get("style") {
                    let parsed = parse_inline_style(st);
                    if let Some(bg) = parsed
                        .iter()
                        .rev()
                        .find(|(k, _)| k == "background-color" || k == "background")
                        .and_then(|(_, v)| parse_color(v))
                    {
                        self.body_bg_color = bg;
                    }
                    if let Some(fg) = parsed
                        .iter()
                        .rev()
                        .find(|(k, _)| k == "color")
                        .and_then(|(_, v)| parse_color(v))
                    {
                        self.body_text_color = fg;
                    }
                }
                continue;
            }
            if matches!(tag.as_str(), "html" | "meta" | "title" | "link" | "doctype") {
                continue;
            }
            if tag == "br" {
                buf.push('\n');
                continue;
            }
            if tag == "hr" {
                self.flush_element(
                    &mut buf,
                    &active_tag,
                    &active_id,
                    &active_class,
                    &active_onclick,
                    &active_href,
                    &active_inline_styles,
                    in_bold,
                    in_center,
                );
                self.elements.push(DomElement::new(
                    "hr".to_owned(),
                    String::new(),
                    String::new(),
                    BlockKind::Rule,
                    String::new(),
                    String::new(),
                    String::new(),
                ));
                continue;
            }
            if tag == "b" || tag == "strong" {
                in_bold = !closing;
                continue;
            }
            if tag == "center" {
                self.flush_element(
                    &mut buf,
                    &active_tag,
                    &active_id,
                    &active_class,
                    &active_onclick,
                    &active_href,
                    &active_inline_styles,
                    in_bold,
                    in_center,
                );
                in_center = !closing;
                continue;
            }
            if tag == "ol" {
                self.flush_element(
                    &mut buf,
                    &active_tag,
                    &active_id,
                    &active_class,
                    &active_onclick,
                    &active_href,
                    &active_inline_styles,
                    in_bold,
                    in_center,
                );
                in_ol = !closing;
                ol_counter = 0;
                continue;
            }
            if tag == "ul" {
                self.flush_element(
                    &mut buf,
                    &active_tag,
                    &active_id,
                    &active_class,
                    &active_onclick,
                    &active_href,
                    &active_inline_styles,
                    in_bold,
                    in_center,
                );
                in_ol = false;
                continue;
            }

            if is_block_or_interactive_tag(&tag) {
                self.flush_element(
                    &mut buf,
                    &active_tag,
                    &active_id,
                    &active_class,
                    &active_onclick,
                    &active_href,
                    &active_inline_styles,
                    in_bold,
                    in_center,
                );
                if !closing {
                    active_tag = tag.clone();
                    active_id = attrs.get("id").cloned().unwrap_or_default();
                    active_class = attrs.get("class").cloned().unwrap_or_default();
                    active_onclick = attrs.get("onclick").cloned().unwrap_or_default();
                    active_href = attrs.get("href").cloned().unwrap_or_default();
                    active_inline_styles = attrs
                        .get("style")
                        .map(|s| parse_inline_style(s))
                        .unwrap_or_default();
                    if tag == "pre" || tag == "code" {
                        in_pre = true;
                    }
                    if tag == "li" {
                        if in_ol {
                            ol_counter += 1;
                            buf.push_str(&format!("{ol_counter}. "));
                        } else {
                            buf.push_str("• ");
                        }
                    }
                } else {
                    if tag == "pre" || tag == "code" {
                        in_pre = false;
                    }
                    active_tag = "p".to_owned();
                    active_id.clear();
                    active_class.clear();
                    active_onclick.clear();
                    active_href.clear();
                    active_inline_styles.clear();
                }
            }
        }

        self.flush_element(
            &mut buf,
            &active_tag,
            &active_id,
            &active_class,
            &active_onclick,
            &active_href,
            &active_inline_styles,
            in_bold,
            in_center,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn flush_element(
        &mut self,
        buf: &mut String,
        tag: &str,
        id: &str,
        css_class: &str,
        onclick: &str,
        href: &str,
        inline_styles: &[(String, String)],
        bold: bool,
        centered: bool,
    ) {
        let mut text = std::mem::take(buf);
        if tag != "pre" {
            text = text.trim().to_owned();
        }
        if text.is_empty() && id.is_empty() && tag != "button" {
            return;
        }
        let kind = match tag {
            "h1" => BlockKind::Heading1,
            "h2" => BlockKind::Heading2,
            "h3" | "h4" | "h5" | "h6" => BlockKind::Heading3,
            "pre" | "code" => BlockKind::CodePre,
            "button" => BlockKind::Button,
            "li" => BlockKind::ListItem,
            "a" => BlockKind::Link,
            _ => BlockKind::Text,
        };

        let mut el = DomElement::new(
            tag.to_owned(),
            id.to_owned(),
            css_class.to_owned(),
            kind,
            text,
            onclick.to_owned(),
            href.to_owned(),
        );
        el.bold = bold
            || matches!(
                kind,
                BlockKind::Heading1 | BlockKind::Heading2 | BlockKind::Heading3
            );
        el.centered = centered;

        if let Some(rule) = self.css_rules.get(tag) {
            for (k, v) in rule {
                el.set_style(k, v);
            }
        }
        for cls in css_class.split_whitespace() {
            let key = format!(".{}", cls.to_ascii_lowercase());
            if let Some(rule) = self.css_rules.get(&key) {
                for (k, v) in rule {
                    el.set_style(k, v);
                }
            }
        }
        if !id.is_empty() {
            let key = format!("#{}", id.to_ascii_lowercase());
            if let Some(rule) = self.css_rules.get(&key) {
                for (k, v) in rule {
                    el.set_style(k, v);
                }
            }
        }
        for (k, v) in inline_styles {
            el.set_style(k, v);
        }

        if el
            .get_style("text-align")
            .is_some_and(|v| v.eq_ignore_ascii_case("center"))
        {
            el.centered = true;
        }
        if el
            .get_style("font-weight")
            .is_some_and(|v| v.eq_ignore_ascii_case("bold"))
        {
            el.bold = true;
        }

        let idx = self.elements.len();
        if !id.is_empty() {
            self.elements_by_id.insert(id.to_owned(), idx);
        }
        self.elements.push(el);
    }

    fn parse_css_block(&mut self, css: &str) {
        let clean = strip_css_comments(css);
        let mut rest = clean.as_str();
        while let Some(open) = rest.find('{') {
            let selectors = rest[..open].trim();
            let after_open = &rest[open + 1..];
            let Some(close) = after_open.find('}') else {
                break;
            };
            let decls = parse_inline_style(&after_open[..close]);
            for sel in selectors.split(',') {
                let s = sel.trim().to_ascii_lowercase();
                if !s.is_empty() {
                    let entry = self.css_rules.entry(s).or_default();
                    for (k, v) in &decls {
                        if let Some((_, existing)) = entry.iter_mut().find(|(ek, _)| ek == k) {
                            *existing = v.clone();
                        } else {
                            entry.push((k.clone(), v.clone()));
                        }
                    }
                }
            }
            rest = &after_open[close + 1..];
        }
    }

    // --- JavaScript Executor bound directly to `self` DOM ---

    pub fn exec_js(&mut self, code: &str) {
        if code.trim().is_empty() {
            return;
        }
        self.js.steps = 0;
        self.js.call_depth = 0;
        self.js.deadline = Instant::now() + Duration::from_millis(MAX_TIME_MS);
        let prev_tokens = std::mem::replace(&mut self.js.tokens, js_tokenize(code));
        let prev_pos = std::mem::replace(&mut self.js.pos, 0);

        while !self.js.is_eof() {
            match self.js_exec_stmt() {
                Ok(()) => {}
                Err(JsFlow::Limit(msg)) => {
                    self.js.console_logs.push(ConsoleEntry {
                        level: "error".to_owned(),
                        text: msg,
                    });
                    break;
                }
                Err(JsFlow::Error(msg)) => {
                    self.js.console_logs.push(ConsoleEntry {
                        level: "error".to_owned(),
                        text: format!("JS Error: {msg}"),
                    });
                    break;
                }
                Err(JsFlow::Return(_)) | Err(JsFlow::Break) | Err(JsFlow::Continue) => break,
            }
        }
        self.js.tokens = prev_tokens;
        self.js.pos = prev_pos;
    }

    fn js_exec_stmt(&mut self) -> Result<(), JsFlow> {
        self.js.tick()?;
        if self.js.is_eof() || self.js.match_tok(JsTokKind::Punct, ";") {
            return Ok(());
        }
        if self.js.match_tok(JsTokKind::Punct, "{") {
            while !self.js.is_eof() && !self.js.match_tok(JsTokKind::Punct, "}") {
                self.js_exec_stmt()?;
            }
            return Ok(());
        }
        if self.js.match_tok(JsTokKind::Ident, "let")
            || self.js.match_tok(JsTokKind::Ident, "const")
            || self.js.match_tok(JsTokKind::Ident, "var")
        {
            loop {
                let name = self.js.next_tok();
                if name.kind != JsTokKind::Ident {
                    return Err(JsFlow::Error("Expected variable name".to_owned()));
                }
                let val = if self.js.match_tok(JsTokKind::Op, "=") {
                    self.js_parse_expr()?
                } else {
                    JsVal::Null
                };
                self.js.declare_var(name.text, val);
                if !self.js.match_tok(JsTokKind::Punct, ",") {
                    break;
                }
            }
            self.js.match_tok(JsTokKind::Punct, ";");
            return Ok(());
        }
        if self.js.match_tok(JsTokKind::Ident, "if") {
            return self.js_exec_if();
        }
        if self.js.match_tok(JsTokKind::Ident, "while") {
            return self.js_exec_while();
        }
        if self.js.match_tok(JsTokKind::Ident, "for") {
            return self.js_exec_for();
        }
        if self.js.match_tok(JsTokKind::Ident, "function") {
            return self.js_parse_fn_decl();
        }
        if self.js.match_tok(JsTokKind::Ident, "return") {
            let v = if !self.js.is_eof() && self.js.peek().text != ";" && self.js.peek().text != "}"
            {
                self.js_parse_expr()?
            } else {
                JsVal::Null
            };
            self.js.match_tok(JsTokKind::Punct, ";");
            return Err(JsFlow::Return(v));
        }
        if self.js.match_tok(JsTokKind::Ident, "break") {
            self.js.match_tok(JsTokKind::Punct, ";");
            return Err(JsFlow::Break);
        }
        if self.js.match_tok(JsTokKind::Ident, "continue") {
            self.js.match_tok(JsTokKind::Punct, ";");
            return Err(JsFlow::Continue);
        }

        let _ = self.js_parse_expr()?;
        self.js.match_tok(JsTokKind::Punct, ";");
        Ok(())
    }

    fn js_skip_stmt(&mut self) {
        if self.js.is_eof() {
            return;
        }
        if self.js.match_tok(JsTokKind::Punct, "{") {
            let mut d = 1i32;
            while !self.js.is_eof() && d > 0 {
                let t = self.js.next_tok();
                if t.kind == JsTokKind::Punct && t.text == "{" {
                    d += 1;
                } else if t.kind == JsTokKind::Punct && t.text == "}" {
                    d -= 1;
                }
            }
            return;
        }
        if self.js.match_tok(JsTokKind::Ident, "if") {
            self.js_skip_parens();
            self.js_skip_stmt();
            if self.js.match_tok(JsTokKind::Ident, "else") {
                self.js_skip_stmt();
            }
            return;
        }
        if self.js.match_tok(JsTokKind::Ident, "while")
            || self.js.match_tok(JsTokKind::Ident, "for")
        {
            self.js_skip_parens();
            self.js_skip_stmt();
            return;
        }
        while !self.js.is_eof() {
            let t = self.js.next_tok();
            if t.kind == JsTokKind::Punct && t.text == ";" {
                break;
            }
            if t.kind == JsTokKind::Punct && t.text == "{" {
                let mut d = 1i32;
                while !self.js.is_eof() && d > 0 {
                    let inner = self.js.next_tok();
                    if inner.kind == JsTokKind::Punct && inner.text == "{" {
                        d += 1;
                    } else if inner.kind == JsTokKind::Punct && inner.text == "}" {
                        d -= 1;
                    }
                }
                break;
            }
        }
    }

    fn js_skip_parens(&mut self) {
        if !self.js.match_tok(JsTokKind::Punct, "(") {
            return;
        }
        let mut d = 1i32;
        while !self.js.is_eof() && d > 0 {
            let t = self.js.next_tok();
            if t.kind == JsTokKind::Punct && t.text == "(" {
                d += 1;
            } else if t.kind == JsTokKind::Punct && t.text == ")" {
                d -= 1;
            }
        }
    }

    fn js_exec_if(&mut self) -> Result<(), JsFlow> {
        self.js.expect(JsTokKind::Punct, "(")?;
        let c = self.js_parse_expr()?.is_truthy();
        self.js.expect(JsTokKind::Punct, ")")?;
        if c {
            self.js_exec_stmt()?;
            if self.js.match_tok(JsTokKind::Ident, "else") {
                self.js_skip_stmt();
            }
        } else {
            self.js_skip_stmt();
            if self.js.match_tok(JsTokKind::Ident, "else") {
                self.js_exec_stmt()?;
            }
        }
        Ok(())
    }

    fn js_exec_while(&mut self) -> Result<(), JsFlow> {
        self.js.expect(JsTokKind::Punct, "(")?;
        let cond_pos = self.js.pos;
        loop {
            self.js.tick()?;
            self.js.pos = cond_pos;
            let c = self.js_parse_expr()?.is_truthy();
            self.js.expect(JsTokKind::Punct, ")")?;
            if !c {
                self.js_skip_stmt();
                break;
            }
            match self.js_exec_stmt() {
                Ok(()) | Err(JsFlow::Continue) => {}
                Err(JsFlow::Break) => {
                    self.js.pos = cond_pos;
                    let mut d = 1i32;
                    while !self.js.is_eof() && d > 0 {
                        let t = self.js.next_tok();
                        if t.kind == JsTokKind::Punct && t.text == "(" {
                            d += 1;
                        } else if t.kind == JsTokKind::Punct && t.text == ")" {
                            d -= 1;
                        }
                    }
                    self.js_skip_stmt();
                    break;
                }
                Err(other) => return Err(other),
            }
        }
        Ok(())
    }

    fn js_exec_for(&mut self) -> Result<(), JsFlow> {
        self.js.expect(JsTokKind::Punct, "(")?;
        let saved = self.js.pos;
        if (self.js.match_tok(JsTokKind::Ident, "let")
            || self.js.match_tok(JsTokKind::Ident, "const")
            || self.js.match_tok(JsTokKind::Ident, "var"))
            && self.js.peek().kind == JsTokKind::Ident
            && self.js.peek_at(1).kind == JsTokKind::Ident
            && self.js.peek_at(1).text == "of"
        {
            let var_name = self.js.next_tok().text;
            self.js.next_tok(); // 'of'
            let iter = self.js_parse_expr()?;
            self.js.expect(JsTokKind::Punct, ")")?;
            let body_pos = self.js.pos;
            if let JsVal::Array(items) = iter {
                for item in items {
                    self.js.tick()?;
                    self.js.declare_var(var_name.clone(), item);
                    self.js.pos = body_pos;
                    match self.js_exec_stmt() {
                        Ok(()) | Err(JsFlow::Continue) => {}
                        Err(JsFlow::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
            }
            self.js.pos = body_pos;
            self.js_skip_stmt();
            return Ok(());
        }
        self.js.pos = saved;

        if self.js.peek().text != ";" {
            if self.js.match_tok(JsTokKind::Ident, "let")
                || self.js.match_tok(JsTokKind::Ident, "var")
                || self.js.match_tok(JsTokKind::Ident, "const")
            {
                let vn = self.js.next_tok().text;
                let val = if self.js.match_tok(JsTokKind::Op, "=") {
                    self.js_parse_expr()?
                } else {
                    JsVal::Null
                };
                self.js.declare_var(vn, val);
            } else {
                let _ = self.js_parse_expr()?;
            }
        }
        self.js.expect(JsTokKind::Punct, ";")?;
        let cond_pos = self.js.pos;
        while !self.js.is_eof() && self.js.peek().text != ";" {
            self.js.next_tok();
        }
        self.js.expect(JsTokKind::Punct, ";")?;
        let step_pos = self.js.pos;
        let mut d = 0i32;
        while !self.js.is_eof() {
            if self.js.peek().kind == JsTokKind::Punct && self.js.peek().text == "(" {
                d += 1;
            } else if self.js.peek().kind == JsTokKind::Punct && self.js.peek().text == ")" {
                if d == 0 {
                    break;
                }
                d -= 1;
            }
            self.js.next_tok();
        }
        self.js.expect(JsTokKind::Punct, ")")?;
        let body_pos = self.js.pos;

        loop {
            self.js.tick()?;
            self.js.pos = cond_pos;
            let c = self.js.peek().text == ";" || self.js_parse_expr()?.is_truthy();
            if !c {
                self.js.pos = body_pos;
                self.js_skip_stmt();
                break;
            }
            self.js.pos = body_pos;
            match self.js_exec_stmt() {
                Ok(()) | Err(JsFlow::Continue) => {}
                Err(JsFlow::Break) => {
                    self.js.pos = body_pos;
                    self.js_skip_stmt();
                    break;
                }
                Err(other) => return Err(other),
            }
            self.js.pos = step_pos;
            if self.js.peek().text != ")" {
                let _ = self.js_parse_expr()?;
            }
        }
        Ok(())
    }

    fn js_parse_fn_decl(&mut self) -> Result<(), JsFlow> {
        let name_tok = self.js.next_tok();
        if name_tok.kind != JsTokKind::Ident {
            return Err(JsFlow::Error("Expected function name".to_owned()));
        }
        self.js.expect(JsTokKind::Punct, "(")?;
        let mut params = Vec::new();
        while !self.js.is_eof() && !self.js.match_tok(JsTokKind::Punct, ")") {
            params.push(self.js.next_tok().text);
            self.js.match_tok(JsTokKind::Punct, ",");
        }
        self.js.expect(JsTokKind::Punct, "{")?;
        let mut body = Vec::new();
        let mut d = 1i32;
        while !self.js.is_eof() && d > 0 {
            let t = self.js.next_tok();
            if t.kind == JsTokKind::Punct && t.text == "{" {
                d += 1;
            } else if t.kind == JsTokKind::Punct && t.text == "}" {
                d -= 1;
                if d == 0 {
                    break;
                }
            }
            body.push(t);
        }
        body.push(JsTok {
            kind: JsTokKind::Eof,
            text: String::new(),
        });
        let uf = JsUserFn { params, body };
        self.js.functions.insert(name_tok.text.clone(), uf.clone());
        self.js.declare_var(name_tok.text, JsVal::UserFn(uf));
        Ok(())
    }

    fn js_parse_expr(&mut self) -> Result<JsVal, JsFlow> {
        self.js_parse_assignment()
    }

    fn js_is_assign_op(op: &str) -> bool {
        matches!(op, "=" | "+=" | "-=" | "*=" | "/=")
    }

    fn js_apply_assign(op: &str, cur: JsVal, rhs: JsVal) -> JsVal {
        match op {
            "=" => rhs,
            "+=" => {
                if matches!(cur, JsVal::Str(_)) || matches!(rhs, JsVal::Str(_)) {
                    JsVal::Str(format!("{}{}", cur.to_js_string(), rhs.to_js_string()))
                } else {
                    JsVal::Num(cur.to_f64() + rhs.to_f64())
                }
            }
            "-=" => JsVal::Num(cur.to_f64() - rhs.to_f64()),
            "*=" => JsVal::Num(cur.to_f64() * rhs.to_f64()),
            "/=" => {
                let d = rhs.to_f64();
                JsVal::Num(if d == 0.0 { 0.0 } else { cur.to_f64() / d })
            }
            _ => rhs,
        }
    }

    fn js_parse_assignment(&mut self) -> Result<JsVal, JsFlow> {
        let saved = self.js.pos;
        let left = self.js_parse_ternary()?;
        if self.js.peek().kind == JsTokKind::Op && Self::js_is_assign_op(&self.js.peek().text) {
            let op = self.js.next_tok().text;
            let rhs = self.js_parse_assignment()?;
            return self.js_assign_to_target(saved, &op, rhs);
        }
        Ok(left)
    }

    fn js_assign_to_target(
        &mut self,
        start_pos: usize,
        op: &str,
        rhs: JsVal,
    ) -> Result<JsVal, JsFlow> {
        let end_pos = self.js.pos;
        self.js.pos = start_pos;
        let result = (|| -> Result<JsVal, JsFlow> {
            if self.js.peek().kind != JsTokKind::Ident {
                return Ok(rhs);
            }
            let root = self.js.next_tok().text;
            if self.js.peek().kind == JsTokKind::Op && Self::js_is_assign_op(&self.js.peek().text) {
                let cur = self.js.lookup_var(&root);
                let nv = Self::js_apply_assign(op, cur, rhs);
                self.js.store_var(&root, nv.clone());
                return Ok(nv);
            }
            let mut cur_obj = self.js.lookup_var(&root);
            loop {
                if self.js.match_tok(JsTokKind::Punct, ".") {
                    let prop = self.js.next_tok().text;
                    if self.js.peek().kind == JsTokKind::Op
                        && Self::js_is_assign_op(&self.js.peek().text)
                    {
                        return Ok(self.js_set_property(cur_obj, &prop, op, rhs));
                    }
                    cur_obj = self.js_get_property(cur_obj, &prop);
                } else if self.js.match_tok(JsTokKind::Punct, "[") {
                    let key = self.js_parse_expr()?;
                    self.js.expect(JsTokKind::Punct, "]")?;
                    if self.js.peek().kind == JsTokKind::Op
                        && Self::js_is_assign_op(&self.js.peek().text)
                    {
                        // Handle simple array/object mutation on root variable
                        let mut root_val = self.js.lookup_var(&root);
                        match &mut root_val {
                            JsVal::Array(list) => {
                                let idx = key.to_f64() as isize;
                                if idx >= 0 {
                                    let idx = idx as usize;
                                    let cur = list.get(idx).cloned().unwrap_or(JsVal::Null);
                                    let nv = Self::js_apply_assign(op, cur, rhs.clone());
                                    if list.len() <= idx {
                                        list.resize(idx + 1, JsVal::Null);
                                    }
                                    list[idx] = nv.clone();
                                    self.js.store_var(&root, root_val);
                                    return Ok(nv);
                                }
                            }
                            JsVal::Object(pairs) => {
                                let k = key.to_js_string();
                                let cur = pairs
                                    .iter()
                                    .find(|(ek, _)| *ek == k)
                                    .map(|(_, v)| v.clone())
                                    .unwrap_or(JsVal::Null);
                                let nv = Self::js_apply_assign(op, cur, rhs.clone());
                                if let Some((_, slot)) = pairs.iter_mut().find(|(ek, _)| *ek == k) {
                                    *slot = nv.clone();
                                } else {
                                    pairs.push((k, nv.clone()));
                                }
                                self.js.store_var(&root, root_val);
                                return Ok(nv);
                            }
                            _ => {}
                        }
                        return Ok(rhs);
                    }
                    cur_obj = self.js_get_index(cur_obj, key);
                } else if self.js.match_tok(JsTokKind::Punct, "(") {
                    let mut args = Vec::new();
                    while !self.js.is_eof() && !self.js.match_tok(JsTokKind::Punct, ")") {
                        args.push(self.js_parse_expr()?);
                        self.js.match_tok(JsTokKind::Punct, ",");
                    }
                    cur_obj = self.js_invoke(cur_obj, args)?;
                } else {
                    break;
                }
            }
            Ok(rhs)
        })();
        self.js.pos = end_pos;
        result
    }

    fn js_set_property(&mut self, obj: JsVal, prop: &str, op: &str, rhs: JsVal) -> JsVal {
        match obj {
            JsVal::DomElem(idx) => {
                if let Some(el) = self.elements.get_mut(idx) {
                    let cur = if prop == "value" {
                        JsVal::Str(el.value.clone())
                    } else {
                        JsVal::Str(el.text.clone())
                    };
                    let nv = Self::js_apply_assign(op, cur, rhs).to_js_string();
                    if prop == "value" {
                        el.value = nv.clone();
                        el.text = nv.clone();
                    } else {
                        el.text = strip_simple_tags(&nv);
                    }
                    return JsVal::Str(nv);
                }
                rhs
            }
            JsVal::StyleProxy(idx) => {
                if let Some(el) = self.elements.get_mut(idx) {
                    let cur = JsVal::Str(el.get_style(prop).unwrap_or("").to_owned());
                    let nv = Self::js_apply_assign(op, cur, rhs).to_js_string();
                    el.set_style(prop, &nv);
                    return JsVal::Str(nv);
                }
                rhs
            }
            _ => rhs,
        }
    }

    fn js_parse_ternary(&mut self) -> Result<JsVal, JsFlow> {
        let left = self.js_parse_or()?;
        if self.js.match_tok(JsTokKind::Punct, "?") {
            let t = self.js_parse_expr()?;
            self.js.expect(JsTokKind::Punct, ":")?;
            let f = self.js_parse_ternary()?;
            return Ok(if left.is_truthy() { t } else { f });
        }
        Ok(left)
    }

    fn js_parse_or(&mut self) -> Result<JsVal, JsFlow> {
        let mut left = self.js_parse_and()?;
        while self.js.peek().kind == JsTokKind::Op
            && matches!(self.js.peek().text.as_str(), "||" | "??")
        {
            let nullish = self.js.next_tok().text == "??";
            let right = self.js_parse_and()?;
            left = if nullish {
                if matches!(left, JsVal::Null) {
                    right
                } else {
                    left
                }
            } else if left.is_truthy() {
                left
            } else {
                right
            };
        }
        Ok(left)
    }

    fn js_parse_and(&mut self) -> Result<JsVal, JsFlow> {
        let mut left = self.js_parse_equality()?;
        while self.js.match_tok(JsTokKind::Op, "&&") {
            let right = self.js_parse_equality()?;
            if left.is_truthy() {
                left = right;
            }
        }
        Ok(left)
    }

    fn js_parse_equality(&mut self) -> Result<JsVal, JsFlow> {
        let mut left = self.js_parse_comparison()?;
        while self.js.peek().kind == JsTokKind::Op
            && matches!(self.js.peek().text.as_str(), "==" | "===" | "!=" | "!==")
        {
            let op = self.js.next_tok().text;
            let right = self.js_parse_comparison()?;
            let eq = left.js_eq(&right);
            left = JsVal::Bool(if op.starts_with('!') { !eq } else { eq });
        }
        Ok(left)
    }

    fn js_parse_comparison(&mut self) -> Result<JsVal, JsFlow> {
        let mut left = self.js_parse_additive()?;
        while self.js.peek().kind == JsTokKind::Op
            && matches!(self.js.peek().text.as_str(), "<" | "<=" | ">" | ">=")
        {
            let op = self.js.next_tok().text;
            let right = self.js_parse_additive()?;
            let a = left.to_f64();
            let b = right.to_f64();
            left = JsVal::Bool(match op.as_str() {
                "<" => a < b,
                "<=" => a <= b,
                ">" => a > b,
                _ => a >= b,
            });
        }
        Ok(left)
    }

    fn js_parse_additive(&mut self) -> Result<JsVal, JsFlow> {
        let mut left = self.js_parse_multiplicative()?;
        while self.js.peek().kind == JsTokKind::Op
            && matches!(self.js.peek().text.as_str(), "+" | "-")
        {
            let op = self.js.next_tok().text;
            let right = self.js_parse_multiplicative()?;
            left = if op == "+" {
                if matches!(left, JsVal::Str(_)) || matches!(right, JsVal::Str(_)) {
                    JsVal::Str(format!("{}{}", left.to_js_string(), right.to_js_string()))
                } else {
                    JsVal::Num(left.to_f64() + right.to_f64())
                }
            } else {
                JsVal::Num(left.to_f64() - right.to_f64())
            };
        }
        Ok(left)
    }

    fn js_parse_multiplicative(&mut self) -> Result<JsVal, JsFlow> {
        let mut left = self.js_parse_unary()?;
        while self.js.peek().kind == JsTokKind::Op
            && matches!(self.js.peek().text.as_str(), "*" | "/" | "%" | "**")
        {
            let op = self.js.next_tok().text;
            let right = self.js_parse_unary()?;
            let a = left.to_f64();
            let b = right.to_f64();
            left = JsVal::Num(match op.as_str() {
                "*" => a * b,
                "/" => {
                    if b == 0.0 {
                        f64::NAN
                    } else {
                        a / b
                    }
                }
                "%" => {
                    if b == 0.0 {
                        f64::NAN
                    } else {
                        a % b
                    }
                }
                _ => a.powf(b),
            });
        }
        Ok(left)
    }

    fn js_parse_unary(&mut self) -> Result<JsVal, JsFlow> {
        if self.js.match_tok(JsTokKind::Op, "!") {
            return Ok(JsVal::Bool(!self.js_parse_unary()?.is_truthy()));
        }
        if self.js.match_tok(JsTokKind::Op, "-") {
            return Ok(JsVal::Num(-self.js_parse_unary()?.to_f64()));
        }
        if self.js.match_tok(JsTokKind::Op, "+") {
            return Ok(JsVal::Num(self.js_parse_unary()?.to_f64()));
        }
        if self.js.match_tok(JsTokKind::Ident, "typeof") {
            let v = self.js_parse_unary()?;
            let ty = match v {
                JsVal::Null => "undefined",
                JsVal::Bool(_) => "boolean",
                JsVal::Num(_) => "number",
                JsVal::Str(_) => "string",
                JsVal::UserFn(_) | JsVal::BuiltinFn(_) | JsVal::BoundMethod { .. } => "function",
                _ => "object",
            };
            return Ok(JsVal::Str(ty.to_owned()));
        }
        if self.js.match_tok(JsTokKind::Op, "++") && self.js.peek().kind == JsTokKind::Ident {
            let name = self.js.next_tok().text;
            let v = self.js.lookup_var(&name).to_f64() + 1.0;
            self.js.store_var(&name, JsVal::Num(v));
            return Ok(JsVal::Num(v));
        }
        if self.js.match_tok(JsTokKind::Op, "--") && self.js.peek().kind == JsTokKind::Ident {
            let name = self.js.next_tok().text;
            let v = self.js.lookup_var(&name).to_f64() - 1.0;
            self.js.store_var(&name, JsVal::Num(v));
            return Ok(JsVal::Num(v));
        }
        self.js_parse_postfix()
    }

    fn js_parse_postfix(&mut self) -> Result<JsVal, JsFlow> {
        if self.js.peek().kind == JsTokKind::Ident
            && self.js.peek_at(1).kind == JsTokKind::Op
            && matches!(self.js.peek_at(1).text.as_str(), "++" | "--")
        {
            let name = self.js.next_tok().text;
            let op = self.js.next_tok().text;
            let old = self.js.lookup_var(&name).to_f64();
            let next = if op == "++" { old + 1.0 } else { old - 1.0 };
            self.js.store_var(&name, JsVal::Num(next));
            return Ok(JsVal::Num(old));
        }
        let mut cur = self.js_parse_primary()?;
        loop {
            if self.js.match_tok(JsTokKind::Punct, ".") {
                let prop = self.js.next_tok().text;
                cur = self.js_get_property(cur, &prop);
            } else if self.js.match_tok(JsTokKind::Punct, "[") {
                let key = self.js_parse_expr()?;
                self.js.expect(JsTokKind::Punct, "]")?;
                cur = self.js_get_index(cur, key);
            } else if self.js.match_tok(JsTokKind::Punct, "(") {
                let mut args = Vec::new();
                while !self.js.is_eof() && !self.js.match_tok(JsTokKind::Punct, ")") {
                    args.push(self.js_parse_expr()?);
                    self.js.match_tok(JsTokKind::Punct, ",");
                }
                cur = self.js_invoke(cur, args)?;
            } else {
                break;
            }
        }
        Ok(cur)
    }

    fn js_parse_primary(&mut self) -> Result<JsVal, JsFlow> {
        self.js.tick()?;
        let t = self.js.peek();
        match t.kind {
            JsTokKind::Number => {
                self.js.next_tok();
                Ok(JsVal::Num(t.text.parse::<f64>().unwrap_or(f64::NAN)))
            }
            JsTokKind::Str => {
                self.js.next_tok();
                Ok(JsVal::Str(t.text))
            }
            JsTokKind::Template => {
                self.js.next_tok();
                let s = self.js_eval_template(&t.text)?;
                Ok(JsVal::Str(s))
            }
            JsTokKind::Punct if t.text == "(" => {
                self.js.next_tok();
                let v = self.js_parse_expr()?;
                self.js.expect(JsTokKind::Punct, ")")?;
                Ok(v)
            }
            JsTokKind::Punct if t.text == "[" => {
                self.js.next_tok();
                let mut arr = Vec::new();
                while !self.js.is_eof() && !self.js.match_tok(JsTokKind::Punct, "]") {
                    arr.push(self.js_parse_expr()?);
                    self.js.match_tok(JsTokKind::Punct, ",");
                }
                Ok(JsVal::Array(arr))
            }
            JsTokKind::Punct if t.text == "{" => {
                self.js.next_tok();
                let mut pairs = Vec::new();
                while !self.js.is_eof() && !self.js.match_tok(JsTokKind::Punct, "}") {
                    let k = self.js.next_tok();
                    self.js.expect(JsTokKind::Punct, ":")?;
                    let v = self.js_parse_expr()?;
                    pairs.push((k.text, v));
                    self.js.match_tok(JsTokKind::Punct, ",");
                }
                Ok(JsVal::Object(pairs))
            }
            JsTokKind::Ident => {
                self.js.next_tok();
                Ok(match t.text.as_str() {
                    "true" => JsVal::Bool(true),
                    "false" => JsVal::Bool(false),
                    "null" | "undefined" => JsVal::Null,
                    "NaN" => JsVal::Num(f64::NAN),
                    "Infinity" => JsVal::Num(f64::INFINITY),
                    "console" => JsVal::BuiltinObj("console"),
                    "document" => JsVal::BuiltinObj("document"),
                    "Math" => JsVal::BuiltinObj("Math"),
                    "JSON" => JsVal::BuiltinObj("JSON"),
                    "Date" => JsVal::BuiltinObj("Date"),
                    "alert" => JsVal::BuiltinFn("alert"),
                    "parseInt" => JsVal::BuiltinFn("parseInt"),
                    "parseFloat" | "Number" => JsVal::BuiltinFn("Number"),
                    "String" => JsVal::BuiltinFn("String"),
                    "Boolean" => JsVal::BuiltinFn("Boolean"),
                    other => self.js.lookup_var(other),
                })
            }
            _ => {
                self.js.next_tok();
                Ok(JsVal::Null)
            }
        }
    }

    fn js_eval_template(&mut self, raw: &str) -> Result<String, JsFlow> {
        let chars: Vec<char> = raw.chars().collect();
        let n = chars.len();
        let mut i = 0;
        let mut sb = String::new();
        while i < n {
            if chars[i] == '$' && i + 1 < n && chars[i + 1] == '{' {
                if let Some(rel) = chars[i + 2..].iter().position(|&c| c == '}') {
                    let end = i + 2 + rel;
                    let expr: String = chars[i + 2..end].iter().collect();
                    let prev_t = std::mem::replace(&mut self.js.tokens, js_tokenize(&expr));
                    let prev_p = std::mem::replace(&mut self.js.pos, 0);
                    let val = self.js_parse_expr();
                    self.js.tokens = prev_t;
                    self.js.pos = prev_p;
                    sb.push_str(&val?.to_js_string());
                    i = end + 1;
                    continue;
                }
            }
            sb.push(chars[i]);
            i += 1;
        }
        Ok(sb)
    }

    fn js_get_property(&self, obj: JsVal, prop: &str) -> JsVal {
        match obj {
            JsVal::BuiltinObj("Math") if prop == "PI" => JsVal::Num(std::f64::consts::PI),
            JsVal::BuiltinObj("Math") if prop == "E" => JsVal::Num(std::f64::consts::E),
            JsVal::BuiltinObj(b) => JsVal::BoundMethod {
                receiver: Box::new(JsVal::BuiltinObj(b)),
                method: prop.to_owned(),
            },
            JsVal::DomElem(idx) => {
                let Some(el) = self.elements.get(idx) else {
                    return JsVal::Null;
                };
                match prop {
                    "textContent" | "innerText" | "innerHTML" => JsVal::Str(el.text.clone()),
                    "value" => JsVal::Str(el.value.clone()),
                    "style" => JsVal::StyleProxy(idx),
                    _ => JsVal::Null,
                }
            }
            JsVal::StyleProxy(idx) => self
                .elements
                .get(idx)
                .and_then(|el| el.get_style(prop))
                .map(|s| JsVal::Str(s.to_owned()))
                .unwrap_or_else(|| JsVal::Str(String::new())),
            JsVal::Str(s) => {
                if prop == "length" {
                    JsVal::Num(s.chars().count() as f64)
                } else {
                    JsVal::BoundMethod {
                        receiver: Box::new(JsVal::Str(s)),
                        method: prop.to_owned(),
                    }
                }
            }
            JsVal::Array(list) => {
                if prop == "length" {
                    JsVal::Num(list.len() as f64)
                } else {
                    JsVal::BoundMethod {
                        receiver: Box::new(JsVal::Array(list)),
                        method: prop.to_owned(),
                    }
                }
            }
            JsVal::Object(pairs) => pairs
                .into_iter()
                .find(|(k, _)| k == prop)
                .map(|(_, v)| v)
                .unwrap_or(JsVal::Null),
            _ => JsVal::Null,
        }
    }

    fn js_get_index(&self, obj: JsVal, key: JsVal) -> JsVal {
        match obj {
            JsVal::Array(list) => {
                let idx = key.to_f64() as isize;
                if idx >= 0 {
                    list.get(idx as usize).cloned().unwrap_or(JsVal::Null)
                } else {
                    JsVal::Null
                }
            }
            JsVal::Object(pairs) => {
                let k = key.to_js_string();
                pairs
                    .into_iter()
                    .find(|(ek, _)| ek == &k)
                    .map(|(_, v)| v)
                    .unwrap_or(JsVal::Null)
            }
            JsVal::Str(s) => {
                let idx = key.to_f64() as isize;
                if idx >= 0 {
                    s.chars()
                        .nth(idx as usize)
                        .map(|c| JsVal::Str(c.to_string()))
                        .unwrap_or(JsVal::Null)
                } else {
                    JsVal::Null
                }
            }
            _ => JsVal::Null,
        }
    }

    fn js_invoke(&mut self, callee: JsVal, args: Vec<JsVal>) -> Result<JsVal, JsFlow> {
        match callee {
            JsVal::UserFn(uf) => {
                self.js.call_depth += 1;
                if self.js.call_depth > MAX_CALL_DEPTH {
                    self.js.call_depth -= 1;
                    return Err(JsFlow::Limit("JS max recursion depth exceeded.".to_owned()));
                }
                let mut local = HashMap::new();
                for (i, p) in uf.params.into_iter().enumerate() {
                    local.insert(p, args.get(i).cloned().unwrap_or(JsVal::Null));
                }
                let prev_loc = std::mem::replace(&mut self.js.locals, Some(local));
                let prev_t = std::mem::replace(&mut self.js.tokens, uf.body);
                let prev_p = std::mem::replace(&mut self.js.pos, 0);

                let mut ret = Ok(JsVal::Null);
                while !self.js.is_eof() {
                    match self.js_exec_stmt() {
                        Ok(()) => {}
                        Err(JsFlow::Return(v)) => {
                            ret = Ok(v);
                            break;
                        }
                        Err(other) => {
                            ret = Err(other);
                            break;
                        }
                    }
                }
                self.js.locals = prev_loc;
                self.js.tokens = prev_t;
                self.js.pos = prev_p;
                self.js.call_depth -= 1;
                ret
            }
            JsVal::BuiltinFn(name) => Ok(match name {
                "alert" => {
                    let msg = args.first().map(JsVal::to_js_string).unwrap_or_default();
                    self.js.console_logs.push(ConsoleEntry {
                        level: "alert".to_owned(),
                        text: msg.clone(),
                    });
                    self.last_alert = msg;
                    JsVal::Null
                }
                "parseInt" => JsVal::Num(
                    args.first()
                        .map(|v| (v.to_f64() as i64) as f64)
                        .unwrap_or(f64::NAN),
                ),
                "Number" => JsVal::Num(args.first().map(JsVal::to_f64).unwrap_or(0.0)),
                "String" => JsVal::Str(args.first().map(JsVal::to_js_string).unwrap_or_default()),
                "Boolean" => JsVal::Bool(args.first().is_some_and(JsVal::is_truthy)),
                _ => JsVal::Null,
            }),
            JsVal::BoundMethod { receiver, method } => {
                self.js_call_method(*receiver, &method, args)
            }
            _ => Ok(JsVal::Null),
        }
    }

    fn js_call_method(
        &mut self,
        receiver: JsVal,
        method: &str,
        args: Vec<JsVal>,
    ) -> Result<JsVal, JsFlow> {
        let arg_f64 = |i: usize| args.get(i).map(JsVal::to_f64).unwrap_or(f64::NAN);
        let arg_str = |i: usize| args.get(i).map(JsVal::to_js_string).unwrap_or_default();

        match receiver {
            JsVal::BuiltinObj("console") => {
                let text = args
                    .iter()
                    .map(JsVal::to_js_string)
                    .collect::<Vec<_>>()
                    .join(" ");
                let level = match method {
                    "error" => "error",
                    "warn" => "warn",
                    _ => "log",
                };
                self.js.console_logs.push(ConsoleEntry {
                    level: level.to_owned(),
                    text,
                });
                Ok(JsVal::Null)
            }
            JsVal::BuiltinObj("document") => match method {
                "getElementById" | "querySelector" => {
                    let raw = arg_str(0);
                    let id = raw.strip_prefix('#').unwrap_or(&raw);
                    Ok(self
                        .elements_by_id
                        .get(id)
                        .copied()
                        .map(JsVal::DomElem)
                        .unwrap_or(JsVal::Null))
                }
                "write" | "writeln" => {
                    let html = arg_str(0);
                    if !html.is_empty() {
                        self.has_html_view = true;
                        self.parse_html_fragment(&html);
                    }
                    Ok(JsVal::Null)
                }
                _ => Ok(JsVal::Null),
            },
            JsVal::BuiltinObj("Math") => Ok(JsVal::Num(match method {
                "floor" => arg_f64(0).floor(),
                "ceil" => arg_f64(0).ceil(),
                "round" => arg_f64(0).round(),
                "abs" => arg_f64(0).abs(),
                "sqrt" => arg_f64(0).sqrt(),
                "pow" => arg_f64(0).powf(arg_f64(1)),
                "random" => self.js.next_rand_f64(),
                "min" => args.iter().map(JsVal::to_f64).fold(f64::INFINITY, f64::min),
                "max" => args
                    .iter()
                    .map(JsVal::to_f64)
                    .fold(f64::NEG_INFINITY, f64::max),
                "sin" => arg_f64(0).sin(),
                "cos" => arg_f64(0).cos(),
                _ => f64::NAN,
            })),
            JsVal::BuiltinObj("JSON") if method == "stringify" => Ok(JsVal::Str(
                args.first()
                    .map(JsVal::to_json)
                    .unwrap_or_else(|| "null".to_owned()),
            )),
            JsVal::BuiltinObj("Date") if method == "now" => {
                let ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis() as f64)
                    .unwrap_or(0.0);
                Ok(JsVal::Num(ms))
            }
            JsVal::Str(s) => Ok(match method {
                "toUpperCase" => JsVal::Str(s.to_uppercase()),
                "toLowerCase" => JsVal::Str(s.to_lowercase()),
                "trim" => JsVal::Str(s.trim().to_owned()),
                "includes" => JsVal::Bool(!args.is_empty() && s.contains(&arg_str(0))),
                "replace" => {
                    if args.len() < 2 {
                        JsVal::Str(s)
                    } else {
                        JsVal::Str(s.replace(&arg_str(0), &arg_str(1)))
                    }
                }
                "split" => {
                    let sep = arg_str(0);
                    let parts = if sep.is_empty() {
                        s.chars().map(|c| JsVal::Str(c.to_string())).collect()
                    } else {
                        s.split(&sep).map(|p| JsVal::Str(p.to_owned())).collect()
                    };
                    JsVal::Array(parts)
                }
                "slice" | "substring" => {
                    let chs: Vec<char> = s.chars().collect();
                    let len = chs.len() as isize;
                    let mut st = if args.is_empty() {
                        0
                    } else {
                        arg_f64(0) as isize
                    };
                    let mut en = if args.len() >= 2 {
                        arg_f64(1) as isize
                    } else {
                        len
                    };
                    if st < 0 {
                        st = (len + st).max(0);
                    }
                    if en < 0 {
                        en = (len + en).max(0);
                    }
                    let st = st.clamp(0, len) as usize;
                    let en = en.clamp(st as isize, len) as usize;
                    JsVal::Str(chs[st..en].iter().collect())
                }
                _ => JsVal::Null,
            }),
            JsVal::Array(mut list) => Ok(match method {
                "join" => {
                    let sep = if args.is_empty() {
                        ",".to_owned()
                    } else {
                        arg_str(0)
                    };
                    JsVal::Str(
                        list.iter()
                            .map(JsVal::to_js_string)
                            .collect::<Vec<_>>()
                            .join(&sep),
                    )
                }
                "includes" => JsVal::Bool(
                    args.first()
                        .is_some_and(|needle| list.iter().any(|x| x.js_eq(needle))),
                ),
                "reverse" => {
                    list.reverse();
                    JsVal::Array(list)
                }
                "push" => {
                    list.extend(args);
                    JsVal::Num(list.len() as f64)
                }
                "pop" => list.pop().unwrap_or(JsVal::Null),
                _ => JsVal::Null,
            }),
            _ => Ok(JsVal::Null),
        }
    }
}

// =============================================================================
// HTML / CSS PARSING HELPERS
// =============================================================================

fn looks_like_html(s: &str) -> bool {
    const TAGS: &[&str] = &[
        "html",
        "body",
        "head",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "p",
        "div",
        "span",
        "b",
        "strong",
        "i",
        "em",
        "u",
        "br",
        "hr",
        "ul",
        "ol",
        "li",
        "button",
        "a",
        "table",
        "tr",
        "td",
        "th",
        "pre",
        "code",
        "style",
        "script",
        "center",
        "blockquote",
        "section",
        "header",
        "footer",
    ];
    let lower = s.to_ascii_lowercase();
    let mut rest = lower.as_str();
    while let Some(lt) = rest.find('<') {
        rest = &rest[lt + 1..];
        let trimmed = rest.trim_start();
        let name_end = trimmed
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(trimmed.len());
        let name = &trimmed[..name_end];
        if !name.is_empty() && TAGS.contains(&name) {
            return true;
        }
    }
    false
}

fn extract_tag_blocks(html: &str, tag_name: &str) -> (String, Vec<String>) {
    let mut out = String::with_capacity(html.len());
    let mut blocks = Vec::new();
    let open_pat = format!("<{tag_name}");
    let close_pat = format!("</{tag_name}>");
    let lower = html.to_ascii_lowercase();
    let mut pos = 0usize;

    while pos < html.len() {
        let Some(rel) = lower[pos..].find(&open_pat) else {
            out.push_str(&html[pos..]);
            break;
        };
        let start = pos + rel;
        let after_name = start + open_pat.len();
        let valid_boundary = html
            .as_bytes()
            .get(after_name)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/');
        if !valid_boundary {
            out.push_str(&html[pos..after_name]);
            pos = after_name;
            continue;
        }
        out.push_str(&html[pos..start]);
        let Some(gt_rel) = html[after_name..].find('>') else {
            break;
        };
        let content_start = after_name + gt_rel + 1;
        let Some(close_rel) = lower[content_start..].find(&close_pat) else {
            blocks.push(html[content_start..].to_owned());
            break;
        };
        let content_end = content_start + close_rel;
        blocks.push(html[content_start..content_end].to_owned());
        pos = content_end + close_pat.len();
    }
    (out, blocks)
}

fn strip_html_comments(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut pos = 0;
    while pos < html.len() {
        let Some(rel) = html[pos..].find("<!--") else {
            out.push_str(&html[pos..]);
            break;
        };
        out.push_str(&html[pos..pos + rel]);
        let after = pos + rel + 4;
        if let Some(end_rel) = html[after..].find("-->") {
            pos = after + end_rel + 3;
        } else {
            break;
        }
    }
    out
}

fn strip_css_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut pos = 0;
    while pos < css.len() {
        let Some(rel) = css[pos..].find("/*") else {
            out.push_str(&css[pos..]);
            break;
        };
        out.push_str(&css[pos..pos + rel]);
        let after = pos + rel + 2;
        if let Some(end_rel) = css[after..].find("*/") {
            pos = after + end_rel + 2;
        } else {
            break;
        }
    }
    out
}

fn find_tag_end(s: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (idx, ch) in s.char_indices() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == '>' => return Some(idx),
            _ => {}
        }
    }
    None
}

fn is_block_or_interactive_tag(tag: &str) -> bool {
    matches!(
        tag,
        "h1" | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "p"
            | "div"
            | "span"
            | "section"
            | "header"
            | "footer"
            | "blockquote"
            | "li"
            | "pre"
            | "code"
            | "button"
            | "a"
            | "tr"
            | "td"
            | "th"
    )
}

fn append_text_segment(buf: &mut String, seg: &str, preserve_whitespace: bool) {
    if seg.is_empty() {
        return;
    }
    let decoded = decode_html_entities(seg);
    if preserve_whitespace {
        buf.push_str(&decoded);
    } else {
        let mut prev_space = buf.ends_with(' ');
        for ch in decoded.chars() {
            if ch.is_whitespace() {
                if !buf.is_empty() && !prev_space {
                    buf.push(' ');
                    prev_space = true;
                }
            } else {
                buf.push(ch);
                prev_space = false;
            }
        }
    }
}

fn parse_attributes(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let chars: Vec<char> = raw.chars().collect();
    let n = chars.len();
    let mut i = 0;

    while i < n {
        while i < n && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= n {
            break;
        }
        let name_start = i;
        while i < n && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '-') {
            i += 1;
        }
        if i == name_start {
            i += 1;
            continue;
        }
        let key: String = chars[name_start..i]
            .iter()
            .collect::<String>()
            .to_ascii_lowercase();
        while i < n && chars[i].is_whitespace() {
            i += 1;
        }
        let mut val = String::new();
        if i < n && chars[i] == '=' {
            i += 1;
            while i < n && chars[i].is_whitespace() {
                i += 1;
            }
            if i < n && (chars[i] == '"' || chars[i] == '\'') {
                let q = chars[i];
                i += 1;
                let vs = i;
                while i < n && chars[i] != q {
                    i += 1;
                }
                val = chars[vs..i].iter().collect();
                if i < n {
                    i += 1;
                }
            } else {
                let vs = i;
                while i < n && !chars[i].is_whitespace() && chars[i] != '>' {
                    i += 1;
                }
                val = chars[vs..i].iter().collect();
            }
        }
        map.insert(key, decode_html_entities(&val));
    }
    map
}

fn parse_inline_style(style: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for decl in style.split(';') {
        if let Some((k, v)) = decl.split_once(':') {
            let nk = normalize_css_prop(k);
            let nv = v.trim().to_owned();
            if !nk.is_empty() && !nv.is_empty() {
                out.push((nk, nv));
            }
        }
    }
    out
}

fn normalize_css_prop(prop: &str) -> String {
    let mut sb = String::new();
    for ch in prop.trim().chars() {
        if ch.is_ascii_uppercase() {
            sb.push('-');
            sb.push(ch.to_ascii_lowercase());
        } else {
            sb.push(ch);
        }
    }
    sb
}

fn strip_simple_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut pos = 0;
    while pos < html.len() {
        let Some(lt_rel) = html[pos..].find('<') else {
            out.push_str(&html[pos..]);
            break;
        };
        out.push_str(&html[pos..pos + lt_rel]);
        let start = pos + lt_rel;
        if let Some(gt_rel) = html[start..].find('>') {
            let tag = html[start + 1..start + gt_rel].trim().to_ascii_lowercase();
            if tag == "br" || tag == "br/" || tag == "br /" {
                out.push('\n');
            }
            pos = start + gt_rel + 1;
        } else {
            out.push_str(&html[start..]);
            break;
        }
    }
    decode_html_entities(&out)
}

fn decode_html_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
}

/// Parses CSS hex (`#rgb`, `#rrggbb`) or named colors into `0xAARRGGBB`.
pub fn parse_color(raw: &str) -> Option<u32> {
    let c = raw.trim().to_ascii_lowercase();
    if let Some(hex) = c.strip_prefix('#') {
        if hex.len() == 3 {
            let r = u32::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u32::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u32::from_str_radix(&hex[2..3], 16).ok()? * 17;
            return Some(0xFF000000 | (r << 16) | (g << 8) | b);
        }
        if hex.len() == 6 {
            let rgb = u32::from_str_radix(hex, 16).ok()?;
            return Some(0xFF000000 | rgb);
        }
    }
    Some(match c.as_str() {
        "white" => 0xFFFFFFFF,
        "black" => 0xFF000000,
        "red" | "crimson" => 0xFFFF5555,
        "green" | "lime" => 0xFF55FF55,
        "darkgreen" => 0xFF228B22,
        "blue" => 0xFF5599FF,
        "cyan" | "aqua" => 0xFF55FFFF,
        "yellow" => 0xFFFFFF55,
        "gold" | "orange" => 0xFFFFAA00,
        "purple" | "magenta" | "violet" => 0xFFCC66FF,
        "pink" => 0xFFFF88CC,
        "gray" | "grey" => 0xFFAAAAAA,
        "darkgray" | "darkgrey" => 0xFF444444,
        "lightgray" | "lightgrey" => 0xFFDDDDDD,
        _ => return None,
    })
}
