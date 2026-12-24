use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::process::Command;

use anyhow::{Context as _, Result, anyhow};
#[cfg(any(feature = "wayland", test))]
use poratake_daemon_common::geometry::CaptureRect;
use poratake_daemon_common::geometry::{WindowBounds, WindowInfo};
use serde::Deserialize;

const MIN_WINDOW_SIZE: f64 = 50.0;

#[derive(Deserialize)]
struct HyprlandMonitor {
    #[serde(rename = "activeWorkspace")]
    active_workspace: Option<HyprlandWorkspaceRef>,
}

#[derive(Deserialize)]
struct HyprlandWorkspaceRef {
    id: i64,
}

#[derive(Deserialize)]
struct HyprlandClient {
    address: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    class: String,
    #[serde(default)]
    pid: i64,
    #[serde(default)]
    mapped: bool,
    #[serde(default)]
    hidden: bool,
    at: [f64; 2],
    size: [f64; 2],
    workspace: Option<HyprlandWorkspaceRef>,
}

#[derive(Deserialize)]
struct SwayNode {
    #[serde(default)]
    id: i64,
    #[serde(rename = "type", default)]
    node_type: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    app_id: Option<String>,
    #[serde(default)]
    pid: Option<i64>,
    #[serde(default)]
    visible: Option<bool>,
    #[serde(default)]
    focused: Option<bool>,
    #[serde(default)]
    rect: Option<SwayRect>,
    #[serde(default)]
    nodes: Vec<SwayNode>,
    #[serde(default)]
    floating_nodes: Vec<SwayNode>,
}

#[derive(Deserialize)]
struct SwayRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[cfg(any(feature = "wayland", test))]
#[derive(Deserialize)]
struct HyprlandActiveWindow {
    #[serde(default)]
    pid: i64,
    #[serde(default)]
    mapped: bool,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    at: [f64; 2],
    #[serde(default)]
    size: [f64; 2],
}

fn non_empty(value: Option<&OsStr>) -> bool {
    value.is_some_and(|raw| !raw.is_empty())
}

pub fn list_windows() -> Result<Vec<WindowInfo>> {
    let own_pid = std::process::id();
    if non_empty(std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").as_deref()) {
        return list_hyprland_windows(own_pid);
    }
    if non_empty(std::env::var_os("SWAYSOCK").as_deref()) {
        return list_sway_windows(own_pid);
    }
    Err(anyhow!("Wayland window listing requires Hyprland or Sway"))
}

#[cfg(feature = "wayland")]
pub fn window_bounds(window_id: i64) -> Option<CaptureRect> {
    let windows = list_windows().ok()?;
    let info = windows
        .into_iter()
        .find(|window| window.window_id == window_id)?;
    let width = info.bounds.width.round() as i32;
    let height = info.bounds.height.round() as i32;
    if width <= 0 || height <= 0 {
        return None;
    }
    Some(CaptureRect {
        x: info.bounds.x.round() as i32,
        y: info.bounds.y.round() as i32,
        width,
        height,
    })
}

#[cfg(feature = "wayland")]
pub fn active_window_bounds(excluded_pids: &[u32]) -> Option<CaptureRect> {
    if non_empty(std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").as_deref()) {
        let output = Command::new("hyprctl")
            .args(["-j", "activewindow"])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let json = String::from_utf8_lossy(&output.stdout);
        return parse_hyprland_active_window(&json, excluded_pids);
    }
    if non_empty(std::env::var_os("SWAYSOCK").as_deref()) {
        let output = Command::new("swaymsg")
            .args(["-t", "get_tree"])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let json = String::from_utf8_lossy(&output.stdout);
        return parse_sway_focused_window(&json, excluded_pids);
    }
    None
}

#[cfg(any(feature = "wayland", test))]
pub fn parse_hyprland_active_window(json: &str, excluded_pids: &[u32]) -> Option<CaptureRect> {
    let window: HyprlandActiveWindow = serde_json::from_str(json).ok()?;
    if !window.mapped || window.hidden || window.pid <= 0 {
        return None;
    }
    if excluded_pids.contains(&(window.pid as u32)) {
        return None;
    }
    let width = window.size[0].round() as i32;
    let height = window.size[1].round() as i32;
    if width < MIN_WINDOW_SIZE as i32 || height < MIN_WINDOW_SIZE as i32 {
        return None;
    }
    Some(CaptureRect {
        x: window.at[0].round() as i32,
        y: window.at[1].round() as i32,
        width,
        height,
    })
}

