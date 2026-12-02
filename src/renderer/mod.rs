//! Rendering backends.
//!
//! Scenes produce [`DisplayList`]s (pixel-space Bézier paths with style). A [`Renderer`]
//! rasterizes batches of them into RGBA8 frames:
//! - [`cpu::CpuRenderer`]: one frame per core in parallel (rayon), on tiny-skia or (feature
//!   `vello`) vello_cpu, choosing per frame by measured speed.
//! - `gpu::GpuRenderer` (feature `gpu`): wgpu + lyon tessellation, 4× MSAA.

pub mod cpu;
#[cfg(feature = "gpu")]
pub mod gpu;
#[cfg(feature = "vello")]
pub(crate) mod vello;

use std::sync::Arc;

use anyhow::Result;

use crate::events::Events;
use crate::mobject::ImageRef;

/// One closed or open path of connected cubic BÃ©ziers in pixel space.
#[derive(Clone, Debug, PartialEq)]
pub struct PxSubpath {
    /// Where the path starts, in pixels.
    pub start: [f32; 2],
    /// `[control1, control2, end]` per cubic.
    pub curves: Vec<[[f32; 2]; 3]>,
    /// Whether the path is closed back to `start`.
    pub closed: bool,
}

/// A linear gradient in pixel space. Straight (non-premultiplied) RGBA stops, positions `0..=1`.
#[derive(Clone, Debug, PartialEq)]
pub struct PxGradient {
    /// Where the gradient line starts, in pixels.
    pub start: [f32; 2],
    /// Where the gradient line ends, in pixels.
    pub end: [f32; 2],
    /// `(position, straight RGBA)` stops, ordered by position.
    pub stops: Vec<(f32, [f32; 4])>,
}

/// A soft drop shadow in pixel space, drawn outside the path's outline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PxShadow {
    /// Straight RGBA; the alpha is the strength at the shadow's densest.
    pub color: [f32; 4],
    /// Offset in pixels (x right, y down).
    pub offset: [f32; 2],
    /// Blur standard deviation in pixels.
    pub sigma: f32,
}

/// A styled path, or an image, in pixel space.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct DrawPath {
    /// The outlines (one or more) the fill and stroke apply to.
    pub subpaths: Vec<PxSubpath>,
    /// Straight (non-premultiplied) RGBA.
    pub fill: Option<[f32; 4]>,
    /// RGBA and width in pixels.
    pub stroke: Option<([f32; 4], f32)>,
    /// A raster image drawn instead of fill and stroke.
    pub image: Option<DrawImage>,
    /// Non-zero winding fill (default even-odd).
    pub nonzero: bool,
    /// Replaces the solid `fill` colour when set (`fill` still says the path is filled).
    pub gradient: Option<PxGradient>,
    /// Drop shadow outside the outline, drawn before the path.
    pub shadow: Option<PxShadow>,
    /// Blur (standard deviation in pixels) of everything already drawn, inside the outline; 0 = none.
    pub backdrop_blur: f32,
    /// Clip rectangle `[left, top, right, bottom]` in pixels.
    pub clip: Option<[f32; 4]>,
}

impl DrawPath {
    /// Whether this item needs the reference (tiny-skia) rasterizer: images and the effects above.
    pub fn needs_reference(&self) -> bool {
        self.image.is_some()
            || self.gradient.is_some()
            || self.shadow.is_some()
            || self.backdrop_blur > 0.0
            || self.clip.is_some()
    }
}

/// A raster image placed by an affine map from image pixels to frame pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct DrawImage {
    /// The decoded image.
    pub image: ImageRef,
    /// `[sx, ky, kx, sy, tx, ty]`: image pixel `(u, v)` lands on
    /// `(sx·u + kx·v + tx, ky·u + sy·v + ty)`.
    pub transform: [f32; 6],
    /// Opacity in `[0, 1]`.
    pub opacity: f32,
}

/// Paths shared across frames (the scene's background layer). Renderers may cache
/// the rasterized result by pointer, so an unchanged layer costs one copy per frame.
#[derive(Clone, Debug)]
pub struct Layer(pub Arc<Vec<DrawPath>>);

impl PartialEq for Layer {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || *self.0 == *other.0
    }
}

