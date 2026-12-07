use std::io::{Cursor, Read};
use std::num::NonZeroU64;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use gif::{ColorOutput, DecodeOptions, DisposalMethod, MemoryLimit, Repeat};
use gpui::{ImageCacheError, RenderImage};
use image::{Delay, Frame, ImageBuffer, Rgba, RgbaImage, imageops};

/// Full-frame GIF cache threshold (16 MiB after target-size downsampling).
/// GIFs whose decoded size stays within this budget are cached as full `RenderImage`
/// animations; larger GIFs stream frame-by-frame from their compressed bytes.
pub(crate) const DEFAULT_STREAMING_GIF_THRESHOLD_BYTES: usize = 16 * 1024 * 1024;

const MAX_FRAME_PIXELS: u64 = 16 * 1024 * 1024;
const DECODER_FRAME_MEMORY_LIMIT_BYTES: u64 = 256 * 1024 * 1024;
const MIN_FRAME_INTERVAL: Duration = Duration::from_millis(16);

pub(crate) fn is_gif_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")
}

pub(crate) fn sniff_file_is_gif(path: &Path) -> std::io::Result<bool> {
    let mut file = std::fs::File::open(path)?;
    let mut header = [0u8; 6];
    let n = file.read(&mut header)?;
    Ok(n == 6 && is_gif_magic(&header))
}

pub(crate) fn uri_looks_like_gif(uri: &str) -> bool {
    let path_part = uri.split(['?', '#']).next().unwrap_or("");
    path_part
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("gif"))
}

pub(crate) fn downsampled_dimensions(orig_w: u32, orig_h: u32, max_width: u32) -> (u32, u32) {
    let w = orig_w.max(1);
    let h = orig_h.max(1);
    let mut target_w = if max_width > 0 && w > max_width {
        max_width
    } else {
        w
    };
    let mut target_h = if target_w < w {
        (((h as u64) * (target_w as u64) + (w as u64 / 2)) / (w as u64)).max(1) as u32
    } else {
        h
    };

    let pixels = (target_w as u64) * (target_h as u64);
    if pixels > MAX_FRAME_PIXELS {
        let scale = (MAX_FRAME_PIXELS as f64 / pixels as f64).sqrt();
        target_w = ((target_w as f64 * scale).floor() as u32).max(1);
        target_h = ((target_h as f64 * scale).floor() as u32).max(1);
    }

    (target_w, target_h)
}

fn normalize_gif_delay(delay_cs: u16) -> Duration {
    Duration::from_millis(u64::from(delay_cs) * 10).max(MIN_FRAME_INTERVAL)
}

struct GifProbe {
    orig_w: u32,
    orig_h: u32,
    frame_count: usize,
    repeat: Repeat,
}

fn probe_gif(bytes: &[u8]) -> Result<GifProbe, ImageCacheError> {
    let mut options = DecodeOptions::new();
    options.set_color_output(ColorOutput::Indexed);
    options.skip_frame_decoding(true);
    let mut decoder = options
        .read_info(Cursor::new(bytes))
        .map_err(|err| ImageCacheError::Other(Arc::new(anyhow::Error::new(err))))?;

    let orig_w = u32::from(decoder.width());
    let orig_h = u32::from(decoder.height());
    if orig_w == 0 || orig_h == 0 {
        return Err(ImageCacheError::Other(Arc::new(anyhow::anyhow!(
            "GIF has zero dimensions"
        ))));
    }
    let repeat = decoder.repeat();
    let mut frame_count = 0usize;
    loop {
        match decoder.next_frame_info() {
            Ok(Some(_)) => frame_count += 1,
            Ok(None) => break,
            Err(err) => {
                if frame_count > 0 {
                    break;
                }
                return Err(ImageCacheError::Other(Arc::new(anyhow::Error::new(err))));
            }
        }
    }

    if frame_count == 0 {
        return Err(ImageCacheError::Other(Arc::new(anyhow::anyhow!(
            "GIF contains no frames"
        ))));
    }

    Ok(GifProbe {
        orig_w,
        orig_h,
        frame_count,
        repeat,
    })
}

