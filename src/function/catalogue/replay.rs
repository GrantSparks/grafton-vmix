//! Replay: recording, marking, events and playback.
//!
//! Functions that act on a replay channel use the active channel unless a
//! `Channel` parameter is appended with [`Function::param`].

use std::time::Duration;

use crate::function::Function;

/// The highest event number `ReplayPlayEvent` accepts.
const MAX_EVENT: u16 = 1_000;

/// The highest event list number, counting from 0.
const MAX_EVENT_LIST: u8 = 19;

impl Function {
    /// `ReplayPlay`: play the replay.
    ///
    /// Wire: `FUNCTION ReplayPlay`
    #[must_use]
    pub fn replay_play() -> Self {
        Self::known("ReplayPlay")
    }

    /// `ReplayPause`: pause the replay.
    ///
    /// Wire: `FUNCTION ReplayPause`
    #[must_use]
    pub fn replay_pause() -> Self {
        Self::known("ReplayPause")
    }

    /// `ReplayLive`: return the replay to live.
    ///
    /// Wire: `FUNCTION ReplayLive`
    #[must_use]
    pub fn replay_live() -> Self {
        Self::known("ReplayLive")
    }

    /// `ReplayStartRecording`: start replay recording.
    ///
    /// Wire: `FUNCTION ReplayStartRecording`
    #[must_use]
    pub fn replay_start_recording() -> Self {
        Self::known("ReplayStartRecording")
    }

    /// `ReplayStopRecording`: stop replay recording.
    ///
    /// Wire: `FUNCTION ReplayStopRecording`
    #[must_use]
    pub fn replay_stop_recording() -> Self {
        Self::known("ReplayStopRecording")
    }

    /// `ReplayStartStopRecording`: toggle replay recording.
    ///
    /// Wire: `FUNCTION ReplayStartStopRecording`
    #[must_use]
    pub fn replay_start_stop_recording() -> Self {
        Self::known("ReplayStartStopRecording")
    }

    /// `ReplayMarkIn`: mark the in point of a new event.
    ///
    /// Wire: `FUNCTION ReplayMarkIn`
    #[must_use]
    pub fn replay_mark_in() -> Self {
        Self::known("ReplayMarkIn")
    }

    /// `ReplayMarkOut`: mark the out point and create the event.
    ///
    /// Wire: `FUNCTION ReplayMarkOut`
    #[must_use]
    pub fn replay_mark_out() -> Self {
        Self::known("ReplayMarkOut")
    }

    /// `ReplayMarkInOut`: create an event covering the given time before
    /// now, sent in whole seconds.
    ///
    /// Wire: `FUNCTION ReplayMarkInOut Value=10`
    #[must_use]
    pub fn replay_mark_in_out(before: Duration) -> Self {
        Self::known("ReplayMarkInOut").param("Value", before.as_secs())
    }

    /// `ReplayPlayEvent`: play an event by number, where 0 is the bottom of
    /// the list. Numbers above vMix's maximum of 1000 are clamped to 1000.
    ///
    /// Wire: `FUNCTION ReplayPlayEvent Value=2`
    #[must_use]
    pub fn replay_play_event(event: u16) -> Self {
        Self::known("ReplayPlayEvent").param("Value", event.min(MAX_EVENT))
    }

    /// `ReplayPlaySelectedEvent`: play the selected events in the current list.
    ///
    /// Wire: `FUNCTION ReplayPlaySelectedEvent`
    #[must_use]
    pub fn replay_play_selected_event() -> Self {
        Self::known("ReplayPlaySelectedEvent")
    }

    /// `ReplayPlayNext`: play the next event or angle in ongoing playback.
    ///
    /// Wire: `FUNCTION ReplayPlayNext`
    #[must_use]
    pub fn replay_play_next() -> Self {
        Self::known("ReplayPlayNext")
    }

    /// `ReplayPlayPrevious`: play the previous event or angle in ongoing playback.
    ///
    /// Wire: `FUNCTION ReplayPlayPrevious`
    #[must_use]
    pub fn replay_play_previous() -> Self {
        Self::known("ReplayPlayPrevious")
    }

    /// `ReplayCopyLastEvent`: copy the last event to an event list, numbered
    /// 0–19; larger numbers are clamped to 19.
    ///
    /// Wire: `FUNCTION ReplayCopyLastEvent Value=1`
    #[must_use]
    pub fn replay_copy_last_event(list: u8) -> Self {
        Self::known("ReplayCopyLastEvent").param("Value", list.min(MAX_EVENT_LIST))
    }

    /// `ReplayCopySelectedEvent`: copy the selected event to an event list,
    /// numbered 0–19; larger numbers are clamped to 19.
    ///
    /// Wire: `FUNCTION ReplayCopySelectedEvent Value=1`
    #[must_use]
    pub fn replay_copy_selected_event(list: u8) -> Self {
        Self::known("ReplayCopySelectedEvent").param("Value", list.min(MAX_EVENT_LIST))
    }

    /// `ReplayDeleteLastEvent`: delete the last event.
    ///
    /// Wire: `FUNCTION ReplayDeleteLastEvent`
    #[must_use]
    pub fn replay_delete_last_event() -> Self {
        Self::known("ReplayDeleteLastEvent")
    }

    /// `ReplayDeleteSelectedEvent`: delete the selected event.
    ///
    /// Wire: `FUNCTION ReplayDeleteSelectedEvent`
    #[must_use]
    pub fn replay_delete_selected_event() -> Self {
        Self::known("ReplayDeleteSelectedEvent")
    }

