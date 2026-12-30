//! Internal resolutions of the built-in PS4 core by name. Games draw with different
//! numbers of rows, so 4K is another scale for each of them. The core tells which sizes a
//! game can have.
use aruanps4::Step;

/// What `RenderOpts::ps4_upscale` can be besides 0 for Auto, with the rows of each. The first
/// is the size of the game itself. Up to 4 these numbers used to be scales, and mean the same
/// as then for games with 1080 rows.
const TARGETS: [(u8, u32); 7] = [(1, 0), (5, 1080), (6, 1440), (7, 1800), (2, 2160), (3, 3240), (4, 4320)];

/// The sizes of a running game, and the rows that its last picture had.
#[derive(Clone, Default)]
pub(super) struct Sizes {
    pub steps: Vec<Step>,
    pub now: u32,
}

pub(super) fn name(rows: u32) -> String {
    match rows {
        2160 => "4K".into(),
        2880 => "5K".into(),
        3240 => "6K".into(),
        4320 => "8K".into(),
        _ => format!("{rows}p"),
    }
}

/// The place of a choice in the list, the closest one below if it is not there. None is Auto.
pub(super) fn place(choice: u8, steps: &[Step]) -> Option<usize> {
    let rows = TARGETS.iter().find(|target| target.0 == choice)?.1;
    Some(steps.iter().rposition(|step| step.height <= rows).unwrap_or(0))
}

/// Whether a game has the size of a choice.
pub(super) fn has(choice: u8, steps: &[Step]) -> bool {
    choice < 2 || TARGETS.iter().any(|(n, rows)| *n == choice && steps.iter().any(|step| step.height == *rows))
}

/// The number for a place in the list. One with a name of its own comes first, because it
/// means the same in the next game.
fn number(at: usize, steps: &[Step]) -> Option<u8> {
    let named = TARGETS.iter().find(|target| target.1 == steps[at].height);
    named.or_else(|| TARGETS.iter().find(|target| place(target.0, steps) == Some(at))).map(|target| target.0)
}

impl Sizes {
    /// Everything for a menu, Auto first. Without a game that is every size with a name.
    pub fn choices(&self) -> Vec<(u8, String)> {
        let mut list = vec![(0, if self.now == 0 { "Auto".into() } else { format!("Auto (now {})", name(self.now)) })];
        if self.steps.is_empty() {
            list.extend(TARGETS[1..].iter().map(|(n, rows)| (*n, name(*rows))));
            return list;
        }
        let steps = self.steps.iter().enumerate();
        list.extend(steps.filter_map(|(at, step)| Some((number(at, &self.steps)?, name(step.height)))));
        list
    }

    /// The entry of that list that a saved choice belongs to.
    pub fn shown(&self, choice: u8) -> u8 {
        if self.steps.is_empty() {
            // The size of the game itself is 1080p in most of them.
            return if choice == 1 { TARGETS[1].0 } else { choice };
        }
        place(choice, &self.steps).and_then(|at| number(at, &self.steps)).unwrap_or(choice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aruanps4::Scale;

    fn sizes(own: u32, rows: &[u32]) -> Sizes {
        let steps = rows.iter().map(|height| Step { height: *height, scale: Scale::between(*height, own), even: true }).collect();
        Sizes { steps, now: own }
    }

    #[test]
    fn a_menu_names_the_sizes_of_the_game() {
        let texts = |s: &Sizes| s.choices().into_iter().map(|c| c.1).collect::<Vec<_>>();
        let full = sizes(1080, &[1080, 1440, 1800, 2160, 3240, 4320]);
        assert_eq!(texts(&full), ["Auto (now 1080p)", "1080p", "1440p", "1800p", "4K", "6K", "8K"]);
        let small = sizes(720, &[720, 1080, 1440, 1800, 2160, 3240, 4320]);
        assert_eq!(texts(&small)[1..], ["720p", "1080p", "1440p", "1800p", "4K", "6K", "8K"]);
        assert_eq!(texts(&Sizes::default()), ["Auto", "1080p", "1440p", "1800p", "4K", "6K", "8K"]);
        // 1080p stays that in a game that starts at 720p, and so does its own size.
        assert_eq!((full.choices()[1].0, small.choices()[2].0, small.choices()[1].0), (5, 5, 1));
        assert_eq!((full.shown(1), Sizes::default().shown(1), small.shown(1)), (5, 5, 1));
        for s in [full, small, Sizes::default()] {
            let mut numbers: Vec<_> = s.choices().iter().map(|c| c.0).collect();
            assert!(numbers.iter().all(|n| s.shown(*n) == *n));
            numbers.sort_unstable();
            numbers.dedup();
            assert_eq!(numbers.len(), s.choices().len());
        }
    }

    #[test]
    fn a_choice_means_the_same_size_in_every_game() {
        let full = sizes(1080, &[1080, 1440, 1800, 2160, 3240, 4320]);
        let small = sizes(720, &[720, 1080, 1440, 1800, 2160, 3240, 4320]);
        // Some games have a limit.
        let less = sizes(720, &[720, 1080, 1440, 1800, 2160]);
        let rows = |s: &Sizes, choice| place(choice, &s.steps).map(|at| s.steps[at].height);
        // Choices from before the names: 1x to 4x.
        assert_eq!([1, 2, 3, 4].map(|n| rows(&full, n)), [1080, 2160, 3240, 4320].map(Some));
        assert_eq!([0, 1, 2].map(|n| rows(&small, n)), [None, Some(720), Some(2160)]);
        assert_eq!([2, 4].map(|n| rows(&less, n)), [Some(2160), Some(2160)]);
        assert_eq!((less.shown(4), less.shown(6), less.shown(0)), (2, 6, 0));
        assert!(has(4, &full.steps) && !has(4, &less.steps) && has(1, &less.steps) && has(0, &less.steps));
    }
}
