//! Recognize a small, literal subset of shell syntax. Never expand variables,
//! evaluate expressions, or search arbitrary script text for reader names.
use std::collections::HashMap;

#[cfg(test)]
pub(super) fn read_path(command: &str) -> Option<&str> {
    let paths = read_paths(command);
    (paths.len() == 1).then(|| paths[0])
}

pub(super) fn read_paths(command: &str) -> Vec<&str> {
    parse(command).unwrap_or_default()
}

fn parse(command: &str) -> Option<Vec<&str>> {
    let command = command.trim();
    let (program, args) = if command.starts_with('$') {
        (String::new(), "")
    } else {
        executable(command)?
    };
    let inner = match program.as_str() {
        "bash" | "sh" | "pwsh" | "pwsh.exe" | "powershell" | "powershell.exe" => {
            let mut args = args;
            loop {
                let (flag, rest) = args.split_once(char::is_whitespace)?;
                args = rest.trim_start();
                match flag.to_ascii_lowercase().as_str() {
                    "-noprofile" | "-nologo" | "-noninteractive" => continue,
                    "-lc" | "-c" | "-command" => break unquote(args)?,
                    _ => return None,
                }
            }
        }
        _ => command,
    };
    let mut paths = Vec::new();
    let mut variables = HashMap::new();
    for statement in split(inner, false)? {
        let mut stages = split(statement, true)?.into_iter();
        let first = stages.next()?;
        if first.starts_with('$') {
            let (variable, value) = first.split_once('=')?;
            let program = variable.trim().to_ascii_lowercase();
            let value = value.trim();
            if !program[1..]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                || program.len() == 1
                || stages.next().is_some()
            {
                return None;
            }
            variables.insert(program, literal(value)?);
            continue;
        }
        let (program, args) = executable(first)?;
        match program.as_str() {
            "get-content" | "gc" | "cat" | "head" | "tail" | "sed" => {
                let operands = operands(&program, args)?;
                for path in operands {
                    let value = if path.starts_with('$') {
                        *variables.get(&path.to_ascii_lowercase())?
                    } else {
                        literal(path)?
                    };
                    paths.push(value);
                }
            }
            // These commands may accompany a read but never establish one.
            "get-item" | "get-childitem" | "get-location" | "test-path" | "get-filehash"
            | "select-string" | "rg" | "ls" | "pwd" => {}
            _ => return None,
        }
        for stage in stages {
            let (filter, args) = executable(stage)?;
            match filter.as_str() {
                "select-object" | "select" => {
                    let mut options = args.split_whitespace();
                    while let Some(option) = options.next() {
                        if !matches!(
                            option.to_ascii_lowercase().as_str(),
                            "-first" | "-last" | "-skip"
                        ) || options.next()?.parse::<u32>().is_err()
                        {
                            return None;
                        }
                    }
                }
                "head" | "tail" | "select-string" | "out-string" => {}
                _ => return None,
            }
        }
    }
    Some(paths)
}

fn executable(command: &str) -> Option<(String, &str)> {
    let (program, rest) = if let Some(quoted) = command.strip_prefix('"') {
        let (program, rest) = quoted.split_once('"')?;
        if !rest.starts_with(char::is_whitespace) {
            return None;
        }
        (program, rest)
    } else {
        command
            .split_once(char::is_whitespace)
            .unwrap_or((command, ""))
    };
    let basename = program.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
    if program.len() != basename.len()
        && !matches!(
            basename.as_str(),
            "pwsh.exe" | "powershell.exe" | "bash" | "sh"
        )
    {
        return None;
    }
    Some((basename, rest.trim_start()))
}

