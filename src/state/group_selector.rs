use crate::nntp::active::{ActiveGroupList, PostingStatus};
use crate::persistence::newsrc::{normalize_ranges, ArticleRange, NewsrcState};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscriptionStatus {
    Subscribed,
    Unsubscribed,
    Untracked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupRow {
    pub name: String,
    pub first_article: u64,
    pub last_article: u64,
    pub posting_status: PostingStatus,
    pub subscription: SubscriptionStatus,
    pub marked: bool,
}

impl GroupRow {
    /// The unread article-number count estimated from the server's active
    /// range and the group's newsrc read ranges.
    pub fn unread_count(&self, newsrc: &NewsrcState) -> u64 {
        unread_count(self.first_article, self.last_article, newsrc, &self.name)
    }
}

/// The unread article-number count of `group` with active range
/// `first_article`-`last_article`: the range less the newsrc read ranges
/// inside it.
pub fn unread_count(
    first_article: u64,
    last_article: u64,
    newsrc: &NewsrcState,
    group: &str,
) -> u64 {
    if first_article == 0 || last_article < first_article {
        return 0;
    }
    let total = last_article.saturating_sub(first_article).saturating_add(1);
    let ranges = newsrc
        .entry(group)
        .into_iter()
        .flat_map(|entry| &entry.read_ranges)
        .filter_map(|range| {
            let first = range.first.max(first_article);
            let last = range.last.min(last_article);
            (first <= last).then_some(ArticleRange { first, last })
        })
        .collect();
    let read = normalize_ranges(ranges)
        .into_iter()
        .map(|range| range.last.saturating_sub(range.first).saturating_add(1))
        .fold(0u64, u64::saturating_add);
    total.saturating_sub(read.min(total))
}

/// What the newsgroup selector orders its rows by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GroupSortKey {
    /// The order of the groups in the newsrc file.
    #[default]
    Natural,
    /// Group name, byte-wise ascending.
    Subject,
    /// Unread count, ascending.
    Count,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortDirection {
    #[default]
    Forward,
    Reverse,
}

/// The newsgroup selector's display order. It changes only how rows are
/// shown, never the newsrc.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GroupOrder {
    pub key: GroupSortKey,
    pub direction: SortDirection,
}

impl GroupOrder {
    pub fn forward(key: GroupSortKey) -> Self {
        Self {
            key,
            direction: SortDirection::Forward,
        }
    }

    /// The same key in the other direction.
    pub fn reversed(self) -> Self {
        Self {
            key: self.key,
            direction: match self.direction {
                SortDirection::Forward => SortDirection::Reverse,
                SortDirection::Reverse => SortDirection::Forward,
            },
        }
    }