/// Everything drawn in one frame, in pixel space.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayList {
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Opaque background color as straight RGBA (alpha is 1).
    pub background: [f32; 4],
    /// Drawn first, above the background color (grid paper, backdrops).
    pub background_layer: Option<Layer>,
    /// The scene's paths in draw order, above the background layer.
    pub items: Vec<DrawPath>,
}

impl DisplayList {
    /// Whether any item (including the background layer) is an image.
    pub fn has_images(&self) -> bool {
        let layer = self.background_layer.as_ref().map(|l| l.0.as_slice()).unwrap_or(&[]);
        layer.iter().chain(&self.items).any(|i| i.image.is_some())
    }

    /// Whether any item is an image or uses a gradient, shadow, backdrop blur or clip. Such frames
    /// are drawn by tiny-skia only (the vello and GPU renderers hand them over), so all
    /// renderers produce the same pixels for them.
    pub fn needs_reference(&self) -> bool {
        self.all_items().any(DrawPath::needs_reference)
    }

    /// Every item in draw order: background layer, then the scene.
    pub fn all_items(&self) -> impl Iterator<Item = &DrawPath> {
        let layer = self.background_layer.as_ref().map(|l| l.0.as_slice()).unwrap_or(&[]);
        layer.iter().chain(&self.items)
    }
}

/// Recycles frame buffers, so a long render does not allocate (and free, on another
/// thread) several megabytes per frame.
///
/// Buffers are plain `Vec<u8>`s moved in and out by value, so a buffer in the pool is never
/// referenced elsewhere. Contents are unspecified: callers overwrite every byte.
#[derive(Clone, Default)]
pub struct FramePool(Arc<std::sync::Mutex<Idle>>);

#[derive(Default)]
struct Idle {
    buffers: Vec<Vec<u8>>,
    bytes: usize,
}

impl FramePool {
    /// Most buffers kept; extra ones are freed.
    const MAX_KEPT: usize = 128;
    /// Most bytes kept idle. A buffer that does not fit is freed, so a renderer that never
    /// takes from the pool cannot make it grow.
    const MAX_KEPT_BYTES: usize = 256 << 20;

    /// An empty pool.
    pub fn new() -> Self {
        Self::default()
    }

    /// A buffer of exactly `len` bytes with unspecified contents. Only a pooled buffer of
    /// that exact size is reused (frames and their converted form have different sizes and
    /// must not stand in for each other).
    pub fn take(&self, len: usize) -> Vec<u8> {
        let reused = {
            let mut pool = self.0.lock().unwrap_or_else(|e| e.into_inner());
            let found = pool.buffers.iter().rposition(|b| b.len() == len);
            found.map(|i| {
                pool.bytes -= len;
                pool.buffers.swap_remove(i)
            })
        };
        reused.unwrap_or_else(|| vec![0; len])
    }

    /// Hand a buffer back for reuse.
    pub fn put(&self, buf: Vec<u8>) {
        if buf.is_empty() {
            return;
        }
        let mut pool = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if pool.buffers.len() < Self::MAX_KEPT && pool.bytes + buf.len() <= Self::MAX_KEPT_BYTES {
            pool.bytes += buf.len();
            pool.buffers.push(buf);
        }
    }

    /// Hand back a shared buffer. Only the last holder to call this recycles it: while
    /// another reference exists the buffer stays where it is.
    pub fn put_shared(&self, buf: Arc<Vec<u8>>) {
        if let Some(buf) = Arc::into_inner(buf) {
            self.put(buf);
        }
    }

    /// Buffers currently waiting for reuse.
    pub fn idle(&self) -> usize {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).buffers.len()
    }

    /// Bytes held by those buffers.
    pub fn idle_bytes(&self) -> usize {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).bytes
    }
}

/// A rasterized frame after its per-frame post-processing (see [`Renderer::render_batch_with`]).
#[non_exhaustive]
pub enum Frame {
    /// Plain RGBA8, for writers that take it as is.
    Rgba(Vec<u8>),
    /// Converted by the writer's [`FramePreparer`](crate::output::FramePreparer). `rgba` is
    /// kept for the one frame per batch the pipeline needs as RGBA (the last frame).
    Prepared {
        /// The converted frame.
        data: Vec<u8>,
        /// The original RGBA8 frame, kept for the last frame of a batch (the pipeline needs it as RGBA).
        rgba: Option<Vec<u8>>,
    },
}

/// Post-processing applied to each rasterized frame, given its index in the batch.
pub type FrameFinisher<'a> = dyn Fn(usize, Vec<u8>) -> Result<Frame> + Sync + 'a;

