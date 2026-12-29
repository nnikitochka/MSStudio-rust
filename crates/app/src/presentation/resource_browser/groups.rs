//! Разреженная проекция раскрытых групп для виртуального списка.
use std::{collections::HashSet, sync::Arc};

use super::{ResourceRow, ResourceVariantRow};

pub enum ResourceListRow<'a> {
    Header(&'a ResourceRow),
    Variant(&'a ResourceRow, Option<&'a ResourceVariantRow>),
}

struct Group {
    event: usize,
    header: usize,
    variants: Vec<ResourceVariantRow>,
}

impl Group {
    fn end(&self) -> usize {
        self.header + self.variants.len().max(1)
    }
}

#[derive(Clone, Default)]
pub(super) struct ResourceGroups(Arc<[Group]>);

impl ResourceGroups {
    pub(super) fn project(
        rows: &[ResourceRow],
        expanded: &HashSet<Arc<str>>,
        mut variants: impl FnMut(&ResourceRow) -> Vec<ResourceVariantRow>,
    ) -> Self {
        if expanded.is_empty() {
            return Self::default();
        }
        let mut extra = 0;
        let groups = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| expanded.contains(&row.id))
            .map(|(event, row)| {
                let group = Group {
                    event,
                    header: event + extra,
                    variants: variants(row),
                };
                extra += group.variants.len().max(1);
                group
            })
            .collect::<Vec<_>>();
        Self(groups.into())
    }

    pub(super) fn list_len(&self, events: usize) -> usize {
        events + self.0.last().map_or(0, |last| last.end() - last.event)
    }

    pub(super) fn header_index(&self, event: usize) -> usize {
        let before = self.0.partition_point(|group| group.event < event);
        event
            + self.0[..before]
                .last()
                .map_or(0, |group| group.end() - group.event)
    }

    pub(super) fn contains(&self, event: usize) -> bool {
        self.0
            .binary_search_by_key(&event, |group| group.event)
            .is_ok()
    }

    pub(super) fn list_row<'a>(
        &'a self,
        rows: &'a [ResourceRow],
        index: usize,
    ) -> Option<ResourceListRow<'a>> {
        let before = self.0.partition_point(|group| group.header < index);
        match self.0[..before].last() {
            Some(group) if index <= group.end() => Some(ResourceListRow::Variant(
                rows.get(group.event)?,
                group.variants.get(index - group.header - 1),
            )),
            Some(group) => {
                let event = index - (group.end() - group.event);
                rows.get(event).map(ResourceListRow::Header)
            }
            None => rows.get(index).map(ResourceListRow::Header),
        }
    }
}