    /// The name shown in the selector prompt, such as `reverse count order`.
    pub fn label(self) -> &'static str {
        match (self.direction, self.key) {
            (SortDirection::Forward, GroupSortKey::Natural) => "natural order",
            (SortDirection::Forward, GroupSortKey::Subject) => "subject order",
            (SortDirection::Forward, GroupSortKey::Count) => "count order",
            (SortDirection::Reverse, GroupSortKey::Natural) => "reverse natural order",
            (SortDirection::Reverse, GroupSortKey::Subject) => "reverse subject order",
            (SortDirection::Reverse, GroupSortKey::Count) => "reverse count order",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GroupSelector {
    pub rows: Vec<GroupRow>,
}

impl GroupSelector {
    pub fn from_active(active: &ActiveGroupList, newsrc: &NewsrcState) -> Self {
        let mut groups = active.groups.iter().collect::<Vec<_>>();
        groups.sort_by(|left, right| left.name.cmp(&right.name));
        let rows = groups
            .into_iter()
            .map(|group| GroupRow {
                name: group.name.clone(),
                first_article: group.first_article,
                last_article: group.last_article,
                posting_status: group.posting_status.clone(),
                subscription: newsrc.entry(&group.name).map_or(
                    SubscriptionStatus::Untracked,
                    |entry| {
                        if entry.subscribed {
                            SubscriptionStatus::Subscribed
                        } else {
                            SubscriptionStatus::Unsubscribed
                        }
                    },
                ),
                marked: false,
            })
            .collect::<Vec<_>>();
        Self { rows }
    }

    #[cfg(test)]
    pub fn from_groups(groups: &[crate::nntp::active::ActiveGroup], newsrc: &NewsrcState) -> Self {
        Self::from_active(
            &ActiveGroupList {
                groups: groups.to_vec(),
                invalid_lines: Vec::new(),
            },
            newsrc,
        )
    }

    /// Puts the rows in `order`. Rows are first put in newsrc order (groups
    /// missing from the newsrc last, by name), so rows with equal keys keep
    /// their newsrc order; a reverse order then flips the whole list. Marks
    /// stay with their rows.
    pub fn sort(&mut self, order: GroupOrder, newsrc: &NewsrcState) {
        self.rows.sort_by(|left, right| {
            let position = |row: &GroupRow| newsrc.position(&row.name).unwrap_or(usize::MAX);
            position(left)
                .cmp(&position(right))
                .then_with(|| left.name.cmp(&right.name))
        });
        match order.key {
            GroupSortKey::Natural => {}
            GroupSortKey::Subject => self.rows.sort_by(|left, right| left.name.cmp(&right.name)),
            GroupSortKey::Count => self.rows.sort_by_cached_key(|row| row.unread_count(newsrc)),
        }
        if order.direction == SortDirection::Reverse {
            self.rows.reverse();
        }
    }

    pub fn toggle(&mut self, index: usize) -> Option<bool> {
        let row = self.rows.get_mut(index)?;
        row.marked = !row.marked;
        Some(row.marked)
    }

    /// Marks the rows named in `marks` and unmarks the rest. Names with no
    /// row are ignored.
    pub fn restore_marks(&mut self, marks: &BTreeSet<String>) {
        for row in &mut self.rows {
            row.marked = marks.contains(&row.name);
        }
    }

    /// The names of the marked rows, to restore on the next visit.
    pub fn marked_names(&self) -> BTreeSet<String> {
        self.marked_groups()
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    pub fn marked_groups(&self) -> Vec<&str> {
        self.rows
            .iter()
            .filter(|row| row.marked)
            .map(|row| row.name.as_str())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nntp::active::ActiveGroup;
    use crate::persistence::newsrc::NewsrcEntry;

    fn group(name: &str, first_article: u64, last_article: u64) -> ActiveGroup {
        ActiveGroup {
            name: name.to_owned(),
            first_article,
            last_article,
            posting_status: PostingStatus::Allowed,
        }
    }

    fn newsrc() -> NewsrcState {
        NewsrcState::from_iter([
            (
                "comp.test".to_owned(),
                NewsrcEntry {
                    subscribed: true,
                    read_ranges: Vec::new(),
                },
            ),
            (
                "misc.test".to_owned(),
                NewsrcEntry {
                    subscribed: false,
                    read_ranges: Vec::new(),
                },
            ),
        ])
    }

    #[test]
    fn sorts_groups_and_distinguishes_subscription_status() {
        let active = ActiveGroupList {
            groups: vec![
                group("z.test", 1, 4),
                group("misc.test", 0, 0),
                group("comp.test", 5, 9),
            ],
            invalid_lines: Vec::new(),
        };
        let selector = GroupSelector::from_active(&active, &newsrc());

        assert_eq!(
            selector
                .rows
                .iter()
                .map(|row| row.name.as_str())
                .collect::<Vec<_>>(),
            ["comp.test", "misc.test", "z.test"]
        );
        assert_eq!(
            selector.rows[0].subscription,
            SubscriptionStatus::Subscribed
        );
        assert_eq!(
            selector.rows[1].subscription,
            SubscriptionStatus::Unsubscribed
        );
        assert_eq!(selector.rows[2].subscription, SubscriptionStatus::Untracked);
        assert_eq!(selector.rows[1].first_article, 0);
        assert_eq!(selector.rows[1].last_article, 0);
    }

    #[test]
    fn marks_multiple_groups_without_changing_newsrc_subscription_state() {
        let mut selector = GroupSelector::from_groups(
            &[
                group("comp.test", 1, 1),
                group("misc.test", 2, 2),
                group("z.test", 3, 3),
            ],
            &newsrc(),
        );
        assert_eq!(selector.toggle(0), Some(true));
        assert_eq!(selector.toggle(2), Some(true));
        assert_eq!(selector.marked_groups(), ["comp.test", "z.test"]);
        assert_eq!(selector.toggle(2), Some(false));
        assert_eq!(selector.marked_groups(), ["comp.test"]);
        assert_eq!(
            selector.rows[0].subscription,
            SubscriptionStatus::Subscribed
        );
        assert_eq!(
            selector.rows[1].subscription,
            SubscriptionStatus::Unsubscribed
        );
        assert_eq!(selector.rows[2].subscription, SubscriptionStatus::Untracked);
    }

    #[test]
    fn marks_round_trip_by_name_across_rebuilds() {
        let groups = [
            group("comp.test", 1, 1),
            group("misc.test", 2, 2),
            group("z.test", 3, 3),
        ];
        let mut selector = GroupSelector::from_groups(&groups, &newsrc());
        selector.toggle(0);
        selector.toggle(2);
        let mut marks = selector.marked_names();
        marks.remove("comp.test");
        marks.insert("gone.test".to_owned());

        let mut rebuilt = GroupSelector::from_groups(&groups, &newsrc());
        rebuilt.restore_marks(&marks);
        assert_eq!(rebuilt.marked_groups(), ["z.test"]);
        assert_eq!(
            rebuilt.marked_names(),
            BTreeSet::from(["z.test".to_owned()]),
            "a name with no row is not kept"
        );
    }

    fn names(selector: &GroupSelector) -> Vec<&str> {
        selector.rows.iter().map(|row| row.name.as_str()).collect()
    }

    /// Four subscribed groups in newsrc order `d b a c`, with unread counts
    /// d 3, b 1, a 3, c 2 (`a` and `d` tie).
    fn sortable() -> (GroupSelector, NewsrcState) {
        let newsrc = NewsrcState::parse("d.test: \nb.test: 1-2\na.test: \nc.test: 1\n").state;
        let selector = GroupSelector::from_groups(
            &[
                group("a.test", 1, 3),
                group("b.test", 1, 3),
                group("c.test", 1, 3),
                group("d.test", 1, 3),
            ],
            &newsrc,
        );
        (selector, newsrc)
    }

    #[test]
    fn sorts_by_each_key_in_both_directions() {
        let (mut selector, newsrc) = sortable();
        let cases = [
            (
                GroupSortKey::Natural,
                ["d.test", "b.test", "a.test", "c.test"],
            ),
            (
                GroupSortKey::Subject,
                ["a.test", "b.test", "c.test", "d.test"],
            ),
            // `d` and `a` tie at 3 and keep their newsrc order.
            (
                GroupSortKey::Count,
                ["b.test", "c.test", "d.test", "a.test"],
            ),
        ];
        for (key, forward) in cases {
            selector.sort(GroupOrder::forward(key), &newsrc);
            assert_eq!(names(&selector), forward, "{key:?}");
            selector.sort(GroupOrder::forward(key).reversed(), &newsrc);
            let mut reverse = forward;
            reverse.reverse();
            assert_eq!(names(&selector), reverse, "{key:?} reversed");
        }
    }

    #[test]
    fn groups_missing_from_the_newsrc_sort_last_by_name_in_natural_order() {
        let newsrc = NewsrcState::parse("z.test: \n").state;
        let mut selector = GroupSelector::from_groups(
            &[
                group("b.test", 1, 1),
                group("z.test", 1, 1),
                group("a.test", 1, 1),
            ],
            &newsrc,
        );
        selector.sort(GroupOrder::default(), &newsrc);
        assert_eq!(names(&selector), ["z.test", "a.test", "b.test"]);
    }

    #[test]
    fn marks_follow_their_rows_through_a_sort() {
        let (mut selector, newsrc) = sortable();
        selector.sort(GroupOrder::default(), &newsrc);
        selector.toggle(0);
        selector.sort(GroupOrder::forward(GroupSortKey::Subject), &newsrc);
        assert_eq!(selector.marked_groups(), ["d.test"]);
        assert!(selector.rows[3].marked);
    }

    #[test]
    fn order_labels_name_the_key_and_direction() {
        let labels = [
            (GroupSortKey::Natural, "natural order"),
            (GroupSortKey::Subject, "subject order"),
            (GroupSortKey::Count, "count order"),
        ];
        for (key, label) in labels {
            let order = GroupOrder::forward(key);
            assert_eq!(order.label(), label);
            assert_eq!(order.reversed().label(), format!("reverse {label}"));
            assert_eq!(order.reversed().reversed(), order);
        }
        assert_eq!(
            GroupOrder::default(),
            GroupOrder::forward(GroupSortKey::Natural)
        );
    }

    #[test]
    fn unread_counts_clip_read_ranges_to_current_server_range() {
        let newsrc = NewsrcState::parse("group.test: 1-4,9-20\n").state;
        assert_eq!(unread_count(5, 10, &newsrc, "group.test"), 4);
        assert_eq!(unread_count(0, 0, &newsrc, "other.test"), 0);
        assert_eq!(unread_count(1, 10, &newsrc, "other.test"), 10);
    }

    #[test]
    fn preserves_unknown_posting_status() {
        let mut unknown = group("a.test", 1, 2);
        unknown.posting_status = PostingStatus::Unknown(b"private".to_vec());
        let selector = GroupSelector::from_groups(&[unknown.clone()], &NewsrcState::default());
        assert_eq!(selector.rows[0].posting_status, unknown.posting_status);
    }
}