/// A rasterizing backend. Implementations turn batches of [`DisplayList`]s into RGBA8 frames; the pipeline calls them from one thread.
pub trait Renderer: Send {
    /// Short name of the backend for logs and events, e.g. `tiny-skia`.
    fn name(&self) -> String;
    /// Rasterize frames into tightly packed RGBA8 buffers, in order.
    fn render_batch(&mut self, frames: &[&DisplayList]) -> Result<Vec<Vec<u8>>>;
    /// How many frames to hand over at once.
    fn batch_size(&self) -> usize;
    /// Rasterize frames and run `finish` on each as soon as it is ready, in parallel, so a
    /// frame's memory can be released (or shrunk by colour conversion) while other frames
    /// are still being drawn. The default rasterizes everything first.
    fn render_batch_with(&mut self, frames: &[&DisplayList], finish: &FrameFinisher) -> Result<Vec<Frame>> {
        use rayon::prelude::*;
        let raw = self.render_batch(frames)?;
        raw.into_par_iter().enumerate().map(|(i, f)| finish(i, f)).collect()
    }
    /// Draw frame buffers from `pool` instead of allocating them.
    fn use_pool(&mut self, _pool: FramePool) {}
}

/// Which backend [`create`] builds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RendererKind {
    /// Hardware GPU if one is found, otherwise CPU.
    Auto,
    /// The CPU rasterizer that measures fastest (tiny-skia or vello, per frame).
    Cpu,
    /// tiny-skia only: the reference rasterizer, deterministic output.
    Skia,
    /// vello_cpu only (frames with images still go to tiny-skia).
    Vello,
    /// The wgpu renderer; an error if no usable GPU adapter is found.
    Gpu,
}

impl std::str::FromStr for RendererKind {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        match s.to_ascii_lowercase().as_str() {
            "auto" => Ok(RendererKind::Auto),
            "cpu" | "cairo" => Ok(RendererKind::Cpu),
            "skia" | "tiny-skia" => Ok(RendererKind::Skia),
            "vello" => Ok(RendererKind::Vello),
            "gpu" | "opengl" | "wgpu" => Ok(RendererKind::Gpu),
            _ => anyhow::bail!("unknown renderer '{s}' (expected auto, cpu, skia, vello or gpu)"),
        }
    }
}

/// Pick a backend.
///
/// `Auto` probes for a hardware adapter (software adapters like WARP/llvmpipe are
/// rejected). If one exists, the first batches of the scene are timed on both backends
/// and the faster one is kept: on many-core CPUs tiny-skia often beats GPU readback for
/// light 2D scenes, while heavy or high-resolution scenes favour the GPU.
/// An explicit `Gpu` request fails loudly if no usable adapter exists.
///
/// `events` receives a `warning` when the GPU probe fails and a `renderer` event when
/// auto calibration settles on a backend.
pub fn create(kind: RendererKind, width: u32, height: u32, events: Events) -> Result<Box<dyn Renderer>> {
    match kind {
        RendererKind::Cpu => Ok(Box::new(cpu::CpuRenderer::new())),
        RendererKind::Skia => Ok(Box::new(cpu::CpuRenderer::with_raster(cpu::Raster::Skia))),
        #[cfg(feature = "vello")]
        RendererKind::Vello => Ok(Box::new(cpu::CpuRenderer::with_raster(cpu::Raster::Vello))),
        #[cfg(not(feature = "vello"))]
        RendererKind::Vello => {
            anyhow::bail!("vello renderer requested but manim was built without the `vello` feature")
        }
        #[cfg(feature = "gpu")]
        RendererKind::Gpu => Ok(Box::new(gpu::GpuRenderer::new(width, height, false)?)),
        #[cfg(not(feature = "gpu"))]
        RendererKind::Gpu => {
            let _ = (width, height);
            anyhow::bail!("GPU renderer requested but manim was built without the `gpu` feature")
        }
        // Below 1080p the CPU rasterizes in well under a millisecond per frame, so the
        // ~0.3 s GPU initialization can't pay for itself.
        RendererKind::Auto if (width as u64 * height as u64) < 1920 * 1080 => Ok(Box::new(cpu::CpuRenderer::new())),
        #[cfg(feature = "gpu")]
        RendererKind::Auto => Ok(Box::new(AutoRenderer::new(width, height, events))),
        #[cfg(not(feature = "gpu"))]
        RendererKind::Auto => {
            let _ = events;
            Ok(Box::new(cpu::CpuRenderer::new()))
        }
    }
}

