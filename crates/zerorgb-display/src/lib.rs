//! zerorgb display pipeline: turns user media (still images, animated GIFs, solid colors) into
//! frames a device screen accepts.
//!
//! Steps for every frame: flatten transparency onto black, rotate clockwise, fit to the panel
//! (`cover` / `contain` / `stretch`), resize, encode in the panel's [`ImageFormat`]. JPEG output
//! lowers its quality until the frame fits `DisplayInfo::max_bytes`.
//!
//! The crate has no threads and no device access. The runtime calls it from a helper thread
//! (never from a device worker) and the `plugin_run` harness calls the very same functions, so
//! plugin authors see exactly the bytes the app would send.

mod font;
mod gauge;
mod glyphs;
mod panel;

pub use font::has_system_font;
pub use gauge::{
    default_gauge_label, preview_gauge_jpeg, render_gauge, FrameCache, GaugeCache, GaugeKey,
    GaugeParams, GaugeRenderer, GAUGE_CACHE_CAP, MAX_BACKGROUND_FRAMES,
};
pub use panel::{preview_panel_jpeg, render_panel, PanelKey, PanelParams, PanelRenderer};

use image::codecs::gif::GifDecoder;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::{self, FilterType};
use image::{
    AnimationDecoder, DynamicImage, ImageDecoder, ImageReader, Limits, Rgb as ImgRgb, RgbImage,
    RgbaImage,
};
use std::io::{BufReader, Cursor};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use zerorgb_core::display::{DisplayInfo, EncodedImage, FitMode, ImageFormat};
use zerorgb_core::Rgb;

/// Largest accepted source image edge in pixels.
pub const MAX_SOURCE_EDGE: u32 = 16_384;
/// Memory cap for the decoded-source side of an image (`image` crate allocation limit).
const MAX_DECODE_ALLOC: u64 = 512 * 1024 * 1024;
/// Default cap for the encoded frames of one animation.
pub const DEFAULT_CACHE_LIMIT: usize = 64 * 1024 * 1024;
/// Animations with more frames than this fall back to their first frame.
pub const MAX_FRAMES: usize = 2000;
/// JPEG qualities tried in order until a frame fits `max_bytes`.
const JPEG_QUALITIES: [u8; 7] = [90, 80, 70, 60, 50, 40, 30];
/// GIF frame delays below this are treated as 100 ms, like browsers do.
const MIN_GIF_DELAY: Duration = Duration::from_millis(20);
const DEFAULT_GIF_DELAY: Duration = Duration::from_millis(100);

#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("cannot read {path}: {message}")]
    Io { path: String, message: String },
    #[error("cannot decode image: {0}")]
    Decode(String),
    #[error("{0}")]
    Invalid(String),
    #[error("frame is {size} bytes, more than the display accepts ({max}), even at the lowest JPEG quality")]
    TooLarge { size: usize, max: u32 },
    #[error("cancelled")]
    Cancelled,
}

impl From<RenderError> for zerorgb_core::Error {
    fn from(e: RenderError) -> Self {
        match e {
            RenderError::Io { .. } => zerorgb_core::Error::NotFound(e.to_string()),
            RenderError::Invalid(_) | RenderError::Decode(_) | RenderError::TooLarge { .. } => {
                zerorgb_core::Error::InvalidArgument(e.to_string())
            }
            RenderError::Cancelled => zerorgb_core::Error::Other(e.to_string()),
        }
    }
}

pub type Result<T, E = RenderError> = std::result::Result<T, E>;

/// One encoded frame of rendered media plus how long it stays on screen.
#[derive(Debug, Clone)]
pub struct MediaFrame {
    pub image: Arc<EncodedImage>,
    /// Display time before the next frame; already capped to the display's `max_fps`.
    /// Meaningless for still images.
    pub delay: Duration,
}

/// Result of [`render_media`].
#[derive(Debug, Clone)]
pub struct RenderedMedia {
    /// Never empty. A single entry for still images.
    pub frames: Vec<MediaFrame>,
    /// More than one frame: the caller should loop through `frames` honoring each `delay`.
    pub animated: bool,
    /// Set when an animation had to be replaced by its first frame.
    pub warning: Option<String>,
}

/// Knobs of [`render_media_with`].
#[derive(Debug, Clone)]
pub struct MediaOptions {
    /// Cap for the total encoded size of one animation.
    pub cache_limit: usize,
}

