//! Source-level guards for mistakes the type system cannot catch.
//!
//! These scan the crate the way `tests/unit/daemon-module-parity.test.ts`
//! scrapes the daemons: cheaply, at test time, so a whole class of defect
//! cannot come back unnoticed.

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    fn rust_sources() -> Vec<PathBuf> {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    out.push(path);
                }
            }
        }

        let mut files = Vec::new();
        walk(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("src").as_path(),
            &mut files,
        );
        // This file quotes the patterns it looks for.
        files.retain(|path| path.file_name().is_some_and(|name| name != "lints.rs"));
        assert!(files.len() > 50, "expected to find the crate sources");
        files
    }

    /// `Entity::read` panics with "cannot read … while it is already being
    /// updated" when the entity is leased, which is exactly the case inside its
    /// own `Render::render`. Every render path must take what it needs as a
    /// parameter instead — this crashed the onboarding shortcuts step and would
    /// have crashed most of the video editor sidebar.
    #[test]
    fn no_view_reads_itself_while_rendering() {
        let mut offenders = Vec::new();
        for path in rust_sources() {
            let source = std::fs::read_to_string(&path).expect("read source");
            for (index, line) in source.lines().enumerate() {
                if line.contains("cx.entity().read(cx)") {
                    offenders.push(format!("{}:{}", path.display(), index + 1));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "`cx.entity().read(cx)` panics inside the owning view's render; \
             pass the value in instead. Found at:\n  {}",
            offenders.join("\n  ")
        );
    }

    #[test]
    fn radii_are_taken_from_the_scale_rather_than_written_out() {
        const STOCK: [&str; 4] = [
            ".rounded(px(24.0))",
            ".rounded(px(32.0))",
            ".rounded(px(16.0))",
            ".rounded(px(12.0))",
        ];
        let mut offenders = Vec::new();
        for path in rust_sources() {
            let source = std::fs::read_to_string(&path).expect("read source");
            for (index, line) in source.lines().enumerate() {
                if STOCK.iter().any(|stock| line.contains(stock)) {
                    offenders.push(format!("{}:{}", path.display(), index + 1));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "these look like stock Tailwind radii; this app pins `--radius` to \
             0.125rem, so use `chrome::RADIUS_*`. Found at:\n  {}",
            offenders.join("\n  ")
        );
    }

    /// `assert_eq!(SOME_CONSTANT, 32.0)` restates the constant's definition: it
    /// fails only when someone changes the value on purpose, so it tests
    /// nothing, keeps dead constants alive and doubles every design change.
    /// Assert the behavior the constant drives instead.
    #[test]
    fn constants_are_not_pinned_to_literals() {
        fn top_level_args(arguments: &str) -> Vec<&str> {
            let mut args = Vec::new();
            let mut depth = 0i32;
            let mut start = 0;
            for (index, byte) in arguments.bytes().enumerate() {
                match byte {
                    b'(' | b'[' | b'{' => depth += 1,
                    b')' | b']' | b'}' => depth -= 1,
                    b',' if depth == 0 => {
                        args.push(arguments[start..index].trim());
                        start = index + 1;
                    }
                    _ => {}
                }
            }
            args.push(arguments[start..].trim());
            args
        }
        fn is_constant(arg: &str) -> bool {
            let name = arg.rsplit("::").next().unwrap_or(arg);
            arg.split("::").all(|segment| {
                !segment.is_empty()
                    && segment
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_')
            }) && name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                && name
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        }
        fn is_number(arg: &str) -> bool {
            let digits = arg.strip_prefix('-').unwrap_or(arg);
            digits.chars().next().is_some_and(|c| c.is_ascii_digit())
                && digits
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
        }

        let mut offenders = Vec::new();
        for path in rust_sources() {
            let source = std::fs::read_to_string(&path).expect("read source");
            let mut from = 0;
            while let Some(found) = source[from..].find("assert_eq!(") {
                let open = from + found + "assert_eq!".len();
                let close = call_end(&source, open);
                let args = top_level_args(&source[open + 1..close.saturating_sub(1)]);
                if let [left, right, ..] = args[..] {
                    if (is_constant(left) && is_number(right))
                        || (is_number(left) && is_constant(right))
                    {
                        let line = source[..open].matches('\n').count() + 1;
                        offenders.push(format!("{}:{line}", path.display()));
                    }
                }
                from = close.max(open + 1);
            }
        }
        assert!(
            offenders.is_empty(),
            "a constant compared with a literal only restates its definition; \
             test what the value drives. Found at:\n  {}",
            offenders.join("\n  ")
        );
    }

    /// The argument of the call whose `(` is at `open`, as (start, end) byte
    /// offsets of the whole call including its name.
    fn call_end(source: &str, open: usize) -> usize {
        let bytes = source.as_bytes();
        let mut depth = 0i32;
        let mut i = open;
        while i < source.len() {
            match bytes[i] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return i + 1;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        source.len()
    }

    fn builder_chains(source: &str, constructor: &str) -> Vec<(usize, String)> {
        let mut out = Vec::new();
        let mut from = 0usize;
        while let Some(found) = source[from..].find(constructor) {
            let start = from + found;
            let Some(paren) = source[start..].find('(') else {
                break;
            };
            let mut end = call_end(source, start + paren);
            loop {
                let tail = &source[end..];
                let trimmed = tail.trim_start();
                let Some(paren) = trimmed.find('(') else {
                    break;
                };
                let name = &trimmed[1..paren];
                let is_method = trimmed.starts_with('.')
                    && !name.is_empty()
                    && name.chars().all(|c| c.is_ascii_lowercase() || c == '_');
                if !is_method {
                    break;
                }
                end = call_end(source, end + (tail.len() - trimmed.len()) + paren);
            }
            let line = source[..start].matches('\n').count() + 1;
            out.push((line, source[start..end].to_string()));
            from = end;
        }
        out
    }

    fn chain_calls(chain: &str) -> Vec<(&str, &str)> {
        let mut calls = Vec::new();
        let Some(open) = chain.find('(') else {
            return calls;
        };
        let mut end = call_end(chain, open);
        loop {
            let rest = &chain[end..];
            let trimmed = rest.trim_start();
            let Some(paren) = trimmed.find('(') else {
                break;
            };
            let open = end + (rest.len() - trimmed.len()) + paren;
            let close = call_end(chain, open);
            calls.push((&trimmed[1..paren], &chain[open..close]));
            end = close;
        }
        calls
    }

    /// A button showing an icon *and* text must still carry an accessible name.
    /// `Button::label` is the name, and it paints before every child — so an
    /// icon written first still lands after the text, and moving the text into
    /// a child to fix the order silently drops the name. `content` is the only
    /// path that gives both, so a chain with an icon and a text child has to
    /// have gone through `label`. Sixteen buttons were nameless this way.
    #[test]
    fn buttons_with_an_icon_and_a_label_still_name_themselves() {
        let mut offenders = Vec::new();
        for path in rust_sources() {
            let source = std::fs::read_to_string(&path).expect("read source");
            for (line, chain) in builder_chains(&source, "Button::new") {
                if !chain.contains("icon_element(") || chain.contains("label(") {
                    continue;
                }
                let has_text_child = chain
                    .match_indices(".child(")
                    .map(|(at, _)| {
                        &chain[at + ".child(".len()..call_end(&chain, at + ".child(".len() - 1)]
                    })
                    .any(|arg| {
                        let arg = arg.trim();
                        !arg.contains("icon_element(") && !arg.contains('(') && arg.starts_with('"')
                    });
                if has_text_child {
                    offenders.push(format!("{}:{}", path.display(), line));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "these buttons show an icon and text but have no accessible name; \
             add `.label(text)` for the name and `.content(|_| \
             primitives::icon_label(..))` for the painted row. Found at:\n  {}",
            offenders.join("\n  ")
        );
    }

    #[test]
    fn icon_only_buttons_have_an_accessible_name() {
        let mut offenders = Vec::new();
        for path in rust_sources() {
            let source = std::fs::read_to_string(&path).expect("read source");
            for (line, chain) in builder_chains(&source, "Button::new") {
                let calls = chain_calls(&chain);
                let icon_only = calls
                    .iter()
                    .any(|(name, arg)| *name == "is_icon_only" && *arg != "(false)");
                let named = calls.iter().any(|(name, arg)| match *name {
                    "aria_label" | "label" => true,
                    "when" | "when_some" => arg.contains(".aria_label("),
                    _ => false,
                });
                if icon_only && !named {
                    offenders.push(format!("{}:{}", path.display(), line));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "icon-only buttons have no accessible name; add `.aria_label(..)` \
             or `.label(..)`. Found at:\n  {}",
            offenders.join("\n  ")
        );
    }

    #[test]
    fn hand_rolled_focus_rings_wait_for_keyboard_input() {
        let mut offenders = Vec::new();
        for path in rust_sources() {
            if path.ends_with("ui/primitives.rs") || path.ends_with("ui/lints.rs") {
                continue;
            }
            let source = std::fs::read_to_string(&path).expect("read source");
            for (index, line) in source.lines().enumerate() {
                if line.contains("focus_ring(") && !line.contains("keyboard_focus_ring(") {
                    offenders.push(format!("{}:{}", path.display(), index + 1));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "a hand-rolled focus ring must go through \
             `primitives::keyboard_focus_ring` so it shows only after keyboard \
             input, like HeroGPUI's controls. Found at:\n  {}",
            offenders.join("\n  ")
        );
    }

    #[test]
    fn select_trigger_padding_comes_from_the_theme() {
        let mut offenders = Vec::new();
        for path in rust_sources() {
            let source = std::fs::read_to_string(&path).expect("read source");
            for (line, chain) in builder_chains(&source, "Select::new") {
                let pads_vertically =
                    chain_calls(&chain)
                        .into_iter()
                        .any(|(name, arg)| match name {
                            "py" | "pt" | "pb" => true,
                            "sx" => [".py(", ".pt(", ".pb("]
                                .iter()
                                .any(|call| arg.contains(call)),
                            _ => false,
                        });
                if pads_vertically {
                    offenders.push(format!("{}:{}", path.display(), line));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "`Select`'s `Styled` padding pads the component root, not the \
             trigger; set `SelectStyle::padding_y` in `theme/bridge.rs` instead. \
             Found at:\n  {}",
            offenders.join("\n  ")
        );
    }

    #[test]
    fn overlay_and_preview_recipes_live_on_reusable_helpers() {
        let mut offenders = Vec::new();
        for path in rust_sources() {
            let name = path.file_name().and_then(|name| name.to_str());
            if matches!(
                name,
                Some("toolbar.rs" | "preview.rs" | "icon_button.rs" | "bridge.rs" | "lints.rs")
            ) {
                continue;
            }
            let source = std::fs::read_to_string(&path).expect("read source");
            for (index, line) in source.lines().enumerate() {
                if line.contains(".recipe(\"overlay\")")
                    || line.contains(".recipe(\"preview\")")
                    || line.contains(".recipe(\"preview-pill\")")
                    || line.contains(".recipe(\"compact-icon\")")
                {
                    offenders.push(format!("{}:{}", path.display(), index + 1));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "overlay/preview/compact-icon recipes belong on ui/toolbar.rs, \
             ui/preview.rs, and ui/icon_button.rs so views compose those \
             helpers. Found at:\n  {}",
            offenders.join("\n  ")
        );
    }
}
