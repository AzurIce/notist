use notist_core::{ResourcePath, check_project};
use notist_html::{DefaultRenderHooks, RenderHooks, render_block_to, render_document};

#[test]
fn markdown_video_embeds_render_native_video_and_images_stay_img() {
    let doc = r#"
![](video/demo.mp4)

![Demo "Clip" & More](media/CLIP.WEBM?v=1#t=2)

![Mov](clips/intro.MOV#t=5)

![Photo](images/pic.png?v=1#top)

![NoExt](https://example.com/media/42)

![Unsafe](javascript:alert(1).mp4)
"#;

    let project = check_project(&[("doc.md", doc)]).expect("checks");
    let block = project.eval_document("doc.md").expect("evals");
    let html = render_document(&block);

    assert!(
        html.contains(
            r#"<video controls preload="metadata" playsinline src="video/demo.mp4"></video>"#
        ),
        "empty alt mp4 video tag missing: {html}"
    );
    assert!(
        html.contains(
            r#"<video controls preload="metadata" playsinline src="media/CLIP.WEBM?v=1#t=2" aria-label="Demo &quot;Clip&quot; &amp; More"></video>"#
        ),
        "uppercase webm with query/fragment and escaped aria-label missing: {html}"
    );
    assert!(
        html.contains(
            r#"<video controls preload="metadata" playsinline src="clips/intro.MOV#t=5" aria-label="Mov"></video>"#
        ),
        "mov video tag missing: {html}"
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
    // Video elements must never carry image-only attributes.
    for segment in html.split("<video").skip(1) {
        let tag_end = segment.find('>').expect("closing >");
        let open_tag = &segment[..tag_end];
        assert!(!open_tag.contains("loading="), "unexpected loading attr on video: {open_tag}");
        assert!(!open_tag.contains("decoding="), "unexpected decoding attr on video: {open_tag}");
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
        notist_html::is_safe_url(url) || url.starts_with("data:video/")
    }
}

#[test]
fn image_path_video_renders_video_even_when_resolved_to_data_url() {
    let doc = r#"
#para(inlines((
    image(p"./demo.mp4", "Inline Video"),
    text(" "),
    image(p"./logo.png", "Logo"),
)))
"#;
    let project = check_project(&[("docs/page.md", doc)]).expect("checks");
    let block = project.eval_document("docs/page.md").expect("evals");

    // Unmapped ImagePath stays omitted with DefaultRenderHooks.
    let mut default_html = String::new();
    render_block_to(&block, &mut DefaultRenderHooks, &mut default_html);
    assert!(!default_html.contains("<video"), "{default_html}");
    assert!(!default_html.contains("<img"), "{default_html}");

    let mut hooks = DataUrlPathHooks {
        map: vec![
            ("docs/demo.mp4", "data:video/mp4;base64,AAAA"),
            ("docs/logo.png", "/assets/logo.png"),
        ],
    };
    let mut html = String::new();
    render_block_to(&block, &mut hooks, &mut html);
    assert!(
        html.contains(
            r#"<video controls preload="metadata" playsinline src="data:video/mp4;base64,AAAA" aria-label="Inline Video"></video>"#
        ),
        "{html}"
    );
    assert!(
        html.contains(r#"<img src="/assets/logo.png" alt="Logo" loading="lazy" decoding="async">"#),
        "{html}"
    );
}