#[cfg(any(feature = "wayland", test))]
pub fn parse_sway_focused_window(tree_json: &str, excluded_pids: &[u32]) -> Option<CaptureRect> {
    let root: SwayNode = serde_json::from_str(tree_json).ok()?;
    find_sway_focused_window(&root, excluded_pids)
}

#[cfg(any(feature = "wayland", test))]
fn find_sway_focused_window(node: &SwayNode, excluded_pids: &[u32]) -> Option<CaptureRect> {
    let is_leaf = node.nodes.is_empty() && node.floating_nodes.is_empty();
    let is_window_kind = matches!(node.node_type.as_str(), "con" | "floating_con");
    if is_leaf
        && is_window_kind
        && node.focused == Some(true)
        && node.visible.unwrap_or(true)
        && let Some(pid) = node.pid
        && pid > 0
        && !excluded_pids.contains(&(pid as u32))
        && let Some(rect) = &node.rect
    {
        let width = rect.width.round() as i32;
        let height = rect.height.round() as i32;
        if width >= MIN_WINDOW_SIZE as i32 && height >= MIN_WINDOW_SIZE as i32 {
            return Some(CaptureRect {
                x: rect.x.round() as i32,
                y: rect.y.round() as i32,
                width,
                height,
            });
        }
    }
    for child in node.nodes.iter().chain(node.floating_nodes.iter()) {
        if let Some(found) = find_sway_focused_window(child, excluded_pids) {
            return Some(found);
        }
    }
    None
}

fn list_hyprland_windows(own_pid: u32) -> Result<Vec<WindowInfo>> {
    let clients_out = Command::new("hyprctl")
        .args(["-j", "clients"])
        .output()
        .context("failed to execute hyprctl clients")?;
    if !clients_out.status.success() {
        return Err(anyhow!("hyprctl -j clients exited with failure"));
    }
    let monitors_out = Command::new("hyprctl")
        .args(["-j", "monitors"])
        .output()
        .context("failed to execute hyprctl monitors")?;
    if !monitors_out.status.success() {
        return Err(anyhow!("hyprctl -j monitors exited with failure"));
    }
    let clients = String::from_utf8_lossy(&clients_out.stdout);
    let monitors = String::from_utf8_lossy(&monitors_out.stdout);
    parse_hyprland_clients(&clients, &monitors, own_pid)
}

fn list_sway_windows(own_pid: u32) -> Result<Vec<WindowInfo>> {
    let output = Command::new("swaymsg")
        .args(["-t", "get_tree"])
        .output()
        .context("failed to execute swaymsg get_tree")?;
    if !output.status.success() {
        return Err(anyhow!("swaymsg -t get_tree exited with failure"));
    }
    let tree = String::from_utf8_lossy(&output.stdout);
    parse_sway_tree(&tree, own_pid)
}

pub fn parse_hyprland_window_id(address: &str) -> Option<i64> {
    let trimmed = address.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if hex.is_empty() {
        return None;
    }
    let raw = u64::from_str_radix(hex, 16).ok()?;
    let positive = (raw & (i64::MAX as u64)) as i64;
    (positive > 0).then_some(positive)
}

