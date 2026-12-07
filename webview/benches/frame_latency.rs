use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, TrySendError, channel, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use criterion::{Criterion, SamplingMode, Throughput, criterion_group, criterion_main};
use log::{error, warn};
use webview::{
    ColorScheme, CompositionKind, Embedder, EmbedderConfig, EmbedderSchemeRequest, LayerFrame,
    NavigationCompleted, NavigationCompletion, WebviewId, WebviewProvider,
};

const VIEWPORT: (u32, u32, f32, ColorScheme) = (800, 600, 1.0, ColorScheme::Light);
const TIMEOUT: Duration = Duration::from_secs(30);
const WARMUP_FRAMES: u32 = 30;
const FRAMES: u32 = 60;
const FALLBACK_REFRESH: Duration = Duration::from_micros(16_667);
const PACER_START_TIMEOUT: Duration = Duration::from_secs(2);
/// Hosted runners and OS scheduling produce isolated over-budget frames even
/// when the pipeline keeps up; the run fails when more than this share of
/// frames misses the display budget.
const MAX_MISSED_PERCENT: u64 = 1;

struct Frame {
    received_at: Instant,
    layers: Vec<LayerFrame>,
    animating: bool,
    kind: CompositionKind,
}

enum Event {
    Committed(WebviewId),
    Aborted(String),
    FrameRequested,
    Frame(Frame),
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
        if let Err(error) = self.send(Event::FrameRequested) {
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
        _: WebviewId,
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
        self.send(Event::Frame(frame))
    }
}

#[derive(Clone, Copy)]
struct Tick {
    at: Instant,
    deadline: Duration,
}

// CVDisplayLink delivers ticks on its own thread, so the benchmark needs no
// AppKit run loop; the allow covers that deprecated CoreVideo API.
#[cfg(target_os = "macos")]
#[allow(deprecated)]
mod display_link {
    use std::ffi::c_void;
    use std::ptr::NonNull;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
    use std::time::{Duration, Instant};

    use objc2_core_foundation::CFRetained;
    use objc2_core_video::{
        CVDisplayLink, CVOptionFlags, CVReturn, CVTimeStamp, kCVReturnError, kCVReturnSuccess,
    };

    use log::error;

    use super::Tick;

    struct CallbackState {
        ticks: SyncSender<Tick>,
        missed: Arc<AtomicU64>,
        interval: Duration,
    }

    pub(super) struct DisplayLink {
        link: CFRetained<CVDisplayLink>,
        callback_state: Option<Box<CallbackState>>,
    }

    impl DisplayLink {
        pub(super) fn start(
            default_interval: Duration,
        ) -> Result<(Self, Receiver<Tick>, Arc<AtomicU64>, Duration), String> {
            let mut raw: *mut CVDisplayLink = std::ptr::null_mut();
            // SAFETY: `raw` is a valid out pointer for the created display link.
            let created =
                unsafe { CVDisplayLink::create_with_active_cg_displays(NonNull::from(&mut raw)) };
            if created != kCVReturnSuccess {
                return Err(format!("create_with_active_cg_displays returned {created}"));
            }
            let Some(raw) = NonNull::new(raw) else {
                return Err(String::from(
                    "display link creation returned a null pointer",
                ));
            };
            // SAFETY: creation succeeded and returned a +1 reference, which
            // `CFRetained` takes ownership of.
            let link = unsafe { CFRetained::from_raw(raw) };

            let nominal = link.nominal_output_video_refresh_period();
            let interval = if nominal.timeValue > 0 && nominal.timeScale > 0 {
                Duration::from_secs_f64(nominal.timeValue as f64 / nominal.timeScale as f64)
            } else {
                default_interval
            };

            let (sender, receiver) = sync_channel(1);
            let missed = Arc::new(AtomicU64::new(0));
            let callback_state = Box::new(CallbackState {
                ticks: sender,
                missed: Arc::clone(&missed),
                interval,
            });
            // SAFETY: `callback_state` is a live heap allocation that outlives
            // the callback until `DisplayLink::drop` stops the link, and the
            // callback matches `CVDisplayLinkOutputCallback`.
            let set = unsafe {
                link.set_output_callback(
                    Some(display_link_output),
                    &*callback_state as *const CallbackState as *mut c_void,
                )
            };
            if set != kCVReturnSuccess {
                return Err(format!("set_output_callback returned {set}"));
            }
            let started = link.start();
            if started != kCVReturnSuccess {
                return Err(format!("display link start returned {started}"));
            }

            Ok((
                Self {
                    link,
                    callback_state: Some(callback_state),
                },
                receiver,
                missed,
                interval,
            ))
        }
    }