impl Default for MediaOptions {
    fn default() -> Self {
        Self {
            cache_limit: DEFAULT_CACHE_LIMIT,
        }
    }
}

// ------------------------------------------------------------------------------------------
// Sources
// ------------------------------------------------------------------------------------------

type FrameIter = Box<dyn Iterator<Item = Result<(RgbImage, Duration)>>>;

fn limits() -> Limits {
    let mut l = Limits::default();
    l.max_image_width = Some(MAX_SOURCE_EDGE);
    l.max_image_height = Some(MAX_SOURCE_EDGE);
    l.max_alloc = Some(MAX_DECODE_ALLOC);
    l
}

fn decode_err(e: impl std::fmt::Display) -> RenderError {
    RenderError::Decode(e.to_string())
}

/// Composite onto black; the panel has no alpha channel.
fn flatten(img: RgbaImage) -> RgbImage {
    let (w, h) = img.dimensions();
    let mut out = RgbImage::new(w, h);
    for (src, dst) in img.pixels().zip(out.pixels_mut()) {
        let a = u32::from(src.0[3]);
        let mix = |c: u8| ((u32::from(c) * a + 127) / 255) as u8;
        *dst = ImgRgb([mix(src.0[0]), mix(src.0[1]), mix(src.0[2])]);
    }
    out
}

/// Open `path` as a lazily decoded frame sequence. Stills yield exactly one frame with zero delay.
fn open_source(path: &Path) -> Result<FrameIter> {
    let io_err = |e: std::io::Error| RenderError::Io {
        path: path.display().to_string(),
        message: e.to_string(),
    };
    let file = std::fs::File::open(path).map_err(io_err)?;
    let mut reader = ImageReader::new(BufReader::new(file))
        .with_guessed_format()
        .map_err(io_err)?;
    reader.limits(limits());
    match reader.format() {
        Some(image::ImageFormat::Gif) => {
            let file = std::fs::File::open(path).map_err(io_err)?;
            let mut decoder = GifDecoder::new(BufReader::new(file)).map_err(decode_err)?;
            decoder.set_limits(limits()).map_err(decode_err)?;
            let frames = decoder.into_frames().map(|f| {
                let frame = f.map_err(decode_err)?;
                let (n, d) = frame.delay().numer_denom_ms();
                let delay = Duration::from_secs_f64(f64::from(n) / f64::from(d.max(1)) / 1000.0);
                Ok((flatten(frame.into_buffer()), delay))
            });
            Ok(Box::new(frames))
        }
        Some(_) => {
            let mut decoder = reader.into_decoder().map_err(decode_err)?;
            let orientation = decoder.orientation().map_err(decode_err)?;
            let mut img = DynamicImage::from_decoder(decoder).map_err(decode_err)?;
            img.apply_orientation(orientation);
            Ok(Box::new(std::iter::once(Ok((
                flatten(img.into_rgba8()),
                Duration::ZERO,
            )))))
        }
        None => Err(RenderError::Decode(
            "unknown image format (supported: JPEG, PNG, GIF)".into(),
        )),
    }
}

// ------------------------------------------------------------------------------------------
// Geometry
// ------------------------------------------------------------------------------------------

/// Is `rotation` one of 0, 90, 180, 270?
pub fn valid_rotation(rotation: u16) -> bool {
    matches!(rotation, 0 | 90 | 180 | 270)
}

fn rotate(img: RgbImage, rotation: u16) -> RgbImage {
    match rotation {
        90 => imageops::rotate90(&img),
        180 => imageops::rotate180(&img),
        270 => imageops::rotate270(&img),
        _ => img,
    }
}

