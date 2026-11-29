use std::rc::Rc;

use gpui::{AnyElement, App, SharedString, Window};
use herogpui::gpui;

pub type MenuAction = Rc<dyn Fn(&mut Window, &mut App)>;

/// Renders custom leading content for an item (thickness bars, arrow and
/// number previews) the way the renderer's `ListBox.Item` children do.
pub type MenuDecoration = Rc<dyn Fn(&mut App) -> AnyElement>;

#[derive(Clone)]
pub struct MenuItem {
    pub label: SharedString,
    pub icon: Option<SharedString>,
    pub shortcut: Option<SharedString>,
    pub disabled: bool,
    pub danger: bool,
    pub radio: Option<bool>,
    pub trailing_check: bool,
    pub leading: Option<MenuDecoration>,
    pub submenu: Vec<MenuEntry>,
    pub action: Option<MenuAction>,
}

impl MenuItem {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            icon: None,
            shortcut: None,
            disabled: false,
            danger: false,
            radio: None,
            trailing_check: false,
            leading: None,
            submenu: Vec::new(),
            action: None,
        }
    }

    pub fn icon(mut self, icon: impl Into<SharedString>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    pub fn shortcut(mut self, shortcut: impl Into<SharedString>) -> Self {
        let shortcut = shortcut.into();
        if !shortcut.is_empty() {
            self.shortcut = Some(shortcut);
        }
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    pub fn radio(mut self, selected: bool) -> Self {
        self.radio = Some(selected);
        self
    }

    /// A trailing check indicator, matching HeroUI's `ListBox.ItemIndicator`
    /// used by the renderer's select popover.
    pub fn trailing_check(mut self, checked: bool) -> Self {
        self.trailing_check = checked;
        self
    }

    pub fn leading(mut self, render: impl Fn(&mut App) -> AnyElement + 'static) -> Self {
        self.leading = Some(Rc::new(render));
        self
    }

    pub fn submenu(mut self, entries: Vec<MenuEntry>) -> Self {
        self.submenu = entries;
        self
    }

    pub fn on_select(mut self, action: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.action = Some(Rc::new(action));
        self
    }

    pub fn is_interactive(&self) -> bool {
        !self.disabled && (self.action.is_some() || !self.submenu.is_empty())
    }
}

#[derive(Clone)]
pub enum MenuEntry {
    Item(MenuItem),
    Separator,
}

#[derive(Default)]
pub struct MenuBuilder {
    entries: Vec<MenuEntry>,
}

impl MenuBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn item(mut self, item: MenuItem) -> Self {
        self.entries.push(MenuEntry::Item(item));
        self
    }

    pub fn item_when(self, condition: bool, item: MenuItem) -> Self {
        if condition {
            self.item(item)
        } else {
            self
        }
    }

    pub fn separator(mut self) -> Self {
        self.entries.push(MenuEntry::Separator);
        self
    }

    pub fn build(self) -> Vec<MenuEntry> {
        prune(self.entries)
    }
}

pub fn prune(entries: Vec<MenuEntry>) -> Vec<MenuEntry> {
    let mut result: Vec<MenuEntry> = Vec::with_capacity(entries.len());
    for entry in entries {
        if matches!(entry, MenuEntry::Separator)
            && matches!(result.last(), None | Some(MenuEntry::Separator))
        {
            continue;
        }
        result.push(entry);
    }
    while matches!(result.last(), Some(MenuEntry::Separator)) {
        result.pop();
    }
    result
}
