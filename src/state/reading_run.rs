/// The groups chosen at the newsgroup selector, read one at a time. The list
/// is fixed when the run starts, so `N` and `P` on the thread selector move
/// through it even after a group has been read and its mark cleared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadingRun {
    groups: Vec<String>,
    index: usize,
}

/// A move from the current group to a neighbor in the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMove {
    Next,
    Previous,
}

impl ReadingRun {
    /// A run over `groups` in order, starting at the first; `None` when there
    /// are no groups to read.
    pub fn new(groups: Vec<String>) -> Option<Self> {
        (!groups.is_empty()).then_some(Self { groups, index: 0 })
    }

    pub fn current(&self) -> &str {
        &self.groups[self.index]
    }

    /// Moves to the next or previous group. Returns false, staying put, when
    /// there is none in that direction; the run does not wrap.
    pub fn step(&mut self, motion: RunMove) -> bool {
        let target = match motion {
            RunMove::Next => self.index + 1,
            RunMove::Previous => match self.index.checked_sub(1) {
                Some(index) => index,
                None => return false,
            },
        };
        if target >= self.groups.len() {
            return false;
        }
        self.index = target;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn run(names: &[&str]) -> ReadingRun {
        ReadingRun::new(names.iter().map(|name| (*name).to_owned()).collect()).unwrap()
    }

    #[test]
    fn an_empty_run_has_nothing_to_read() {
        assert_eq!(ReadingRun::new(Vec::new()), None);
    }

    #[test]
    fn next_and_previous_stop_at_the_ends_without_wrapping() {
        let mut reading = run(&["a.test", "b.test", "c.test"]);
        assert_eq!(reading.current(), "a.test");
        assert!(!reading.step(RunMove::Previous));
        assert_eq!(reading.current(), "a.test");
        assert!(reading.step(RunMove::Next));
        assert!(reading.step(RunMove::Next));
        assert_eq!(reading.current(), "c.test");
        assert!(!reading.step(RunMove::Next));
        assert_eq!(reading.current(), "c.test");
    }

    #[test]
    fn groups_already_read_can_be_revisited() {
        let mut reading = run(&["a.test", "b.test"]);
        let mut visited = vec![reading.current().to_owned()];
        for motion in [RunMove::Next, RunMove::Previous, RunMove::Next] {
            assert!(reading.step(motion));
            visited.push(reading.current().to_owned());
        }
        assert_eq!(visited, ["a.test", "b.test", "a.test", "b.test"]);
    }

    /// Entering a group clears its newsgroup-selector mark, but the run keeps
    /// it reachable.
    #[test]
    fn unmarking_entered_groups_leaves_the_run_unchanged() {
        let mut marks: BTreeSet<String> = ["a.test", "b.test", "c.test"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let mut reading = ReadingRun::new(marks.iter().cloned().collect()).unwrap();
        marks.remove(reading.current());
        assert!(reading.step(RunMove::Next));
        marks.remove(reading.current());
        assert_eq!(
            marks,
            BTreeSet::from(["c.test".to_owned()]),
            "the unentered group stays marked"
        );
        assert!(reading.step(RunMove::Previous));
        assert_eq!(reading.current(), "a.test");
    }
}
