use tiny_skia::{Color, Pixmap, PixmapPaint, Rect, Transform};

use crate::editor::annotations::{normalize_rect, redact_intensity};
use crate::render::blur;
use crate::render::canvas::Canvas;

pub(super) struct Region {
    pub(super) device_x: i32,
    pub(super) device_y: i32,
    pub(super) device_width: u32,
    pub(super) device_height: u32,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    scale_x: f32,
    scale_y: f32,
}

pub(super) fn clamp_region(
    canvas: &Canvas,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Option<Region> {
    clamp_region_to_bounds(
        canvas,
        x,
        y,
        width,
        height,
        (0, 0, canvas.width() as i32, canvas.height() as i32),
    )
}

fn clamp_region_to_bounds(
    canvas: &Canvas,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    bounds: (i32, i32, i32, i32),
) -> Option<Region> {
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let transform = canvas.transform();
    let scale_x = if transform.sx == 0.0 {
        1.0
    } else {
        transform.sx
    };
    let scale_y = if transform.sy == 0.0 {
        1.0
    } else {
        transform.sy
    };
    let origin_x = x as f32 * scale_x + transform.tx;
    let origin_y = y as f32 * scale_y + transform.ty;

    let floored_x = origin_x.floor();
    let floored_y = origin_y.floor();
    let clamped_x = floored_x.max(bounds.0 as f32);
    let clamped_y = floored_y.max(bounds.1 as f32);
    let clamped_width = (origin_x + width as f32 * scale_x)
        .ceil()
        .min(bounds.2 as f32)
        - clamped_x;
    let clamped_height = (origin_y + height as f32 * scale_y)
        .ceil()
        .min(bounds.3 as f32)
        - clamped_y;
    if clamped_width <= 0.0 || clamped_height <= 0.0 {
        return None;
    }

    Some(Region {
        device_x: clamped_x as i32,
        device_y: clamped_y as i32,
        device_width: clamped_width as u32,
        device_height: clamped_height as u32,
        x: (clamped_x - transform.tx) / scale_x,
        y: (clamped_y - transform.ty) / scale_y,
        width: clamped_width / scale_x,
        height: clamped_height / scale_y,
        scale_x,
        scale_y,
    })
}

pub(super) fn draw_redact(
    canvas: &mut Canvas,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    style: &str,
    intensity: f64,
) {
    let (left, top, width, height) = normalize_rect(x, y, width, height);
    let (pixel_size, blur_radius) = redact_intensity(intensity);

    match style {
        "pixelate" => pixelate_region(canvas, left, top, width, height, pixel_size.max(1.0)),
        "blur" => blur_region(
            canvas,
            left,
            top,
            width,
            height,
            blur_radius.max(1.0),
            false,
        ),
        _ => {
            let Some(rect) = Rect::from_xywh(left as f32, top as f32, width as f32, height as f32)
            else {
                return;
            };
            canvas.save();
            canvas.set_shadow(None);
            canvas.fill_rect(rect, Color::from_rgba8(0, 0, 0, 255));
            canvas.restore();
        }
    }
}

pub(super) fn pixelate_region(
    canvas: &mut Canvas,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    block: f64,
) {
    let Some(region) = clamp_region(canvas, x, y, width, height) else {
        return;
    };
    let Some(mut source) = canvas.read_region(
        region.device_x,
        region.device_y,
        region.device_width,
        region.device_height,
    ) else {
        return;
    };

    let block_width = (block as f32 * region.scale_x).max(1.0);
    let block_height = (block as f32 * region.scale_y).max(1.0);
    let small_width = ((region.device_width as f32 / block_width).round() as u32).max(1);
    let small_height = ((region.device_height as f32 / block_height).round() as u32).max(1);
    let Some(small) = downsample(&source, small_width, small_height) else {
        return;
    };
    let source_width = source.width() as u64;
    let source_height = source.height() as u64;
    let mut columns: Vec<(usize, usize, usize)> = Vec::new();
    for x in 0..source_width {
        let sample = ((((x * 2 + 1) * u64::from(small_width)) - 1) / (source_width * 2)) as usize;
        if let Some((_, end, _)) = columns
            .last_mut()
            .filter(|(_, _, column)| *column == sample)
        {
            *end = x as usize + 1;
            continue;
        }
        columns.push((x as usize, x as usize + 1, sample));
    }
    let small_pixels = small.data();
    for (y, row) in source
        .data_mut()
        .chunks_exact_mut(source_width as usize * 4)
        .enumerate()
    {
        let sample_y =
            ((((y as u64 * 2 + 1) * u64::from(small_height)) - 1) / (source_height * 2)) as usize;
        let row = row.as_chunks_mut::<4>().0;
        for &(start, end, column) in &columns {
            let sample = (sample_y * small_width as usize + column) * 4;
            let color = small_pixels[sample..sample + 4].try_into().unwrap();
            row[start..end].fill(color);
        }
    }

    canvas.save();
    canvas.set_shadow(None);
    canvas.set_global_alpha(1.0);
    canvas.draw_pixmap_nearest(
        source.as_ref(),
        region.x,
        region.y,
        region.width,
        region.height,
    );
    canvas.restore();
}

pub(super) fn pixelate_screenshot(
    canvas: &mut Canvas,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    block: f64,
) {
    let Some(region) = clamp_region(canvas, x, y, width, height) else {
        return;
    };
    let Some(full_region) =
        clamp_region_to_bounds(canvas, x, y, width, height, canvas.screenshot_surface())
    else {
        return;
    };
    let origin = (full_region.device_x, full_region.device_y);
    pixelate_screenshot_region(canvas, region, block, origin);
}

pub(super) fn pixelate_screenshot_region(
    canvas: &mut Canvas,
    region: Region,
    block: f64,
    origin: (i32, i32),
) {
    let Some(mut source) = canvas.read_region(
        region.device_x,
        region.device_y,
        region.device_width,
        region.device_height,
    ) else {
        return;
    };
    let width = region.device_width as usize;
    let height = region.device_height as usize;
    let step_x = (block * f64::from(region.scale_x)).max(1.0);
    let step_y = (block * f64::from(region.scale_y)).max(1.0);
    let origin_x = f64::from(origin.0);
    let origin_y = f64::from(origin.1);
    let region_x = i64::from(region.device_x);
    let region_y = i64::from(region.device_y);
    let mut rows = Vec::new();
    let mut row_idx = ((f64::from(region.device_y) - origin_y) / step_y).floor() as i64;
    loop {
        let top = ((origin_y + row_idx as f64 * step_y).round() as i64 - region_y)
            .clamp(0, height as i64) as usize;
        if top >= height {
            break;
        }
        let bottom = ((origin_y + (row_idx + 1) as f64 * step_y).round() as i64 - region_y)
            .clamp(0, height as i64) as usize;
        if bottom > top {
            rows.push((top, bottom));
        }
        row_idx += 1;
    }
    let mut cols = Vec::new();
    let mut col_idx = ((f64::from(region.device_x) - origin_x) / step_x).floor() as i64;
    loop {
        let left = ((origin_x + col_idx as f64 * step_x).round() as i64 - region_x)
            .clamp(0, width as i64) as usize;
        if left >= width {
            break;
        }
        let right = ((origin_x + (col_idx + 1) as f64 * step_x).round() as i64 - region_x)
            .clamp(0, width as i64) as usize;
        if right > left {
            cols.push((left, right));
        }
        col_idx += 1;
    }
    let pixels = source.data_mut();
    for &(top, bottom) in &rows {
        for &(left, right) in &cols {
            let count = ((bottom - top) * (right - left)) as u64;
            let mut sums = [0_u64; 4];
            for y in top..bottom {
                for x in left..right {
                    let offset = (y * width + x) * 4;
                    let alpha = u64::from(pixels[offset + 3]);
                    match alpha {
                        0 => {}
                        255 => {
                            for channel in 0..3 {
                                sums[channel] += u64::from(pixels[offset + channel]);
                            }
                        }
                        _ => {
                            for channel in 0..3 {
                                sums[channel] +=
                                    (u64::from(pixels[offset + channel]) * 255 + alpha / 2) / alpha;
                            }
                        }
                    }
                    sums[3] += alpha;
                }
            }
            let alpha = (sums[3] + count / 2) / count;
            let color = [
                ((((sums[0] + count / 2) / count) * alpha + 127) / 255) as u8,
                ((((sums[1] + count / 2) / count) * alpha + 127) / 255) as u8,
                ((((sums[2] + count / 2) / count) * alpha + 127) / 255) as u8,
                alpha as u8,
            ];
            for y in top..bottom {
                for x in left..right {
                    let offset = (y * width + x) * 4;
                    pixels[offset..offset + 4].copy_from_slice(&color);
                }
            }
        }
    }
    let target_width = canvas.width() as usize;
    let target = canvas.pixmap_mut().data_mut();
    for y in 0..height {
        let from = y * width * 4;
        let to = ((region.device_y as usize + y) * target_width + region.device_x as usize) * 4;
        target[to..to + width * 4].copy_from_slice(&pixels[from..from + width * 4]);
    }
}

pub(super) fn blur_region(
    canvas: &mut Canvas,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    radius: f64,
    screenshot: bool,
) {
    let Some(region) = clamp_region(canvas, x, y, width, height) else {
        return;
    };
    // Sample beyond the region so the blur has real pixels to pull in at the
    // edges instead of smearing transparency inwards.
    let padding = (radius as f32 * 2.0 * region.scale_x).ceil() as i32;
    let bounds = if screenshot {
        canvas.screenshot_surface()
    } else {
        (0, 0, canvas.width() as i32, canvas.height() as i32)
    };
    let Some(full_region) = clamp_region_to_bounds(canvas, x, y, width, height, bounds) else {
        return;
    };
    let full_x = (full_region.device_x - padding).max(bounds.0);
    let full_y = (full_region.device_y - padding).max(bounds.1);
    let full_width =
        ((full_region.device_width as i32 + padding * 2).min(bounds.2 - full_x)).max(1);
    let full_height =
        ((full_region.device_height as i32 + padding * 2).min(bounds.3 - full_y)).max(1);
    let source_x = full_x.max(0);
    let source_y = full_y.max(0);
    let source_width = (full_x + full_width).min(canvas.width() as i32) - source_x;
    let source_height = (full_y + full_height).min(canvas.height() as i32) - source_y;
    if source_width <= 0 || source_height <= 0 {
        return;
    }

    let sigma = radius as f32 * region.scale_x;
    let Some(mut source) = canvas.read_region(
        source_x,
        source_y,
        source_width as u32,
        source_height as u32,
    ) else {
        return;
    };
    if screenshot {
        let mut filtered = source.clone();
        blur::blur_transparent(&mut filtered, sigma);
        source.draw_pixmap(
            0,
            0,
            filtered.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
    } else {
        blur::blur_transparent(&mut source, sigma);
    }

    canvas.save();
    canvas.set_shadow(None);
    canvas.set_global_alpha(1.0);
    if let Some(rect) = Rect::from_xywh(region.x, region.y, region.width, region.height) {
        canvas.clip_rect(rect);
    }
    canvas.draw_pixmap(
        source.as_ref(),
        (source_x as f32 - canvas.transform().tx) / region.scale_x,
        (source_y as f32 - canvas.transform().ty) / region.scale_y,
        source.width() as f32 / region.scale_x,
        source.height() as f32 / region.scale_y,
    );
    canvas.restore();
}

pub(super) fn downsample(source: &Pixmap, width: u32, height: u32) -> Option<Pixmap> {
    let mut target = Pixmap::new(width, height)?;
    let source_width = source.width();
    let source_height = source.height();
    let data = source.data();
    let out = target.data_mut();

    if source_width.is_multiple_of(width) && source_height.is_multiple_of(height) {
        let block_width = source_width / width;
        let block_height = source_height / height;
        let divisor = u64::from(block_width) * u64::from(block_height);
        for y in 0..height {
            for x in 0..width {
                let mut sums = [0u64; 4];
                for row in y * block_height..(y + 1) * block_height {
                    let start = (row as usize * source_width as usize
                        + x as usize * block_width as usize)
                        * 4;
                    let end = start + block_width as usize * 4;
                    for pixel in data[start..end].as_chunks::<4>().0 {
                        for channel in 0..4 {
                            sums[channel] += u64::from(pixel[channel]);
                        }
                    }
                }
                let index = ((y * width + x) * 4) as usize;
                for channel in 0..4 {
                    out[index + channel] = ((sums[channel] + divisor / 2) / divisor) as u8;
                }
            }
        }
        return Some(target);
    }

    let divisor = u64::from(source_width) * u64::from(source_height);
    for y in 0..height {
        let top = u64::from(y) * u64::from(source_height);
        let bottom = u64::from(y + 1) * u64::from(source_height);
        let y0 = top / u64::from(height);
        let y1 = bottom.div_ceil(u64::from(height));
        for x in 0..width {
            let left = u64::from(x) * u64::from(source_width);
            let right = u64::from(x + 1) * u64::from(source_width);
            let x0 = left / u64::from(width);
            let x1 = right.div_ceil(u64::from(width));
            let mut sums = [0u64; 4];
            for sample_y in y0..y1 {
                let weight_y = bottom.min((sample_y + 1) * u64::from(height))
                    - top.max(sample_y * u64::from(height));
                for sample_x in x0..x1 {
                    let weight_x = right.min((sample_x + 1) * u64::from(width))
                        - left.max(sample_x * u64::from(width));
                    let weight = weight_x * weight_y;
                    let index = ((sample_y * u64::from(source_width) + sample_x) * 4) as usize;
                    for channel in 0..4 {
                        sums[channel] += u64::from(data[index + channel]) * weight;
                    }
                }
            }
            let index = ((y * width + x) * 4) as usize;
            for channel in 0..4 {
                out[index + channel] = ((sums[channel] + divisor / 2) / divisor) as u8;
            }
        }
    }
    Some(target)
}
