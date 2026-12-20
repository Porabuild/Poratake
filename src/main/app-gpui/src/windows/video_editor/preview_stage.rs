use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PreviewStatus {
    Idle,
    Loading,
    Ready,
    Unavailable,
}

pub struct PreviewStageView {
    image: Option<Arc<gpui::RenderImage>>,
    status: PreviewStatus,
    path: Option<PathBuf>,
    #[cfg(test)]
    render_count: Cell<usize>,
}

impl PreviewStageView {
    pub fn new(path: Option<PathBuf>) -> Self {
        Self {
            image: None,
            status: PreviewStatus::Idle,
            path,
            #[cfg(test)]
            render_count: Cell::new(0),
        }
    }

    pub fn set_frame(&mut self, image: Option<Arc<gpui::RenderImage>>) {
        self.image = image;
    }

    pub fn set_status(&mut self, status: PreviewStatus, path: Option<PathBuf>) {
        self.status = status;
        self.path = path;
    }

    #[cfg(test)]
    pub fn image(&self) -> Option<Arc<gpui::RenderImage>> {
        self.image.clone()
    }

    #[cfg(test)]
    pub fn status(&self) -> PreviewStatus {
        self.status
    }

    #[cfg(test)]
    pub fn render_count(&self) -> usize {
        self.render_count.get()
    }
}

impl Render for PreviewStageView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        self.render_count.set(self.render_count.get() + 1);

        let theme = active_theme(cx);
        let content = match (&self.image, self.status) {
            (Some(image), _) => img(image.clone())
                .size_full()
                .rounded(px(crate::ui::chrome::CONTENT_SURFACE_RADIUS))
                .object_fit(gpui::ObjectFit::Contain)
                .into_any_element(),
            (None, PreviewStatus::Unavailable) => empty_preview(
                "Could not read this recording",
                "The video file could not be decoded. Make sure FFmpeg is installed and the recording is not damaged.",
                self.path
                    .as_deref()
                    .map(|path| SharedString::from(path.to_string_lossy().to_string())),
                &theme,
            ),
            (None, status) => match self.path.as_deref().and_then(model::poster_frame) {
                Some(path) => img(path)
                    .size_full()
                    .rounded(px(crate::ui::chrome::CONTENT_SURFACE_RADIUS))
                    .object_fit(gpui::ObjectFit::Contain)
                    .into_any_element(),
                None if status == PreviewStatus::Loading => loading_preview(&theme),
                None => empty_preview(
                    "No video loaded",
                    "Open a .poratake project to begin editing.",
                    None,
                    &theme,
                ),
            },
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(content)
    }
}

pub struct InspectorSidebarView {
    editor: gpui::WeakEntity<VideoEditorWindow>,
    _subscription: gpui::Subscription,
    #[cfg(test)]
    render_count: Cell<usize>,
}

impl InspectorSidebarView {
    pub fn new(editor: Entity<VideoEditorWindow>, cx: &mut Context<Self>) -> Self {
        let weak = editor.downgrade();
        let subscription = cx.observe(&editor, |_, editor, cx| {
            if !editor.read(cx).skip_next_sidebar_notify.replace(false) {
                cx.notify();
            }
        });
        Self {
            editor: weak,
            _subscription: subscription,
            #[cfg(test)]
            render_count: Cell::new(0),
        }
    }

    #[cfg(test)]
    pub fn render_count(&self) -> usize {
        self.render_count.get()
    }
}

impl Render for InspectorSidebarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        self.render_count.set(self.render_count.get() + 1);

        let Some(editor) = self.editor.upgrade() else {
            return div().size_full().into_any_element();
        };
        div()
            .size_full()
            .child(editor.update(cx, |editor, cx| {
                editor.render_sidebar_panel_contents(window, cx)
            }))
            .into_any_element()
    }
}

fn empty_preview(
    title: &'static str,
    subtitle: &'static str,
    detail: Option<SharedString>,
    theme: &crate::theme::vars::ThemeVars,
) -> gpui::AnyElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(8.0))
        .text_color(theme.muted_foreground)
        .child(icon_element("alert-circle", px(32.0)))
        .child(
            div()
                .text_size(px(14.0))
                .text_color(theme.foreground)
                .child(title),
        )
        .child(div().text_size(px(12.0)).text_center().child(subtitle))
        .children(detail.map(|detail| {
            div()
                .text_size(px(12.0))
                .font_family(crate::ui::colors::MONO_FONT)
                .child(detail)
        }))
        .into_any_element()
}

