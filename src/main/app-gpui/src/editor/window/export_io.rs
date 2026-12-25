use std::path::Path;

use gpui::{Context, Window};
use herogpui::gpui;

use crate::ui::confirmation::{Confirmation, ConfirmationTone};

use super::state::{
    finish_delete_file, report_screenshot_save_failure, EditorCopyGeneration, PersistedEditorState,
    ScreenshotComposition,
};
use super::EditorWindow;

impl EditorWindow {
    pub(super) fn composition(&self) -> ScreenshotComposition {
        ScreenshotComposition {
            base_image: self.base_image.clone(),
            width: self.image_width as u32,
            height: self.image_height as u32,
            annotations: self.history.current().to_vec(),
            extra_annotations: self.extra_history.current().to_vec(),
            wallpaper: self.wallpaper.clone(),
            layers: self.layers.clone(),
            scale: self.native_scale,
        }
    }

    #[cfg(any(test, feature = "parity"))]
    pub fn export_png(&self) -> anyhow::Result<Vec<u8>> {
        let wallpaper = self.wallpaper.for_scale(self.native_scale);
        let canvas = crate::editor::export::compose_base_with_extras(
            self.base_image
                .as_deref()
                .map(crate::editor::export::CompositionBase::Editor),
            self.image_width as u32,
            self.image_height as u32,
            self.history.current(),
            self.extra_history.current(),
            &wallpaper,
            &self.layers,
            self.native_scale,
        );
        crate::render::images::encode_srgb_png(&canvas)
    }

    pub(super) fn pin_screenshot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::windows::pin::PinWindow;

        self.commit_active_text(cx);
        if self.pin_pending {
            return;
        }

