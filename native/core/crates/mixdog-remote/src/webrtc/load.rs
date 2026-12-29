//! What the videos of one capture take of the PC. The time each picture takes here, from its JPEG to its packets' bytes, is the measure of
//! both the machine and everything else that runs on it: videos that fall behind give up reach, then pictures and pixels in motion, and
//! take them back when there is room. What they give up is given up at the capture too, which costs the app as much as the encoder costs
//! the core.

use std::time::Duration;
use std::time::Instant;

use super::capture::CaptureRate;
use super::encoder::Search;

/// Pictures a step is judged by, the middle one of them: one held up says nothing.
const JUDGED: usize = 5;
/// Pictures that make up the pace: held up now and then for long, a video is as far behind as one that is slow throughout.
const PACED: usize = 10;
/// Pictures further apart belong to different movements.
const PAUSE: Duration = Duration::from_secs(1);
/// How long a step that did not hold is left alone. Each further failure doubles it, up to the longest.
const SHORTEST_REST: Duration = Duration::from_secs(1);
const LONGEST_REST: Duration = Duration::from_secs(60);

pub struct Step {
    pub(super) search: Search,
    pub(super) capture: CaptureRate,
    /// What a picture may take.
    budget: Duration,
}

const fn step(search: Search, light: bool, interval_ms: u32, budget_ms: u64) -> Step {
    Step { search, capture: CaptureRate { light, interval_ms }, budget: Duration::from_millis(budget_ms) }
}

/// From the best down. A capture comes a little faster than the 30 pictures a second it is shown at, so that no slot goes without a new
/// one; pictures that take longer than their slot give up some by themselves. The last step is what a phone without a video gets, 12 a
/// second at the page's own pixels: the one above it is given up while it still shows more.
const STEPS: [Step; 3] = [step(Search::Far, false, 30, 50), step(Search::Near, false, 30, 60), step(Search::Near, true, 84, 84)];
const FIRST: usize = 1;
const LAST: usize = STEPS.len() - 1;

pub(super) struct Load {
    step: usize,
    /// When it came to the step, from one that did not hold or from one with room.
    fell_at: Option<Instant>,
    climbed_at: Option<Instant>,
    rest: Duration,
    /// The newest pictures made on this step in one movement: the time of each, and whether it took more than its share of the path.
    last: Vec<(Duration, bool)>,
    made_at: Option<Instant>,
}

impl Default for Load {
    fn default() -> Self {
        Self { step: FIRST, fell_at: None, climbed_at: None, rest: SHORTEST_REST, last: Vec::with_capacity(PACED), made_at: None }
    }
}

impl Load {
    pub(super) fn step(&self) -> &'static Step {
        &STEPS[self.step]
    }

    /// A new picture took `time`, and more than its share of the path if `large`.
    pub(super) fn made(&mut self, time: Duration, large: bool, now: Instant) {
        if self.made_at.replace(now).is_some_and(|at| now.saturating_duration_since(at) > PAUSE) {
            self.last.clear();
        }
        self.last.truncate(PACED - 1);
        self.last.insert(0, (time, large));
        if self.last.len() < JUDGED {
            return;
        }
        let mean = self.last.iter().map(|(time, _)| *time).sum::<Duration>() / self.last.len() as u32;
        let mut judged: [_; JUDGED] = std::array::from_fn(|at| self.last[at]);
        judged.sort_unstable();
        let paced = self.last.len() == PACED && mean > STEPS[LAST].budget;
        if self.step < LAST && (paced || judged[JUDGED / 2].0 > self.step().budget) {
            return self.fall(now);
        }
        let rested = self.fell_at.is_none_or(|at| now.saturating_duration_since(at) >= self.rest);
        // The far search is worth it only to pictures the near one leaves large.
        let gains = self.step != FIRST || judged.iter().filter(|(_, large)| *large).count() > JUDGED / 2;
        // A picture of the step above takes up to half as long again.
        if self.step > 0 && rested && gains && mean * 3 / 2 <= STEPS[self.step - 1].budget {
            self.step -= 1;
            (self.fell_at, self.climbed_at) = (None, Some(now));
            self.last.clear();
        }
    }

    fn fall(&mut self, now: Instant) {
        if let Some(at) = self.climbed_at.take() {
            let held = now.saturating_duration_since(at) >= self.rest;
            self.rest = if held { SHORTEST_REST } else { (self.rest * 2).min(LONGEST_REST) };
        }
        self.step += 1;
        self.fell_at = Some(now);
        self.last.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Videos on a PC whose pictures take `times` (one per step) for `seconds`; the steps they went through.
    fn run(load: &mut Load, now: &mut Instant, seconds: u64, large: bool, times: [u64; 3]) -> Vec<usize> {
        let end = *now + Duration::from_secs(seconds);
        let mut steps = vec![load.step];
        while *now < end {
            let time = Duration::from_millis(times[load.step]);
            *now += time.max(Duration::from_millis(load.step().capture.interval_ms.into()));
            load.made(time, large, *now);
            if steps.last() != Some(&load.step) {
                steps.push(load.step);
            }
        }
        steps
    }

    #[test]
    fn videos_that_fall_behind_give_way_and_take_it_back_when_there_is_room() {
        let mut now = Instant::now();
        let mut load = Load::default();
        assert_eq!(run(&mut load, &mut now, 10, false, [60, 45, 30]), [1], "still more than the last step would show");
        assert_eq!(run(&mut load, &mut now, 10, false, [120, 90, 60]), [1, 2]);
        assert!(load.step().capture.light);
        assert_eq!(run(&mut load, &mut now, 20, false, [35, 20, 15]), [2, 1]);
    }

    #[test]
    fn the_far_search_is_for_pictures_the_near_one_leaves_large() {
        let mut now = Instant::now();
        let mut load = Load::default();
        assert_eq!(run(&mut load, &mut now, 1, true, [40, 28, 20]), [1, 0]);
        assert_eq!(run(&mut load, &mut now, 5, false, [40, 28, 20]), [0], "changing the search costs a whole picture");
        assert_eq!(run(&mut load, &mut now, 1, true, [60, 28, 20]), [0, 1]);
    }

    #[test]
    fn a_picture_held_up_changes_nothing_and_many_do() {
        for (every, light) in [(PACED, false), (3, true)] {
            let mut now = Instant::now();
            let mut load = Load::default();
            for n in 0..200 {
                now += Duration::from_millis(33);
                load.made(Duration::from_millis(if n % every == 0 { 400 } else { 20 }), false, now);
            }
            assert_eq!(load.step().capture.light, light);
        }
    }

    #[test]
    fn the_pictures_before_a_pause_say_nothing_of_the_ones_after_it() {
        let mut now = Instant::now();
        let mut load = Load::default();
        for _ in 0..20 {
            now += PAUSE * 2;
            load.made(Duration::from_millis(400), false, now);
        }
        assert_eq!(load.step, FIRST);
    }

    #[test]
    fn a_step_that_never_holds_is_tried_ever_more_rarely() {
        let mut now = Instant::now();
        let mut load = Load::default();
        // The last step looks as if there was room for the one above, which there never is.
        let steps = run(&mut load, &mut now, 120, false, [90, 90, 20]);
        let tries = steps.iter().filter(|step| **step == 1).count() - 1;
        assert!((4..=7).contains(&tries), "{tries} tries in two minutes");
    }
}
