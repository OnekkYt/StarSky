//! Lightweight syntax highlighter & language detector for Mag Book v2 Code Books.
//!
//! Ported from `CodeSyntaxHighlighter.java` in `OnekkYt/mag-book` v2.1.1.

pub const LANGUAGES: &[&str] = &[
    "php", "html", "js", "java", "python", "css", "sql", "json", "cpp", "text",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeToken {
    pub text: String,
    /// `0xAARRGGBB` color for dark IDE theme.
    pub dark_color: u32,
    /// `0xAARRGGBB` color for light parchment vanilla books.
    pub light_color: u32,
}

const PHP_KEYWORDS: &[&str] = &[
    "php",
    "echo",
    "print",
    "function",
    "return",
    "if",
    "else",
    "elseif",
    "endif",
    "for",
    "foreach",
    "as",
    "while",
    "do",
    "switch",
    "case",
    "default",
    "break",
    "continue",
    "class",
    "interface",
    "trait",
    "extends",
    "implements",
    "new",
    "public",
    "private",
    "protected",
    "static",
    "final",
    "abstract",
    "const",
    "var",
    "global",
    "try",
    "catch",
    "finally",
    "throw",
    "namespace",
    "use",
    "require",
    "require_once",
    "include",
    "include_once",
    "true",
    "false",
    "null",
    "array",
    "match",
    "fn",
    "isset",
    "empty",
    "unset",
    "die",
    "exit",
];

const GENERAL_KEYWORDS: &[&str] = &[
    "public",
    "private",
    "protected",
    "class",
    "interface",
    "record",
    "enum",
    "struct",
    "extends",
    "implements",
    "import",
    "package",
    "from",
    "export",
    "default",
    "async",
    "await",
    "function",
    "def",
    "lambda",
    "fn",
    "func",
    "void",
    "int",
    "long",
    "double",
    "float",
    "boolean",
    "bool",
    "char",
    "byte",
    "string",
    "var",
    "let",
    "const",
    "final",
    "static",
    "return",
    "if",
    "else",
    "elif",
    "for",
    "while",
    "do",
    "switch",
    "case",
    "break",
    "continue",
    "try",
    "catch",
    "except",
    "finally",
    "throw",
    "raise",
    "new",
    "this",
    "self",
    "super",
    "true",
    "false",
    "null",
    "none",
    "undefined",
    "select",
    "where",
    "insert",
    "into",
    "update",
    "delete",
    "create",
    "table",
    "join",
    "order",
    "group",
    "by",
    "values",
    "and",
    "or",
    "not",
];

pub fn normalize_language(lang: &str) -> String {
    let l = lang.trim().to_ascii_lowercase();
    match l.as_str() {
        "javascript" | "ts" | "typescript" | "jsx" | "tsx" | "mjs" => "js".to_owned(),
        "htm" | "xml" => "html".to_owned(),
        "py" => "python".to_owned(),
        "c" | "h" | "hpp" | "cc" | "cxx" => "cpp".to_owned(),
        "phtml" => "php".to_owned(),
        "scss" => "css".to_owned(),
        "" => "php".to_owned(),
        other => other.to_owned(),
    }
}

pub fn detect_language_from_filename(file_name: &str) -> &'static str {
    let lower = file_name.to_ascii_lowercase();
    if lower.ends_with(".php") || lower.ends_with(".phtml") {
        "php"
    } else if lower.ends_with(".java") {
        "java"
    } else if lower.ends_with(".py") {
        "python"
    } else if lower.ends_with(".js")
        || lower.ends_with(".mjs")
        || lower.ends_with(".ts")
        || lower.ends_with(".jsx")
        || lower.ends_with(".tsx")
    {
        "js"
    } else if lower.ends_with(".html") || lower.ends_with(".htm") || lower.ends_with(".xml") {
        "html"
    } else if lower.ends_with(".css") || lower.ends_with(".scss") {
        "css"
    } else if lower.ends_with(".sql") {
        "sql"
    } else if lower.ends_with(".json") {
        "json"
    } else if lower.ends_with(".c")
        || lower.ends_with(".cpp")
        || lower.ends_with(".h")
        || lower.ends_with(".hpp")
    {
        "cpp"
    } else {
        "text"
    }
}

