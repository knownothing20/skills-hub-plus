//! Recognize one literal file operand of a standalone reader. Uncertain shell
//! syntax is skipped rather than interpreted, expanded or executed.
pub(super) fn read_path(command: &str) -> Option<&str> {
    let command = command.trim();
    let (program, args) = if let Some(quoted) = command.strip_prefix('"') {
        let (program, rest) = quoted.split_once('"')?;
        if !rest.starts_with(char::is_whitespace) {
            return None;
        }
        (program, rest)
    } else {
        command.split_once(char::is_whitespace)?
    };
    let program = program.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
    let args = args.trim();
    let path = match program.as_str() {
        "cat" => args.strip_prefix("-- ").unwrap_or(args),
        "head" | "tail" => count_option(args)?,
        "sed" => {
            let (option, rest) = args.split_once(char::is_whitespace)?;
            if option != "-n" {
                return None;
            }
            let (range, path) = rest.trim_start().split_once(char::is_whitespace)?;
            let range = unquote(range)?.strip_suffix('p')?;
            if range.is_empty()
                || !range
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte == b',')
            {
                return None;
            }
            path
        }
        "get-content" | "gc" => {
            let mut rest = args;
            while rest.starts_with('-') {
                let (option, next) = rest.split_once(char::is_whitespace)?;
                rest = next.trim_start();
                match option.to_ascii_lowercase().as_str() {
                    "-raw" | "-path" | "-literalpath" => {}
                    "-encoding" => {
                        let (encoding, tail) = rest.split_once(char::is_whitespace)?;
                        if !encoding.eq_ignore_ascii_case("utf8") {
                            return None;
                        }
                        rest = tail.trim_start();
                    }
                    "-totalcount" | "-tail" | "-first" => rest = skip_count(rest)?,
                    _ => return None,
                }
            }
            // PowerShell accepts options on either side of the file operand.
            let (path, tail) = if let Some(quoted) = rest.strip_prefix("''") {
                let (path, tail) = quoted.split_once("''")?;
                if path.contains(char::is_whitespace) {
                    return None;
                }
                (path, tail)
            } else if let Some(quote @ ('\'' | '"')) = rest.chars().next() {
                let close = rest[1..].find(quote)? + 2;
                rest.split_at(close)
            } else {
                rest.split_at(rest.find(char::is_whitespace).unwrap_or(rest.len()))
            };
            let mut options = tail.split_whitespace();
            while let Some(option) = options.next() {
                match option.to_ascii_lowercase().as_str() {
                    "-raw" => {}
                    "-encoding" if options.next()?.eq_ignore_ascii_case("utf8") => {}
                    "-totalcount" | "-tail" | "-first"
                        if options.next()?.parse::<u32>().is_ok() => {}
                    _ => return None,
                }
            }
            path
        }
        "bash" | "sh" | "pwsh" | "pwsh.exe" | "powershell" | "powershell.exe" => {
            let (option, inner) = args.split_once(char::is_whitespace)?;
            if !matches!(
                option.to_ascii_lowercase().as_str(),
                "-lc" | "-c" | "-command"
            ) {
                return None;
            }
            let inner = inner.trim();
            let quoted = unquote(inner)?;
            if quoted == inner || quoted.starts_with(['\'', '"']) {
                return None;
            }
            // Only a single shell wrapper is recognized.
            let executable = quoted.split_whitespace().next()?;
            if !matches!(
                executable.to_ascii_lowercase().as_str(),
                "cat" | "head" | "tail" | "sed" | "get-content" | "gc"
            ) {
                return None;
            }
            return read_path(quoted);
        }
        _ => return None,
    };
    let path = path.trim();
    let literal = unquote(path)?;
    if literal.is_empty()
        || (literal == path && literal.contains(char::is_whitespace))
        || literal.contains([
            '\'', '"', '$', '`', ';', '|', '&', '<', '>', '*', '?', '[', ']', '(', ')', ',',
        ])
        || literal.chars().any(char::is_control)
    {
        return None;
    }
    Some(literal)
}

fn unquote(value: &str) -> Option<&str> {
    match value.chars().next()? {
        quote @ ('\'' | '"') => value.strip_prefix(quote)?.strip_suffix(quote),
        _ => Some(value),
    }
}

fn count_option(args: &str) -> Option<&str> {
    if let Some(rest) = args.strip_prefix("-n ") {
        skip_count(rest.trim_start())
    } else {
        Some(args)
    }
}

fn skip_count(args: &str) -> Option<&str> {
    let (count, path) = args.split_once(char::is_whitespace)?;
    count
        .bytes()
        .all(|byte| byte.is_ascii_digit())
        .then_some(path.trim_start())
}