    /// `ReplayChangeDirection`: reverse the replay playback direction.
    ///
    /// Wire: `FUNCTION ReplayChangeDirection`
    #[must_use]
    pub fn replay_change_direction() -> Self {
        Self::known("ReplayChangeDirection")
    }

    /// `ReplaySetSpeed`: set the replay playback speed, where `1` is normal
    /// speed. The speed is clamped to vMix's 0–1 range; NaN is sent as `1`.
    ///
    /// Wire: `FUNCTION ReplaySetSpeed Value=0%2E5`
    #[must_use]
    pub fn replay_set_speed(speed: f64) -> Self {
        let speed = if speed.is_nan() {
            1.0
        } else {
            speed.clamp(0.0, 1.0)
        };
        Self::known("ReplaySetSpeed").param("Value", speed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_play_line() {
        assert_eq!(Function::replay_play().line(), "FUNCTION ReplayPlay\r\n");
    }

    #[test]
    fn replay_pause_line() {
        assert_eq!(Function::replay_pause().line(), "FUNCTION ReplayPause\r\n");
    }

    #[test]
    fn replay_live_line() {
        assert_eq!(Function::replay_live().line(), "FUNCTION ReplayLive\r\n");
    }

    #[test]
    fn replay_start_recording_line() {
        assert_eq!(
            Function::replay_start_recording().line(),
            "FUNCTION ReplayStartRecording\r\n"
        );
    }

    #[test]
    fn replay_stop_recording_line() {
        assert_eq!(
            Function::replay_stop_recording().line(),
            "FUNCTION ReplayStopRecording\r\n"
        );
    }

    #[test]
    fn replay_start_stop_recording_line() {
        assert_eq!(
            Function::replay_start_stop_recording().line(),
            "FUNCTION ReplayStartStopRecording\r\n"
        );
    }

    #[test]
    fn replay_mark_in_line() {
        assert_eq!(
            Function::replay_mark_in().line(),
            "FUNCTION ReplayMarkIn\r\n"
        );
    }

    #[test]
    fn replay_mark_out_line() {
        assert_eq!(
            Function::replay_mark_out().line(),
            "FUNCTION ReplayMarkOut\r\n"
        );
    }

    #[test]
    fn replay_mark_in_out_line() {
        assert_eq!(
            Function::replay_mark_in_out(Duration::from_millis(10_900)).line(),
            "FUNCTION ReplayMarkInOut Value=10\r\n"
        );
    }

    #[test]
    fn replay_play_event_line() {
        assert_eq!(
            Function::replay_play_event(2).line(),
            "FUNCTION ReplayPlayEvent Value=2\r\n"
        );
        assert_eq!(
            Function::replay_play_event(5_000).line(),
            "FUNCTION ReplayPlayEvent Value=1000\r\n"
        );
    }

    #[test]
    fn replay_play_selected_event_line() {
        assert_eq!(
            Function::replay_play_selected_event().line(),
            "FUNCTION ReplayPlaySelectedEvent\r\n"
        );
    }

    #[test]
    fn replay_play_next_line() {
        assert_eq!(
            Function::replay_play_next().line(),
            "FUNCTION ReplayPlayNext\r\n"
        );
    }

    #[test]
    fn replay_play_previous_line() {
        assert_eq!(
            Function::replay_play_previous().line(),
            "FUNCTION ReplayPlayPrevious\r\n"
        );
    }

    #[test]
    fn replay_copy_last_event_line() {
        assert_eq!(
            Function::replay_copy_last_event(1).line(),
            "FUNCTION ReplayCopyLastEvent Value=1\r\n"
        );
        assert_eq!(
            Function::replay_copy_last_event(40).line(),
            "FUNCTION ReplayCopyLastEvent Value=19\r\n"
        );
    }

    #[test]
    fn replay_copy_selected_event_line() {
        assert_eq!(
            Function::replay_copy_selected_event(0).line(),
            "FUNCTION ReplayCopySelectedEvent Value=0\r\n"
        );
        assert_eq!(
            Function::replay_copy_selected_event(19).line(),
            "FUNCTION ReplayCopySelectedEvent Value=19\r\n"
        );
    }

    #[test]
    fn replay_delete_last_event_line() {
        assert_eq!(
            Function::replay_delete_last_event().line(),
            "FUNCTION ReplayDeleteLastEvent\r\n"
        );
    }

    #[test]
    fn replay_delete_selected_event_line() {
        assert_eq!(
            Function::replay_delete_selected_event().line(),
            "FUNCTION ReplayDeleteSelectedEvent\r\n"
        );
    }

    #[test]
    fn replay_change_direction_line() {
        assert_eq!(
            Function::replay_change_direction().line(),
            "FUNCTION ReplayChangeDirection\r\n"
        );
    }

    #[test]
    fn replay_set_speed_line() {
        assert_eq!(
            Function::replay_set_speed(0.5).line(),
            "FUNCTION ReplaySetSpeed Value=0%2E5\r\n"
        );
        assert_eq!(
            Function::replay_set_speed(2.0).line(),
            "FUNCTION ReplaySetSpeed Value=1\r\n"
        );
        assert_eq!(
            Function::replay_set_speed(-1.0).line(),
            "FUNCTION ReplaySetSpeed Value=0\r\n"
        );
        assert_eq!(
            Function::replay_set_speed(f64::NAN).line(),
            "FUNCTION ReplaySetSpeed Value=1\r\n"
        );
    }
}
