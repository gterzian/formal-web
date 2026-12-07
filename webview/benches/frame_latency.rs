use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use criterion::{Criterion, SamplingMode, Throughput, criterion_group, criterion_main};
use log::error;
use webview::{
    ColorScheme, CompositionKind, Embedder, EmbedderConfig, EmbedderSchemeRequest, LayerFrame,
    NavigationCompleted, NavigationCompletion, WebviewId, WebviewProvider,
};

const VIEWPORT: (u32, u32, f32, ColorScheme) = (800, 600, 1.0, ColorScheme::Light);
const DISPLAY_DEADLINE: Duration = Duration::from_millis(500);
const TIMEOUT: Duration = Duration::from_secs(5);
const QUIET: Duration = Duration::from_millis(200);
const FRAMES: u32 = 60;

struct Frame {
    received_at: Instant,
    layers: Vec<LayerFrame>,
    animating: bool,
    kind: CompositionKind,
}

enum Event {
    Committed(WebviewId),
    Aborted(String),
    FrameRequested(WebviewId),
    Frame(WebviewId, Frame),
}

struct BenchEmbedder(Sender<Event>);

impl BenchEmbedder {
    fn send(&self, event: Event) -> Result<(), String> {
        self.0.send(event).map_err(|error| error.to_string())
    }
}

impl Embedder for BenchEmbedder {
    fn navigation_requested(&self, _: WebviewId, _: String) -> Result<(), String> {
        Ok(())
    }
    fn navigation_completed(&self, completed: NavigationCompleted) -> Result<(), String> {
        self.send(match completed.status {
            NavigationCompletion::Committed { .. } => Event::Committed(completed.webview_id),
            NavigationCompletion::Aborted { message } => Event::Aborted(message),
        })
    }
    fn new_webview(&self, _: WebviewId, _: String) -> Result<(), String> {
        Ok(())
    }
    fn request_next_frame(&self, webview_id: WebviewId) {
        if let Err(error) = self.send(Event::FrameRequested(webview_id)) {
            error!("failed to forward frame request for webview {webview_id:?}: {error}");
        }
    }
    fn viewport_scale_factor(&self) -> f32 {
        VIEWPORT.2
    }
    fn window_viewport_snapshot(&self) -> Option<(u32, u32, f32, ColorScheme)> {
        Some(VIEWPORT)
    }
    fn clipboard_set_text(&self, _: String) {}
    fn embedder_scheme_fetch(&self, _: WebviewId, _: EmbedderSchemeRequest) {}
    fn host_message(&self, _: WebviewId, _: String, _: String) -> Result<(), String> {
        Ok(())
    }
    fn title_changed(&self, _: WebviewId, _: String) -> Result<(), String> {
        Ok(())
    }
    fn new_web_content_layers(
        &self,
        webview_id: WebviewId,
        layers: Vec<LayerFrame>,
        animating: bool,
        kind: CompositionKind,
    ) -> Result<(), String> {
        let received_at = Instant::now();
        let frame = Frame {
            received_at,
            layers,
            animating,
            kind,
        };
        self.send(Event::Frame(webview_id, frame))
    }
}

fn helpers_directory() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target"))
        .join("release")
}

fn request(provider: &WebviewProvider, id: WebviewId) {
    provider
        .frame_needed(id, Some(DISPLAY_DEADLINE))
        .expect("frame_needed");
}

/// Load the page, run it until frames flow steadily, then let the pipeline go idle.
fn warm_up(provider: &WebviewProvider, events: &Receiver<Event>) -> WebviewId {
    let mut id = None;
    let mut frames = 0;
    while frames < 30 {
        match events
            .recv_timeout(TIMEOUT)
            .expect("engine startup stalled")
        {
            Event::Committed(webview_id) => {
                id = Some(webview_id);
                provider
                    .set_traversable_viewport(webview_id, VIEWPORT, 0.0, 0.0)
                    .expect("viewport");
                request(provider, webview_id);
            }
            Event::FrameRequested(webview_id) => request(provider, webview_id),
            Event::Frame(webview_id, frame) => {
                if id.is_some() && frame.animating {
                    frames += 1;
                }
                request(provider, webview_id);
            }
            Event::Aborted(message) => panic!("navigation aborted: {message}"),
        }
    }
    while events.recv_timeout(QUIET).is_ok() {}
    id.expect("committed webview")
}

fn next_frame(events: &Receiver<Event>) -> Frame {
    loop {
        match events.recv_timeout(TIMEOUT).expect("no frame") {
            Event::Frame(_, frame) => return frame,
            Event::Aborted(message) => panic!("navigation aborted: {message}"),
            _ => {}
        }
    }
}

fn measure_one(provider: &WebviewProvider, events: &Receiver<Event>, id: WebviewId) -> Duration {
    let start = Instant::now();
    request(provider, id);
    let frame = next_frame(events);
    assert_eq!(frame.kind, CompositionKind::ContentUpdate);
    assert!(frame.animating, "animation loop stopped");
    assert!(
        frame.layers.iter().any(|layer| layer.frame.is_some()),
        "no layer was re-rendered"
    );
    frame.received_at.duration_since(start)
    // Dropping `frame` releases its surface handles.
}

fn frame_latency(criterion: &mut Criterion) {
    let page = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("benches/frame_latency.html")
        .canonicalize()
        .expect("test page");
    let (sender, events) = channel();
    let provider = WebviewProvider::new(
        Arc::new(BenchEmbedder(sender)),
        None,
        EmbedderConfig {
            extensions_directory: Some(helpers_directory()),
            ..Default::default()
        },
    )
    .expect("engine");
    provider
        .set_default_viewport(Some(VIEWPORT))
        .expect("viewport");
    provider
        .start(Some(&format!("file://{}", page.display())), Vec::new())
        .expect("start");
    let id = warm_up(&provider, &events);

    // An idle pipeline stays silent until asked.
    assert!(
        events.recv_timeout(QUIET).is_err(),
        "pipeline is still busy"
    );

    let mut samples = Vec::new();
    let mut group = criterion.benchmark_group("frame_needed");
    group
        .sampling_mode(SamplingMode::Flat)
        .sample_size(10)
        .measurement_time(Duration::from_secs(20))
        .throughput(Throughput::Elements(u64::from(FRAMES)));
    group.bench_function("60_frame_animation", |bencher| {
        bencher.iter_custom(|iterations| {
            let mut total = Duration::ZERO;
            for _ in 0..iterations * u64::from(FRAMES) {
                let latency = measure_one(&provider, &events, id);
                samples.push(latency);
                total += latency;
            }
            total
        })
    });
    group.finish();
    report_distribution(samples);
}

/// Print the spread of single-frame latencies from the measured iterations.
fn report_distribution(mut samples: Vec<Duration>) {
    if samples.is_empty() {
        return;
    }
    samples.sort();
    let sample_at = |percent: usize| samples[(samples.len() - 1) * percent / 100];
    println!(
        "per frame: p50 {:?}, p95 {:?}, p99 {:?}, max {:?}",
        sample_at(50),
        sample_at(95),
        sample_at(99),
        sample_at(100)
    );
}

criterion_group!(benches, frame_latency);
criterion_main!(benches);