/// The GPU side of [`AutoRenderer`]: opened only when the CPU looks slow enough to lose.
#[cfg(feature = "gpu")]
enum GpuSlot {
    Unopened,
    Open(Box<gpu::GpuRenderer>),
    Unavailable,
}

/// Renders on the CPU, and opens the GPU only when the CPU's first timed batch is slower
/// than the GPU has ever been on this machine. Then it times both on live batches and
/// commits to the faster.
///
/// Opening a GPU costs ~0.3 s, and on many-core CPUs it rarely wins at 1080p: a frame's
/// readback alone takes longer than the CPU needs to draw a light 2D scene. The GPU's best
/// time per megapixel is kept in `gpu-floor.json` under [`cache_dir`](crate::config::cache_dir)
/// so later runs can skip it outright.
#[cfg(feature = "gpu")]
pub struct AutoRenderer {
    cpu: cpu::CpuRenderer,
    gpu: GpuSlot,
    width: u32,
    height: u32,
    /// Best seconds-per-frame observed for (cpu, gpu).
    best: [f64; 2],
    trials: [u32; 2],
    choice: Option<usize>,
    events: Events,
    /// The pipeline's frame pool, handed to the GPU when it opens.
    pool: Option<FramePool>,
}

#[cfg(feature = "gpu")]
impl AutoRenderer {
    /// Batches smaller than this are too noisy to time.
    const MIN_FRAMES: usize = 8;
    const TRIALS: u32 = 2;

    /// A CPU renderer that may open a GPU for `width`×`height` frames. Calibration progress is reported through `events`.
    pub fn new(width: u32, height: u32, events: Events) -> Self {
        AutoRenderer {
            cpu: cpu::CpuRenderer::new(),
            gpu: GpuSlot::Unopened,
            width,
            height,
            best: [f64::INFINITY; 2],
            trials: [0; 2],
            choice: None,
            events,
            pool: None,
        }
    }

    fn megapixels(&self) -> f64 {
        self.width as f64 * self.height as f64 / 1e6
    }

    fn warn(&self, message: String) {
        self.events.emit("warning", serde_json::json!({ "message": message }), || Some(format!("manim: {message}")));
    }

    /// Open the GPU now; on failure the CPU is chosen for good.
    fn open_gpu(&mut self) {
        match gpu::GpuRenderer::new(self.width, self.height, true) {
            Ok(mut g) => {
                if let Some(pool) = &self.pool {
                    g.use_pool(pool.clone());
                }
                self.gpu = GpuSlot::Open(Box::new(g));
            }
            Err(e) => {
                self.gpu = GpuSlot::Unavailable;
                self.choice = Some(0);
                self.warn(format!("GPU unavailable ({e:#}); using CPU renderer"));
            }
        }
    }

    fn run(&mut self, which: usize, frames: &[&DisplayList]) -> Result<Vec<Vec<u8>>> {
        let GpuSlot::Open(gpu) = &mut self.gpu else { return self.cpu.render_batch(frames) };
        if which == 0 {
            return self.cpu.render_batch(frames);
        }
        match gpu.render_batch(frames) {
            Ok(out) => Ok(out),
            Err(e) => {
                // A failing GPU (driver error, device lost, out of memory) must not end the
                // render: switch to the CPU for good and redo this batch there.
                self.gpu = GpuSlot::Unavailable;
                self.choice = Some(0);
                self.warn(format!("GPU failed ({e:#}); continuing on the CPU renderer"));
                self.cpu.render_batch(frames)
            }
        }
    }

    /// Commit to `choice` (0 CPU, 1 GPU) and report it. `gpu_ms` is absent when the GPU was never opened.
    fn settle(&mut self, choice: usize, gpu_ms: Option<f64>) {
        self.choice = Some(choice);
        let cpu_ms = self.best[0] * 1e3;
        let (kind, name) = match (choice, &self.gpu) {
            (1, GpuSlot::Open(g)) => ("gpu", g.name()),
            _ => ("cpu", self.cpu.name()),
        };
        let mut event = serde_json::json!({ "renderer": name, "kind": kind, "cpu_ms_per_frame": cpu_ms });
        if let Some(g) = gpu_ms {
            event["gpu_ms_per_frame"] = g.into();
        }
        let upper = kind.to_ascii_uppercase();
        self.events.emit("renderer", event, || {
            Some(match gpu_ms {
                Some(g) => format!("manim: auto renderer measured CPU {cpu_ms:.2} ms/frame, GPU {g:.2} ms/frame → using {upper}"),
                None => format!(
                    "manim: auto renderer measured CPU {cpu_ms:.2} ms/frame, faster than this GPU has been → using {upper}"
                ),
            })
        });
    }
}

