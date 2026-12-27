use notist_core::{ResourcePath, check_project};
use notist_html::{DefaultRenderHooks, RenderHooks, render_block_to, render_document};

#[test]
fn markdown_audio_embeds_render_native_audio_and_keep_video_and_img() {
    let doc = r#"
![](audio/voice.wav)

![Track "A" & More](media/CLIP.MP3?v=1#t=2)

![Lossless](audio/song.FLAC#t=5)

![Ogg](audio/note.ogg)

![Oga](audio/note.OGA?v=1)

![Opus](audio/talk.opus?v=2#t=3)

![M4a](audio/podcast.M4A)

![Aac](audio/stream.aac)

![Weba](audio/clip.weba)

![Video](video/demo.mp4)

![Photo](images/pic.png?v=1#top)

![NoExt](https://example.com/media/42)

![Unsafe](javascript:alert(1).mp3)
"#;

    let project = check_project(&[("doc.md", doc)]).expect("checks");
    let block = project.eval_document("doc.md").expect("evals");
    let html = render_document(&block);

    assert!(
        html.contains(r#"<audio controls preload="metadata" src="audio/voice.wav"></audio>"#),
        "empty alt wav audio tag missing: {html}"
    );
    assert!(
        html.contains(
            r#"<audio controls preload="metadata" src="media/CLIP.MP3?v=1#t=2" aria-label="Track &quot;A&quot; &amp; More"></audio>"#
        ),
        "uppercase mp3 with query/fragment and escaped aria-label missing: {html}"
    );
    for expected in [
        r#"<audio controls preload="metadata" src="audio/song.FLAC#t=5" aria-label="Lossless"></audio>"#,
        r#"<audio controls preload="metadata" src="audio/note.ogg" aria-label="Ogg"></audio>"#,
        r#"<audio controls preload="metadata" src="audio/note.OGA?v=1" aria-label="Oga"></audio>"#,
        r#"<audio controls preload="metadata" src="audio/talk.opus?v=2#t=3" aria-label="Opus"></audio>"#,
        r#"<audio controls preload="metadata" src="audio/podcast.M4A" aria-label="M4a"></audio>"#,
        r#"<audio controls preload="metadata" src="audio/stream.aac" aria-label="Aac"></audio>"#,
        r#"<audio controls preload="metadata" src="audio/clip.weba" aria-label="Weba"></audio>"#,
    ] {
        assert!(html.contains(expected), "missing {expected} in {html}");
    }
    assert!(
        html.contains(
            r#"<video controls preload="metadata" playsinline src="video/demo.mp4" aria-label="Video"></video>"#
        ),
        "video should remain <video>: {html}"
    );
    assert!(
        html.contains(
            r#"<img src="images/pic.png?v=1#top" alt="Photo" loading="lazy" decoding="async">"#
        ),
        "ordinary image should remain <img>: {html}"
    );
    assert!(
        html.contains(
            r#"<img src="https://example.com/media/42" alt="NoExt" loading="lazy" decoding="async">"#
        ),
        "extensionless link should remain <img>: {html}"
    );
    assert!(!html.contains("javascript:"), "unsafe URL leaked: {html}");
    // Audio elements must never carry image-only or video-only attributes.
    for segment in html.split("<audio").skip(1) {
        let tag_end = segment.find('>').expect("closing >");
        let open_tag = &segment[..tag_end];
        assert!(
            !open_tag.contains("loading="),
            "unexpected loading attr on audio: {open_tag}"
        );
        assert!(
            !open_tag.contains("decoding="),
            "unexpected decoding attr on audio: {open_tag}"
        );
        assert!(
            !open_tag.contains("playsinline"),
            "unexpected playsinline attr on audio: {open_tag}"
        );
    }
}

struct DataUrlPathHooks {
    map: Vec<(&'static str, &'static str)>,
}

impl RenderHooks for DataUrlPathHooks {
    fn resolve_path(&mut self, path: &ResourcePath) -> Option<String> {
        let rel = path.workspace_path()?;
        self.map
            .iter()
            .find(|(k, _)| *k == rel)
            .map(|(_, v)| (*v).to_owned())
    }

    fn is_safe_resolved_url(&self, url: &str) -> bool {
        notist_html::is_safe_url(url) || url.starts_with("data:audio/")
    }
}

#[test]
fn image_path_audio_renders_audio_even_when_resolved_to_data_url() {
    let doc = r#"
#para(inlines((
    image(p"./voice.wav", "Inline Audio"),
    text(" "),
    image(p"./logo.png", "Logo"),
)))
"#;
    let project = check_project(&[("docs/page.md", doc)]).expect("checks");
    let block = project.eval_document("docs/page.md").expect("evals");

    // Unmapped ImagePath stays omitted with DefaultRenderHooks.
    let mut default_html = String::new();
    render_block_to(&block, &mut DefaultRenderHooks, &mut default_html);
    assert!(!default_html.contains("<audio"), "{default_html}");
    assert!(!default_html.contains("<img"), "{default_html}");

    let mut hooks = DataUrlPathHooks {
        map: vec![
            ("docs/voice.wav", "data:audio/wav;base64,AAAA"),
            ("docs/logo.png", "/assets/logo.png"),
        ],
    };
    let mut html = String::new();
    render_block_to(&block, &mut hooks, &mut html);
    assert!(
        html.contains(
            r#"<audio controls preload="metadata" src="data:audio/wav;base64,AAAA" aria-label="Inline Audio"></audio>"#
        ),
        "{html}"
    );
    assert!(
        html.contains(r#"<img src="/assets/logo.png" alt="Logo" loading="lazy" decoding="async">"#),
        "{html}"
    );
}
