use poratake_daemon_common::geometry::{CaptureRect, DisplayOrigin};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Monitor,
    Window,
    Virtual,
}

impl SourceKind {
    pub const fn for_recording(window_mode: bool) -> Self {
        if window_mode {
            Self::Window
        } else {
            Self::Monitor
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Monitor => "monitor",
            Self::Window => "window",
            Self::Virtual => "virtual",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureCursor {
    Hidden,
    Metadata,
    Embedded,
}

impl CaptureCursor {
    const fn fallbacks(self) -> [Self; 3] {
        match self {
            Self::Hidden => [Self::Hidden, Self::Embedded, Self::Metadata],
            Self::Metadata => [Self::Metadata, Self::Hidden, Self::Embedded],
            Self::Embedded => [Self::Embedded, Self::Hidden, Self::Metadata],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourceRequest {
    pub kind: SourceKind,
    pub cursor: CaptureCursor,
    pub frame_rate: u32,
    pub target: Option<CaptureRect>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamInfo {
    pub node_id: u32,
    pub position: Option<DisplayOrigin>,
    pub logical_size: Option<(u32, u32)>,
    pub source: Option<SourceKind>,
}

pub fn resolve_cursor(
    preferred: CaptureCursor,
    supports: impl Fn(CaptureCursor) -> bool,
) -> Option<CaptureCursor> {
    preferred
        .fallbacks()
        .into_iter()
        .find(|cursor| supports(*cursor))
}

pub fn logical_size(size: Option<(i32, i32)>) -> Option<(u32, u32)> {
    let (width, height) = size?;
    let width = u32::try_from(width).ok().filter(|width| *width > 0)?;
    let height = u32::try_from(height).ok().filter(|height| *height > 0)?;
    Some((width, height))
}

pub fn position(position: Option<(i32, i32)>) -> Option<DisplayOrigin> {
    position.map(|(x, y)| DisplayOrigin { x, y })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_preferred_cursor_mode_when_the_portal_offers_it() {
        assert_eq!(
            resolve_cursor(CaptureCursor::Hidden, |_| true),
            Some(CaptureCursor::Hidden)
        );
        assert_eq!(
            resolve_cursor(CaptureCursor::Embedded, |_| true),
            Some(CaptureCursor::Embedded)
        );
    }

    #[test]
    fn falls_back_to_the_other_cursor_mode_or_leaves_it_unset() {
        assert_eq!(
            resolve_cursor(CaptureCursor::Hidden, |cursor| cursor
                == CaptureCursor::Embedded),
            Some(CaptureCursor::Embedded)
        );
        assert_eq!(resolve_cursor(CaptureCursor::Embedded, |_| false), None);
    }

    #[test]
    fn accepts_only_positive_logical_sizes() {
        assert_eq!(logical_size(Some((1920, 1080))), Some((1920, 1080)));
        assert_eq!(logical_size(Some((0, 1080))), None);
        assert_eq!(logical_size(Some((1920, -1))), None);
        assert_eq!(logical_size(None), None);
    }

    #[test]
    fn keeps_negative_monitor_positions() {
        assert_eq!(
            position(Some((-2560, 180))),
            Some(DisplayOrigin { x: -2560, y: 180 })
        );
        assert_eq!(position(None), None);
    }

    #[test]
    fn names_each_source_kind_for_its_token_file() {
        assert_eq!(SourceKind::Monitor.id(), "monitor");
        assert_eq!(SourceKind::Window.id(), "window");
        assert_eq!(SourceKind::Virtual.id(), "virtual");
    }

    #[test]
    fn maps_window_mode_to_window_or_monitor_source_kind() {
        assert_eq!(SourceKind::for_recording(true), SourceKind::Window);
        assert_eq!(SourceKind::for_recording(false), SourceKind::Monitor);
    }
}
