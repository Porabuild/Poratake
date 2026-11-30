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
struct OutputGeometry {
    position: Option<(i32, i32)>,
    size: Option<(i32, i32)>,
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

impl Dispatch<ZxdgOutputV1, ()> for OutputGeometry {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => state.position = Some((x, y)),
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                state.size = Some((width, height));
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

pub fn single_output_bounds() -> Option<Bounds<Pixels>> {
    let connection = Connection::connect_to_env().ok()?;
    let (globals, mut queue) = registry_queue_init::<OutputGeometry>(&connection).ok()?;
    let (name, version) = globals.contents().with_list(|list| {
        let mut outputs = list
            .iter()
            .filter(|global| global.interface == WlOutput::interface().name);
        let output = outputs.next()?;
        outputs
            .next()
            .is_none()
            .then_some((output.name, output.version))
    })?;
    let version = version.min(WlOutput::interface().version);
    let qh = queue.handle();
    let manager = globals
        .bind::<ZxdgOutputManagerV1, OutputGeometry, ()>(&qh, 1..=3, ())
        .ok()?;
    let output = globals
        .registry()
        .bind::<WlOutput, _, _>(name, version, &qh, ());
    let _xdg_output = manager.get_xdg_output(&output, &qh, ());
    let mut geometry = OutputGeometry::default();
    queue.roundtrip(&mut geometry).ok()?;
    logical_bounds(geometry.position?, geometry.size?)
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