pub fn is_supported_code_file(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    lower.ends_with(".php")
        || lower.ends_with(".phtml")
        || lower.ends_with(".java")
        || lower.ends_with(".py")
        || lower.ends_with(".js")
        || lower.ends_with(".mjs")
        || lower.ends_with(".ts")
        || lower.ends_with(".html")
        || lower.ends_with(".htm")
        || lower.ends_with(".css")
        || lower.ends_with(".sql")
        || lower.ends_with(".json")
        || lower.ends_with(".c")
        || lower.ends_with(".cpp")
        || lower.ends_with(".h")
        || lower.ends_with(".txt")
        || lower.ends_with(".md")
        || lower.ends_with(".yml")
        || lower.ends_with(".yaml")
}

/// Converts `0xAARRGGBB` into `[r, g, b, a]` RGBA floats for Horizon's HUD renderer.
pub fn argb_to_rgba_f32(argb: u32) -> [f32; 4] {
    let a = ((argb >> 24) & 0xff) as f32 / 255.0;
    let r = ((argb >> 16) & 0xff) as f32 / 255.0;
    let g = ((argb >> 8) & 0xff) as f32 / 255.0;
    let b = (argb & 0xff) as f32 / 255.0;
    [r, g, b, a]
}

pub fn tokenize_line(line: &str, language: &str) -> Vec<CodeToken> {
    let mut tokens = Vec::new();
    if line.is_empty() {
        return tokens;
    }
    let lang = normalize_language(language);
    if lang == "text" {
        tokens.push(CodeToken {
            text: line.to_owned(),
            dark_color: 0xFFE2E8F0,
            light_color: 0xFF1A1A1A,
        });
        return tokens;
    }

    let is_php = lang == "php";
    let is_py = lang == "python";
    let is_sql = lang == "sql";
    let is_html = lang == "html";

    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let n = chars.len();
    let mut i = 0;

    let slice = |start_idx: usize, end_idx: usize| -> String {
        let start_b = chars[start_idx].0;
        let end_b = if end_idx < n {
            chars[end_idx].0
        } else {
            line.len()
        };
        line[start_b..end_b].to_owned()
    };

    while i < n {
        let (byte_pos, c) = chars[i];
        let rest = &line[byte_pos..];

        // PHP tags <?php, <?=, ?>
        if is_php && rest.starts_with("<?php") {
            tokens.push(CodeToken {
                text: "<?php".to_owned(),
                dark_color: 0xFFFF6B8B,
                light_color: 0xFFB01030,
            });
            i += 5;
            continue;
        }
        if is_php && (rest.starts_with("<?=") || rest.starts_with("?>")) {
            let tag = if rest.starts_with("<?=") { "<?=" } else { "?>" };
            tokens.push(CodeToken {
                text: tag.to_owned(),
                dark_color: 0xFFFF6B8B,
                light_color: 0xFFB01030,
            });
            i += tag.len();
            continue;
        }

        // Line comments: //, # (py/php), -- (sql)
        if (c == '/' && i + 1 < n && chars[i + 1].1 == '/')
            || (c == '#' && (is_py || is_php))
            || (c == '-' && i + 1 < n && chars[i + 1].1 == '-' && is_sql)
        {
            tokens.push(CodeToken {
                text: slice(i, n),
                dark_color: 0xFF7A889E,
                light_color: 0xFF6B7280,
            });
            break;
        }

        // Block comment /* ... */ on same line
        if c == '/' && i + 1 < n && chars[i + 1].1 == '*' {
            let start = i;
            i += 2;
            while i < n {
                if chars[i].1 == '*' && i + 1 < n && chars[i + 1].1 == '/' {
                    i += 2;
                    break;
                }
                i += 1;
            }
            tokens.push(CodeToken {
                text: slice(start, i),
                dark_color: 0xFF7A889E,
                light_color: 0xFF6B7280,
            });
            continue;
        }

        // Strings ("..." or '...')
        if c == '"' || c == '\'' {
            let quote = c;
            let start = i;
            i += 1;
            while i < n {
                let sc = chars[i].1;
                if sc == '\\' && i + 1 < n {
                    i += 2;
                    continue;
                }
                i += 1;
                if sc == quote {
                    break;
                }
            }
            tokens.push(CodeToken {
                text: slice(start, i),
                dark_color: 0xFF98E08C,
                light_color: 0xFF1A7F37,
            });
            continue;
        }

        // PHP $variables
        if is_php
            && c == '$'
            && i + 1 < n
            && (chars[i + 1].1.is_alphabetic() || chars[i + 1].1 == '_')
        {
            let start = i;
            i += 1;
            while i < n && (chars[i].1.is_alphanumeric() || chars[i].1 == '_') {
                i += 1;
            }
            tokens.push(CodeToken {
                text: slice(start, i),
                dark_color: 0xFF7DD3FC,
                light_color: 0xFF0369A1,
            });
            continue;
        }

        // Numbers
        if c.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < n
                && (chars[i].1.is_ascii_digit()
                    || chars[i].1 == '.'
                    || chars[i].1 == 'x'
                    || chars[i].1 == 'X')
            {
                i += 1;
            }
            tokens.push(CodeToken {
                text: slice(start, i),
                dark_color: 0xFFFBBF24,
                light_color: 0xFFB45309,
            });
            continue;
        }

        // Identifiers & keywords
        if c.is_alphabetic() || c == '_' {
            let start = i;
            i += 1;
            while i < n && (chars[i].1.is_alphanumeric() || chars[i].1 == '_') {
                i += 1;
            }
            let word = slice(start, i);
            let lw = word.to_ascii_lowercase();
            let kw = if is_php {
                PHP_KEYWORDS.contains(&lw.as_str())
            } else {
                GENERAL_KEYWORDS.contains(&lw.as_str())
            };
            let (dark_color, light_color) = if kw {
                (0xFFC084FC, 0xFF7E22CE)
            } else if i < n && chars[i].1 == '(' {
                (0xFF60A5FA, 0xFF1D4ED8)
            } else {
                (0xFFE2E8F0, 0xFF1F2937)
            };
            tokens.push(CodeToken {
                text: word,
                dark_color,
                light_color,
            });
            continue;
        }

        // HTML angle brackets
        if is_html && (c == '<' || c == '>') {
            tokens.push(CodeToken {
                text: c.to_string(),
                dark_color: 0xFFFF7B72,
                light_color: 0xFFB91C1C,
            });
            i += 1;
            continue;
        }

        // Punctuation / whitespace run
        let start = i;
        i += 1;
        while i < n {
            let nc = chars[i].1;
            if nc.is_alphanumeric()
                || nc == '_'
                || nc == '"'
                || nc == '\''
                || nc == '/'
                || nc == '#'
                || nc == '$'
                || nc == '<'
                || nc == '>'
            {
                break;
            }
            i += 1;
        }
        tokens.push(CodeToken {
            text: slice(start, i),
            dark_color: 0xFFCBD5E1,
            light_color: 0xFF374151,
        });
    }

    tokens
}

