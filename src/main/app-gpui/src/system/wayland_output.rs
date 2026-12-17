use gpui::{px, Bounds, Pixels};
use herogpui::gpui;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::xdg::xdg_output::zv1::client::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};

#[derive(Default)]
struct OutputEntry {
    position: Option<(i32, i32)>,
    size: Option<(i32, i32)>,
}

#[derive(Default)]
struct OutputGeometry {
    entries: Vec<OutputEntry>,
}

impl Dispatch<WlRegistry, GlobalListContents> for OutputGeometry {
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

wayland_client::delegate_noop!(OutputGeometry: ignore WlOutput);
wayland_client::delegate_noop!(OutputGeometry: ignore ZxdgOutputManagerV1);

impl Dispatch<ZxdgOutputV1, usize> for OutputGeometry {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        &index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(entry) = state.entries.get_mut(index) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => entry.position = Some((x, y)),
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                entry.size = Some((width, height));
            }
            _ => {}
        }
    }
}

fn logical_bounds(position: (i32, i32), size: (i32, i32)) -> Option<Bounds<Pixels>> {
    if size.0 <= 0 || size.1 <= 0 {
        return None;
    }
    Some(Bounds {
        origin: gpui::point(px(position.0 as f32), px(position.1 as f32)),
        size: gpui::size(px(size.0 as f32), px(size.1 as f32)),
    })
}

pub fn output_bounds_list() -> Vec<Bounds<Pixels>> {
    let Ok(connection) = Connection::connect_to_env() else {
        return Vec::new();
    };
    let Ok((globals, mut queue)) = registry_queue_init::<OutputGeometry>(&connection) else {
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
    let qh = queue.handle();
    let Ok(manager) = globals.bind::<ZxdgOutputManagerV1, OutputGeometry, _>(&qh, 1..=3, ()) else {
        return Vec::new();
    };
    let mut geometry = OutputGeometry {
        entries: (0..output_globals.len())
            .map(|_| OutputEntry::default())
            .collect(),
    };
    let mut _bound = Vec::with_capacity(output_globals.len());
    for (index, (name, version)) in output_globals.into_iter().enumerate() {
        let output = globals
            .registry()
            .bind::<WlOutput, _, _>(name, version, &qh, ());
        let xdg_output = manager.get_xdg_output(&output, &qh, index);
        _bound.push((output, xdg_output));
    }
    if queue.roundtrip(&mut geometry).is_err() || queue.roundtrip(&mut geometry).is_err() {
        return Vec::new();
    }
    geometry
        .entries
        .into_iter()
        .filter_map(|entry| logical_bounds(entry.position?, entry.size?))
        .collect()
}

pub fn single_output_bounds() -> Option<Bounds<Pixels>> {
    let outputs = output_bounds_list();
    if outputs.len() != 1 {
        return None;
    }
    outputs.into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonpositive_output_geometry_is_rejected() {
        assert!(logical_bounds((0, 0), (0, 600)).is_none());
        assert!(logical_bounds((0, 0), (960, 0)).is_none());
        assert!(logical_bounds((0, 0), (-1, 600)).is_none());
        assert!(logical_bounds((0, 0), (960, -600)).is_none());
    }

    #[test]
    fn fractional_output_geometry_is_kept_verbatim() {
        let bounds = logical_bounds((-1200, 40), (1536, 864)).expect("logical bounds");
        assert_eq!(f32::from(bounds.origin.x), -1200.0);
        assert_eq!(f32::from(bounds.origin.y), 40.0);
        assert_eq!(f32::from(bounds.size.width), 1536.0);
        assert_eq!(f32::from(bounds.size.height), 864.0);
    }
}