#[cfg(feature = "gpu")]
impl Renderer for AutoRenderer {
    fn name(&self) -> String {
        match (self.choice, &self.gpu) {
            (Some(1), GpuSlot::Open(g)) => format!("auto → {}", g.name()),
            (Some(_), _) => format!("auto → {}", self.cpu.name()),
            (None, GpuSlot::Open(g)) => format!("auto, calibrating: {} vs {}", self.cpu.name(), g.name()),
            (None, _) => format!("auto, calibrating: {} vs GPU", self.cpu.name()),
        }
    }

    fn batch_size(&self) -> usize {
        // Read once when the pipeline is planned, before the GPU opens: size for both.
        gpu::BATCH.max(self.cpu.batch_size())
    }

    fn use_pool(&mut self, pool: FramePool) {
        if let GpuSlot::Open(g) = &mut self.gpu {
            g.use_pool(pool.clone());
        }
        self.cpu.use_pool(pool.clone());
        self.pool = Some(pool);
    }

    fn render_batch_with(&mut self, frames: &[&DisplayList], finish: &FrameFinisher) -> Result<Vec<Frame>> {
        // Once the CPU has won, it can finish each frame as it goes. While calibrating (and
        // on the GPU) the whole batch is timed as one, then finished.
        if self.choice == Some(0) {
            return self.cpu.render_batch_with(frames, finish);
        }
        use rayon::prelude::*;
        let raw = self.render_batch(frames)?;
        raw.into_par_iter().enumerate().map(|(i, f)| finish(i, f)).collect()
    }

    fn render_batch(&mut self, frames: &[&DisplayList]) -> Result<Vec<Vec<u8>>> {
        if let Some(c) = self.choice {
            return self.run(c, frames);
        }
        if frames.len() < Self::MIN_FRAMES {
            return self.cpu.render_batch(frames);
        }
        let which = match self.gpu {
            // The first timed batch runs on the CPU.
            GpuSlot::Unopened if self.trials[0] == 0 => 0,
            // If it beat the GPU's best time on this machine, the GPU is never opened.
            GpuSlot::Unopened => {
                let floor = GpuFloor::load(&GpuFloor::path()).map(|f| f * self.megapixels());
                if floor.is_some_and(|f| self.best[0] <= f) {
                    self.settle(0, None);
                    return self.cpu.render_batch(frames);
                }
                self.open_gpu();
                if self.choice.is_some() {
                    return self.cpu.render_batch(frames);
                }
                1
            }
            // Alternate GPU, CPU, GPU, CPU...
            _ if self.trials[1] <= self.trials[0] => 1,
            _ => 0,
        };
        let t = std::time::Instant::now();
        let out = self.run(which, frames)?;
        if self.choice.is_some() {
            return Ok(out); // the GPU failed and was dropped mid-calibration
        }
        let per_frame = t.elapsed().as_secs_f64() / frames.len() as f64;
        self.best[which] = self.best[which].min(per_frame);
        self.trials[which] += 1;
        if self.trials.iter().all(|&n| n >= Self::TRIALS) {
            GpuFloor::record(&GpuFloor::path(), self.best[1] / self.megapixels());
            let c = if self.best[1] < self.best[0] { 1 } else { 0 };
            self.settle(c, Some(self.best[1] * 1e3));
        }
        Ok(out)
    }
}

/// The fastest the GPU has rendered a frame on this machine, in seconds per megapixel, kept
/// across runs in the cache directory. Losing it only costs one GPU calibration.
#[cfg(feature = "gpu")]
#[derive(serde::Serialize, serde::Deserialize)]
struct GpuFloor {
    seconds_per_megapixel: f64,
}

#[cfg(feature = "gpu")]
impl GpuFloor {
    fn path() -> std::path::PathBuf {
        crate::config::cache_dir().join("gpu-floor.json")
    }

