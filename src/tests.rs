use crate::audio::Source;
use crate::media::{Job, Settings};
use std::sync::atomic::Ordering;

#[test]
fn microphones_are_present_in_exactly_one_desktop_or_app_mix() {
    let tracks = [
        Source::Pc("Speakers".into()),
        Source::App("Discord.exe".into()),
        Source::Mic("Headset".into()),
    ];
    assert_eq!(
        tracks.each_ref().map(|t| t.included(false)),
        [true, false, true]
    );
    assert_eq!(
        tracks.each_ref().map(|t| t.included(true)),
        [false, true, true]
    );
}

#[test]
fn replay_defaults_survive_settings_round_trip() -> anyhow::Result<()> {
    let saved = serde_json::to_string(&Settings::default())?;
    let loaded: Settings = serde_json::from_str(&saved)?;
    assert_eq!(
        (loaded.height, loaded.fps, loaded.rate, loaded.minutes),
        (1080, 60, 12, 5)
    );
    assert_eq!(loaded.key, "Ctrl+Shift+F10");
    Ok(())
}

#[test]
fn cancelling_one_export_only_affects_its_worker() {
    let job = Job::default();
    let worker = job.clone();
    job.cancel.store(true, Ordering::Relaxed);
    assert!(worker.cancel.load(Ordering::Relaxed));
    assert!(!Job::default().cancel.load(Ordering::Relaxed));
}

#[test]
fn old_settings_keep_the_existing_recorder() -> anyhow::Result<()> {
    let mut old = serde_json::to_value(Settings::default())?;
    old.as_object_mut().unwrap().remove("native_capture");
    let mut loaded: Settings = serde_json::from_value(old)?;
    assert!(!loaded.native_capture);
    loaded.native_capture = true;
    let saved: Settings = serde_json::from_value(serde_json::to_value(loaded)?)?;
    assert!(saved.native_capture);
    Ok(())
}
