use image::RgbaImage;
use poratake_daemon_common::geometry::{CaptureRect, DisplayInfo, DisplayOrigin};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::xdg::xdg_output::zv1::client::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};

use super::source::StreamInfo;

#[derive(Clone, Debug, PartialEq)]
pub struct WaylandOutput {
    pub name: String,
    pub position: DisplayOrigin,
    pub logical_size: (u32, u32),
    pub physical_size: Option<(u32, u32)>,
}

#[derive(Default)]
struct OutputSlot {
    name: Option<String>,
    position: Option<(i32, i32)>,
    logical_size: Option<(i32, i32)>,
    physical_size: Option<(u32, u32)>,
}

#[derive(Default)]
struct OutputsState {
    slots: Vec<OutputSlot>,
}

impl Dispatch<WlRegistry, GlobalListContents> for OutputsState {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

wayland_client::delegate_noop!(OutputsState: ignore ZxdgOutputManagerV1);

impl Dispatch<WlOutput, usize> for OutputsState {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        &index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(slot) = state.slots.get_mut(index) else {
            return;
        };
        if let wl_output::Event::Mode {
            flags,
            width,
            height,
            ..
        } = event
        {
            let is_current = matches!(flags, wayland_client::WEnum::Value(mode_flags) if mode_flags.contains(wl_output::Mode::Current));
            if (is_current || slot.physical_size.is_none()) && width > 0 && height > 0 {
                slot.physical_size = Some((width as u32, height as u32));
            }
        }
    }
}

impl Dispatch<ZxdgOutputV1, usize> for OutputsState {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        &index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(slot) = state.slots.get_mut(index) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => {
                slot.position = Some((x, y));
            }
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                slot.logical_size = Some((width, height));
            }
            zxdg_output_v1::Event::Name { name } => {
                slot.name = Some(name);
            }
            _ => {}
        }
    }
}

pub fn list_outputs() -> Vec<WaylandOutput> {
    let Ok(connection) = Connection::connect_to_env() else {
        return Vec::new();
    };
    let Ok((globals, mut queue)) = registry_queue_init::<OutputsState>(&connection) else {
        return Vec::new();
    };
    let qh = queue.handle();
    let Ok(manager) = globals.bind::<ZxdgOutputManagerV1, OutputsState, ()>(&qh, 1..=3, ()) else {
        return Vec::new();
    };

    let output_globals: Vec<(u32, u32)> = globals.contents().with_list(|list| {
        list.iter()
            .filter(|global| global.interface == WlOutput::interface().name)
            .map(|global| {
                (
                    global.name,
                    global.version.min(WlOutput::interface().version),
                )
            })
            .collect()
    });
    if output_globals.is_empty() {
        return Vec::new();
    }

    let mut state = OutputsState {
        slots: (0..output_globals.len())
            .map(|_| OutputSlot::default())
            .collect(),
    };
    let mut _bound = Vec::with_capacity(output_globals.len());
    for (index, (name, version)) in output_globals.into_iter().enumerate() {
        let wl_out = globals
            .registry()
            .bind::<WlOutput, usize, _>(name, version, &qh, index);
        let xdg_out = manager.get_xdg_output(&wl_out, &qh, index);
        _bound.push((wl_out, xdg_out));
    }

    if queue.roundtrip(&mut state).is_err() || queue.roundtrip(&mut state).is_err() {
        return Vec::new();
    }

    state
        .slots
        .into_iter()
        .enumerate()
        .filter_map(|(index, slot)| {
            let (width, height) = slot.logical_size?;
            let width = u32::try_from(width).ok().filter(|w| *w > 0)?;
            let height = u32::try_from(height).ok().filter(|h| *h > 0)?;
            let position = slot
                .position
                .map(|(x, y)| DisplayOrigin { x, y })
                .unwrap_or_default();
            Some(WaylandOutput {
                name: slot.name.unwrap_or_else(|| format!("output-{index}")),
                position,
                logical_size: (width, height),
                physical_size: slot.physical_size,
            })
        })
        .collect()
}

pub fn displays_from_outputs(outputs: &[WaylandOutput]) -> Vec<DisplayInfo> {
    outputs
        .iter()
        .enumerate()
        .map(|(index, output)| DisplayInfo {
            rect: CaptureRect {
                x: output.position.x,
                y: output.position.y,
                width: output.logical_size.0 as i32,
                height: output.logical_size.1 as i32,
            },
            primary: index == 0,
        })
        .collect()
}