// Separators inside quoted strings are data. Reject constructs with nested
// evaluation, redirects, conditionals, here-docs, and comment ambiguity.
fn split(input: &str, pipes: bool) -> Option<Vec<&str>> {
    let mut result = Vec::new();
    let mut quote = None;
    let mut start = 0;
    let mut chars = input.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if let Some(open) = quote {
            if ch == open {
                quote = None;
            } else if ch == '`' || (ch == '\\' && input[index + 1..].starts_with(open)) {
                return None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '&' if !pipes && chars.peek().is_some_and(|(_, c)| *c == '&') => {
                let part = input[start..index].trim();
                if part.is_empty() {
                    return None;
                }
                result.push(part);
                chars.next();
                start = index + 2;
            }
            '`' | '#' | '&' | '<' | '>' | '(' | ')' | '{' | '}' => return None,
            '|' if pipes => {
                let part = input[start..index].trim();
                if part.is_empty() {
                    return None;
                }
                result.push(part);
                start = index + 1;
            }
            ';' | '\r' | '\n' if !pipes => {
                let part = input[start..index].trim();
                if !part.is_empty() {
                    result.push(part);
                }
                start = index + 1;
            }
            _ => {}
        }
    }
    let last = input[start..].trim();
    if quote.is_some() || (last.is_empty() && (pipes || input.trim_end().ends_with("&&"))) {
        return None;
    }
    if !last.is_empty() {
        result.push(last);
    }
    Some(result)
}

fn operands<'a>(program: &str, args: &'a str) -> Option<Vec<&'a str>> {
    let mut tokens = Vec::new();
    let mut start = 0;
    let mut quote = None;
    for (index, ch) in args.char_indices() {
        if let Some(open) = quote {
            if ch == open {
                quote = None;
            }
        } else if matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else if ch.is_whitespace() || ch == ',' {
            if start < index {
                tokens.push(&args[start..index]);
            }
            if ch == ',' && !matches!(program, "get-content" | "gc" | "cat") {
                return None;
            }
            start = index + 1;
        }
    }
    if start < args.len() {
        tokens.push(&args[start..]);
    }
    let mut tokens = tokens.into_iter();
    let mut paths = Vec::new();
    if program == "sed" {
        if tokens.next()? != "-n" {
            return None;
        }
        let range = unquote(tokens.next()?)?.strip_suffix('p')?;
        if range.is_empty() || !range.bytes().all(|b| b.is_ascii_digit() || b == b',') {
            return None;
        }
    }
    while let Some(token) = tokens.next() {
        if !token.starts_with('-') {
            paths.push(token);
            continue;
        }
        match (program, token.to_ascii_lowercase().as_str()) {
            ("get-content" | "gc" | "cat", "-raw" | "-path" | "-literalpath" | "-lp") => {}
            ("get-content" | "gc" | "cat", "-encoding") => {
                if !matches!(
                    unquote(tokens.next()?)?.to_ascii_lowercase().as_str(),
                    "utf8" | "utf-8" | "utf8bom" | "utf8nobom" | "unicode" | "default" | "ascii"
                ) {
                    return None;
                }
            }
            (
                "get-content" | "gc" | "cat",
                "-totalcount" | "-tail" | "-first" | "-head" | "-readcount",
            )
            | ("head" | "tail", "-n" | "--lines") => {
                if tokens.next()?.parse::<u32>().ok()? == 0 {
                    return None;
                }
            }
            ("get-content" | "gc" | "cat", "-erroraction" | "-ea") => {
                if !tokens.next()?.eq_ignore_ascii_case("stop") {
                    return None;
                }
            }
            ("cat" | "head" | "tail", "--") => {}
            ("head" | "tail", count) if count[1..].parse::<u32>().is_ok_and(|n| n > 0) => {}
            _ => return None,
        }
    }
    (!paths.is_empty() && (program != "sed" || paths.len() == 1)).then_some(paths)
}

fn unquote(value: &str) -> Option<&str> {
    match value.chars().next()? {
        quote @ ('\'' | '"') => value.strip_prefix(quote)?.strip_suffix(quote),
        _ => Some(value),
    }
}

fn literal(value: &str) -> Option<&str> {
    let value = value
        .strip_prefix("''")
        .and_then(|s| s.strip_suffix("''"))
        .unwrap_or(value);
    let path = unquote(value)?;
    if path.is_empty()
        || (path == value && path.contains(char::is_whitespace))
        || path.contains([
            '\'', '"', '$', '`', ';', '|', '&', '<', '>', '*', '?', '[', ']', '(', ')', ',', '%',
        ])
        || path.chars().any(char::is_control)
    {
        return None;
    }
    Some(path)
}