pub fn parse_hyprland_clients(
    clients_json: &str,
    monitors_json: &str,
    own_pid: u32,
) -> Result<Vec<WindowInfo>> {
    let monitors: Vec<HyprlandMonitor> =
        serde_json::from_str(monitors_json).context("invalid hyprctl monitors JSON")?;
    let active_workspaces: BTreeSet<i64> = monitors
        .into_iter()
        .filter_map(|monitor| monitor.active_workspace.map(|ws| ws.id))
        .collect();
    let clients: Vec<HyprlandClient> =
        serde_json::from_str(clients_json).context("invalid hyprctl clients JSON")?;

    let own_pid_i64 = i64::from(own_pid);
    Ok(clients
        .into_iter()
        .filter_map(|client| {
            if !client.mapped || client.hidden || client.pid == own_pid_i64 {
                return None;
            }
            let workspace_id = client.workspace?.id;
            if !active_workspaces.is_empty() && !active_workspaces.contains(&workspace_id) {
                return None;
            }
            let width = client.size[0];
            let height = client.size[1];
            if width < MIN_WINDOW_SIZE || height < MIN_WINDOW_SIZE {
                return None;
            }
            let window_id = parse_hyprland_window_id(&client.address)?;
            Some(WindowInfo {
                window_id,
                title: client.title,
                owner_name: client.class,
                owner_pid: client.pid,
                bounds: WindowBounds {
                    x: client.at[0],
                    y: client.at[1],
                    width,
                    height,
                },
            })
        })
        .collect())
}

pub fn parse_sway_tree(tree_json: &str, own_pid: u32) -> Result<Vec<WindowInfo>> {
    let root: SwayNode = serde_json::from_str(tree_json).context("invalid sway tree JSON")?;
    let mut windows = Vec::new();
    collect_sway_windows(&root, i64::from(own_pid), &mut windows);
    Ok(windows)
}