fn matching_output<'a>(
    index: usize,
    stream: &StreamInfo,
    outputs: &'a [WaylandOutput],
) -> Option<&'a WaylandOutput> {
    match (stream.position, stream.logical_size) {
        (Some(pos), Some(size)) => outputs
            .iter()
            .find(|output| output.position == pos && output.logical_size == size)
            .or_else(|| outputs.iter().find(|output| output.position == pos)),
        (Some(pos), None) => outputs.iter().find(|output| output.position == pos),
        (None, Some(size)) => {
            let matching: Vec<_> = outputs
                .iter()
                .filter(|output| output.logical_size == size)
                .collect();
            (matching.len() == 1).then_some(matching[0])
        }
        (None, None) => {
            if outputs.len() == 1 {
                outputs.first()
            } else {
                outputs.get(index)
            }
        }
    }
}

pub fn enrich_streams_with_outputs(streams: &mut [StreamInfo], outputs: &[WaylandOutput]) {
    if outputs.is_empty() {
        return;
    }
    for (index, stream) in streams.iter_mut().enumerate() {
        if stream.position.is_some() && stream.logical_size.is_some() {
            continue;
        }
        if let Some(output) = matching_output(index, stream, outputs) {
            if stream.position.is_none() {
                stream.position = Some(output.position);
            }
            if stream.logical_size.is_none() {
                stream.logical_size = Some(output.logical_size);
            }
        }
    }
}

fn stream_rect(stream: &StreamInfo) -> Option<CaptureRect> {
    let (pos, (w, h)) = (stream.position?, stream.logical_size?);
    Some(CaptureRect {
        x: pos.x,
        y: pos.y,
        width: w as i32,
        height: h as i32,
    })
}

fn scaled_stream_rect(
    index: usize,
    stream: &StreamInfo,
    outputs: &[WaylandOutput],
) -> Option<CaptureRect> {
    let output = matching_output(index, stream, outputs);
    let pos = stream.position.or_else(|| output.map(|o| o.position))?;
    let (w, h) = stream
        .logical_size
        .or_else(|| output.map(|o| o.logical_size))?;
    let (scale_x, scale_y) = output
        .and_then(|o| {
            let (phys_w, phys_h) = o.physical_size?;
            let (log_w, log_h) = o.logical_size;
            (log_w > 0 && log_h > 0 && phys_w > 0 && phys_h > 0).then(|| {
                (
                    f64::from(phys_w) / f64::from(log_w),
                    f64::from(phys_h) / f64::from(log_h),
                )
            })
        })
        .unwrap_or((1.0, 1.0));
    Some(CaptureRect {
        x: (f64::from(pos.x) * scale_x).round() as i32,
        y: (f64::from(pos.y) * scale_y).round() as i32,
        width: (f64::from(w) * scale_x).round() as i32,
        height: (f64::from(h) * scale_y).round() as i32,
    })
}

fn match_rect_index(
    rects: impl Iterator<Item = (usize, Option<CaptureRect>)>,
    target: CaptureRect,
) -> (Option<usize>, Option<usize>) {
    let mut best_containment: Option<(usize, u64)> = None;
    let mut best_overlap: Option<(usize, u64)> = None;

    for (index, rect) in rects {
        let Some(rect) = rect else {
            continue;
        };
        let overlap = intersection_area(rect, target);
        if overlap == 0 {
            continue;
        }
        let contains = i64::from(target.x) >= i64::from(rect.x)
            && i64::from(target.y) >= i64::from(rect.y)
            && i64::from(target.x) + i64::from(target.width)
                <= i64::from(rect.x) + i64::from(rect.width)
            && i64::from(target.y) + i64::from(target.height)
                <= i64::from(rect.y) + i64::from(rect.height);
        if contains {
            let area = rect.width.max(0) as u64 * rect.height.max(0) as u64;
            if best_containment.is_none_or(|(_, prev_area)| area < prev_area) {
                best_containment = Some((index, area));
            }
        } else if best_overlap.is_none_or(|(_, prev)| overlap > prev) {
            best_overlap = Some((index, overlap));
        }
    }

    (
        best_containment.map(|(index, _)| index),
        best_overlap.map(|(index, _)| index),
    )
}

