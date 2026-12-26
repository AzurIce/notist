/// Whether a URL can be emitted by the default link renderer.
///
/// Relative paths, fragments and HTTP(S), mailto, tel and FTP URLs are
/// supported. Other schemes (including javascript and data) are omitted.
/// This does not check resource existence or rewrite document extensions.
pub fn is_safe_url(url: &str) -> bool {
    // Browsers remove ASCII tabs/newlines before interpreting the scheme
    // and trim leading C0 controls and spaces.
    // The removed bytes are all C0 controls, so trimming first is equivalent.
    // They cannot change the path delimiters or colon; only the scheme needs
    // filtering, and it can be compared without materializing a normalized URL.
    let url = url.trim_start_matches(|c: char| c <= '\u{20}');
    let prefix = url.split(['/', '\\', '?', '#']).next().unwrap_or("");
    match prefix.split_once(':') {
        None => true,
        Some((scheme, _)) => ["http", "https", "mailto", "tel", "ftp"]
            .iter()
            .any(|allowed| {
                scheme
                    .bytes()
                    .filter(|c| !matches!(c, b'\t' | b'\n' | b'\r'))
                    .map(|c| c.to_ascii_lowercase())
                    .eq(allowed.bytes())
            }),
    }
}

/// Return the MIME type for a supported native HTML `<video>` URL or path
/// (`.mp4`, `.m4v`, `.webm`, `.ogv`, `.mov`, `.mkv`), stripping any `?query`
/// or `#fragment` suffix and matching the extension ASCII case-insensitively.
pub fn video_mime_type(url: &str) -> Option<&'static str> {
    let path = url.split(['?', '#']).next().unwrap_or("");
    let filename = path.rsplit(['/', '\\']).next().unwrap_or("");
    let (stem, ext) = filename.rsplit_once('.')?;
    if stem.is_empty() {
        return None;
    }
    if ext.eq_ignore_ascii_case("mp4") || ext.eq_ignore_ascii_case("m4v") {
        Some("video/mp4")
    } else if ext.eq_ignore_ascii_case("webm") {
        Some("video/webm")
    } else if ext.eq_ignore_ascii_case("ogv") {
        Some("video/ogg")
    } else if ext.eq_ignore_ascii_case("mov") {
        Some("video/quicktime")
    } else if ext.eq_ignore_ascii_case("mkv") {
        Some("video/x-matroska")
    } else {
        None
    }
}

/// Whether a URL or path refers to a native HTML `<video>` file by extension.
pub fn is_video_url(url: &str) -> bool {
    video_mime_type(url).is_some()
}

#[cfg(test)]
mod tests {
    use super::{is_safe_url, is_video_url, video_mime_type};

    fn normalized_is_safe_url(url: &str) -> bool {
        let normalized: String = url
            .chars()
            .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
            .collect();
        let normalized = normalized.trim_start_matches(|c: char| c <= '\u{20}');
        let prefix = normalized.split(['/', '\\', '?', '#']).next().unwrap_or("");
        match prefix.split_once(':') {
            None => true,
            Some((scheme, _)) => ["http", "https", "mailto", "tel", "ftp"]
                .iter()
                .any(|allowed| scheme.eq_ignore_ascii_case(allowed)),
        }
    }

    #[test]
    fn schemes_keep_browser_control_normalization() {
        for (url, safe) in [
            ("", true),
            ("\0\u{1f} \t\r\nHTTPS://example.com/中文", true),
            ("h\tt\nt\rpS://example.com", true),
            ("MaIlTo:user@example.com", true),
            ("t\re\nl:+123", true),
            ("f\ttp://example.com", true),
            ("//example.com/a:b", true),
            ("relative/文:字", true),
            ("\\javascript:alert(1)", true),
            ("?javascript:alert(1)", true),
            ("#javascript:alert(1)", true),
            ("javascript:alert(1)", false),
            ("\0 \tJaVa\nScRi\rPt:alert(1)", false),
            ("d\ta\nt\ra:text/html,unsafe", false),
            ("vbscript:unsafe", false),
            (":empty", false),
            ("http\0:example.com", false),
            ("http :example.com", false),
            ("\u{a0}https://example.com", false),
            ("文https://example.com", false),
        ] {
            assert_eq!(is_safe_url(url), safe, "{url:?}");
        }
    }

    #[test]
    fn inserted_controls_match_normalized_reference() {
        for scheme in [
            "http",
            "HTTPS",
            "mailto",
            "tel",
            "ftp",
            "javascript",
            "data",
            "",
        ] {
            let url = format!("{scheme}:example.com/中文?query#fragment");
            for control in (0..=32).map(char::from).chain(['\u{7f}', '\u{a0}', '文']) {
                for position in 0..=scheme.len() + 1 {
                    let candidate =
                        format!("\t\u{1f} {}{control}{}", &url[..position], &url[position..]);
                    assert_eq!(
                        is_safe_url(&candidate),
                        normalized_is_safe_url(&candidate),
                        "{candidate:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn short_delimiter_combinations_match_normalized_reference() {
        let alphabet = [
            "h", ":", "/", "\\", "?", "#", "\t", "\n", "\r", "\0", " ", "文",
        ];
        for a in alphabet {
            for b in alphabet {
                for c in alphabet {
                    for d in alphabet {
                        let candidate = format!("{a}{b}{c}{d}");
                        assert_eq!(
                            is_safe_url(&candidate),
                            normalized_is_safe_url(&candidate),
                            "{candidate:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn video_url_detection_and_mime_types() {
        for (url, expected_mime) in [
            ("demo.mp4", Some("video/mp4")),
            ("video/demo.MP4", Some("video/mp4")),
            ("video/demo.mp4?v=1#t=2", Some("video/mp4")),
            ("clip.m4v", Some("video/mp4")),
            ("https://example.com/a/b.WeBm?raw=1#t=10,20", Some("video/webm")),
            ("media/sample.ogv#t=0.5", Some("video/ogg")),
            ("nested\\clip.MOV?download=0", Some("video/quicktime")),
            ("archive/talk.mkv", Some("video/x-matroska")),
            ("my.demo.mp4", Some("video/mp4")),
            // Non-video images and edge cases
            ("photo.png", None),
            ("photo.jpg", None),
            ("photo.jpeg", None),
            ("anim.gif", None),
            ("icon.svg", None),
            ("pic.webp", None),
            ("pic.avif", None),
            ("https://example.com/media/123", None),
            ("https://example.com/media?file=demo.mp4", None),
            ("https://example.com/photo.png#demo.mp4", None),
            ("https://example.com/dir.mp4/photo.png", None),
            ("https://example.com/clip.mp4/", None),
            (".mp4", None),
            ("", None),
        ] {
            assert_eq!(video_mime_type(url), expected_mime, "{url:?}");
            assert_eq!(is_video_url(url), expected_mime.is_some(), "{url:?}");
        }
    }
}
