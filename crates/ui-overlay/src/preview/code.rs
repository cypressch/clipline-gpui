use gpui_kit::component::highlighter::HighlightTheme;
use clip_core::code::{HighlightSpan, MAX_HIGHLIGHT_BYTES, highlight_until_cancelled};
use gpui_kit::{App, HighlightStyle, SharedString};
use std::cell::RefCell;
use std::ops::Range;
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

type Styles = Vec<(Range<usize>, HighlightStyle)>;
type Apply = Box<dyn FnOnce(Vec<HighlightSpan>, &mut App)>;

#[derive(Default)]
pub(super) struct PreviewColors {
    language: Option<String>,
    request: Option<Request>,
    spans: Vec<HighlightSpan>,
    styles: Styles,
    dark: Option<bool>,
}

impl PreviewColors {
    pub(super) fn update_language(
        &mut self,
        language: Option<&str>,
        body: &SharedString,
        apply: impl FnOnce(Vec<HighlightSpan>, &mut App) + 'static,
        cx: &mut App,
    ) {
        if self.language.as_deref() == language {
            return;
        }
        self.clear();
        self.language = language.map(str::to_owned);
        if let Some(language) = language.filter(|lang| !lang.is_empty())
            && body.len() <= MAX_HIGHLIGHT_BYTES
        {
            self.request = Some(submit(body.clone(), language.into(), Box::new(apply), cx));
        }
    }

    pub(super) fn complete(&mut self, spans: Vec<HighlightSpan>) {
        self.request = None;
        self.spans = spans;
        self.dark = None;
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn styles(&mut self, dark: bool) -> &[(Range<usize>, HighlightStyle)] {
        if self.dark != Some(dark) {
            self.styles = themed_styles(&self.spans, dark);
            self.dark = Some(dark);
        }
        &self.styles
    }
}

struct Request(Arc<AtomicBool>);

impl Drop for Request {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
        let _ = QUEUE.try_with(|queue| queue.borrow_mut().discard(&self.0));
    }
}

struct Job {
    body: SharedString,
    language: String,
    cancelled: Arc<AtomicBool>,
    apply: Apply,
}

#[derive(Default)]
struct Queue {
    running: bool,
    pending: Option<Job>,
}

impl Queue {
    fn enqueue(&mut self, job: Job) -> bool {
        self.pending = Some(job);
        let start = !self.running;
        self.running = true;
        start
    }

    fn next(&mut self) -> Option<Job> {
        let job = self.pending.take();
        self.running = job.is_some();
        job
    }

    fn discard(&mut self, cancelled: &Arc<AtomicBool>) {
        if self.pending.as_ref().is_some_and(|job| Arc::ptr_eq(&job.cancelled, cancelled)) {
            self.pending = None;
        }
    }
}

// 队列只在界面线程访问。解析任务不持有窗口，整个进程最多一项执行、一项排队。
thread_local! {
    static QUEUE: RefCell<Queue> = RefCell::default();
}

fn submit(body: SharedString, language: String, apply: Apply, cx: &mut App) -> Request {
    let request = Request(Arc::new(AtomicBool::new(false)));
    let job = Job { body, language, cancelled: request.0.clone(), apply };
    let start = QUEUE.with_borrow_mut(|queue| queue.enqueue(job));
    if start {
        cx.spawn(async move |cx| {
            while let Some(job) = QUEUE.with_borrow_mut(Queue::next) {
                let Job { body, language, cancelled, apply } = job;
                if cancelled.load(Ordering::Relaxed) {
                    continue;
                }
                let worker_cancelled = cancelled.clone();
                let spans = cx.background_executor().spawn(async move {
                    highlight_until_cancelled(&language, &body, || worker_cancelled.load(Ordering::Relaxed))
                }).await;
                if !cancelled.load(Ordering::Relaxed) {
                    let _ = cx.update(|cx| apply(spans, cx));
                }
            }
        }).detach();
    }
    request
}

