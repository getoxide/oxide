//! The document URIs the client and its servers agree on.

use std::path::{Path, PathBuf};

use url::Url;

/// `path` without the Windows verbatim prefix, which `file://` URIs cannot express.
pub fn simplify_verbatim_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else if let Some(local) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(local)
    } else {
        path.to_path_buf()
    }
}

pub fn canonical_uri_key(uri: &str) -> String {
    let Ok(parsed) = Url::parse(uri) else {
        return uri.to_string();
    };
    if parsed.scheme() != "file" {
        return uri.to_string();
    }
    if let Ok(path) = parsed.to_file_path() {
        let simplified = simplify_verbatim_path(&path);
        if let Ok(normalized) = Url::from_file_path(&simplified) {
            let mut s = normalized.as_str().to_string();
            normalize_windows_drive_uri_inplace(&mut s);
            return s;
        }
    }
    let mut s = parsed.as_str().to_string();
    normalize_windows_drive_uri_inplace(&mut s);
    s
}

fn normalize_windows_drive_uri_inplace(uri: &mut String) {
    if let Some(rest) = uri.strip_prefix("file:///") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 4
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b'%'
            && bytes[2] == b'3'
            && matches!(bytes[3], b'a' | b'A')
        {
            let drive = (bytes[0] as char).to_ascii_uppercase();
            let tail = &rest[4..];
            *uri = format!("file:///{drive}:{tail}");
        } else if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            let drive = (bytes[0] as char).to_ascii_uppercase();
            let tail = &rest[2..];
            *uri = format!("file:///{drive}:{tail}");
        }
    }
}

/// The `file://` URI of a path, also when `Url` cannot express it.
pub(super) fn path_uri(path: &Path) -> String {
    let simplified = simplify_verbatim_path(path);
    Url::from_file_path(&simplified)
        .map(|u| canonical_uri_key(u.as_str()))
        .unwrap_or_else(|()| {
            let raw = simplified.to_string_lossy().replace('\\', "/");
            if raw.starts_with('/') {
                format!("file://{raw}")
            } else {
                format!("file:///{raw}")
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_uri_key_normalizes_windows_drive_case_and_percent_encoded_colon() {
        assert_eq!(
            canonical_uri_key("file:///c%3A/Users/alice/repo/src/main.ts"),
            "file:///C:/Users/alice/repo/src/main.ts"
        );
        assert_eq!(
            canonical_uri_key("file:///c:/Users/alice/repo/src/main.ts"),
            "file:///C:/Users/alice/repo/src/main.ts"
        );
        assert_eq!(
            canonical_uri_key("file:///Users/alice/repo/src/main.rs"),
            "file:///Users/alice/repo/src/main.rs"
        );
    }
}
