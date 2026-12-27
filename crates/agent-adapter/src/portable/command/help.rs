//! Recognize command and option lines, not examples in explanatory prose.

pub(super) fn lists(help: &[u8], program: &str, command: &str) -> bool {
    String::from_utf8_lossy(help).lines().any(|line| {
        let mut words = line.split_whitespace();
        match words.next() {
            Some(prefix) if prefix == program => words.next() == Some(command),
            first => first == Some(command),
        }
    })
}

pub(super) fn offers(options: &[u8], flag: &str) -> bool {
    let options = String::from_utf8_lossy(options);
    if options.to_ascii_lowercase().contains("unknown subcommand") {
        return false;
    }
    options.lines().any(|line| {
        if flag.starts_with('-') {
            line.split_whitespace()
                .take_while(|part| part.starts_with('-'))
                .any(|part| part.trim_end_matches(',') == flag)
        } else {
            line.split_whitespace().next() == Some(flag)
        }
    })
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
            "Unknown subcommand\n  --json",
        ] {
            assert!(!offers(text.as_bytes(), "--json"));
        }
        assert!(offers(b"Flags:\r\n  --json   Print as JSON", "--json"));
        assert!(offers(b"  -j, --json,  Print", "--json"));
        assert!(offers(b"Commands:\n  status  Check login", "status"));
        assert!(!offers(b"  status-report  Inspect", "status"));
    }
}