        self.pin_pending = true;
        let composition = self.composition();
        let handle = window.window_handle();
        cx.spawn(async move |editor, cx| {
            let image = cx
                .background_executor()
                .spawn(async move { PinWindow::prepare_image(composition.render()) })
                .await;
            let Ok((path, state)) = editor.update(cx, |editor, cx| {
                editor.pin_pending = false;
                cx.notify();
                (
                    editor.file_path.clone(),
                    PersistedEditorState {
                        annotations: editor.history.current().to_vec(),
                        extra_annotations: editor.extra_history.current().to_vec(),
                        wallpaper: editor.wallpaper.clone(),
                        layers: editor.layers.clone(),
                    },
                )
            }) else {
                return;
            };
            cx.update(|cx| {
                if PinWindow::open_for_editor(cx, image, path, state) {
                    let _ = handle.update(cx, |_, window, cx| {
                        let _ = editor.update(cx, |editor, _| {
                            editor.close_window(true, window);
                        });
                    });
                } else {
                    crate::windows::toast::Toast::show(
                        cx,
                        "Pin failed",
                        "Could not open the pinned screenshot",
                    );
                }
            });
        })
        .detach();
    }

    pub fn copy_to_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_active_text(cx);
        if self.copy_pending {
            return;
        }

        let generation = cx.default_global::<EditorCopyGeneration>();
        generation.0 = generation.0.wrapping_add(1);
        let generation = generation.0;
        let composition = self.composition();
        let close_on_copy = crate::state::state(cx)
            .config
            .get()
            .screenshot
            .close_on_copy;
        let handle = window.window_handle();
        self.copy_pending = true;
        self.is_copied = false;
        cx.notify();

        self.copy_task = Some(cx.spawn(async move |editor, cx| {
            let result =
                cx.background_executor()
                    .spawn(async move {
                        composition.encode(crate::render::images::ImageOutputFormat::Png)
                    })
                    .await;
            let Ok(copied) = editor.update(cx, |editor, cx| {
                editor.copy_pending = false;
                cx.notify();
                if cx.global::<EditorCopyGeneration>().0 != generation {
                    return false;
                }
                match result {
                    Ok(png) => {
                        crate::system::clipboard::ClipboardService::write_png(cx, png);
                        editor.is_copied = true;
                        true
                    }
                    Err(error) => {
                        crate::windows::toast::Toast::show(cx, "Copy failed", error.to_string());
                        false
                    }
                }
            }) else {
                return;
            };
            if !copied {
                return;
            }
            if close_on_copy {
                let _ = handle.update(cx, |_, window, cx| {
                    let _ = editor.update(cx, |editor, _| {
                        editor.close_window(true, window);
                    });
                });
                return;
            }
            cx.background_executor()
                .timer(std::time::Duration::from_secs(2))
                .await;
            let _ = editor.update(cx, |editor, cx| {
                editor.is_copied = false;
                cx.notify();
            });
        }));
    }

    /// Uploads the composed image to the user's own provider and copies the
    /// returned URL, mirroring `useCloudFileUpload`.
    pub fn upload_to_cloud(&mut self, cx: &mut Context<Self>) {
        use crate::cloud::UploadState;

        self.commit_active_text(cx);
        if self.cloud_upload == UploadState::Uploading {
            return;
        }
        let app_config = crate::state::state(cx).config.get();
        let config = app_config.cloud;
        if !crate::cloud::is_configured(&config) {
            crate::intents::open_settings(crate::windows::settings::registry::Category::Cloud, cx);
            return;
        }
        let format =
            crate::render::images::ImageOutputFormat::from_config(&app_config.screenshot.format);
        let composition = self.composition();
        let name = crate::editor::filename::generate_screenshot_export_name_for_format(format);

        self.cloud_upload = UploadState::Uploading;
        self.cloud_upload_reset = None;
        cx.notify();

        cx.spawn(async move |entity, cx| {
            let uploaded = cx
                .background_executor()
                .spawn(async move {
                    let bytes = composition.encode(format)?;
                    crate::cloud::upload_bytes(&config, Path::new(&name), bytes)
                })
                .await;

            let state = if uploaded.is_ok() {
                UploadState::Success
            } else {
                UploadState::Error
            };

            cx.update(|cx| match uploaded {
                Ok(url) => {
                    crate::system::clipboard::ClipboardService::write_text(cx, url);
                    crate::windows::toast::Toast::show_transient(
                        cx,
                        "Image Uploaded",
                        "Link copied to clipboard",
                    );
                }
                Err(error) => {
                    crate::windows::toast::Toast::show(cx, "Upload failed", error.to_string());
                }
            });
            let _ = entity.update(cx, |editor, cx| {
                editor.cloud_upload = state;
                editor.cloud_upload_reset = Some(cx.spawn(async move |editor, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(2))
                        .await;
                    let _ = editor.update(cx, |editor, cx| {
                        editor.cloud_upload = UploadState::Idle;
                        cx.notify();
                    });
                }));
                cx.notify();
            });
        })
        .detach();
    }

    /// Prints the composed image through the daemon's `print` module.
    pub fn print(&mut self, cx: &mut Context<Self>) {
        use base64::Engine as _;

        self.commit_active_text(cx);
        if !crate::system::capabilities::is_supported(crate::system::capabilities::Feature::Print) {
            crate::windows::toast::Toast::show(
                cx,
                "Printing unavailable",
                "This platform does not support printing",
            );
            return;
        }
        let composition = self.composition();
        let daemon = crate::state::state(cx).daemon;
        cx.spawn(async move |_, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let png = composition.encode(crate::render::images::ImageOutputFormat::Png)?;
                    let encoded = base64::engine::general_purpose::STANDARD.encode(png);
                    daemon.print().image(encoded)
                })
                .await;
            if let Err(error) = result {
                cx.update(|cx| {
                    crate::windows::toast::Toast::show(cx, "Printing failed", error.to_string())
                });
            }
        })
        .detach();
    }

    /// Deletes the file this editor was opened from, after confirming.
    pub fn delete_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.file_path.is_empty() || self.confirmation.is_some() {
            return;
        }
        let path = self.file_path.clone();
        let (confirmation, receiver) = Confirmation::new(
            "Delete Screenshot",
            format!("Delete {path}?"),
            "Delete",
            ConfirmationTone::Danger,
        );
        self.confirmation = Some(confirmation);
        cx.notify();
        cx.spawn_in(window, async move |entity, cx| {
            let confirmed = receiver.recv().await.unwrap_or(false);
            let _ = entity.update_in(cx, |this, window, cx| {
                this.confirmation = None;
                cx.notify();
                if !confirmed || this.file_path != path {
                    return;
                }
                finish_delete_file(this, Path::new(&path), window, cx);
            });
        })
        .detach();
    }

    #[cfg(all(not(test), target_os = "macos", feature = "parity"))]
    pub(crate) fn parity_save_pending(&self) -> bool {
        self.save_dialog_open
    }

    #[cfg(all(not(test), target_os = "macos", feature = "parity"))]
    pub(crate) fn parity_save_to(
        &self,
        path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) -> gpui::Task<anyhow::Result<Option<String>>> {
        let composition = self.composition();
        let format = crate::render::images::ImageOutputFormat::from_path(&path);
        cx.background_executor()
            .spawn(async move { composition.write(&path, format) })
    }

    pub fn save_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_active_text(cx);
        if self.save_dialog_open {
            return;
        }

        let composition = self.composition();
        let settings = crate::state::state(cx).config.get();
        let format =
            crate::render::images::ImageOutputFormat::from_config(&settings.screenshot.format);
        let extension = format.extension();
        let default_name =
            crate::editor::filename::generate_screenshot_export_name_for_format(format);
        let saved_directory = std::path::PathBuf::from(&settings.save_locations.screenshot);
        let directory = if saved_directory.is_dir() {
            saved_directory
        } else {
            dirs::picture_dir().unwrap_or_else(|| std::path::PathBuf::from("."))
        };
        let dialog = rfd::AsyncFileDialog::new()
            .set_title("Save Screenshot")
            .set_parent(window)
            .set_file_name(&default_name)
            .add_filter(format.filter_label(), &[extension])
            .set_directory(&directory);
        self.save_dialog_open = true;
        let window_handle = window.window_handle();
        let config = crate::state::state(cx).config.clone();
        let close_on_save = settings.screenshot.close_on_save;

        cx.spawn(async move |editor, cx| {
            let Some(file) = dialog.save_file().await else {
                let _ = editor.update(cx, |editor, _| editor.save_dialog_open = false);
                return;
            };
            let path = file.path().to_path_buf();
            let failure_path = path.clone();
            let save_format = path
                .extension()
                .and_then(|ext| ext.to_str())
                .and_then(crate::render::images::ImageOutputFormat::from_extension)
                .unwrap_or(format);
            let result = cx
                .background_executor()
                .spawn(async move {
                    composition
                        .write(&path, save_format)
                        .map(|warning| (path, warning))
                })
                .await;

            match result {
                Ok((path, cleanup_warning)) => {
                    if let Some(parent) = path.parent() {
                        let parent = parent.to_string_lossy().to_string();
                        config.update(move |config| config.save_locations.screenshot = parent);
                    }
                    let _ = editor.update(cx, |editor, cx| {
                        editor.save_dialog_open = false;
                        cx.notify();
                    });
                    if close_on_save {
                        let _ = window_handle.update(cx, |_, window, cx| {
                            let _ =
                                editor.update(cx, |editor, _| editor.close_window(true, window));
                        });
                    }
                    if let Some(warning) = cleanup_warning {
                        cx.update(|cx| {
                            crate::windows::toast::Toast::show(cx, "Screenshot saved", warning)
                        });
                    }
                }
                Err(error) => {
                    cx.update(|cx| report_screenshot_save_failure(cx, &failure_path, &error));
                    let _ = editor.update(cx, |editor, _| editor.save_dialog_open = false);
                }
            }
        })
        .detach();
    }
}
