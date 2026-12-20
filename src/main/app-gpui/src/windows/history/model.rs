use crate::history_store::{HistoryItem, HistoryItemType};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HistoryFilter {
    All,
    Pinned,
    Screenshot,
    Video,
}

impl HistoryFilter {
    pub const ALL: [HistoryFilter; 4] = [Self::All, Self::Pinned, Self::Screenshot, Self::Video];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Pinned => "Pinned",
            Self::Screenshot => "Screenshots",
            Self::Video => "Videos",
        }
    }

    pub fn icon(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::Pinned => Some("pin"),
            Self::Screenshot => Some("camera"),
            Self::Video => Some("video"),
        }
    }

    pub fn empty_label(self) -> &'static str {
        match self {
            Self::Pinned => "No pinned captures",
            Self::Screenshot => "No screenshots found",
            Self::Video => "No videos found",
            Self::All => "No captures found",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Pinned => "pinned",
            Self::Screenshot => "screenshot",
            Self::Video => "video",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "pinned" => Self::Pinned,
            "screenshot" => Self::Screenshot,
            "video" => Self::Video,
            _ => Self::All,
        }
    }

    fn matches(self, item: &HistoryItem) -> bool {
        match self {
            Self::All => true,
            Self::Pinned => item.pinned,
            Self::Screenshot => item.r#type == HistoryItemType::Screenshot,
            Self::Video => item.r#type == HistoryItemType::Video,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HistorySortOrder {
    Newest,
    Oldest,
}

impl HistorySortOrder {
    pub fn toggled(self) -> Self {
        match self {
            Self::Newest => Self::Oldest,
            Self::Oldest => Self::Newest,
        }
    }

    pub fn tooltip(self) -> &'static str {
        match self {
            Self::Newest => "Newest first",
            Self::Oldest => "Oldest first",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Newest => "newest",
            Self::Oldest => "oldest",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "oldest" => Self::Oldest,
            _ => Self::Newest,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HistoryLayout {
    Grid,
    List,
}

pub const GRID_COLUMNS: usize = 2;

pub fn columns_for_layout(layout: HistoryLayout, grid_columns: usize) -> usize {
    match layout {
        HistoryLayout::Grid => grid_columns.max(1),
        HistoryLayout::List => 1,
    }
}

pub fn row_count(item_count: usize, layout: HistoryLayout, grid_columns: usize) -> usize {
    let columns = columns_for_layout(layout, grid_columns);
    item_count.div_ceil(columns)
}

pub fn row_for_item(item_index: usize, layout: HistoryLayout, grid_columns: usize) -> usize {
    item_index / columns_for_layout(layout, grid_columns)
}

pub fn row_item_range(
    row_index: usize,
    item_count: usize,
    layout: HistoryLayout,
    grid_columns: usize,
) -> std::ops::Range<usize> {
    let columns = columns_for_layout(layout, grid_columns);
    let start = row_index.saturating_mul(columns).min(item_count);
    let end = start.saturating_add(columns).min(item_count);
    start..end
}

impl HistoryLayout {
    pub fn toggled(self) -> Self {
        match self {
            Self::Grid => Self::List,
            Self::List => Self::Grid,
        }
    }

    pub fn toggle_icon(self) -> &'static str {
        match self {
            Self::Grid => "layout-list",
            Self::List => "layout-grid",
        }
    }

    pub fn toggle_tooltip(self) -> &'static str {
        match self {
            Self::Grid => "Switch to list",
            Self::List => "Switch to grid",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Grid => "grid",
            Self::List => "list",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "list" => Self::List,
            _ => Self::Grid,
        }
    }
}

pub fn matches_query(item: &HistoryItem, query: &str) -> bool {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return true;
    }
    let kind_label = match item.r#type {
        HistoryItemType::Screenshot => "screenshot",
        HistoryItemType::Video => "video",
    };
    item.original_path.to_ascii_lowercase().contains(&needle)
        || item.id.to_ascii_lowercase().contains(&needle)
        || kind_label.contains(&needle)
}

pub fn visible_items<'a>(
    items: &'a [HistoryItem],
    filter: HistoryFilter,
    order: HistorySortOrder,
    query: &str,
) -> Vec<&'a HistoryItem> {
    let mut result: Vec<&HistoryItem> = items
        .iter()
        .filter(|item| filter.matches(item) && matches_query(item, query))
        .collect();
    if order == HistorySortOrder::Oldest {
        result.reverse();
    }
    result
}