/// Rotate clockwise by `rotation` degrees, then fit `src` to `width` x `height`.
pub fn fit_image(
    src: RgbImage,
    width: u32,
    height: u32,
    fit: FitMode,
    rotation: u16,
    filter: FilterType,
) -> RgbImage {
    let src = rotate(src, rotation);
    let (sw, sh) = src.dimensions();
    if (sw, sh) == (width, height) {
        return src;
    }
    match fit {
        FitMode::Stretch => imageops::resize(&src, width, height, filter),
        FitMode::Cover => {
            // Crop the source to the panel's aspect ratio (centered), then scale.
            let (cw, ch) = if u64::from(sw) * u64::from(height) > u64::from(sh) * u64::from(width) {
                (
                    ((u64::from(sh) * u64::from(width)) / u64::from(height)).max(1) as u32,
                    sh,
                )
            } else {
                (
                    sw,
                    ((u64::from(sw) * u64::from(height)) / u64::from(width)).max(1) as u32,
                )
            };
            let (x, y) = ((sw - cw.min(sw)) / 2, (sh - ch.min(sh)) / 2);
            let cropped = imageops::crop_imm(&src, x, y, cw.min(sw), ch.min(sh)).to_image();
            imageops::resize(&cropped, width, height, filter)
        }
        FitMode::Contain => {
            let scale = (f64::from(width) / f64::from(sw)).min(f64::from(height) / f64::from(sh));
            let nw = ((f64::from(sw) * scale).round() as u32).clamp(1, width);
            let nh = ((f64::from(sh) * scale).round() as u32).clamp(1, height);
            let scaled = imageops::resize(&src, nw, nh, filter);
            let mut canvas = RgbImage::new(width, height);
            imageops::replace(
                &mut canvas,
                &scaled,
                i64::from((width - nw) / 2),
                i64::from((height - nh) / 2),
            );
            canvas
        }
    }
}

// ------------------------------------------------------------------------------------------
// Encoding
// ------------------------------------------------------------------------------------------

/// Encode an image that already has the panel's size.
pub fn encode(info: &DisplayInfo, img: &RgbImage) -> Result<EncodedImage> {
    debug_assert_eq!(img.dimensions(), (info.width, info.height));
    let data = match info.format {
        ImageFormat::Jpeg => encode_jpeg(img, info.max_bytes)?,
        ImageFormat::Rgb888 => check_size(img.as_raw().clone(), info.max_bytes)?,
        ImageFormat::Rgb565Le => {
            let raw: Vec<u8> = img
                .pixels()
                .flat_map(|p| {
                    let [r, g, b] = p.0;
                    let v =
                        (u16::from(r >> 3) << 11) | (u16::from(g >> 2) << 5) | u16::from(b >> 3);
                    v.to_le_bytes()
                })
                .collect();
            check_size(raw, info.max_bytes)?
        }
    };
    Ok(EncodedImage {
        format: info.format,
        width: info.width,
        height: info.height,
        data,
    })
}

fn check_size(data: Vec<u8>, max: Option<u32>) -> Result<Vec<u8>> {
    match max {
        Some(max) if data.len() > max as usize => Err(RenderError::TooLarge {
            size: data.len(),
            max,
        }),
        _ => Ok(data),
    }
}

fn encode_jpeg(img: &RgbImage, max_bytes: Option<u32>) -> Result<Vec<u8>> {
    let mut last = 0usize;
    for q in JPEG_QUALITIES {
        let mut out = Vec::with_capacity(32 * 1024);
        let (w, h) = (
            u16::try_from(img.width()).map_err(decode_err)?,
            u16::try_from(img.height()).map_err(decode_err)?,
        );
        jpeg_encoder::Encoder::new(&mut out, q)
            .encode(img.as_raw(), w, h, jpeg_encoder::ColorType::Rgb)
            .map_err(decode_err)?;
        match max_bytes {
            Some(max) if out.len() > max as usize => last = out.len(),
            _ => return Ok(out),
        }
    }
    Err(RenderError::TooLarge {
        size: last,
        max: max_bytes.unwrap_or(0),
    })
}

/// Solid color frame (also used for "off": black).
pub fn render_solid(info: &DisplayInfo, color: Rgb) -> Result<EncodedImage> {
    let img = RgbImage::from_pixel(info.width, info.height, ImgRgb([color.r, color.g, color.b]));
    encode(info, &img)
}

// ------------------------------------------------------------------------------------------
// Media
// ------------------------------------------------------------------------------------------

/// Frame interval for a display: never faster than `max_fps`.
fn min_interval(info: &DisplayInfo) -> Duration {
    Duration::from_secs_f64(1.0 / f64::from(info.max_fps.max(1)))
}

fn check_args(info: &DisplayInfo, rotation: u16) -> Result<()> {
    if !valid_rotation(rotation) {
        return Err(RenderError::Invalid(format!(
            "rotation must be 0, 90, 180 or 270, got {rotation}"
        )));
    }
    if info.width == 0 || info.height == 0 {
        return Err(RenderError::Invalid("display has no size".into()));
    }
    Ok(())
}