pub fn themed_styles(spans: &[HighlightSpan], dark: bool) -> Vec<(Range<usize>, HighlightStyle)> {
    if spans.is_empty() {
        return Vec::new();
    }
    let theme = if dark { HighlightTheme::default_dark() } else { HighlightTheme::default_light() };
    spans
        .iter()
        .filter_map(|(range, name)| {
            let style = theme.style(name)?;
            style.color.is_some().then(|| (range.clone(), style))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_round_trip_keeps_only_the_latest_request() {
        fn request(language: &str) -> (Request, Job) {
            let cancelled = Arc::new(AtomicBool::new(false));
            let job = Job { body: "fn test() {}".into(), language: language.into(),
                cancelled: cancelled.clone(), apply: Box::new(|_, _| {}) };
            (Request(cancelled), job)
        }
        let (first, rust) = request("rust");
        assert!(QUEUE.with_borrow_mut(|queue| queue.enqueue(rust)));
        let running = QUEUE.with_borrow_mut(Queue::next).unwrap();
        drop(first);
        assert!(running.cancelled.load(Ordering::Relaxed));
        let (second, python) = request("python");
        let (latest, rust) = request("rust");
        assert!(!QUEUE.with_borrow_mut(|queue| queue.enqueue(python)));
        assert!(!QUEUE.with_borrow_mut(|queue| queue.enqueue(rust)));
        drop(second);
        let pending = QUEUE.with_borrow_mut(Queue::next).unwrap();
        assert_eq!(pending.language, running.language);
        assert!(Arc::ptr_eq(&pending.cancelled, &latest.0));
        assert!(!pending.cancelled.load(Ordering::Relaxed));
        let (closed, job) = request("java");
        assert!(!QUEUE.with_borrow_mut(|queue| queue.enqueue(job)));
        drop(closed);
        assert!(QUEUE.with_borrow_mut(Queue::next).is_none());
        drop(latest);
        assert!(pending.cancelled.load(Ordering::Relaxed));
    }

    #[test]
    fn code_preview_produces_colors_for_highlighted_languages() {
        let samples = [
            ("rust", "// note\nfn main() { let x = \"hello\"; }\n"),
            ("c", "// note\nint main(void) { const char *x = \"hello\"; }\n"),
            ("cpp", "// note\nint main() { auto x = \"hello\"; }\n"),
            ("java", "// note\nclass Demo { String x = \"hello\"; }\n"),
            ("python", "# note\ndef demo():\n    return \"hello\"\n"),
            ("go", "// note\npackage main\nvar x = \"hello\"\n"),
            ("javascript", "// note\nconst x = \"hello\";\n"),
            ("typescript", "// note\nconst x: string = \"hello\";\n"),
            ("bash", "# note\nif true; then printf \"hello\"; fi\n"),
            ("lua", "-- note\nlocal x = \"hello\"\n"),
            ("ruby", "# note\ndef demo; \"hello\"; end\n"),
            ("sql", "-- note\nSELECT 'hello';\n"),
            ("yaml", "# note\nmessage: \"hello\"\n"),
            ("toml", "# note\n[demo]\nmessage = \"hello\"\n"),
            ("css", "/* note */\n.demo { content: 'hello'; }\n"),
            ("diff", "diff --git a/demo b/demo\n--- a/demo\n+++ b/demo\n@@ -1 +1 @@\n-old\n+new\n"),
            ("erb", "<%# note %><%= 'hello' %>\n"),
            ("elixir", "# note\ndefmodule Demo do\n  def message, do: \"hello\"\nend\n"),
            ("html", "<!-- note -->\n<a href=\"/demo\">hello</a>\n"),
            ("kotlin", "// note\nfun message(): String = \"hello\"\n"),
            ("make", "# note\nall:\n\t@echo \"hello\"\n"),
            ("markdown", "# Demo\n\n<!-- note -->\n\n```text\nhello\n```\n"),
            ("php", "<?php\n// note\nfunction demo() { return \"hello\"; }\n"),
            ("scala", "// note\nobject Demo { val message = \"hello\" }\n"),
            ("svelte", "<script>const msg = 'hello';</script>\n<p>{msg}</p>\n"),
            ("zig", "// note\npub fn message() []const u8 { return \"hello\"; }\n"),
            ("xml", "<?xml version=\"1.0\"?>\n<entry key=\"demo\">值</entry>\n"),
            ("json", "{\"message\": \"hello\", \"count\": 2}\n"),
            ("csharp", "// note\npublic class Demo { public string Name { get; set; } }\n"),
            ("tsx", "// note\nexport const Demo = () => <div>hello</div>;\n"),
            ("astro", "<div class=\"demo\">hello</div>\n"),
            ("ejs", "<%# note %><%= 'hello' %>\n"),
            ("jsdoc", "// note\n/** @param {string} message */\nfunction demo(message) { return message; }\n"),
        ];
        for (id, sample) in samples {
            for dark in [false, true] {
                let spans = clip_core::code::highlight(id, sample);
                assert!(!themed_styles(&spans, dark).is_empty(), "{id}: dark={dark}");
            }
        }
    }
}
