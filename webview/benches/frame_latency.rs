use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, TrySendError, channel, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use codspeed::walltime_results::WalltimeBenchmark;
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
/// Timing gates are enforced only on dedicated hardware; hosted runners print
/// the counts because their scheduling noise produces isolated misses.
const STRICT_TIMING_ENV: &str = "FORMAL_WEB_BENCH_STRICT_TIMING";
/// CI fails when more than this percentage of frames miss the display budget.
const MAX_MISSED_PERCENT_ENV: &str = "FORMAL_WEB_BENCH_MAX_MISSED_PERCENT";
/// CI fails when the p99 frame latency exceeds this many milliseconds.
const MAX_P99_MS_ENV: &str = "FORMAL_WEB_BENCH_MAX_P99_MS";
const METRIC_NAME: &str = "frame_needed/60_frame_animation";

struct Frame {
    received_at: Instant,
    layers: Vec<LayerFrame>,
    animating: bool,
    kind: CompositionKind,
}

#[derive(Clone, Copy, Default)]
struct Distribution {
    p50: Duration,
    p95: Duration,
    p99: Duration,
    max: Duration,
}

enum Event {
    Committed(WebviewId),
    Aborted(String),
    Failed(String),
    FrameRequested,
    Frame(Frame),
}

fn must<T, E: std::fmt::Display>(result: Result<T, E>, action: &str) -> T {
    match result {
        Ok(value) => value,
        Err(error) => {
            error!("{action}: {error}");
            panic!("{action}: {error}");
        }
    }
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
    fn host_message(&self, _: WebviewId, _: String, body: String) -> Result<(), String> {
        self.send(Event::Failed(body))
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
            if let Some(callback_state) = self.callback_state.take() {
                if stopped == kCVReturnSuccess {
                    drop(callback_state);
                } else {
                    error!("[bench] display link stop returned {stopped}; leaking callback state");
                    std::mem::forget(callback_state);
                }
            } else if stopped != kCVReturnSuccess {
                error!("[bench] display link stop returned {stopped}");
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
        must(self.ticks.recv_timeout(timeout), "display pacing stopped")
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

    /// Drops queued ticks and waits for a fresh one, so the next frame starts
    /// from a current display refresh. Drained ticks count as missed refreshes.
    fn resync(&mut self) {
        if let Err(error) = self.ticks.recv_timeout(TIMEOUT) {
            warn!("[bench] no display tick while resyncing: {error}");
        }
        while self.ticks.try_recv().is_ok() {
            self.missed.fetch_add(1, Ordering::Relaxed);
        }
        self.pending = None;
    }

    fn reset_missed(&self) {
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
        match must(events.recv_timeout(TIMEOUT), "no frame") {
            Event::Frame(frame) => return frame,
            Event::Aborted(message) => panic!("navigation aborted: {message}"),
            Event::Failed(message) => panic!("benchmark page failed: {message}"),
            Event::Committed(_) | Event::FrameRequested => {}
        }
    }
}

/// Wait for the first ContentUpdate or Deadline produced after `start`.
/// Out-of-band compositions and frames from an earlier refresh are discarded.
fn next_cycle_frame(events: &Receiver<Event>, start: Instant) -> (Frame, u64) {
    let mut stale = 0;
    loop {
        let frame = next_frame(events);
        if frame.received_at <= start || frame.kind == CompositionKind::OutOfBand {
            stale += 1;
            continue;
        }
        return (frame, stale);
    }
}

/// A Deadline composition settles a cycle before content's frame arrives. Wait
/// for that late ContentUpdate so it cannot be paired with a later display tick.
fn wait_for_content_update(events: &Receiver<Event>) -> Frame {
    loop {
        let frame = next_frame(events);
        if frame.kind == CompositionKind::ContentUpdate {
            return frame;
        }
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
            Ok(Event::Failed(message)) => panic!("benchmark page failed: {message}"),
            Ok(Event::Committed(_) | Event::FrameRequested) => {}
            Err(TryRecvError::Empty) => return stale,
            Err(TryRecvError::Disconnected) => panic!("embedder event channel disconnected"),
        }
    }
}

/// Load the page, wait for its animation to start, then let the pipeline settle.
fn warm_up(provider: &WebviewProvider, events: &Receiver<Event>) -> (WebviewId, Pacer) {
    let id = loop {
        match must(events.recv_timeout(TIMEOUT), "engine startup stalled") {
            Event::Committed(webview_id) => break webview_id,
            Event::Aborted(message) => panic!("navigation aborted: {message}"),
            Event::Failed(message) => panic!("benchmark page failed: {message}"),
            Event::FrameRequested | Event::Frame(_) => {}
        }
    };
    must(
        provider.set_traversable_viewport(id, VIEWPORT, 0.0, 0.0),
        "viewport",
    );
    let mut pacer = Pacer::start();
    let mut animated_frames = 0;
    while animated_frames < WARMUP_FRAMES {
        let tick = pacer.next_tick(TIMEOUT);
        must(
            provider.frame_needed(id, Some(tick.deadline)),
            "frame_needed",
        );
        let (frame, stale) = next_cycle_frame(events, tick.at);
        pacer.missed.fetch_add(stale, Ordering::Relaxed);
        pacer.drain_stale(frame.received_at);
        if frame.animating {
            animated_frames += 1;
        }
    }
    pacer.resync();
    pacer.reset_missed();
    (id, pacer)
}

fn frame_latency(criterion: &mut Criterion) {
    let page = must(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("benches/frame_latency.html")
            .canonicalize(),
        "test page",
    );
    let (sender, events) = channel();
    let provider = must(
        WebviewProvider::new(
            Arc::new(BenchEmbedder(sender)),
            None,
            EmbedderConfig {
                extensions_directory: Some(helpers_directory()),
                ..Default::default()
            },
        ),
        "engine",
    );
    must(provider.set_default_viewport(Some(VIEWPORT)), "viewport");
    must(
        provider.start(Some(&format!("file://{}", page.display())), Vec::new()),
        "start",
    );
    let (id, mut pacer) = warm_up(&provider, &events);
    let budget = pacer.interval;
    let strict_timing = std::env::var_os(STRICT_TIMING_ENV).is_some();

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
        .measurement_time(Duration::from_secs(10))
        .throughput(Throughput::Elements(u64::from(FRAMES)));
    group.bench_function("60_frame_animation", |bencher| {
        bencher.iter_custom(|iterations| {
            let mut total = Duration::ZERO;
            for _ in 0..iterations * u64::from(FRAMES) {
                let tick = pacer.next_tick(TIMEOUT);
                let start = Instant::now();
                must(
                    provider.frame_needed(id, Some(tick.deadline)),
                    "frame_needed",
                );
                let (frame, stale_before) = next_cycle_frame(&events, start);
                stale_frames += stale_before;
                if frame.kind != CompositionKind::ContentUpdate {
                    deadline_frames += 1;
                    println!("[bench] deadline composition at sample {}", samples.len());
                    let late = wait_for_content_update(&events);
                    pacer.drain_stale(late.received_at);
                    missed_ticks += pacer.take_missed();
                    stale_frames += drain_frames(&events);
                    pacer.resync();
                    missed_ticks += pacer.take_missed();
                    continue;
                }
                let latency = frame.received_at.duration_since(start);
                if !frame.animating {
                    static_frames += 1;
                }
                if !frame
                    .layers
                    .iter()
                    .any(|layer| layer.topology.parent.is_none() && layer.frame.is_some())
                {
                    unrendered_frames += 1;
                }
                worst = worst.max(latency);
                if latency > budget {
                    println!(
                        "[bench] over budget at sample {}: {latency:?}",
                        samples.len()
                    );
                    over_budget += 1;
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
    assert!(!samples.is_empty(), "the benchmark measured no frames");
    let total_frames = samples.len() as u64;
    let distribution = report_distribution(samples);
    emit_latency_metric(&format!("{METRIC_NAME}/p99"), distribution.p99);
    emit_latency_metric(&format!("{METRIC_NAME}/max"), distribution.max);
    println!(
        "frames over budget: {over_budget}, missed display ticks: {missed_ticks}, deadline compositions: {deadline_frames}, stale compositions: {stale_frames}, static frames: {static_frames}, unrendered frames: {unrendered_frames}, worst frame: {worst:?}, strict timing: {strict_timing}"
    );
    let max_missed_percent = optional_env_u64(MAX_MISSED_PERCENT_ENV);
    let max_p99_ms = optional_env_f64(MAX_P99_MS_ENV);
    println!("timing limits: max missed {max_missed_percent:?}%, max p99 {max_p99_ms:?} ms");
    assert_eq!(
        static_frames, 0,
        "{static_frames} frames were not animating"
    );
    assert_eq!(
        unrendered_frames, 0,
        "{unrendered_frames} frames re-rendered no root layer"
    );
    if strict_timing {
        assert_eq!(
            over_budget, 0,
            "{over_budget} frames exceeded the {budget:?} display budget (worst {worst:?})"
        );
        assert_eq!(
            missed_ticks, 0,
            "{missed_ticks} display refreshes arrived before their frame completed"
        );
        assert_eq!(
            deadline_frames, 0,
            "{deadline_frames} frames missed their composition deadline"
        );
    }
    if let Some(percent) = max_missed_percent {
        let allowed = total_frames * percent / 100;
        assert!(
            over_budget <= allowed,
            "{over_budget} frames exceeded the {budget:?} display budget (allowed {allowed}, {percent}%)"
        );
        assert!(
            missed_ticks <= allowed,
            "{missed_ticks} display refreshes were missed (allowed {allowed}, {percent}%)"
        );
        assert!(
            deadline_frames <= allowed,
            "{deadline_frames} frames missed their composition deadline (allowed {allowed}, {percent}%)"
        );
    }
    if let Some(ms) = max_p99_ms {
        let limit = Duration::from_secs_f64(ms / 1000.0);
        assert!(
            distribution.p99 <= limit,
            "p99 frame latency {:?} exceeds the {limit:?} limit",
            distribution.p99
        );
    }
}

/// Print the spread of single-frame latencies from the benchmark run.
fn report_distribution(mut samples: Vec<Duration>) -> Distribution {
    if samples.is_empty() {
        return Distribution::default();
    }
    samples.sort();
    let sample_at = |percent: usize| samples[(samples.len() - 1) * percent / 100];
    let distribution = Distribution {
        p50: sample_at(50),
        p95: sample_at(95),
        p99: sample_at(99),
        max: sample_at(100),
    };
    println!(
        "per frame: p50 {:?}, p95 {:?}, p99 {:?}, max {:?}",
        distribution.p50, distribution.p95, distribution.p99, distribution.max
    );
    distribution
}

/// CodSpeed's walltime UI only shows benchmark timings, so publish the tail
/// latencies as their own benchmarks next to the summed latency benchmark.
fn emit_latency_metric(name: &str, value: Duration) {
    WalltimeBenchmark::collect_raw_walltime_results(
        "criterion",
        name.to_owned(),
        name.to_owned(),
        vec![1],
        vec![value.as_nanos()],
        None,
    );
}

fn optional_env_u64(name: &str) -> Option<u64> {
    std::env::var(name).ok().map(|value| {
        value
            .parse()
            .unwrap_or_else(|error| panic!("{name} must be an integer: {error}"))
    })
}

fn optional_env_f64(name: &str) -> Option<f64> {
    std::env::var(name).ok().map(|value| {
        value
            .parse()
            .unwrap_or_else(|error| panic!("{name} must be a number: {error}"))
    })
}

criterion_group!(benches, frame_latency);
criterion_main!(benches);