fn select_stream_index_with(
    streams: &[StreamInfo],
    target: Option<CaptureRect>,
    resolve_outputs: impl FnOnce() -> Vec<WaylandOutput>,
) -> usize {
    let Some(target) = target.filter(|rect| rect.has_positive_size()) else {
        return 0;
    };
    let (containment, overlap) = match_rect_index(
        streams.iter().enumerate().map(|(i, s)| (i, stream_rect(s))),
        target,
    );
    if let Some(index) = containment {
        return index;
    }
    let outputs = resolve_outputs();
    if outputs.iter().any(|output| output.physical_size.is_some()) {
        let (scaled_containment, scaled_overlap) = match_rect_index(
            streams
                .iter()
                .enumerate()
                .map(|(i, s)| (i, scaled_stream_rect(i, s, &outputs))),
            target,
        );
        if let Some(index) = scaled_containment.or(scaled_overlap) {
            return index;
        }
    }
    overlap.unwrap_or(0)
}

pub fn select_stream_index(streams: &[StreamInfo], target: Option<CaptureRect>) -> usize {
    select_stream_index_with(streams, target, list_outputs)
}

fn intersection_area(a: CaptureRect, b: CaptureRect) -> u64 {
    let left = i64::from(a.x).max(i64::from(b.x));
    let top = i64::from(a.y).max(i64::from(b.y));
    let right = i64::from(a.x + a.width).min(i64::from(b.x + b.width));
    let bottom = i64::from(a.y + a.height).min(i64::from(b.y + b.height));
    if right <= left || bottom <= top {
        return 0;
    }
    (right - left) as u64 * (bottom - top) as u64
}

