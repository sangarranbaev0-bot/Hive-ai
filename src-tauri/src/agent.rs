//! Autonomous agent policy: what each autonomy level may do without asking, which shell commands count as pre-approved,
//! and how AI Effort limits a run. The loop itself lives in lib.rs.

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Level {
    /// every action is confirmed, reads included
    Assisted,
    /// safe actions (reads) run alone; writes, commands and tools with "ask" need a yes
    Supervised,
    /// reads and writes inside the project run alone; commands only from the allow-list
    Autonomous,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Read,
    Write,
    Command,
}

pub fn level(s: &str) -> Level {
    match s {
        "assisted" => Level::Assisted,
        "autonomous" => Level::Autonomous,
        _ => Level::Supervised,
    }
}

/// Does this built-in action need the user's confirmation? `allowed` is only meaningful for commands.
pub fn needs_ask(l: Level, k: Kind, allowed: bool) -> bool {
    match (l, k) {
        (Level::Assisted, _) => true,
        (Level::Supervised, Kind::Read) => false,
        (Level::Supervised, _) => true,
        (Level::Autonomous, Kind::Command) => !allowed,
        (Level::Autonomous, _) => false,
    }
}

pub const DEFAULT_ALLOW: &str = "npm test\nnpm run build\ncargo test\ncargo check\npytest\npython -m pytest\ngit status\ngit diff\ngit log";

/// A command is pre-approved when it equals an allow-list line or continues one with arguments, and has no shell chaining
/// or redirection (so "npm test; rm -rf x" is never pre-approved).
pub fn command_allowed(cmd: &str, allow: &str) -> bool {
    let cmd = cmd.trim();
    if cmd.is_empty() || cmd.chars().any(|c| ";&|<>`$()\n\r".contains(c)) {
        return false;
    }
    allow.lines().map(str::trim).filter(|l| !l.is_empty()).any(|l| cmd == l || cmd.strip_prefix(l).map_or(false, |r| r.starts_with(' ')))
}

/// (max steps, temperature) by AI Effort 1..5.
pub fn limits(effort: i64) -> (usize, f32) {
    match effort {
        1 => (6, 0.3),
        2 => (10, 0.3),
        4 => (25, 0.2),
        5 => (40, 0.1),
        _ => (15, 0.2),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_decide_what_is_asked() {
        use {Kind::*, Level::*};
        assert!(needs_ask(Assisted, Read, true));
        assert!(!needs_ask(Supervised, Read, false) && needs_ask(Supervised, Write, true) && needs_ask(Supervised, Command, true));
        assert!(!needs_ask(Autonomous, Write, false) && !needs_ask(Autonomous, Command, true) && needs_ask(Autonomous, Command, false));
        assert_eq!(level("autonomous"), Autonomous);
        assert_eq!(level("что-то"), Supervised, "unknown values fall back to the middle level");
    }

    #[test]
    fn allow_list_blocks_chaining() {
        let a = DEFAULT_ALLOW;
        assert!(command_allowed("npm test", a) && command_allowed("  cargo test --lib ", a) && command_allowed("git log -5", a));
        assert!(!command_allowed("npm testing", a) && !command_allowed("rm -rf /", a) && !command_allowed("", a));
        for bad in ["npm test; rm x", "npm test && curl x", "npm test | sh", "npm test > f", "npm test `id`", "npm test $(id)", "npm test\nrm x"] {
            assert!(!command_allowed(bad, a), "{bad}");
        }
        assert!(!command_allowed("npm test", "  \n"));
    }

    #[test]
    fn effort_grows_steps() {
        assert!(limits(1).0 < limits(3).0 && limits(3).0 < limits(5).0);
    }
}
