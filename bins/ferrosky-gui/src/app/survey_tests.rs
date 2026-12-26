// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

mod tests {
    use super::super::{Area, SettingsTab, tests as app_tests};
    use crate::surveys::Panel;
    use crate::test_window::BuildCtx;
    use crate::theme::Theme;
    use crate::ui_preferences::Language;
    use eframe::egui;
    use egui::Key;
    use egui_kittest::{Harness, kittest::Queryable};
    use std::time::{Duration, Instant};

    #[test]
    fn survey_settings_keyboard() {
        let (daemon, mut app, _ctx, _profile, _temp) = app_tests::workstation_fixture();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let client = app.client.clone().unwrap();
            app.runtime.block_on(async {
                let status = client.survey_status().await.unwrap();
                assert_eq!(status.bytes, 0);
                assert_eq!(status.levels[3].total, 1021);
                assert!(client.download_survey(6).await.is_err());
            });
            for theme in [Theme::Day, Theme::Dark, Theme::Night] {
                for lang in [Language::German, Language::English] {
                    app.theme = theme;
                    app.interface.language = lang;
                    app.shell.nav.area = Area::Settings;
                    app.settings_tab = SettingsTab::Surveys;
                    app.surveys = Panel::default();
                    let mut init = true;
                    let mut h = Harness::builder().with_size([810., 550.]).build_ctx_state(
                        |ctx, app| {
                            if std::mem::take(&mut init) {
                                app.theme.apply(ctx);
                                ctx.request_repaint();
                            } else {
                                app.show(&mut crate::test_window::root(ctx));
                            }
                        },
                        &mut app,
                    );
                    let start = Instant::now();
                    while h.state().surveys.status.is_none() {
                        assert!(
                            start.elapsed() < Duration::from_secs(10),
                            "{:?}",
                            h.state().surveys.error
                        );
                        h.step();
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    h.run_steps(4);
                    let label = lang.t("hips-download");
                    let mut found = false;
                    for _ in 0..80 {
                        h.key_press(Key::Tab);
                        h.run_steps(2);
                        if let Some(node) = h
                            .query_all_by_label(label)
                            .find(egui_kittest::Node::is_focused)
                        {
                            let rect = node.rect();
                            assert!(
                                rect.left() >= 0.
                                    && rect.right() <= 810.
                                    && rect.bottom() <= 550.
                                    && rect.top() >= 0.,
                                "{rect:?}"
                            );
                            found = true;
                            break;
                        }
                    }
                    assert!(found, "missing {label}");
                    assert!(h.state().surveys.job.is_none());
                }
            }
        }));
        app_tests::runtime_shutdown(daemon, app);
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }
}
