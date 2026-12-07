//! `SetVolumeFade`: the fader steps once a frame, and vMix publishes its
//! level on a slower timer of its own (`volume-fades-20261206`).

use std::time::Duration;

use super::{
    switcher::{Action, State},
    timing::{
        VOLUME_FADE_FIRST_PUBLISH, VOLUME_FADE_FRAME_PHASE, VOLUME_FADE_FRAME_RATE,
        VOLUME_FADE_PUBLISH_PERIOD,
    },
};

/// A `SetVolumeFade` moving the fader of one input.
pub(super) struct VolumeFade {
    /// Tells this fade's publishes from those of a fade it replaced.
    id: u64,
    /// When the simulator performed the command.
    began: Duration,
    /// The fader level, in single precision as vMix keeps it.
    level: f32,
    /// The level the fade ends at.
    target: f32,
    /// How far each frame moves the fader.
    step: f32,
    /// The frames stepped so far.
    frames: u64,
    /// The level last published.
    published: f32,
    /// The publishes so far.
    publishes: u32,
}

/// What a fade publishes when its timer fires.
pub(super) struct Publish {
    /// The fader level to publish, when it changed since the last publish.
    pub(super) level: Option<f32>,
    /// When the next publish is due, unless this one ended the fade.
    pub(super) next: Option<Duration>,
}

/// How far a fade from fader level `start` to `target` over `duration`
/// moves the fader each frame, computed in double precision and kept in
/// single, as `volume-fades-20261206` shows. `None` when the fader is not
/// at `target` and the step is too small to move a single-precision fader
/// at the larger of the two levels, so that the fade could never end: no
/// capture shows what vMix does then.
pub(super) fn step(start: f64, target: f64, duration: Duration) -> Option<f32> {
    let frame = 1000.0 / f64::from(VOLUME_FADE_FRAME_RATE);
    let milliseconds = duration.as_millis() as f64;
    let step = ((target - start) * frame / milliseconds) as f32;
    let top = start.max(target) as f32;
    let moves = top + step.abs() != top && top - step.abs() != top;
    (moves || start as f32 == target as f32).then_some(step)
}

/// The frames that have passed `elapsed` after the simulator performed the
/// command, counted in whole nanoseconds.
fn frames_at(elapsed: Duration) -> u64 {
    let nanoseconds = elapsed.saturating_add(VOLUME_FADE_FRAME_PHASE).as_nanos();
    let frames = nanoseconds * u128::from(VOLUME_FADE_FRAME_RATE) / 1_000_000_000;
    u64::try_from(frames).unwrap_or(u64::MAX)
}

impl State {
    /// Whether a `SetVolumeFade` is moving the fader of `input`.
    pub(super) fn fading(&self, input: u32) -> bool {
        self.volume_fades.contains_key(&input)
    }

    /// Whether a `SetVolumeFade` is moving the fader of `input` or of an
    /// input numbered after it, which removing `input` would renumber.
    pub(super) fn fading_from(&self, input: u32) -> bool {
        self.volume_fades.range(input..).next().is_some()
    }

    /// Begin fading `input` from fader level `start` to `target`, `step` a
    /// frame, and return its first publish. `None` when the fader is at
    /// `target` already: such a fade publishes nothing and ends at once
    /// (`to-current-200ms`).
    pub(super) fn begin_volume_fade(
        &mut self,
        input: u32,
        start: f64,
        target: f64,
        step: f32,
    ) -> Option<(Duration, Action)> {
        let level = start as f32;
        let target = target as f32;
        if level == target {
            return None;
        }
        self.volume_fade_count += 1;
        let id = self.volume_fade_count;
        let fade = VolumeFade {
            id,
            began: self.time,
            level,
            target,
            step,
            frames: 0,
            published: level,
            publishes: 0,
        };
        self.volume_fades.insert(input, fade);
        let publish = Action::VolumeFadePublish { input, fade: id };
        Some((VOLUME_FADE_FIRST_PUBLISH, publish))
    }

    /// Step the fader of fade `id` on `input` through the frames that have
    /// passed, and publish its level. The first publish of the target ends
    /// the fade. `None` when that fade is no longer running.
    pub(super) fn publish_volume_fade(&mut self, input: u32, id: u64) -> Option<Publish> {
        let now = self.time;
        let fade = self
            .volume_fades
            .get_mut(&input)
            .filter(|fade| fade.id == id)?;
        let due = frames_at(now.saturating_sub(fade.began));
        while fade.frames < due && fade.level != fade.target {
            fade.frames += 1;
            let level = fade.level + fade.step;
            let passed = if fade.step < 0.0 {
                level <= fade.target
            } else {
                level >= fade.target
            };
            fade.level = if passed { fade.target } else { level };
        }
        let level = (fade.level != fade.published).then_some(fade.level);
        fade.published = fade.level;
        fade.publishes = fade.publishes.saturating_add(1);
        if fade.level == fade.target {
            self.volume_fades.remove(&input);
            return Some(Publish { level, next: None });
        }
        let next = fade
            .began
            .saturating_add(VOLUME_FADE_FIRST_PUBLISH)
            .saturating_add(VOLUME_FADE_PUBLISH_PERIOD.saturating_mul(fade.publishes));
        Some(Publish {
            level,
            next: Some(next),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_run_ahead_of_the_command_by_the_phase() {
        let ms = Duration::from_millis;
        assert_eq!(frames_at(Duration::ZERO), 0);
        assert_eq!(frames_at(ms(8)), 0);
        assert_eq!(frames_at(ms(9)), 1);
        // 45 ms after the command, 70 ms of frames: two.
        assert_eq!(frames_at(VOLUME_FADE_FIRST_PUBLISH), 2);
        assert_eq!(frames_at(ms(155)), 5);
    }

    #[test]
    fn a_step_too_small_to_move_the_fader_is_refused() {
        let down = step(100.0, 50.0, Duration::from_millis(200));
        assert_eq!(down, Some((-50.0 * (1000.0 / 30.0) / 200.0) as f32));
        assert_eq!(step(100.0, 99.0, Duration::from_secs(1 << 40)), None);
        // A fade to the level the fader is at ends at once.
        assert_eq!(step(100.0, 100.0, Duration::from_secs(1 << 40)), Some(0.0));
    }
}