    impl Drop for DisplayLink {
        fn drop(&mut self) {
            let stopped = self.link.stop();
            if stopped != kCVReturnSuccess {
                error!("[bench] display link stop returned {stopped}");
            }
            if let Some(callback_state) = self.callback_state.take() {
                drop(callback_state);
            }
        }
    }

    unsafe extern "C-unwind" fn display_link_output(
        _link: NonNull<CVDisplayLink>,
        _now: NonNull<CVTimeStamp>,
        _output_time: NonNull<CVTimeStamp>,
        _flags_in: CVOptionFlags,
        _flags_out: NonNull<CVOptionFlags>,
        context: *mut c_void,
    ) -> CVReturn {
        if context.is_null() {
            return kCVReturnError;
        }
        // SAFETY: `context` is the live `CallbackState` pointer installed by
        // `DisplayLink::start`; the link is stopped before that allocation is
        // dropped.
        let state = unsafe { &*(context as *const CallbackState) };
        match state.ticks.try_send(Tick {
            at: Instant::now(),
            deadline: state.interval,
        }) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                state.missed.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
        kCVReturnSuccess
    }
}

struct TimerPacer {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl TimerPacer {
    fn start(interval: Duration) -> (Self, Receiver<Tick>, Arc<AtomicU64>) {
        let (sender, receiver) = sync_channel(1);
        let missed = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread_missed = Arc::clone(&missed);
        let handle = thread::spawn(move || {
            let start = Instant::now();
            let mut index: u32 = 0;
            loop {
                if thread_stop.load(Ordering::Relaxed) {
                    break;
                }
                index += 1;
                let target = start + interval.saturating_mul(index);
                let now = Instant::now();
                if target > now {
                    thread::sleep(target - now);
                }
                if thread_stop.load(Ordering::Relaxed) {
                    break;
                }
                match sender.try_send(Tick {
                    at: Instant::now(),
                    deadline: interval,
                }) {
                    Ok(()) => {}
                    Err(TrySendError::Full(_)) => {
                        thread_missed.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(TrySendError::Disconnected(_)) => break,
                }
            }
        });
        (
            Self {
                stop,
                handle: Some(handle),
            },
            receiver,
            missed,
        )
    }
}

impl Drop for TimerPacer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take()
            && let Err(error) = handle.join()
        {
            error!("[bench] timer pacer thread failed: {error:?}");
        }
    }
}

enum PacerBackend {
    #[cfg(target_os = "macos")]
    DisplayLink(display_link::DisplayLink),
    Timer(TimerPacer),
}

struct Pacer {
    ticks: Receiver<Tick>,
    missed: Arc<AtomicU64>,
    interval: Duration,
    pending: Option<Tick>,
    backend: Option<PacerBackend>,
}

impl Pacer {
    fn start() -> Self {
        #[cfg(target_os = "macos")]
        match display_link::DisplayLink::start(FALLBACK_REFRESH) {
            Ok((display_link, ticks, missed, interval)) => {
                let mut pacer = Self {
                    ticks,
                    missed,
                    interval,
                    pending: None,
                    backend: Some(PacerBackend::DisplayLink(display_link)),
                };
                match pacer.ticks.recv_timeout(PACER_START_TIMEOUT) {
                    Ok(tick) => {
                        println!(
                            "[bench] display link pacing at {:.2} Hz",
                            1.0 / interval.as_secs_f64()
                        );
                        pacer.pending = Some(tick);
                        return pacer;
                    }
                    Err(error) => {
                        warn!(
                            "[bench] display link produced no tick ({error}); falling back to a timer"
                        );
                    }
                }
            }
            Err(error) => {
                warn!("[bench] display link unavailable ({error}); falling back to a timer");
            }
        }
        println!(
            "[bench] timer pacing at {:.2} Hz",
            1.0 / FALLBACK_REFRESH.as_secs_f64()
        );
        let (timer, ticks, missed) = TimerPacer::start(FALLBACK_REFRESH);
        Self {
            ticks,
            missed,
            interval: FALLBACK_REFRESH,
            pending: None,
            backend: Some(PacerBackend::Timer(timer)),
        }
    }