pub fn format_relative_time(timestamp_ms: i64, now_ms: i64) -> String {
    let seconds = ((now_ms - timestamp_ms).max(0)) / 1000;
    let minutes = seconds / 60;
    let hours = minutes / 60;
    let days = hours / 24;

    if days > 0 {
        return if days == 1 {
            "1 day ago".to_string()
        } else {
            format!("{days} days ago")
        };
    }
    if hours > 0 {
        return if hours == 1 {
            "1 hour ago".to_string()
        } else {
            format!("{hours} hours ago")
        };
    }
    if minutes > 0 {
        return if minutes == 1 {
            "1 minute ago".to_string()
        } else {
            format!("{minutes} minutes ago")
        };
    }
    "Just now".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, kind: HistoryItemType) -> HistoryItem {
        HistoryItem {
            id: id.to_string(),
            timestamp: 0,
            original_path: format!("/tmp/{id}"),
            r#type: kind,
            editor_state: None,
            duration: None,
            pinned: false,
        }
    }

    #[test]
    fn the_tab_strip_matches_the_renderer_filter_options() {
        assert_eq!(
            HistoryFilter::ALL.map(|option| (option.as_str(), option.label(), option.icon())),
            [
                ("all", "All", None),
                ("pinned", "Pinned", Some("pin")),
                ("screenshot", "Screenshots", Some("camera")),
                ("video", "Videos", Some("video")),
            ]
        );
    }

    #[test]
    fn filters_and_reverses_like_the_renderer() {
        let mut pinned = item("d", HistoryItemType::Screenshot);
        pinned.pinned = true;
        let items = vec![
            item("a", HistoryItemType::Screenshot),
            item("b", HistoryItemType::Video),
            item("c", HistoryItemType::Screenshot),
            pinned,
        ];

        let all = visible_items(&items, HistoryFilter::All, HistorySortOrder::Newest, "");
        assert_eq!(all.len(), 4);

        let pinned_only =
            visible_items(&items, HistoryFilter::Pinned, HistorySortOrder::Newest, "");
        assert_eq!(pinned_only.len(), 1);
        assert_eq!(pinned_only[0].id, "d");

        let videos = visible_items(&items, HistoryFilter::Video, HistorySortOrder::Newest, "");
        assert_eq!(videos.len(), 1);
        assert_eq!(videos[0].id, "b");

        let oldest = visible_items(&items, HistoryFilter::All, HistorySortOrder::Oldest, "");
        assert_eq!(oldest[0].id, "d");

        let searched = visible_items(&items, HistoryFilter::All, HistorySortOrder::Newest, "B");
        assert_eq!(searched.len(), 1);
        assert_eq!(searched[0].id, "b");

        let combined = visible_items(
            &items,
            HistoryFilter::Pinned,
            HistorySortOrder::Newest,
            "/tmp/d",
        );
        assert_eq!(combined.len(), 1);
        assert_eq!(combined[0].id, "d");
    }

    #[test]
    fn formats_relative_time_like_the_renderer() {
        let minute = 60_000;
        let hour = 60 * minute;
        let day = 24 * hour;
        assert_eq!(format_relative_time(0, 0), "Just now");
        assert_eq!(format_relative_time(0, 30_000), "Just now");
        assert_eq!(format_relative_time(0, minute), "1 minute ago");
        assert_eq!(format_relative_time(0, 5 * minute), "5 minutes ago");
        assert_eq!(format_relative_time(0, hour), "1 hour ago");
        assert_eq!(format_relative_time(0, 3 * hour), "3 hours ago");
        assert_eq!(format_relative_time(0, day), "1 day ago");
        assert_eq!(format_relative_time(0, 2 * day), "2 days ago");
    }

    #[test]
    fn preference_strings_round_trip() {
        for filter in HistoryFilter::ALL {
            assert_eq!(HistoryFilter::parse(filter.as_str()), filter);
        }
        for order in [HistorySortOrder::Newest, HistorySortOrder::Oldest] {
            assert_eq!(HistorySortOrder::parse(order.as_str()), order);
        }
        for layout in [HistoryLayout::Grid, HistoryLayout::List] {
            assert_eq!(HistoryLayout::parse(layout.as_str()), layout);
        }
    }

    #[test]
    fn virtualized_row_math_chunks_grid_and_list_layouts() {
        assert_eq!(row_count(0, HistoryLayout::Grid, 2), 0);
        assert_eq!(row_count(1, HistoryLayout::Grid, 2), 1);
        assert_eq!(row_count(2, HistoryLayout::Grid, 2), 1);
        assert_eq!(row_count(3, HistoryLayout::Grid, 2), 2);
        assert_eq!(row_count(5, HistoryLayout::Grid, 2), 3);
        assert_eq!(row_count(5, HistoryLayout::Grid, 1), 5);
        assert_eq!(row_count(5, HistoryLayout::Grid, 0), 5);
        assert_eq!(row_count(5, HistoryLayout::List, 2), 5);

        assert_eq!(row_for_item(0, HistoryLayout::Grid, 2), 0);
        assert_eq!(row_for_item(1, HistoryLayout::Grid, 2), 0);
        assert_eq!(row_for_item(2, HistoryLayout::Grid, 2), 1);
        assert_eq!(row_for_item(3, HistoryLayout::Grid, 2), 1);
        assert_eq!(row_for_item(4, HistoryLayout::Grid, 2), 2);
        assert_eq!(row_for_item(3, HistoryLayout::Grid, 1), 3);
        assert_eq!(row_for_item(3, HistoryLayout::List, 2), 3);

        assert_eq!(row_item_range(0, 5, HistoryLayout::Grid, 2), 0..2);
        assert_eq!(row_item_range(1, 5, HistoryLayout::Grid, 2), 2..4);
        assert_eq!(row_item_range(2, 5, HistoryLayout::Grid, 2), 4..5);
        assert_eq!(row_item_range(3, 5, HistoryLayout::Grid, 2), 5..5);
        assert_eq!(row_item_range(0, 0, HistoryLayout::Grid, 2), 0..0);
        assert_eq!(row_item_range(2, 5, HistoryLayout::Grid, 1), 2..3);
        assert_eq!(row_item_range(2, 5, HistoryLayout::List, 2), 2..3);
    }
}