fn open_rgba_decoder(
    raw_bytes: Arc<[u8]>,
) -> Result<gif::Decoder<Cursor<Arc<[u8]>>>, ImageCacheError> {
    let mut options = DecodeOptions::new();
    options.set_color_output(ColorOutput::RGBA);
    options.set_memory_limit(MemoryLimit::Bytes(
        NonZeroU64::new(DECODER_FRAME_MEMORY_LIMIT_BYTES).unwrap(),
    ));
    options
        .read_info(Cursor::new(raw_bytes))
        .map_err(|err| ImageCacheError::Other(Arc::new(anyhow::Error::new(err))))
}

pub(crate) enum GifStep {
    Frame {
        image: Arc<RenderImage>,
        delay: Duration,
    },
    Finished,
}

pub(crate) struct GifStreamDecoder {
    raw_bytes: Arc<[u8]>,
    decoder: gif::Decoder<Cursor<Arc<[u8]>>>,
    orig_w: u32,
    orig_h: u32,
    target_w: u32,
    target_h: u32,
    /// Persistent compositing buffer stored in BGRA8 order.
    canvas_bgra: Vec<u8>,
    /// Current composited frame buffer stored in BGRA8 order.
    display_bgra: Vec<u8>,
    frame_scratch: Vec<u8>,
    repeat: Repeat,
    loops_completed: u32,
    has_emitted_in_pass: bool,
}

impl GifStreamDecoder {
    fn new(
        raw_bytes: Arc<[u8]>,
        orig_w: u32,
        orig_h: u32,
        target_w: u32,
        target_h: u32,
        repeat: Repeat,
    ) -> Result<Self, ImageCacheError> {
        let pixel_bytes = (orig_w as usize)
            .checked_mul(orig_h as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| {
                ImageCacheError::Other(Arc::new(anyhow::anyhow!("GIF canvas overflow")))
            })?;
        let decoder = open_rgba_decoder(raw_bytes.clone())?;
        Ok(Self {
            raw_bytes,
            decoder,
            orig_w,
            orig_h,
            target_w,
            target_h,
            canvas_bgra: vec![0u8; pixel_bytes],
            display_bgra: vec![0u8; pixel_bytes],
            frame_scratch: Vec::new(),
            repeat,
            loops_completed: 0,
            has_emitted_in_pass: false,
        })
    }

    pub(crate) fn memory_bytes(&self) -> usize {
        self.raw_bytes.len()
            + self.canvas_bgra.capacity()
            + self.display_bgra.capacity()
            + self.frame_scratch.capacity()
    }