fn collect_sway_windows(node: &SwayNode, own_pid: i64, out: &mut Vec<WindowInfo>) {
    let is_leaf = node.nodes.is_empty() && node.floating_nodes.is_empty();
    let is_window_kind = matches!(node.node_type.as_str(), "con" | "floating_con");
    if is_leaf
        && is_window_kind
        && node.visible == Some(true)
        && node.id > 0
        && let Some(pid) = node.pid
        && pid != own_pid
        && let Some(rect) = &node.rect
        && rect.width >= MIN_WINDOW_SIZE
        && rect.height >= MIN_WINDOW_SIZE
    {
        out.push(WindowInfo {
            window_id: node.id,
            title: node.name.clone().unwrap_or_default(),
            owner_name: node.app_id.clone().unwrap_or_default(),
            owner_pid: pid,
            bounds: WindowBounds {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
            },
        });
    }
    for child in &node.nodes {
        collect_sway_windows(child, own_pid, out);
    }
    for child in &node.floating_nodes {
        collect_sway_windows(child, own_pid, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hyprland_hex_window_ids_into_positive_i64() {
        assert_eq!(parse_hyprland_window_id("0x55a1bc12"), Some(0x55a1_bc12));
        assert_eq!(parse_hyprland_window_id("0X10"), Some(16));
        assert_eq!(
            parse_hyprland_window_id("0xffffffffffffffff"),
            Some(i64::MAX)
        );
        assert_eq!(parse_hyprland_window_id("0x0"), None);
        assert_eq!(parse_hyprland_window_id(""), None);
        assert_eq!(parse_hyprland_window_id("not-hex"), None);
    }

    #[test]
    fn parses_visible_hyprland_clients_on_active_workspaces() {
        let monitors = r#"[
            {"activeWorkspace": {"id": 1}},
            {"activeWorkspace": {"id": 3}}
        ]"#;
        let clients = r#"[
            {"address": "0x101", "title": "Editor", "class": "code", "pid": 1000, "mapped": true, "hidden": false, "at": [10, 20], "size": [1200, 800], "workspace": {"id": 1}},
            {"address": "0x102", "title": "Hidden", "class": "term", "pid": 1001, "mapped": true, "hidden": true, "at": [0, 0], "size": [600, 400], "workspace": {"id": 1}},
            {"address": "0x103", "title": "Other WS", "class": "browser", "pid": 1002, "mapped": true, "hidden": false, "at": [0, 0], "size": [800, 600], "workspace": {"id": 2}},
            {"address": "0x104", "title": "Self", "class": "poratake", "pid": 9999, "mapped": true, "hidden": false, "at": [0, 0], "size": [400, 300], "workspace": {"id": 1}},
            {"address": "0x105", "title": "Tiny", "class": "toast", "pid": 1003, "mapped": true, "hidden": false, "at": [0, 0], "size": [40, 40], "workspace": {"id": 3}},
            {"address": "0x106", "title": "Docs", "class": "firefox", "pid": 1004, "mapped": true, "hidden": false, "at": [1920, 0], "size": [1000, 700], "workspace": {"id": 3}}
        ]"#;

        let windows = parse_hyprland_clients(clients, monitors, 9999).expect("parse clients");
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].window_id, 0x101);
        assert_eq!(windows[0].owner_name, "code");
        assert_eq!(windows[0].bounds.x, 10.0);
        assert_eq!(windows[1].window_id, 0x106);
        assert_eq!(windows[1].title, "Docs");
    }

    #[test]
    fn parses_visible_sway_leaf_windows() {
        let tree = r#"{
            "id": 1,
            "type": "root",
            "nodes": [
                {
                    "id": 2,
                    "type": "workspace",
                    "nodes": [
                        {
                            "id": 11,
                            "type": "con",
                            "name": "Terminal",
                            "app_id": "foot",
                            "pid": 2001,
                            "visible": true,
                            "rect": {"x": 0, "y": 24, "width": 960, "height": 1056},
                            "nodes": [],
                            "floating_nodes": []
                        },
                        {
                            "id": 12,
                            "type": "con",
                            "name": "Unseen",
                            "app_id": "foot",
                            "pid": 2002,
                            "visible": false,
                            "rect": {"x": 0, "y": 0, "width": 500, "height": 500},
                            "nodes": [],
                            "floating_nodes": []
                        },
                        {
                            "id": 13,
                            "type": "con",
                            "name": "Self",
                            "app_id": "poratake",
                            "pid": 7777,
                            "visible": true,
                            "rect": {"x": 0, "y": 0, "width": 500, "height": 500},
                            "nodes": [],
                            "floating_nodes": []
                        }
                    ],
                    "floating_nodes": [
                        {
                            "id": 14,
                            "type": "floating_con",
                            "name": "Calc",
                            "app_id": "calc",
                            "pid": 2003,
                            "visible": true,
                            "rect": {"x": 100, "y": 100, "width": 320, "height": 420},
                            "nodes": [],
                            "floating_nodes": []
                        }
                    ]
                }
            ],
            "floating_nodes": []
        }"#;

        let windows = parse_sway_tree(tree, 7777).expect("parse sway tree");
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].window_id, 11);
        assert_eq!(windows[0].owner_name, "foot");
        assert_eq!(windows[1].window_id, 14);
        assert_eq!(windows[1].title, "Calc");
    }

    #[test]
    fn parses_hyprland_active_window_and_respects_exclusions() {
        let active = r#"{"pid": 1234, "mapped": true, "hidden": false, "at": [100, 200], "size": [1280, 720]}"#;
        let rect = parse_hyprland_active_window(active, &[9999]).expect("active rect");
        assert_eq!(rect.x, 100);
        assert_eq!(rect.y, 200);
        assert_eq!(rect.width, 1280);
        assert_eq!(rect.height, 720);
        assert!(parse_hyprland_active_window(active, &[1234]).is_none());
        let hidden =
            r#"{"pid": 1234, "mapped": true, "hidden": true, "at": [0, 0], "size": [800, 600]}"#;
        assert!(parse_hyprland_active_window(hidden, &[]).is_none());
    }

    #[test]
    fn parses_sway_focused_window_and_respects_exclusions() {
        let tree = r#"{
            "id": 1,
            "type": "root",
            "nodes": [
                {
                    "id": 10,
                    "type": "con",
                    "pid": 4321,
                    "visible": true,
                    "focused": true,
                    "rect": {"x": 20, "y": 40, "width": 1024, "height": 768},
                    "nodes": [],
                    "floating_nodes": []
                }
            ],
            "floating_nodes": []
        }"#;
        let rect = parse_sway_focused_window(tree, &[]).expect("focused rect");
        assert_eq!(rect.x, 20);
        assert_eq!(rect.y, 40);
        assert_eq!(rect.width, 1024);
        assert_eq!(rect.height, 768);
        assert!(parse_sway_focused_window(tree, &[4321]).is_none());
    }
}
