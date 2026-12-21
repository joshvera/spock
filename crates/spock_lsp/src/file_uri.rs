//! Local `file` URIs. The `url` crate already converts an absolute path the way editors
//! do, including a Windows drive. This module adapts that to [`lsp_types::Uri`] and
//! refuses a remote host, which `url` would otherwise keep as a UNC path on Windows.

use std::path::Path;

use lsp_types::Uri;

/// The URI of an absolute local path, or `None` when the path is not one.
pub fn file_uri(path: impl AsRef<Path>) -> Option<Uri> {
    let url = url::Url::from_file_path(path).ok()?;
    url.as_str().parse().ok()
}

/// The local path a `file` URI names, in this platform's spelling.
///
/// An empty host and `localhost` are local. Any other host is refused. A query or a
/// fragment is not part of the path. `?` and `#` that belong in the path are
/// percent-encoded by [`file_uri`] and decoded back here.
pub fn file_path(uri: &Uri) -> Option<String> {
    let url = url::Url::parse(uri.as_str()).ok()?;
    if url.scheme() != "file" {
        return None;
    }
    match url.host_str() {
        None | Some("localhost") => {}
        Some(_) => return None,
    }
    let path = url.to_file_path().ok()?;
    Some(path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn rooted(name: &str) -> PathBuf {
        let root = if cfg!(windows) { r"C:\spock" } else { "/spock" };
        Path::new(root).join(name)
    }

    fn parse(text: &str) -> Uri {
        text.parse().unwrap_or_else(|err| panic!("{text}: {err}"))
    }

    #[test]
    fn a_relative_path_and_a_non_file_scheme_are_refused() {
        assert!(file_uri(Path::new("spec/a.spock")).is_none());
        assert!(file_path(&parse("https://example.com/a.spock")).is_none());
    }

    #[test]
    fn question_hash_space_and_percent_are_path_characters() {
        let path = rooted("a b%?#.spock");
        let uri = file_uri(&path).unwrap_or_else(|| panic!("{}", path.display()));
        let text = uri.as_str();
        assert!(text.contains("%20"), "{text}");
        assert!(text.contains("%25"), "{text}");
        assert!(text.to_ascii_lowercase().contains("%3f"), "{text}");
        assert!(text.contains("%23"), "{text}");
        assert!(!text.contains('?') && !text.contains('#'), "{text}");
        assert_eq!(file_path(&uri).as_deref(), path.to_str());
    }

    #[test]
    fn a_query_and_a_fragment_are_not_part_of_the_path() {
        let raw = if cfg!(windows) {
            "file:///C:/spock/a.spock?x=1#frag"
        } else {
            "file:///spock/a.spock?x=1#frag"
        };
        let path = file_path(&parse(raw)).unwrap_or_else(|| panic!("{raw}"));
        assert!(path.ends_with("a.spock"), "{path}");
        assert!(!path.contains('?') && !path.contains('#'), "{path}");
    }

    #[test]
    fn localhost_is_local_and_another_host_is_not() {
        let local = if cfg!(windows) {
            "file://localhost/C:/spock/a.spock"
        } else {
            "file://localhost/spock/a.spock"
        };
        let path = file_path(&parse(local)).unwrap_or_else(|| panic!("{local}"));
        assert!(path.ends_with("a.spock"), "{path}");
        assert!(file_path(&parse("file://files.example/spock/a.spock")).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn a_drive_letter_round_trips_as_a_disk_path() {
        let path = Path::new(r"C:\spec\lib\a b.spock");
        let uri = file_uri(path).expect("a drive path");
        let text = uri.as_str();
        assert!(text.starts_with("file:///C:/spec/lib/"), "{text}");
        assert!(!text.contains("file:////"), "{text}");
        assert!(text.contains("%20"), "{text}");
        let back = file_path(&uri).expect("the drive path");
        assert_eq!(back, r"C:\spec\lib\a b.spock");
        assert!(!back.starts_with('/') && !back.starts_with('\\'), "{back}");
        assert_eq!(
            file_path(&parse("file:///C:/spec/lib/a.spock?x=1#frag")).as_deref(),
            Some(r"C:\spec\lib\a.spock")
        );
        assert_eq!(
            file_path(&parse("file://localhost/C:/spec/lib/a.spock")).as_deref(),
            Some(r"C:\spec\lib\a.spock")
        );
    }
}
