use std::collections::HashSet;
use std::fs::File;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

const MAX_DEPTH: usize = 8;
const MAX_FILES: usize = 64;
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_HOSTS: usize = 4096;

/// Parses non-wildcard `Host` aliases read-only from `<user_home>/.ssh/config` and any `Include`d
/// files, enforcing strict recursion, file-count, and byte-size caps.
pub(crate) fn parse_hosts(user_home: &Path) -> Vec<String> {
    let ssh_dir = user_home.join(".ssh");
    let config_path = ssh_dir.join("config");
    let mut state = ParseState {
        ssh_dir: &ssh_dir,
        user_home,
        visited: HashSet::new(),
        files_read: 0,
        seen_hosts: HashSet::new(),
        hosts: Vec::new(),
    };
    state.parse_file(&config_path, 0);
    state.hosts
}

struct ParseState<'a> {
    ssh_dir: &'a Path,
    user_home: &'a Path,
    visited: HashSet<PathBuf>,
    files_read: usize,
    seen_hosts: HashSet<String>,
    hosts: Vec<String>,
}

impl ParseState<'_> {
    fn parse_file(&mut self, path: &Path, depth: usize) {
        if depth > MAX_DEPTH || self.files_read >= MAX_FILES || self.hosts.len() >= MAX_HOSTS {
            return;
        }
        let Ok(canonical) = std::fs::canonicalize(path) else {
            return;
        };
        if !self.visited.insert(canonical.clone()) {
            return;
        }
        let Some(content) = read_bounded_regular_file(&canonical) else {
            return;
        };
        self.files_read += 1;

        for raw_line in content.lines() {
            if self.hosts.len() >= MAX_HOSTS {
                break;
            }
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((keyword, rest)) = split_directive(line) else {
                continue;
            };
            if keyword.eq_ignore_ascii_case("host") {
                for token in split_tokens(rest) {
                    if is_concrete_host(&token) && self.seen_hosts.insert(token.clone()) {
                        self.hosts.push(token);
                        if self.hosts.len() >= MAX_HOSTS {
                            break;
                        }
                    }
                }
            } else if keyword.eq_ignore_ascii_case("include") {
                for pattern in split_tokens(rest) {
                    for included in expand_include_pattern(&pattern, self.ssh_dir, self.user_home) {
                        if self.files_read >= MAX_FILES {
                            break;
                        }
                        self.parse_file(&included, depth + 1);
                    }
                }
            }
            // `Match` (including `Match exec`) and all other directives are never evaluated or executed.
        }
    }
}

