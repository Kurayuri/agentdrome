//! Shared parsing for `help <command>` and `<command> --help`. A client may
//! silently fall back to general help for commands it does not implement.

/// Check the root command list before probing a possibly unsupported command.
pub fn lists(help: &[u8], program: &str, command: &str) -> bool {
    String::from_utf8_lossy(help).lines().any(|line| {
        let mut words = line.split_whitespace();
        match words.next() {
            Some(prefix) if prefix == program => words.next() == Some(command),
            first => first == Some(command),
        }
    })
}

/// Match an option or a nested command in successful subcommand help only.
pub fn offers(options: &[u8], program: &str, command: &str, flag: &str) -> bool {
    let options = String::from_utf8_lossy(options);
    if options.to_ascii_lowercase().contains("unknown subcommand") {
        return false;
    }
    let mut found = false;
    for line in options.lines().map(str::trim_start) {
        if line.starts_with("Usage of ") {
            return false;
        }
        let mut words = line.split_whitespace();
        let entry = match words.next() {
            Some("Usage:") => {
                if words.next() != Some(program) || words.next() != Some(command) {
                    return false;
                }
                words.next()
            }
            // Older AGY clients can print just "usage --json" or "login --status".
            Some(name) if name == command => words.next(),
            Some(short) if flag.starts_with('-') && matches!(short.as_bytes(), [b'-', _, b',']) => {
                words.next()
            }
            first => first,
        };
        found |= entry.is_some_and(|word| word.trim_end_matches(',') == flag);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::{lists, offers};

    #[test]
    fn root_help_requires_the_requested_command() {
        assert!(!lists(b"", "agy", "login"));
        assert!(!lists(
            b"Usage of agy:\n  usage  Show login quota",
            "agy",
            "login"
        ));
        assert!(!lists(b"Commands:\n  login-info  Check", "agy", "login"));
        assert!(lists(
            b"Available subcommands:\r\n  usage  Show limits",
            "agy",
            "usage"
        ));
        assert!(lists(b"  codex app-server", "codex", "app-server"));
    }

    #[test]
    fn option_and_nested_command_names_must_be_exact() {
        for text in [
            "",
            "  --json-schema",
            "  --other  Unlike --json",
            "  --other  --json is not available",
            "Unknown subcommand\n  --json",
            "Usage of agy:\n  --json",
            "  --json\nUsage: agy login [flags]",
            "Usage: another usage [flags]\n  --json",
        ] {
            assert!(!offers(text.as_bytes(), "agy", "usage", "--json"), "{text}");
        }
        for text in [
            "Usage: agy usage [flags]\r\nFlags:\r\n  --json   Print as JSON",
            "  -j, --json,  Print",
            "usage --json",
        ] {
            assert!(offers(text.as_bytes(), "agy", "usage", "--json"));
        }
        assert!(offers(
            b"Usage: codex login [OPTIONS] [COMMAND]\nCommands:\n  status  Check login",
            "codex",
            "login",
            "status"
        ));
        assert!(!offers(
            b"  status-report  Inspect",
            "codex",
            "login",
            "status"
        ));
    }
}