    fn next_tick(&mut self, timeout: Duration) -> Tick {
        if let Some(tick) = self.pending.take() {
            return tick;
        }
        self.ticks
            .recv_timeout(timeout)
            .expect("display pacing stopped")
    }

    /// Counts display ticks that arrived before the frame they could have
    /// driven, and keeps a tick that belongs to the next refresh.
    fn drain_stale(&mut self, frame_received_at: Instant) {
        while let Ok(tick) = self.ticks.try_recv() {
            if tick.at <= frame_received_at {
                self.missed.fetch_add(1, Ordering::Relaxed);
            } else if self.pending.is_none() {
                self.pending = Some(tick);
            } else {
                self.missed.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn take_missed(&self) -> u64 {
        self.missed.swap(0, Ordering::Relaxed)
    }

    /// Drops the ticks queued during warm-up and waits for a fresh one, so the
    /// first measured frame starts from a current display refresh.
    fn resync(&mut self) {
        if let Err(error) = self.ticks.recv_timeout(TIMEOUT) {
            warn!("[bench] no display tick while resyncing: {error}");
        }
        while self.ticks.try_recv().is_ok() {}
        self.pending = None;
        self.missed.store(0, Ordering::Relaxed);
    }
}

impl Drop for Pacer {
    fn drop(&mut self) {
        if let Some(backend) = self.backend.take() {
            match backend {
                #[cfg(target_os = "macos")]
                PacerBackend::DisplayLink(display_link) => drop(display_link),
                PacerBackend::Timer(timer) => drop(timer),
            }
        }
    }
}

fn helpers_directory() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target"))
        .join("release")
}

fn next_frame(events: &Receiver<Event>) -> Frame {
    loop {
        match events.recv_timeout(TIMEOUT).expect("no frame") {
            Event::Frame(frame) => return frame,
            Event::Aborted(message) => panic!("navigation aborted: {message}"),
            Event::Committed(_) | Event::FrameRequested => {}
        }
    }
}

/// Wait for the frame produced after `start`, discarding compositions that
/// completed before the display tick (they belong to an earlier refresh).
fn next_frame_after(events: &Receiver<Event>, start: Instant) -> (Frame, u64) {
    let mut stale = 0;
    loop {
        let frame = next_frame(events);
        if frame.received_at <= start {
            stale += 1;
            continue;
        }
        return (frame, stale);
    }
}

/// Drain compositions already queued, so the next display tick is paired with
/// the frame it produced rather than a leftover from an earlier refresh.
fn drain_frames(events: &Receiver<Event>) -> u64 {
    let mut stale = 0;
    loop {
        match events.try_recv() {
            Ok(Event::Frame(_)) => stale += 1,
            Ok(Event::Aborted(message)) => panic!("navigation aborted: {message}"),
            Ok(Event::Committed(_) | Event::FrameRequested) => {}
            Err(TryRecvError::Empty) => return stale,
            Err(TryRecvError::Disconnected) => panic!("embedder event channel disconnected"),
        }
    }
}

/// Load the page, wait for its animation to start, then let the pipeline settle.
fn warm_up(provider: &WebviewProvider, events: &Receiver<Event>) -> (WebviewId, Pacer) {
    let id = loop {
        match events
            .recv_timeout(TIMEOUT)
            .expect("engine startup stalled")
        {
            Event::Committed(webview_id) => break webview_id,
            Event::Aborted(message) => panic!("navigation aborted: {message}"),
            Event::FrameRequested | Event::Frame(_) => {}
        }
    };
    provider
        .set_traversable_viewport(id, VIEWPORT, 0.0, 0.0)
        .expect("viewport");
    let mut pacer = Pacer::start();
    let mut animated_frames = 0;
    while animated_frames < WARMUP_FRAMES {
        let tick = pacer.next_tick(TIMEOUT);
        provider
            .frame_needed(id, Some(tick.deadline))
            .expect("frame_needed");
        let (frame, stale) = next_frame_after(events, tick.at);
        pacer.missed.fetch_add(stale, Ordering::Relaxed);
        pacer.drain_stale(frame.received_at);
        if frame.animating {
            animated_frames += 1;
        }
    }
    pacer.resync();
    (id, pacer)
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
    let (id, mut pacer) = warm_up(&provider, &events);
    let budget = pacer.interval;

    let mut samples = Vec::new();
    let mut over_budget = 0_u64;
    let mut missed_ticks = 0_u64;
    let mut deadline_frames = 0_u64;
    let mut static_frames = 0_u64;
    let mut unrendered_frames = 0_u64;
    let mut stale_frames = 0_u64;
    let mut worst = Duration::ZERO;
    let mut group = criterion.benchmark_group("frame_needed");
    group
        .sampling_mode(SamplingMode::Flat)
        // The page is warmed before Criterion starts, and Criterion rejects a
        // zero warm-up time; this keeps its warm-up to one paced iteration.
        .warm_up_time(Duration::from_millis(1))
        .sample_size(10)
        .measurement_time(Duration::from_secs(20))
        .throughput(Throughput::Elements(u64::from(FRAMES)));
    group.bench_function("60_frame_animation", |bencher| {
        bencher.iter_custom(|iterations| {
            let mut total = Duration::ZERO;
            for _ in 0..iterations * u64::from(FRAMES) {
                let tick = pacer.next_tick(TIMEOUT);
                let start = tick.at;
                provider
                    .frame_needed(id, Some(tick.deadline))
                    .expect("frame_needed");
                let (frame, stale_before) = next_frame_after(&events, start);
                missed_ticks += stale_before;
                let latency = frame.received_at.duration_since(start);
                if frame.kind != CompositionKind::ContentUpdate {
                    deadline_frames += 1;
                    println!("[bench] deadline composition at sample {}", samples.len());
                }
                if !frame.animating {
                    static_frames += 1;
                }
                if frame.kind == CompositionKind::ContentUpdate
                    && !frame.layers.iter().any(|layer| layer.frame.is_some())
                {
                    unrendered_frames += 1;
                }
                if latency > budget {
                    println!(
                        "[bench] over budget at sample {}: {latency:?}",
                        samples.len()
                    );
                    over_budget += 1;
                    worst = worst.max(latency);
                }
                samples.push(latency);
                total += latency;
                pacer.drain_stale(frame.received_at);
                missed_ticks += pacer.take_missed();
                stale_frames += drain_frames(&events);
            }
            total
        })
    });
    group.finish();
    let total_frames = samples.len() as u64;
    assert!(total_frames > 0, "the benchmark measured no frames");
    let allowed_misses = (total_frames * MAX_MISSED_PERCENT / 100).max(1);
    report_distribution(samples);
    println!(
        "frames over budget: {over_budget}, missed display ticks: {missed_ticks}, deadline compositions: {deadline_frames}, stale compositions: {stale_frames}, static frames: {static_frames}, unrendered frames: {unrendered_frames}, worst frame: {worst:?}, allowed misses: {allowed_misses} ({MAX_MISSED_PERCENT}%)"
    );
    assert!(
        over_budget <= allowed_misses,
        "{over_budget} frames exceeded the {budget:?} display budget (worst {worst:?}, allowed {allowed_misses})"
    );
    assert!(
        missed_ticks <= allowed_misses,
        "{missed_ticks} display refreshes arrived before their frame completed (allowed {allowed_misses})"
    );
    assert!(
        deadline_frames <= allowed_misses,
        "{deadline_frames} frames missed their composition deadline (allowed {allowed_misses})"
    );
    assert_eq!(
        static_frames, 0,
        "{static_frames} frames were not animating"
    );
    assert_eq!(
        unrendered_frames, 0,
        "{unrendered_frames} frames re-rendered no layer"
    );
}

/// Print the spread of single-frame latencies from the benchmark run.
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