/// Decode `path` and encode it for `info`. Same as [`render_media_with`] with default options and
/// no cancellation.
pub fn render_media(
    info: &DisplayInfo,
    path: &Path,
    fit: FitMode,
    rotation: u16,
) -> Result<RenderedMedia> {
    render_media_with(info, path, fit, rotation, &MediaOptions::default(), &|| {
        false
    })
}

/// Decode `path` (still image or animated GIF; animations are decoded frame by frame so the
/// source never sits in memory completely) and encode every frame for `info`.
///
/// * `cancel` is polled between frames; returning `true` aborts with [`RenderError::Cancelled`].
/// * Frame delays are capped to the display's `max_fps`; zero / tiny GIF delays count as 100 ms.
/// * When the encoded animation would exceed `options.cache_limit` (or [`MAX_FRAMES`]), the result
///   is the first frame only and `warning` says so.
pub fn render_media_with(
    info: &DisplayInfo,
    path: &Path,
    fit: FitMode,
    rotation: u16,
    options: &MediaOptions,
    cancel: &dyn Fn() -> bool,
) -> Result<RenderedMedia> {
    check_args(info, rotation)?;
    let interval = min_interval(info);
    // The panel may be mounted rotated: fit to the size the viewer sees, then turn the result
    // into the panel's native orientation.
    let offset = info.rotation_offset % 360;
    let (fit_w, fit_h) = if offset % 180 == 90 {
        (info.height, info.width)
    } else {
        (info.width, info.height)
    };
    let mut frames: Vec<MediaFrame> = Vec::new();
    let mut total = 0usize;
    let mut warning = None;
    for item in open_source(path)? {
        if cancel() {
            return Err(RenderError::Cancelled);
        }
        let (src, delay) = item?;
        // Lanczos is worth it for a still; animations use the cheaper triangle filter.
        let filter = if frames.is_empty() {
            FilterType::Lanczos3
        } else {
            FilterType::Triangle
        };
        let fitted = rotate(fit_image(src, fit_w, fit_h, fit, rotation, filter), offset);
        let encoded = encode(info, &fitted)?;
        total += encoded.data.len();
        let delay = if delay < MIN_GIF_DELAY {
            DEFAULT_GIF_DELAY
        } else {
            delay
        }
        .max(interval);
        frames.push(MediaFrame {
            image: Arc::new(encoded),
            delay,
        });
        if total > options.cache_limit || frames.len() > MAX_FRAMES {
            warning = Some(format!(
                "animation is too large to cache (limit {} MB / {MAX_FRAMES} frames), showing its first frame only",
                options.cache_limit / (1024 * 1024)
            ));
            frames.truncate(1);
            break;
        }
    }
    if frames.is_empty() {
        return Err(RenderError::Decode("image has no frames".into()));
    }
    let animated = frames.len() > 1;
    Ok(RenderedMedia {
        frames,
        animated,
        warning,
    })
}