    fn decode_raw_frame_into_bgra(
        &mut self,
    ) -> Result<Option<(RgbaImage, Duration)>, ImageCacheError> {
        let Some((left, top, fw, fh, dispose, delay_cs)) = (match self.decoder.next_frame_info() {
            Ok(Some(info)) => Some((
                u32::from(info.left),
                u32::from(info.top),
                u32::from(info.width),
                u32::from(info.height),
                info.dispose,
                info.delay,
            )),
            Ok(None) => None,
            Err(err) => {
                if self.has_emitted_in_pass {
                    None
                } else {
                    return Err(ImageCacheError::Other(Arc::new(anyhow::Error::new(err))));
                }
            }
        }) else {
            return Ok(None);
        };

        let needed = self.decoder.buffer_size();
        if self.frame_scratch.len() < needed {
            self.frame_scratch.resize(needed, 0);
        }
        // Clear reused scratch memory: `gif`'s RGBA converter leaves destination bytes
        // untouched if a frame references an out-of-range palette index.
        self.frame_scratch[..needed].fill(0);
        self.decoder
            .read_into_buffer(&mut self.frame_scratch[..needed])
            .map_err(|err| ImageCacheError::Other(Arc::new(anyhow::Error::new(err))))?;

        self.display_bgra.copy_from_slice(&self.canvas_bgra);

        let max_y = self.orig_h.saturating_sub(top).min(fh) as usize;
        let max_x = self.orig_w.saturating_sub(left).min(fw) as usize;
        let orig_w_usize = self.orig_w as usize;
        let fw_usize = fw as usize;
        let row_bytes = max_x * 4;

        for fy in 0..max_y {
            let src_start = fy * fw_usize * 4;
            let dst_start = ((top as usize + fy) * orig_w_usize + left as usize) * 4;
            let src_row = &self.frame_scratch[src_start..src_start + row_bytes];
            let dst_disp = &mut self.display_bgra[dst_start..dst_start + row_bytes];
            let dst_canvas = &mut self.canvas_bgra[dst_start..dst_start + row_bytes];

            let (src_pixels, _) = src_row.as_chunks::<4>();
            let (disp_pixels, _) = dst_disp.as_chunks_mut::<4>();
            let (can_pixels, _) = dst_canvas.as_chunks_mut::<4>();

            match dispose {
                DisposalMethod::Any | DisposalMethod::Keep => {
                    for ((src, disp), can) in src_pixels
                        .iter()
                        .zip(disp_pixels.iter_mut())
                        .zip(can_pixels.iter_mut())
                    {
                        if src[3] != 0 {
                            let bgra = [src[2], src[1], src[0], src[3]];
                            *disp = bgra;
                            *can = bgra;
                        }
                    }
                }
                DisposalMethod::Background => {
                    for (src, disp) in src_pixels.iter().zip(disp_pixels.iter_mut()) {
                        if src[3] != 0 {
                            *disp = [src[2], src[1], src[0], src[3]];
                        }
                    }
                    dst_canvas.fill(0);
                }
                DisposalMethod::Previous => {
                    for (src, disp) in src_pixels.iter().zip(disp_pixels.iter_mut()) {
                        if src[3] != 0 {
                            *disp = [src[2], src[1], src[0], src[3]];
                        }
                    }
                }
            }
        }

        self.has_emitted_in_pass = true;
        let delay = normalize_gif_delay(delay_cs);

        // `display_bgra` is already in BGRA8; resizing channel-wise via `RgbaImage` view
        // produces a downsampled BGRA8 buffer directly without a second full-canvas pass.
        let bgra = if self.target_w == self.orig_w && self.target_h == self.orig_h {
            ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(
                self.orig_w,
                self.orig_h,
                self.display_bgra.clone(),
            )
            .expect("display_bgra buffer length matches dimensions")
        } else {
            let src_view = ImageBuffer::<Rgba<u8>, &[u8]>::from_raw(
                self.orig_w,
                self.orig_h,
                &self.display_bgra[..],
            )
            .expect("display_bgra buffer length matches dimensions");
            imageops::resize(
                &src_view,
                self.target_w,
                self.target_h,
                imageops::FilterType::CatmullRom,
            )
        };

        Ok(Some((bgra, delay)))
    }

    pub(crate) fn decode_next_step(&mut self) -> Result<GifStep, ImageCacheError> {
        if let Some((bgra, delay)) = self.decode_raw_frame_into_bgra()? {
            let image = Arc::new(RenderImage::new(vec![Frame::new(bgra)]));
            return Ok(GifStep::Frame { image, delay });
        }

        if !self.has_emitted_in_pass {
            return Err(ImageCacheError::Other(Arc::new(anyhow::anyhow!(
                "GIF contains no decodable frames"
            ))));
        }

        self.loops_completed = self.loops_completed.saturating_add(1);
        if let Repeat::Finite(limit) = self.repeat
            && limit > 0
            && self.loops_completed >= u32::from(limit)
        {
            return Ok(GifStep::Finished);
        }

        self.decoder = open_rgba_decoder(self.raw_bytes.clone())?;
        self.canvas_bgra.fill(0);
        self.has_emitted_in_pass = false;

        match self.decode_raw_frame_into_bgra()? {
            Some((bgra, delay)) => {
                let image = Arc::new(RenderImage::new(vec![Frame::new(bgra)]));
                Ok(GifStep::Frame { image, delay })
            }
            None => Ok(GifStep::Finished),
        }
    }
}