fn loading_preview(theme: &crate::theme::vars::ThemeVars) -> gpui::AnyElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .text_color(theme.muted_foreground)
        .text_size(px(12.0))
        .child(crate::ui::icon::spinner_element(
            "video-preview-loading",
            px(32.0),
        ))
        .child("Loading recording...")
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use herogpui::test::TestWindowExt;

    fn test_state(cx: &mut gpui::TestAppContext, dir: &Path) {
        let config = Arc::new(
            crate::config::store::ConfigStore::load_at(dir.join("config.json"))
                .expect("load config"),
        );
        cx.update(|cx| crate::state::set_test_state(cx, config));
    }

    fn solid_render_image(rgba: [u8; 4]) -> Arc<gpui::RenderImage> {
        let mut pixmap = tiny_skia::Pixmap::new(4, 4).expect("pixmap");
        pixmap.fill(tiny_skia::Color::from_rgba8(
            rgba[0], rgba[1], rgba[2], rgba[3],
        ));
        preview::to_render_image_opaque(&pixmap).expect("render image")
    }

    #[herogpui::test]
    fn preview_stage_updates_frames_without_rebuilding_inspector_sidebar(
        cx: &mut gpui::TestAppContext,
    ) {
        let directory = tempfile::tempdir().unwrap();
        test_state(cx, directory.path());
        let (editor, cx) = cx.add_window_view(|_, cx| {
            let mut editor = VideoEditorWindow::new_for_test(None, cx);
            editor.state.source_duration = Some(10.0);
            editor.state.segments = vec![model::Segment::spanning(10.0)];
            editor.state.ui.sidebar_open = true;
            editor.state.ui.sidebar_tab = SidebarTab::Wallpaper.id().into();
            editor
        });
        cx.simulate_resize(size(px(1200.0), px(900.0)));
        cx.settle();

        let (stage, sidebar) = cx.read(|cx| {
            let editor = editor.read(cx);
            (
                editor.preview_stage.clone(),
                editor.inspector_sidebar.clone(),
            )
        });

        let first = solid_render_image([20, 40, 200, 255]);
        cx.update(|_, cx| {
            editor.update(cx, |editor, cx| {
                editor.apply_preview_frame(first.clone(), cx);
                editor.toggle_playback(cx);
            });
        });
        cx.settle();

        let sidebar_before = cx.read(|cx| sidebar.read(cx).render_count());
        let stage_before = cx.read(|cx| stage.read(cx).render_count());

        let second = solid_render_image([200, 40, 20, 255]);
        cx.update(|_, cx| {
            editor.update(cx, |editor, cx| {
                editor.apply_preview_frame(second.clone(), cx);
            });
        });
        cx.run_until_parked();

        let sidebar_after_frame = cx.read(|cx| sidebar.read(cx).render_count());
        let stage_after_frame = cx.read(|cx| stage.read(cx).render_count());
        assert_eq!(sidebar_after_frame, sidebar_before);
        assert!(stage_after_frame > stage_before);
        assert!(Arc::ptr_eq(
            &cx.read(|cx| stage.read(cx).image().unwrap()),
            &second
        ));
        assert!(Arc::ptr_eq(
            &cx.read(|cx| editor.read(cx).preview_image().unwrap()),
            &second
        ));

        cx.executor().advance_clock(Duration::from_millis(50));
        cx.update(|_, cx| {
            editor.update(cx, |editor, cx| {
                assert!(editor.advance_playback(cx));
            });
        });
        cx.run_until_parked();

        assert!(cx.read(|cx| editor.read(cx).playhead > 0.0));
        assert_eq!(
            cx.read(|cx| sidebar.read(cx).render_count()),
            sidebar_before
        );

        cx.update(|_, cx| {
            editor.update(cx, |editor, cx| {
                editor.update_wallpaper(cx, |wallpaper| {
                    looks::VISUAL_LOOKS[0].apply(wallpaper);
                });
            });
        });
        cx.run_until_parked();

        assert!(cx.read(|cx| sidebar.read(cx).render_count()) > sidebar_before);
    }

    #[herogpui::test]
    fn preview_stage_tracks_status_and_path_transitions(cx: &mut gpui::TestAppContext) {
        let stage = cx.new(|_| PreviewStageView::new(None));
        cx.update(|cx| {
            assert_eq!(stage.read(cx).status(), PreviewStatus::Idle);
            assert!(stage.read(cx).image().is_none());

            let path = PathBuf::from("/tmp/demo.poratake");
            stage.update(cx, |stage, _| {
                stage.set_status(PreviewStatus::Loading, Some(path.clone()));
            });
            assert_eq!(stage.read(cx).status(), PreviewStatus::Loading);

            let frame = solid_render_image([10, 120, 220, 255]);
            stage.update(cx, |stage, _| {
                stage.set_status(PreviewStatus::Ready, Some(path.clone()));
                stage.set_frame(Some(frame.clone()));
            });
            assert_eq!(stage.read(cx).status(), PreviewStatus::Ready);
            assert!(Arc::ptr_eq(&stage.read(cx).image().unwrap(), &frame));

            stage.update(cx, |stage, _| {
                stage.set_frame(None);
                stage.set_status(PreviewStatus::Unavailable, Some(path));
            });
            assert_eq!(stage.read(cx).status(), PreviewStatus::Unavailable);
            assert!(stage.read(cx).image().is_none());
        });
    }
}