pub fn split_composite_frame(
    image: &RgbaImage,
    outputs: &[WaylandOutput],
) -> Vec<(RgbaImage, DisplayOrigin, (u32, u32))> {
    if outputs.len() <= 1 {
        let origin = outputs.first().map(|o| o.position).unwrap_or_default();
        let logical = outputs
            .first()
            .map(|o| o.logical_size)
            .unwrap_or_else(|| image.dimensions());
        return vec![(image.clone(), origin, logical)];
    }

    let min_x = outputs.iter().map(|o| o.position.x).min().unwrap_or(0);
    let min_y = outputs.iter().map(|o| o.position.y).min().unwrap_or(0);
    let max_x = outputs
        .iter()
        .map(|o| o.position.x + o.logical_size.0 as i32)
        .max()
        .unwrap_or(0);
    let max_y = outputs
        .iter()
        .map(|o| o.position.y + o.logical_size.1 as i32)
        .max()
        .unwrap_or(0);
    let total_logical_w = (max_x - min_x).max(1) as f64;
    let total_logical_h = (max_y - min_y).max(1) as f64;
    let scale_x = f64::from(image.width()) / total_logical_w;
    let scale_y = f64::from(image.height()) / total_logical_h;

    let mut slices = Vec::with_capacity(outputs.len());
    for output in outputs {
        let x = ((f64::from(output.position.x - min_x)) * scale_x)
            .round()
            .clamp(0.0, f64::from(image.width().saturating_sub(1))) as u32;
        let y = ((f64::from(output.position.y - min_y)) * scale_y)
            .round()
            .clamp(0.0, f64::from(image.height().saturating_sub(1))) as u32;
        let width = ((f64::from(output.logical_size.0)) * scale_x)
            .round()
            .clamp(1.0, f64::from(image.width().saturating_sub(x))) as u32;
        let height = ((f64::from(output.logical_size.1)) * scale_y)
            .round()
            .clamp(1.0, f64::from(image.height().saturating_sub(y))) as u32;
        let cropped = image::imageops::crop_imm(image, x, y, width, height).to_image();
        slices.push((cropped, output.position, output.logical_size));
    }
    slices
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enriches_streams_and_selects_matching_monitor() {
        let outputs = vec![
            WaylandOutput {
                name: "DP-1".into(),
                position: DisplayOrigin { x: 0, y: 0 },
                logical_size: (1920, 1080),
                physical_size: Some((1920, 1080)),
            },
            WaylandOutput {
                name: "DP-2".into(),
                position: DisplayOrigin { x: 1920, y: 0 },
                logical_size: (2560, 1440),
                physical_size: Some((2560, 1440)),
            },
        ];
        let mut streams = vec![
            StreamInfo {
                node_id: 101,
                position: None,
                logical_size: Some((1920, 1080)),
                source: None,
            },
            StreamInfo {
                node_id: 102,
                position: Some(DisplayOrigin { x: 1920, y: 0 }),
                logical_size: None,
                source: None,
            },
        ];
        enrich_streams_with_outputs(&mut streams, &outputs);
        assert_eq!(streams[0].position, Some(DisplayOrigin { x: 0, y: 0 }));
        assert_eq!(streams[1].logical_size, Some((2560, 1440)));

        let idx = select_stream_index(
            &streams,
            Some(CaptureRect {
                x: 2000,
                y: 100,
                width: 400,
                height: 300,
            }),
        );
        assert_eq!(idx, 1);
    }

    #[test]
    fn select_stream_index_uses_scaled_physical_bounds_for_hidpi_monitors() {
        let outputs = vec![
            WaylandOutput {
                name: "DP-1".into(),
                position: DisplayOrigin { x: 0, y: 0 },
                logical_size: (1920, 1080),
                physical_size: Some((3840, 2160)),
            },
            WaylandOutput {
                name: "DP-2".into(),
                position: DisplayOrigin { x: 1920, y: 0 },
                logical_size: (1920, 1080),
                physical_size: Some((3840, 2160)),
            },
        ];
        let streams = vec![
            StreamInfo {
                node_id: 101,
                position: Some(DisplayOrigin { x: 0, y: 0 }),
                logical_size: Some((1920, 1080)),
                source: None,
            },
            StreamInfo {
                node_id: 102,
                position: Some(DisplayOrigin { x: 1920, y: 0 }),
                logical_size: Some((1920, 1080)),
                source: None,
            },
        ];

        assert_eq!(
            select_stream_index_with(
                &streams,
                Some(CaptureRect {
                    x: 4240,
                    y: 200,
                    width: 800,
                    height: 600,
                }),
                || outputs.clone(),
            ),
            1
        );

        let mixed_outputs = vec![
            WaylandOutput {
                name: "DP-1".into(),
                position: DisplayOrigin { x: 0, y: 0 },
                logical_size: (1920, 1080),
                physical_size: Some((3840, 2160)),
            },
            WaylandOutput {
                name: "DP-2".into(),
                position: DisplayOrigin { x: 1920, y: 0 },
                logical_size: (2560, 1440),
                physical_size: Some((2560, 1440)),
            },
        ];
        let mixed_streams = vec![
            StreamInfo {
                node_id: 201,
                position: Some(DisplayOrigin { x: 0, y: 0 }),
                logical_size: Some((1920, 1080)),
                source: None,
            },
            StreamInfo {
                node_id: 202,
                position: Some(DisplayOrigin { x: 1920, y: 0 }),
                logical_size: Some((2560, 1440)),
                source: None,
            },
        ];
        assert_eq!(
            select_stream_index_with(
                &mixed_streams,
                Some(CaptureRect {
                    x: 0,
                    y: 0,
                    width: 3840,
                    height: 2160,
                }),
                || mixed_outputs.clone(),
            ),
            0
        );
    }

    #[test]
    fn splits_multi_monitor_composite_screenshot_across_outputs() {
        let outputs = vec![
            WaylandOutput {
                name: "LEFT".into(),
                position: DisplayOrigin { x: -100, y: 0 },
                logical_size: (100, 100),
                physical_size: None,
            },
            WaylandOutput {
                name: "RIGHT".into(),
                position: DisplayOrigin { x: 0, y: 0 },
                logical_size: (200, 100),
                physical_size: None,
            },
        ];
        let mut composite = RgbaImage::from_pixel(300, 100, image::Rgba([10, 0, 0, 255]));
        for y in 0..100 {
            for x in 100..300 {
                composite.put_pixel(x, y, image::Rgba([200, 0, 0, 255]));
            }
        }
        let slices = split_composite_frame(&composite, &outputs);
        assert_eq!(slices.len(), 2);
        assert_eq!(slices[0].0.dimensions(), (100, 100));
        assert_eq!(slices[0].1, DisplayOrigin { x: -100, y: 0 });
        assert_eq!(slices[0].0.get_pixel(0, 0)[0], 10);
        assert_eq!(slices[1].0.dimensions(), (200, 100));
        assert_eq!(slices[1].1, DisplayOrigin { x: 0, y: 0 });
        assert_eq!(slices[1].0.get_pixel(0, 0)[0], 200);
    }
}
