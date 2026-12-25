//! Bounded, stable session identity and lifetime, independent of PTY/UI.
pub const MAX_SESSIONS: usize = 4;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TabId(u64);

impl TabId {
    pub fn number(self) -> u64 {
        self.0
    }
}

pub struct Tab<T> {
    pub id: TabId,
    pub value: T,
    pub retiring: bool,
}

pub struct Sessions<T> {
    tabs: Vec<Tab<T>>,
    active: Option<TabId>,
    next_id: u64,
}

impl<T> Default for Sessions<T> {
    fn default() -> Self {
        Self {
            tabs: Vec::new(),
            active: None,
            next_id: 1,
        }
    }
}

impl<T> Sessions<T> {
    pub fn tabs(&self) -> &[Tab<T>] {
        &self.tabs
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    pub fn can_open(&self) -> bool {
        self.tabs.len() < MAX_SESSIONS && self.next_id < u64::MAX
    }

    /// The constructor is never called for rejected requests; unused slots do
    /// not allocate a terminal grid, worker or PTY.
    pub fn open(&mut self, create: impl FnOnce() -> T) -> Option<TabId> {
        if !self.can_open() {
            return None;
        }
        let id = TabId(self.next_id);
        self.next_id += 1;
        self.tabs.push(Tab {
            id,
            value: create(),
            retiring: false,
        });
        self.active = Some(id);
        Some(id)
    }

    pub fn replace(&mut self, id: TabId, create: impl FnOnce() -> T) -> Option<TabId> {
        let tab = self
            .tabs
            .iter_mut()
            .find(|tab| tab.id == id && !tab.retiring)?;
        if self.next_id == u64::MAX {
            return None;
        }
        let id = TabId(self.next_id);
        self.next_id += 1;
        *tab = Tab {
            id,
            value: create(),
            retiring: false,
        };
        self.active = Some(id);
        Some(id)
    }

    pub fn active_id(&self) -> Option<TabId> {
        self.active
    }

    pub fn active(&self) -> Option<&Tab<T>> {
        self.get(self.active?)
    }

    pub fn get(&self, id: TabId) -> Option<&Tab<T>> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    pub fn select(&mut self, id: TabId) -> bool {
        if self.get(id).is_none_or(|tab| tab.retiring) {
            return false;
        }
        self.active = Some(id);
        true
    }

    /// A closing session remains owned and counts towards the cap until
    /// its worker is joined. Selection moves only to another usable tab.
    pub fn retire(&mut self, id: TabId) -> bool {
        let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.id == id && !tab.retiring)
        else {
            return false;
        };
        self.tabs[index].retiring = true;
        if self.active == Some(id) {
            self.active = self.tabs[index + 1..]
                .iter()
                .chain(self.tabs[..index].iter().rev())
                .find(|tab| !tab.retiring)
                .map(|tab| tab.id);
        }
        true
    }

    pub fn retire_all(&mut self) {
        for tab in &mut self.tabs {
            tab.retiring = true;
        }
        self.active = None;
    }

    /// Join naturally ended workers too, retaining their output. Remove only
    /// explicitly retired sessions after completion, never relaunch on exit.
    pub fn poll(&mut self, mut finished: impl FnMut(&mut T) -> bool) -> bool {
        let before = self.tabs.len();
        self.tabs.retain_mut(|tab| {
            let done = finished(&mut tab.value);
            !tab.retiring || !done
        });
        self.tabs.len() != before
    }

    pub fn retiring(&self) -> bool {
        self.tabs.iter().any(|tab| tab.retiring)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rerun_reuses_the_slot_but_old_stop_id_cannot_target_the_new_child() {
        let mut tabs = Sessions::default();
        let old = tabs.open(|| "completed server").unwrap();
        let other = tabs.open(|| "untouched shell").unwrap();
        let new = tabs.replace(old, || "fresh server").unwrap();
        assert_ne!(old, new);
        assert_eq!(tabs.tabs().len(), 2);
        assert_eq!(tabs.active_id(), Some(new));
        assert!(tabs.get(old).is_none());
        assert_eq!(tabs.get(other).unwrap().value, "untouched shell");
    }

    #[test]
    fn stable_cap_selection_and_only_explicit_retirement() {
        let mut tabs = Sessions::default();
        assert!(tabs.is_empty());
        let a = tabs.open(|| (101, false)).unwrap();
        let b = tabs.open(|| (102, false)).unwrap();
        let c = tabs.open(|| (103, false)).unwrap();
        let d = tabs.open(|| (104, false)).unwrap();
        assert_eq!(tabs.active_id(), Some(d));
        assert!(
            tabs.open(|| panic!("must not construct a fifth PTY"))
                .is_none()
        );
        assert!(tabs.select(b));
        assert_eq!(tabs.active().unwrap().value.0, 102);
        assert!(tabs.retire(b));
        assert_eq!(tabs.active_id(), Some(c));
        assert!(!tabs.select(b));
        assert!(!tabs.poll(|_| false));
        assert!(!tabs.can_open());
        assert!(tabs.poll(|value| value.0 == 102));
        assert!(tabs.get(b).is_none());
        assert_eq!(tabs.get(a).unwrap().value.0, 101);
        assert_eq!(tabs.get(d).unwrap().value.0, 104);
        // Natural exit keeps the selected tab and its output.
        assert!(!tabs.poll(|_| true));
        assert_eq!(tabs.active_id(), Some(c));
        let e = tabs.open(|| (105, false)).unwrap();
        assert_ne!(e, b);
        assert!(!tabs.select(b));
        tabs.retire_all();
        assert_eq!(tabs.active_id(), None);
        assert!(tabs.retiring());
        assert!(tabs.poll(|value| value.0 != 103));
        assert_eq!(tabs.tabs().len(), 1);
        assert!(tabs.poll(|_| true));
        assert!(tabs.is_empty());
    }
}
