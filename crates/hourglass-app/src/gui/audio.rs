//! Sounds (§5.2): completion chimes and the metronome tick, synthesized —
//! no bundled audio assets, nothing to license. Volume per settings.

use std::sync::LazyLock;

use hourglass_core::phase::{Phase, SessionState};
use hourglass_core::settings::Settings;
use rodio::buffer::SamplesBuffer;
use rodio::{DeviceSinkBuilder, SampleRate, Source};

static AUDIO: LazyLock<Option<rodio::MixerDeviceSink>> =
    LazyLock::new(|| DeviceSinkBuilder::open_default_sink().ok());

/// A decaying sine partial stack; `specs` are (freq, decay-seconds) pairs.
fn synth(secs: f32, specs: &[(f32, f32)]) -> Vec<f32> {
    let sr = 44_100.0f32;
    let n = (sr * secs) as usize;
    (0..n)
        .map(|i| {
            let t = i as f32 / sr;
            specs
                .iter()
                .map(|(f, d)| (2.0 * std::f32::consts::PI * f * t).sin() * (-t / d).exp())
                .sum::<f32>()
        })
        .collect()
}

fn play(samples: Vec<f32>, volume: u8) {
    if volume == 0 {
        return;
    }
    let Some(sink) = AUDIO.as_ref() else { return };
    let rate = SampleRate::new(44_100).expect("nonzero");
    let channels = std::num::NonZero::new(1u16).expect("nonzero");
    let src = SamplesBuffer::new(channels, rate, samples).amplify(f32::from(volume) / 100.0);
    sink.mixer().add(src);
}

/// §5.2: completion chime per phase. "silent"/"none" means no sound.
pub fn play_completion(settings: &Settings, phase: Phase) {
    if phase == Phase::Hourglass {
        if settings.hourglass_complete_sound == "silent" || settings.hourglass_complete_sound == "none" {
            return;
        }
        // Warm chime: root + fifth + octave.
        play(
            synth(2.2, &[(880.0, 1.1), (1318.5, 0.7), (1760.0, 0.5)]),
            settings.sound_volume,
        );
    } else {
        if settings.break_complete_sound == "silent" || settings.break_complete_sound == "none" {
            return;
        }
        // Brighter, shorter for breaks.
        play(synth(1.2, &[(988.0, 0.6), (1480.0, 0.4)]), settings.sound_volume);
    }
}

fn tick(volume: u8) {
    play(synth(0.05, &[(2200.0, 0.02)]), volume);
}

/// Metronome (§5.2): a tick per second while an Hourglass runs. One thread,
/// started once; it re-checks state every second.
pub fn start_metronome(state: crate::app::SharedApp) {
    std::thread::Builder::new()
        .name("metronome".into())
        .spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let (on, vol) = {
                let app = state.lock().expect("app lock");
                let s = app.engine.settings();
                (
                    s.metronome
                        && app.engine.phase() == Phase::Hourglass
                        && app.engine.state() == SessionState::Running,
                    s.metronome_volume,
                )
            };
            if on {
                tick(vol);
            }
        })
        .expect("spawn metronome");
}