pub(crate) enum GifLoadResult {
    Full {
        image: Arc<RenderImage>,
        orig_dims: (u32, u32),
    },
    Streaming {
        first_frame: Arc<RenderImage>,
        first_delay: Duration,
        decoder: GifStreamDecoder,
        orig_dims: (u32, u32),
    },
}

pub(crate) fn load_gif_bytes(
    bytes: Vec<u8>,
    target_max_width: u32,
    streaming_threshold_bytes: usize,
) -> Result<GifLoadResult, ImageCacheError> {
    let probe = probe_gif(&bytes)?;
    let (target_w, target_h) = downsampled_dimensions(probe.orig_w, probe.orig_h, target_max_width);
    let estimated_full_bytes = (target_w as u64)
        .saturating_mul(target_h as u64)
        .saturating_mul(4)
        .saturating_mul(probe.frame_count as u64);

    let raw_bytes: Arc<[u8]> = bytes.into();
    let mut stream = GifStreamDecoder::new(
        raw_bytes,
        probe.orig_w,
        probe.orig_h,
        target_w,
        target_h,
        probe.repeat,
    )?;

    if probe.frame_count <= 1 || estimated_full_bytes <= streaming_threshold_bytes as u64 {
        let mut frames = Vec::with_capacity(probe.frame_count);
        while let Some((bgra, delay)) = stream.decode_raw_frame_into_bgra()? {
            frames.push(Frame::from_parts(
                bgra,
                0,
                0,
                Delay::from_saturating_duration(delay),
            ));
        }
        if frames.is_empty() {
            return Err(ImageCacheError::Other(Arc::new(anyhow::anyhow!(
                "GIF contains no frames"
            ))));
        }
        return Ok(GifLoadResult::Full {
            image: Arc::new(RenderImage::new(frames)),
            orig_dims: (probe.orig_w, probe.orig_h),
        });
    }

    match stream.decode_next_step()? {
        GifStep::Frame { image, delay } => Ok(GifLoadResult::Streaming {
            first_frame: image,
            first_delay: delay,
            decoder: stream,
            orig_dims: (probe.orig_w, probe.orig_h),
        }),
        GifStep::Finished => Err(ImageCacheError::Other(Arc::new(anyhow::anyhow!(
            "GIF contains no frames"
        )))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reused_frame_scratch_is_cleared_for_out_of_range_palette_indices() {
        let mut bytes = Vec::new();
        {
            let mut encoder = gif::Encoder::new(&mut bytes, 4, 4, &[255, 0, 0, 0, 0, 0]).unwrap();
            let mut frame0 = gif::Frame::from_indexed_pixels(4, 4, vec![0; 16], None);
            frame0.dispose = DisposalMethod::Background;
            encoder.write_frame(&frame0).unwrap();

            // Index 2 is outside the 2-color palette; `gif`'s RGBA converter skips
            // writing those pixels, so stale bytes in `frame_scratch` must not leak.
            let mut frame1 = gif::Frame::from_indexed_pixels(2, 2, vec![2; 4], None);
            frame1.left = 1;
            frame1.top = 1;
            encoder.write_frame(&frame1).unwrap();
        }

        let mut stream =
            GifStreamDecoder::new(bytes.into(), 4, 4, 4, 4, Repeat::Infinite).unwrap();
        let _ = stream.decode_raw_frame_into_bgra().unwrap().unwrap();
        let (frame1_bgra, _) = stream.decode_raw_frame_into_bgra().unwrap().unwrap();
        assert!(
            frame1_bgra.as_raw().iter().all(|&b| b == 0),
            "stale pixels from frame 0 leaked into frame 1"
        );
    }
}