/// Built-in interactive PHP + HTML + JS demo book so players can try live execution immediately.
pub const SAMPLE_LIVE_PHP: &str = r#"<?php
$player = mc_player();
$pos = mc_pos();
$dim = mc_dimension();
$items = ["Diamond Sword", "Elytra", "Mag Book v2"];
?>
<style>
  body { background-color: #0f141e; color: #e6edf3; }
  .card { background-color: #161f2e; color: #a5d6ff; }
</style>
<center>
  <h1>Welcome, <?= htmlspecialchars($player) ?>!</h1>
  <p class="card">Position: <?= $pos ?> (<?= $dim ?>)</p>
</center>
<hr>
<h2>Interactive Counter (Live JS)</h2>
<p id="status" style="color: #7ee787">Clicks: 0</p>
<button onclick="bump()">Click Me (+1)</button>
<button onclick="resetCount()" style="background-color: #7c2d12">Reset</button>
<hr>
<h3>Inventory Showcase (PHP foreach)</h3>
<ul>
<?php foreach ($items as $idx => $item): ?>
  <li>#<?= $idx + 1 ?>: <?= $item ?></li>
<?php endforeach; ?>
</ul>
<script>
let count = 0;
function bump() {
  count++;
  const el = document.getElementById("status");
  el.textContent = "Clicks: " + count + " — Hello " + mc.player + "!";
  console.log("Clicked " + count + "x");
}
function resetCount() {
  count = 0;
  document.getElementById("status").textContent = "Clicks: 0 (reset)";
}
</script>
"#;