    fn load(path: &std::path::Path) -> Option<f64> {
        let f: GpuFloor = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        (f.seconds_per_megapixel.is_finite() && f.seconds_per_megapixel > 0.0).then_some(f.seconds_per_megapixel)
    }

    /// Keep the smaller of the stored and the measured time (best effort).
    fn record(path: &std::path::Path, seconds_per_megapixel: f64) {
        if !(seconds_per_megapixel.is_finite() && seconds_per_megapixel > 0.0)
            || Self::load(path).is_some_and(|f| f <= seconds_per_megapixel)
        {
            return;
        }
        let Ok(json) = serde_json::to_vec(&GpuFloor { seconds_per_megapixel }) else { return };
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(path));
        // Write then rename so a concurrent reader never sees half a file.
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        if std::fs::write(&tmp, json).is_ok() && std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

/// Describe the GPU adapters wgpu can see (for `--gpu-info`).
pub fn gpu_report() -> String {
    #[cfg(feature = "gpu")]
    {
        gpu::adapter_report()
    }
    #[cfg(not(feature = "gpu"))]
    {
        "built without the `gpu` feature".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "gpu")]
    #[test]
    fn gpu_floor_keeps_the_fastest_time_and_ignores_garbage() {
        let dir = std::env::temp_dir().join(format!("manim-gpu-floor-{}", std::process::id()));
        let path = dir.join("nested").join("gpu-floor.json");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(GpuFloor::load(&path), None);
        GpuFloor::record(&path, 0.002);
        assert_eq!(GpuFloor::load(&path), Some(0.002));
        GpuFloor::record(&path, 0.003); // slower: kept the old one
        assert_eq!(GpuFloor::load(&path), Some(0.002));
        GpuFloor::record(&path, 0.001);
        assert_eq!(GpuFloor::load(&path), Some(0.001));
        for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            GpuFloor::record(&path, bad);
        }
        assert_eq!(GpuFloor::load(&path), Some(0.001));
        std::fs::write(&path, b"{not json").unwrap();
        assert_eq!(GpuFloor::load(&path), None);
        std::fs::write(&path, br#"{"seconds_per_megapixel":-3}"#).unwrap();
        assert_eq!(GpuFloor::load(&path), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pool_reuses_buffers_by_size() {
        let pool = FramePool::new();
        let a = pool.take(100);
        assert_eq!(a.len(), 100);
        let ptr = a.as_ptr();
        pool.put(a);
        assert_eq!(pool.idle(), 1);
        let b = pool.take(100); // the same size gets the same buffer back
        assert_eq!((b.len(), b.as_ptr()), (100, ptr));
        assert_eq!((pool.idle(), pool.idle_bytes()), (0, 0));
        pool.put(b);
        let c = pool.take(80); // a different size never reuses it (YUV must not take an RGBA frame)
        assert_eq!(c.len(), 80);
        assert_ne!(c.as_ptr(), ptr);
        assert_eq!((pool.idle(), pool.idle_bytes()), (1, 100));
    }

    #[test]
    fn pool_is_capped_in_bytes() {
        let pool = FramePool::new();
        let big = FramePool::MAX_KEPT_BYTES / 4 + 1;
        for _ in 0..10 {
            pool.put(vec![0; big]); // a renderer that never takes: nothing piles up
        }
        assert_eq!(pool.idle(), 3);
        assert!(pool.idle_bytes() <= FramePool::MAX_KEPT_BYTES);
    }

    #[test]
    fn shared_buffers_are_only_recycled_by_the_last_holder() {
        let pool = FramePool::new();
        let shared = Arc::new(vec![7u8; 16]);
        let other = shared.clone();
        pool.put_shared(shared);
        assert_eq!(pool.idle(), 0, "still referenced: must not be handed out");
        assert_eq!(other[0], 7);
        let fresh = pool.take(16);
        assert_ne!(fresh.as_ptr(), other.as_ptr());
        pool.put_shared(other);
        assert_eq!(pool.idle(), 1, "the last holder recycles it");
    }

    #[test]
    fn pool_is_bounded() {
        let pool = FramePool::new();
        for _ in 0..FramePool::MAX_KEPT + 10 {
            pool.put(vec![0; 8]);
        }
        assert_eq!(pool.idle(), FramePool::MAX_KEPT);
        pool.put(Vec::new()); // empty buffers are not worth keeping
        assert_eq!(pool.idle(), FramePool::MAX_KEPT);
    }
}
