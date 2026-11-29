use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use anyhow::Context as _;
use rodio::{Decoder, DeviceSinkBuilder, Player};

pub const CAPTURE_SOUND: &str = "sounds/capture.wav";

pub fn play_asset(relative: &str) -> anyhow::Result<()> {
    let path = crate::util::resources::public_asset_path(relative)
        .ok_or_else(|| anyhow::anyhow!("missing sound asset: {relative}"))?;
    play_file(&path)
}

pub fn play_file(path: &Path) -> anyhow::Result<()> {
    let source = decode(path)?;
    let mut sink = DeviceSinkBuilder::open_default_sink()
        .map_err(|error| anyhow::anyhow!("failed to open audio output device: {error}"))?;
    sink.log_on_drop(false);
    let player = Player::connect_new(sink.mixer());
    player.append(source);
    player.sleep_until_end();
    Ok(())
}

fn decode(path: &Path) -> anyhow::Result<Decoder<BufReader<File>>> {
    let file = File::open(path)
        .with_context(|| format!("failed to open sound file {}", path.display()))?;
    Decoder::try_from(file)
        .map_err(|error| anyhow::anyhow!("failed to decode sound file {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use rodio::Source as _;

    use super::*;

    #[test]
    fn capture_sound_asset_is_bundled_and_decodes() {
        let path =
            crate::util::resources::public_asset_path(CAPTURE_SOUND).expect("capture sound asset");
        let source = decode(&path).expect("decode capture sound");
        assert_eq!(source.channels().get(), 1);
        assert_eq!(source.sample_rate().get(), 44_100);
        let duration = source.total_duration().expect("capture sound duration");
        assert!(
            duration >= Duration::from_millis(100) && duration <= Duration::from_millis(600),
            "unexpected duration: {duration:?}"
        );
    }

    #[test]
    fn keyboard_sample_decodes() {
        let path = crate::video::keyboard_audio::sample_path("cherry-blue", 1)
            .expect("keyboard sample asset");
        decode(&path).expect("decode keyboard sample");
    }

    #[test]
    fn missing_asset_is_an_error() {
        assert!(play_asset("sounds/does-not-exist.wav").is_err());
    }

    #[ignore]
    #[test]
    fn plays_capture_sound_on_the_default_output() {
        play_asset(CAPTURE_SOUND).expect("play capture sound");
    }
}