fn split_tokens(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;

    for ch in input.chars() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                current.push(ch);
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch.is_whitespace() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn is_concrete_host(token: &str) -> bool {
    !token.is_empty() && !token.starts_with('!') && !token.contains('*') && !token.contains('?')
}

fn split_directive(line: &str) -> Option<(&str, &str)> {
    let idx = line.find(|c: char| c.is_whitespace() || c == '=')?;
    let keyword = &line[..idx];
    let rest = line[idx..].trim_start_matches(|c: char| c.is_whitespace() || c == '=');
    Some((keyword, rest))
}

fn read_bounded_regular_file(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    let mut buf = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > MAX_FILE_BYTES {
        return None;
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn expand_include_pattern(pattern: &str, ssh_dir: &Path, user_home: &Path) -> Vec<PathBuf> {
    let expanded = if let Some(rest) = pattern
        .strip_prefix("~/")
        .or_else(|| pattern.strip_prefix("~\\"))
    {
        user_home.join(rest)
    } else if pattern == "~" {
        user_home.to_path_buf()
    } else {
        let raw = Path::new(pattern);
        if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            ssh_dir.join(raw)
        }
    };

    let mut base = PathBuf::new();
    let mut segments: Vec<String> = Vec::new();
    for component in expanded.components() {
        match component {
            Component::Prefix(p) => base.push(p.as_os_str()),
            Component::RootDir => base.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if segments.is_empty() {
                    base.push("..");
                } else {
                    segments.pop();
                }
            }
            Component::Normal(s) => segments.push(s.to_string_lossy().into_owned()),
        }
    }

    let mut matches = Vec::new();
    expand_segments(&base, &segments, &mut matches);
    matches
}

fn expand_segments(current: &Path, remaining: &[String], out: &mut Vec<PathBuf>) {
    if out.len() >= MAX_FILES {
        return;
    }
    let Some((segment, rest)) = remaining.split_first() else {
        if current.is_file() {
            out.push(current.to_path_buf());
        }
        return;
    };

    if !segment.contains('*') && !segment.contains('?') {
        expand_segments(&current.join(segment), rest, out);
        return;
    }

    let Ok(entries) = std::fs::read_dir(current) else {
        return;
    };
    let mut names: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') && !segment.starts_with('.') {
                return None;
            }
            if glob_match(segment, &name) {
                Some((name, entry.path()))
            } else {
                None
            }
        })
        .collect();
    names.sort_by(|a, b| a.0.cmp(&b.0));

    for (_, path) in names {
        if out.len() >= MAX_FILES {
            break;
        }
        expand_segments(&path, rest, out);
    }
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let mut pi = 0;
    let mut ti = 0;
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_basic_host_lines_and_ignores_comments() {
        let home = tempfile::tempdir().unwrap();
        let ssh_dir = home.path().join(".ssh");
        std::fs::create_dir_all(&ssh_dir).unwrap();
        std::fs::write(
            ssh_dir.join("config"),
            "# comment\n\n  Host prod\n    HostName 10.0.0.1\n\nhost staging\n",
        )
        .unwrap();

        assert_eq!(parse_hosts(home.path()), vec!["prod", "staging"]);
    }

    #[test]
    fn parses_multi_host_lines_and_excludes_wildcards_and_negations() {
        let home = tempfile::tempdir().unwrap();
        let ssh_dir = home.path().join(".ssh");
        std::fs::create_dir_all(&ssh_dir).unwrap();
        std::fs::write(
            ssh_dir.join("config"),
            "\
Host prod staging !bastion *.internal web-?
Host=*
Host=db-primary
Host prod
",
        )
        .unwrap();

        assert_eq!(
            parse_hosts(home.path()),
            vec!["prod", "staging", "db-primary"]
        );
    }

    #[test]
    fn follows_include_directives_with_relative_home_and_glob_paths() {
        let home = tempfile::tempdir().unwrap();
        let ssh_dir = home.path().join(".ssh");
        let conf_d = ssh_dir.join("conf.d");
        let extra = home.path().join("extra-ssh");
        std::fs::create_dir_all(&conf_d).unwrap();
        std::fs::create_dir_all(&extra).unwrap();

        std::fs::write(
            ssh_dir.join("config"),
            "Include hosts.conf conf.d/*.conf ~/extra-ssh/more.conf\nHost main-box\n",
        )
        .unwrap();
        std::fs::write(ssh_dir.join("hosts.conf"), "Host rel-box\n").unwrap();
        std::fs::write(conf_d.join("a.conf"), "Host glob-a\n").unwrap();
        std::fs::write(conf_d.join("b.conf"), "Host glob-b\n").unwrap();
        std::fs::write(conf_d.join("ignored.txt"), "Host should-ignore\n").unwrap();
        std::fs::write(extra.join("more.conf"), "Host home-box\n").unwrap();

        assert_eq!(
            parse_hosts(home.path()),
            vec!["rel-box", "glob-a", "glob-b", "home-box", "main-box"]
        );
    }

    #[test]
    fn ignores_match_exec_without_executing_commands() {
        let home = tempfile::tempdir().unwrap();
        let ssh_dir = home.path().join(".ssh");
        std::fs::create_dir_all(&ssh_dir).unwrap();
        let marker = home.path().join("pwned");
        std::fs::write(
            ssh_dir.join("config"),
            format!(
                "Match exec \"touch '{}'\"\n  User nobody\nHost safe-host\n",
                marker.display()
            ),
        )
        .unwrap();

        assert_eq!(parse_hosts(home.path()), vec!["safe-host"]);
        assert!(!marker.exists(), "Match exec must never execute commands");
    }

    #[test]
    fn cyclic_and_oversized_or_deep_includes_terminate_safely() {
        let home = tempfile::tempdir().unwrap();
        let ssh_dir = home.path().join(".ssh");
        std::fs::create_dir_all(&ssh_dir).unwrap();

        // Cycle: config -> a.conf -> b.conf -> a.conf + config
        std::fs::write(ssh_dir.join("config"), "Include a.conf\nHost root-host\n").unwrap();
        std::fs::write(ssh_dir.join("a.conf"), "Include b.conf\nHost a-host\n").unwrap();
        std::fs::write(
            ssh_dir.join("b.conf"),
            "Include a.conf config oversized.conf\nHost b-host\n",
        )
        .unwrap();

        // Oversized file (> 1 MiB) should be skipped without OOM.
        let mut oversized = String::from("Host should-skip-oversized\n");
        oversized.push_str(&"#".repeat((MAX_FILE_BYTES as usize) + 64));
        std::fs::write(ssh_dir.join("oversized.conf"), oversized).unwrap();

        assert_eq!(
            parse_hosts(home.path()),
            vec!["b-host", "a-host", "root-host"]
        );
    }

    #[test]
    fn enforces_recursion_depth_and_file_count_caps() {
        let home = tempfile::tempdir().unwrap();
        let ssh_dir = home.path().join(".ssh");
        std::fs::create_dir_all(&ssh_dir).unwrap();

        // Chain deeper than MAX_DEPTH (8)
        std::fs::write(ssh_dir.join("config"), "Include d1.conf\n").unwrap();
        for i in 1..=(MAX_DEPTH + 3) {
            let next = i + 1;
            std::fs::write(
                ssh_dir.join(format!("d{i}.conf")),
                format!("Include d{next}.conf\nHost depth-{i}\n"),
            )
            .unwrap();
        }
        let hosts = parse_hosts(home.path());
        assert!(hosts.contains(&format!("depth-{MAX_DEPTH}")));
        assert!(!hosts.contains(&format!("depth-{}", MAX_DEPTH + 1)));

        // More than MAX_FILES (64)
        let many_dir = ssh_dir.join("many");
        std::fs::create_dir_all(&many_dir).unwrap();
        for i in 0..(MAX_FILES + 10) {
            std::fs::write(
                many_dir.join(format!("f{i:03}.conf")),
                format!("Host f-{i:03}\n"),
            )
            .unwrap();
        }
        std::fs::write(ssh_dir.join("config"), "Include many/*.conf\n").unwrap();
        let hosts = parse_hosts(home.path());
        assert!(hosts.len() < MAX_FILES);
    }
}
