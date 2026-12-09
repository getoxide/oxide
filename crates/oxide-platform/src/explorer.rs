/// The `explorer /select,` argument for `path`, quoted whole so a comma in a folder name cannot
/// split it into several arguments. Strips Windows verbatim `\\?\` prefixes and handles drive
/// roots (`C:\`), which cannot be `/select,`ed and whose trailing `\` would escape `"`.
/// Pure text, so every OS tests it.
#[cfg_attr(
    not(windows),
    allow(dead_code, reason = "used by the Windows implementation")
)]
pub(crate) fn select_arg(path: &str) -> String {
    let normalized = path.replace('/', "\\");
    let stripped = if let Some(unc) = normalized.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(local) = normalized.strip_prefix(r"\\?\") {
        local.to_string()
    } else {
        normalized
    };
    let bytes = stripped.as_bytes();
    let is_drive_root = (bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || (bytes.len() == 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\');
    if is_drive_root {
        return format!("{}:\\", &stripped[..1]);
    }
    let trimmed = stripped.trim_end_matches('\\');
    format!("/select,\"{trimmed}\"")
}

#[cfg(test)]
mod tests {
    use super::select_arg;

    #[test]
    fn explorer_receives_the_path_as_one_quoted_argument() {
        assert_eq!(
            select_arg("C:/Users/me/a, b/file.txt"),
            "/select,\"C:\\Users\\me\\a, b\\file.txt\""
        );
    }

    #[test]
    fn explorer_strips_verbatim_prefixes_trailing_slashes_and_opens_drive_roots() {
        assert_eq!(
            select_arg(r"\\?\C:\Users\me\file.txt"),
            "/select,\"C:\\Users\\me\\file.txt\""
        );
        assert_eq!(
            select_arg(r"\\?\UNC\server\share\file.txt"),
            "/select,\"\\\\server\\share\\file.txt\""
        );
        assert_eq!(
            select_arg(r"C:\Users\me\folder\"),
            "/select,\"C:\\Users\\me\\folder\""
        );
        assert_eq!(select_arg(r"C:\"), r"C:\");
        assert_eq!(select_arg("C:/"), r"C:\");
        assert_eq!(select_arg(r"\\?\C:\"), r"C:\");
    }
}
