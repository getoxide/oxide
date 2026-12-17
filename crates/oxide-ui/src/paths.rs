//! How folder and file paths are shown.

/// Shortens the user's home directory prefix (e.g. `/home/<user>/...` or `C:\Users\<user>\...`) to `~`.
pub fn readable_path(path: &str) -> String {
    static HOME_DIR: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let home = HOME_DIR.get_or_init(|| {
        if cfg!(windows) {
            std::env::var("USERPROFILE")
                .ok()
                .filter(|h| !h.is_empty())
                .or_else(|| std::env::var("HOME").ok().filter(|h| !h.is_empty()))
        } else {
            std::env::var("HOME")
                .ok()
                .filter(|h| !h.is_empty())
                .or_else(|| std::env::var("USERPROFILE").ok().filter(|h| !h.is_empty()))
        }
    });
    readable_path_with_home(path, home.as_deref())
}

fn readable_path_with_home(path: &str, home: Option<&str>) -> String {
    if let Some(home) = home.map(|h| h.trim_end_matches(['/', '\\']))
        && !home.is_empty()
        && let Some(rest) = path.strip_prefix(home)
    {
        if rest.is_empty() {
            return "~".to_string();
        }
        if rest.starts_with('/') || rest.starts_with('\\') {
            return format!("~{rest}");
        }
    }
    path.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readable_path_shortens_unix_and_windows_homes() {
        assert_eq!(
            readable_path_with_home("/home/alice/dev/app", Some("/home/alice")),
            "~/dev/app"
        );
        assert_eq!(
            readable_path_with_home(r"C:\Users\alice\dev\app", Some(r"C:\Users\alice")),
            r"~\dev\app"
        );
        assert_eq!(
            readable_path_with_home(r"C:\Users\alice", Some(r"C:\Users\alice\")),
            "~"
        );
    }
}
