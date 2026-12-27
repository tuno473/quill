/// Canonical formatter for Quill source: deterministic indentation based on braces,
/// normalized spacing and a single trailing newline. It is token-agnostic and never
/// changes the meaning of the program.
pub fn format_source(src: &str) -> String {
    let mut out = String::new();
    let mut indent: i32 = 0;
    let mut in_block_comment = 0i32;
    for raw_line in src.lines() {
        let line = raw_line.trim_end();
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !out.ends_with("\n\n") && !out.is_empty() {
                out.push('\n');
            }
            continue;
        }
        // Track block comments and strings crudely to avoid mis-indenting on braces inside them
        let mut line_indent = indent;
        if trimmed.starts_with('}') {
            if in_block_comment == 0 {
                line_indent = (indent - 1).max(0);
            }
        }
        for _ in 0..line_indent {
            out.push_str("    ");
        }
        let cleaned = normalize_line(trimmed);
        out.push_str(&cleaned);
        out.push('\n');

        // update indent from this line (ignoring comments and string literals)
        if in_block_comment > 0 {
            in_block_comment = scan_block_comments(trimmed, in_block_comment);
            continue;
        }
        let (opens, closes, new_in_comment) = count_braces(trimmed);
        in_block_comment = new_in_comment;
        indent += opens - closes;
        if indent < 0 {
            indent = 0;
        }
    }
    while out.ends_with("\n\n") {
        out.pop();
    }
    if !out.ends_with('\n') && !out.is_empty() {
        out.push('\n');
    }
    out
}

fn normalize_line(line: &str) -> String {
    // collapse runs of spaces/tabs outside string literals and comments
    let mut out = String::new();
    let mut in_str = false;
    let mut escape = false;
    let mut prev_space = false;
    let bytes: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if in_str {
            out.push(c);
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == '/' && i + 1 < bytes.len() && bytes[i + 1] == '/' {
            out.push_str(&bytes[i..].iter().collect::<String>());
            break;
        }
        if c == '"' {
            in_str = true;
            // Preserve separation before a string literal (e.g. \`let s = "x"\` must
            // not become \`let s ="x"\`).
            if prev_space && !out.is_empty() {
                out.push(' ');
            }
            out.push(c);
            prev_space = false;
            i += 1;
            continue;
        }
        if c == ' ' || c == '\t' {
            prev_space = true;
            i += 1;
            continue;
        }
        if prev_space && !out.is_empty() {
            out.push(' ');
        }
        prev_space = false;
        out.push(c);
        i += 1;
    }
    out
}

fn scan_block_comments(line: &str, mut depth: i32) -> i32 {
    let b: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == '/' && b[i + 1] == '*' {
            depth += 1;
            i += 2;
        } else if b[i] == '*' && b[i + 1] == '/' && depth > 0 {
            depth -= 1;
            i += 2;
        } else {
            i += 1;
        }
    }
    depth
}

fn count_braces(line: &str) -> (i32, i32, i32) {
    let b: Vec<char> = line.chars().collect();
    let mut opens = 0;
    let mut closes = 0;
    let mut comment_depth = 0;
    let mut in_str = false;
    let mut escape = false;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if comment_depth > 0 {
            if c == '/' && i + 1 < b.len() && b[i + 1] == '*' {
                comment_depth += 1;
                i += 2;
                continue;
            }
            if c == '*' && i + 1 < b.len() && b[i + 1] == '/' {
                comment_depth -= 1;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if in_str {
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == '/' && i + 1 < b.len() && b[i + 1] == '/' {
            break;
        }
        if c == '/' && i + 1 < b.len() && b[i + 1] == '*' {
            comment_depth += 1;
            i += 2;
            continue;
        }
        if c == '"' {
            in_str = true;
        } else if c == '{' {
            opens += 1;
        } else if c == '}' {
            closes += 1;
        }
        i += 1;
    }
    (opens, closes, comment_depth)
}