/// Small JPEG preview of what the panel will show for `path` (first frame of animations):
/// the fitted and rotated image scaled so its longer edge is at most `max_edge`.
pub fn render_preview_jpeg(
    info: &DisplayInfo,
    path: &Path,
    fit: FitMode,
    rotation: u16,
    max_edge: u32,
) -> Result<Vec<u8>> {
    check_args(info, rotation)?;
    let scale = (f64::from(max_edge.max(16)) / f64::from(info.width.max(info.height))).min(1.0);
    let w = ((f64::from(info.width) * scale).round() as u32).max(1);
    let h = ((f64::from(info.height) * scale).round() as u32).max(1);
    let (src, _) = open_source(path)?
        .next()
        .ok_or_else(|| RenderError::Decode("image has no frames".into()))??;
    let img = fit_image(src, w, h, fit, rotation, FilterType::Triangle);
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut Cursor::new(&mut out), 80)
        .encode_image(&img)
        .map_err(decode_err)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Delay, Frame, Rgba};
    use zerorgb_core::display::DisplayShape;

    fn info(w: u32, h: u32, format: ImageFormat, max_bytes: Option<u32>) -> DisplayInfo {
        DisplayInfo {
            id: "lcd".into(),
            name: "LCD".into(),
            width: w,
            height: h,
            shape: DisplayShape::Rect,
            format,
            max_fps: 20,
            max_bytes,
            has_brightness: false,
            keepalive_ms: None,
            rotation_offset: 0,
        }
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "zerorgb-display-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Red left half, blue right half.
    fn halves(w: u32, h: u32) -> RgbImage {
        RgbImage::from_fn(w, h, |x, _| {
            if x < w / 2 {
                ImgRgb([255, 0, 0])
            } else {
                ImgRgb([0, 0, 255])
            }
        })
    }

    fn near(p: &ImgRgb<u8>, want: [u8; 3]) -> bool {
        p.0.iter().zip(want).all(|(a, b)| a.abs_diff(b) < 8)
    }

    #[test]
    fn cover_crops_contain_letterboxes_stretch_fills() {
        let src = halves(200, 100); // landscape
        let cover = fit_image(
            src.clone(),
            100,
            100,
            FitMode::Cover,
            0,
            FilterType::Triangle,
        );
        assert_eq!(cover.dimensions(), (100, 100));
        assert!(
            near(cover.get_pixel(10, 50), [255, 0, 0])
                && near(cover.get_pixel(90, 50), [0, 0, 255])
        );

        let contain = fit_image(
            src.clone(),
            100,
            100,
            FitMode::Contain,
            0,
            FilterType::Triangle,
        );
        assert_eq!(contain.dimensions(), (100, 100));
        assert!(
            near(contain.get_pixel(50, 5), [0, 0, 0]),
            "top letterbox is black"
        );
        assert!(near(contain.get_pixel(10, 50), [255, 0, 0]));

        let stretch = fit_image(src, 50, 100, FitMode::Stretch, 0, FilterType::Triangle);
        assert_eq!(stretch.dimensions(), (50, 100));
        assert!(
            near(stretch.get_pixel(5, 50), [255, 0, 0])
                && near(stretch.get_pixel(45, 50), [0, 0, 255])
        );
    }

    #[test]
    fn rotation_is_clockwise_and_applied_before_fit() {
        // Left half red; rotating 90 degrees clockwise puts the left half on top.
        let out = fit_image(
            halves(100, 50),
            50,
            100,
            FitMode::Cover,
            90,
            FilterType::Triangle,
        );
        assert_eq!(out.dimensions(), (50, 100));
        assert!(near(out.get_pixel(25, 10), [255, 0, 0]));
        assert!(near(out.get_pixel(25, 90), [0, 0, 255]));
        let out = fit_image(
            halves(100, 50),
            100,
            50,
            FitMode::Cover,
            180,
            FilterType::Triangle,
        );
        assert!(near(out.get_pixel(10, 25), [0, 0, 255]));
    }

    #[test]
    fn raw_formats_have_exact_sizes() {
        let img = RgbImage::from_pixel(4, 2, ImgRgb([255, 128, 0]));
        let rgb = encode(&info(4, 2, ImageFormat::Rgb888, None), &img).unwrap();
        assert_eq!(rgb.data.len(), 4 * 2 * 3);
        assert_eq!(&rgb.data[..3], &[255, 128, 0]);
        let r565 = encode(&info(4, 2, ImageFormat::Rgb565Le, None), &img).unwrap();
        assert_eq!(r565.data.len(), 4 * 2 * 2);
        // 255,128,0 -> r5=31, g6=32, b5=0 -> 0xFC00 | 0x0400... computed explicitly
        let want = (31u16 << 11) | (32 << 5);
        assert_eq!(&r565.data[..2], &want.to_le_bytes());
        assert!(matches!(
            encode(&info(4, 2, ImageFormat::Rgb888, Some(10)), &img),
            Err(RenderError::TooLarge { size: 24, max: 10 })
        ));
    }

    #[test]
    fn jpeg_quality_steps_down_to_fit() {
        // Noise compresses badly, so the 90 quality frame is large.
        let noise = RgbImage::from_fn(200, 200, |x, y| {
            let v = (x.wrapping_mul(2654435761) ^ y.wrapping_mul(40503)).wrapping_mul(2246822519);
            ImgRgb([(v >> 8) as u8, (v >> 16) as u8, (v >> 24) as u8])
        });
        let big = encode(&info(200, 200, ImageFormat::Jpeg, None), &noise).unwrap();
        assert_eq!(&big.data[..2], &[0xFF, 0xD8], "JPEG SOI");
        let limit = (big.data.len() * 3 / 4) as u32;
        let small = encode(&info(200, 200, ImageFormat::Jpeg, Some(limit)), &noise).unwrap();
        assert!(small.data.len() <= limit as usize && small.data.len() < big.data.len());
        assert!(matches!(
            encode(&info(200, 200, ImageFormat::Jpeg, Some(100)), &noise),
            Err(RenderError::TooLarge { .. })
        ));
    }

    #[test]
    fn solid_color_matches_format() {
        let e = render_solid(&info(8, 8, ImageFormat::Rgb888, None), Rgb::new(1, 2, 3)).unwrap();
        assert_eq!((e.width, e.height, e.data.len()), (8, 8, 192));
        assert_eq!(&e.data[..3], &[1, 2, 3]);
    }

    #[test]
    fn still_png_with_alpha_flattens_onto_black() {
        let dir = temp_dir("png");
        let path = dir.join("a.png");
        let mut img = RgbaImage::new(2, 2);
        img.put_pixel(0, 0, Rgba([255, 255, 255, 255]));
        img.put_pixel(1, 0, Rgba([255, 255, 255, 0]));
        img.save(&path).unwrap();
        let m = render_media(
            &info(2, 2, ImageFormat::Rgb888, None),
            &path,
            FitMode::Stretch,
            0,
        )
        .unwrap();
        assert!(!m.animated && m.frames.len() == 1);
        let d = &m.frames[0].image.data;
        assert_eq!(&d[0..3], &[255, 255, 255]);
        assert_eq!(&d[3..6], &[0, 0, 0], "transparent pixel becomes black");
        std::fs::remove_dir_all(dir).ok();
    }

    fn write_gif(path: &Path, frames: usize, delay_ms: u32) {
        let mut enc = GifEncoder::new(std::fs::File::create(path).unwrap());
        enc.set_repeat(Repeat::Infinite).unwrap();
        for i in 0..frames {
            let shade = (i * 40) as u8;
            let img = RgbaImage::from_pixel(16, 16, Rgba([shade, 0, 255 - shade, 255]));
            enc.encode_frame(Frame::from_parts(
                img,
                0,
                0,
                Delay::from_numer_denom_ms(delay_ms, 1),
            ))
            .unwrap();
        }
    }

    #[test]
    fn gif_frames_keep_delays_capped_by_fps() {
        let dir = temp_dir("gif");
        let path = dir.join("a.gif");
        write_gif(&path, 4, 100);
        let i = info(32, 32, ImageFormat::Jpeg, None);
        let m = render_media(&i, &path, FitMode::Cover, 0).unwrap();
        assert!(m.animated);
        assert_eq!(m.frames.len(), 4);
        assert!(m
            .frames
            .iter()
            .all(|f| f.delay == Duration::from_millis(100)));

        // 10 ms (browser rule: 100 ms) and a display that cannot go below 200 ms per frame.
        write_gif(&path, 3, 10);
        let mut slow = i.clone();
        slow.max_fps = 5;
        let m = render_media(&slow, &path, FitMode::Cover, 0).unwrap();
        assert!(m
            .frames
            .iter()
            .all(|f| f.delay == Duration::from_millis(200)));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn oversized_animation_falls_back_to_first_frame() {
        let dir = temp_dir("gifcap");
        let path = dir.join("a.gif");
        write_gif(&path, 6, 100);
        let i = info(32, 32, ImageFormat::Rgb888, None); // 3072 bytes per frame
        let opts = MediaOptions {
            cache_limit: 3072 * 3,
        };
        let m = render_media_with(&i, &path, FitMode::Cover, 0, &opts, &|| false).unwrap();
        assert!(!m.animated && m.frames.len() == 1);
        assert!(m.warning.is_some());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn cancel_and_errors() {
        let dir = temp_dir("err");
        let path = dir.join("a.gif");
        write_gif(&path, 3, 100);
        let i = info(16, 16, ImageFormat::Jpeg, None);
        assert!(matches!(
            render_media_with(
                &i,
                &path,
                FitMode::Cover,
                0,
                &MediaOptions::default(),
                &|| true
            ),
            Err(RenderError::Cancelled)
        ));
        assert!(matches!(
            render_media(&i, &dir.join("missing.png"), FitMode::Cover, 0),
            Err(RenderError::Io { .. })
        ));
        let junk = dir.join("junk.png");
        std::fs::write(&junk, b"not an image").unwrap();
        assert!(matches!(
            render_media(&i, &junk, FitMode::Cover, 0),
            Err(RenderError::Decode(_))
        ));
        assert!(matches!(
            render_media(&i, &path, FitMode::Cover, 45),
            Err(RenderError::Invalid(_))
        ));
        std::fs::remove_dir_all(dir).ok();
    }

    /// Run with `cargo test -p zerorgb-display --release -- --ignored --nocapture timing`.
    #[test]
    #[ignore]
    fn timing_report() {
        let dir = temp_dir("timing");
        let photo = RgbImage::from_fn(4000, 3000, |x, y| {
            let n = (x.wrapping_mul(2654435761) ^ y.wrapping_mul(40503)) >> 24;
            ImgRgb([
                ((x / 16) as u8).wrapping_add(n as u8 / 8),
                ((y / 12) as u8),
                (((x + y) / 24) as u8),
            ])
        });
        let path = dir.join("photo.png");
        photo.save(&path).unwrap();
        for (w, h, fit) in [
            (400, 400, FitMode::Cover),
            (480, 1920, FitMode::Cover),
            (480, 1920, FitMode::Contain),
        ] {
            let i = info(w, h, ImageFormat::Jpeg, None);
            let t = std::time::Instant::now();
            let m = render_media(&i, &path, fit, 0).unwrap();
            println!(
                "{w}x{h} {fit:?}: 4000x3000 PNG -> JPEG {} bytes in {:?}",
                m.frames[0].image.data.len(),
                t.elapsed()
            );
            // Pipeline stages with the 12 MP source already decoded.
            for filter in [FilterType::Lanczos3, FilterType::Triangle] {
                let t = std::time::Instant::now();
                let fitted = fit_image(photo.clone(), w, h, fit, 0, filter);
                let fit_time = t.elapsed();
                let t = std::time::Instant::now();
                let e = encode(&i, &fitted).unwrap();
                println!(
                    "    {filter:?}: fit {fit_time:?}, JPEG encode {:?} ({} bytes)",
                    t.elapsed(),
                    e.data.len()
                );
            }
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn preview_is_a_small_jpeg() {
        let dir = temp_dir("preview");
        let path = dir.join("a.png");
        halves(300, 200).save(&path).unwrap();
        let i = info(480, 1920, ImageFormat::Jpeg, None);
        let jpeg = render_preview_jpeg(&i, &path, FitMode::Contain, 0, 200).unwrap();
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
        let decoded = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (50, 200));
        std::fs::remove_dir_all(dir).ok();
    }
}

#[cfg(test)]
mod rotation_offset_tests {
    use super::*;
    use zerorgb_core::display::DisplayShape;

    /// A panel mounted turned 90° clockwise gets frames pre-rotated by its offset (270°), so a
    /// red top-left marker ends up in the panel's native bottom-left... i.e. upright for the viewer.
    #[test]
    fn offset_rotates_after_fit() {
        let dir = std::env::temp_dir().join(format!("zrgb-rot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("marker.png");
        let mut img = RgbImage::from_pixel(8, 8, image::Rgb([0, 0, 0]));
        for y in 0..4 {
            for x in 0..4 {
                img.put_pixel(x, y, image::Rgb([255, 0, 0]));
            }
        }
        img.save(&path).unwrap();
        let info = DisplayInfo {
            id: "lcd".into(),
            name: "LCD".into(),
            width: 8,
            height: 8,
            shape: DisplayShape::Rect,
            format: ImageFormat::Rgb888,
            max_fps: 20,
            max_bytes: None,
            has_brightness: false,
            keepalive_ms: None,
            rotation_offset: 270,
        };
        let out = render_media(&info, &path, FitMode::Stretch, 0).unwrap();
        let data = &out.frames[0].image.data;
        let px = |x: usize, y: usize| data[(y * 8 + x) * 3];
        // 270° clockwise: top-left quadrant moves to bottom-left.
        assert!(px(1, 6) > 200, "bottom-left should be red");
        assert!(px(1, 1) < 50, "top-left should be black");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
