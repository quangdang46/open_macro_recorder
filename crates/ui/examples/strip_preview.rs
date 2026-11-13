// Visual-check helper: shows the RecordForm/PlaybackForm strip ports with
// C#-accurate initial state so `screencapture -l<win>` can diff them
// against `reference_recordform.png` / playback-strip reference shots.
// Run: cargo run -p openrecorder-ui --example strip_preview
use openrecorder_engine::{PlaybackEvent, Settings};
use openrecorder_ui as ui;
use slint::ComponentHandle;

fn main() {
    let settings = Settings::default();

    let record = ui::RecordStrip::new().expect("record strip");
    let (pause_tip, stop_tip) = ui::strips::record_button_tips(&settings);
    record.set_pause_tip(pause_tip.into());
    record.set_stop_tip(stop_tip.into());
    ui::strips::install_strip_chrome(&record);
    record
        .window()
        .set_position(slint::PhysicalPosition::new(100, 100));
    record.show().unwrap();

    let playback = ui::PlaybackStrip::new().expect("playback strip");
    let (pause_tip, stop_tip) = ui::strips::playback_button_tips(&settings);
    playback.set_pause_tip(pause_tip.into());
    playback.set_stop_tip(stop_tip.into());
    playback.set_close_tip("Close".into());
    let mut state = ui::strips::PlaybackStripState::default();
    state.notify_started(
        &format!(
            "Playing... {} to abort, {} to pause",
            openrecorder_engine::hotkey_string(
                settings.abort_play_key,
                settings.abort_play_key_mod
            ),
            openrecorder_engine::hotkey_string(
                settings.pause_play_key,
                settings.pause_play_key_mod
            )
        ),
        settings.hide_play_wnd,
    );
    state.apply_event(
        &PlaybackEvent::ProgressChanged {
            current: 3,
            total: 10,
        },
        &ui::strips::StripEnv::new(settings.number_of_playbacks),
    );
    state.apply_event(
        &PlaybackEvent::IterationChanged {
            iteration: 1,
            total_playbacks: settings.number_of_playbacks,
        },
        &ui::strips::StripEnv::new(settings.number_of_playbacks),
    );
    let ps = state;
    // Push state once — mirror of main.rs's per-tick sync, one-shot here.
    let (status_w, count_w) = ui::strips::playback_text_widths(
        &ps.status_text,
        &ps.play_count,
    );
    playback.set_status_width(status_w.into());
    playback.set_count_width(count_w.into());
    playback.set_strip_width(
        ui::strips::playback_strip_width(&ps.status_text, &ps.play_count).into(),
    );
    playback.set_status_text(ps.status_text.clone().into());
    playback.set_progress_value(ps.progress_value);
    playback.set_play_count(ps.play_count.clone().into());
    playback.set_paused(ps.paused);
    playback.set_finished(ps.finished);
    playback.set_pause_enabled(ps.pause_enabled);
    playback.set_abort_enabled(ps.abort_enabled);
    playback.set_exit_enabled(ps.exit_enabled);
    ui::strips::install_strip_chrome(&playback);
    playback
        .window()
        .set_position(slint::PhysicalPosition::new(100, 160));
    playback.show().unwrap();

    slint::run_event_loop().unwrap();
}
