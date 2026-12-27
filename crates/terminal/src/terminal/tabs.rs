//! Единый ограниченный реестр PTY с независимым выбором в двух панелях.
pub const MAX_SESSIONS: usize = 4;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SessionGroup {
    #[default]
    Shell,
    Server,
}

impl SessionGroup {
    fn index(self) -> usize {
        match self {
            Self::Shell => 0,
            Self::Server => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TabId(u64);

impl TabId {
    pub fn number(self) -> u64 {
        self.0
    }
}

pub struct Tab<T> {
    pub id: TabId,
    pub group: SessionGroup,
    pub value: T,
    pub retiring: bool,
}

pub struct Sessions<T> {
    tabs: Vec<Tab<T>>,
    active: [Option<TabId>; 2],
    next_id: u64,
}

impl<T> Default for Sessions<T> {
    fn default() -> Self {
        Self {
            tabs: Vec::new(),
            active: [None; 2],
            next_id: 1,
        }
    }
}

impl<T> Sessions<T> {
    pub fn tabs(&self) -> &[Tab<T>] {
        &self.tabs
    }

    pub fn tabs_in(&self, group: SessionGroup) -> impl Iterator<Item = &Tab<T>> {
        self.tabs.iter().filter(move |tab| tab.group == group)
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    pub fn is_empty_group(&self, group: SessionGroup) -> bool {
        self.tabs_in(group).next().is_none()
    }

    pub fn can_open(&self) -> bool {
        self.tabs.len() < MAX_SESSIONS && self.next_id < u64::MAX
    }

    /// Отказ не вызывает конструктор: пятая сессия не создаёт сетку,
    /// worker или PTY, даже если четыре вкладки распределены между панелями.
    pub fn open(&mut self, group: SessionGroup, create: impl FnOnce() -> T) -> Option<TabId> {
        if !self.can_open() {
            return None;
        }
        let id = TabId(self.next_id);
        self.next_id += 1;
        self.tabs.push(Tab {
            id,
            group,
            value: create(),
            retiring: false,
        });
        self.active[group.index()] = Some(id);
        Some(id)
    }

    /// Повторный запуск занимает прежнее место в той же группе, но получает
    /// новый глобальный ID; чужая выбранная вкладка остаётся неизменной.
    pub fn replace(&mut self, id: TabId, create: impl FnOnce() -> T) -> Option<TabId> {
        let tab = self
            .tabs
            .iter_mut()
            .find(|tab| tab.id == id && !tab.retiring)?;
        if self.next_id == u64::MAX {
            return None;
        }
        let group = tab.group;
        let id = TabId(self.next_id);
        self.next_id += 1;
        *tab = Tab {
            id,
            group,
            value: create(),
            retiring: false,
        };
        self.active[group.index()] = Some(id);
        Some(id)
    }

    pub fn active_id(&self, group: SessionGroup) -> Option<TabId> {
        self.active[group.index()]
    }

    pub fn active(&self, group: SessionGroup) -> Option<&Tab<T>> {
        self.get(self.active_id(group)?)
    }

    pub fn get(&self, id: TabId) -> Option<&Tab<T>> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    pub fn select(&mut self, id: TabId) -> bool {
        let Some(group) = self
            .get(id)
            .filter(|tab| !tab.retiring)
            .map(|tab| tab.group)
        else {
            return false;
        };
        self.active[group.index()] = Some(id);
        true
    }

    /// Закрываемая сессия учитывается в общем лимите до присоединения worker.
    /// Выбирается только соседняя доступная вкладка в той же группе.
    pub fn retire(&mut self, id: TabId) -> bool {
        let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.id == id && !tab.retiring)
        else {
            return false;
        };
        let group = self.tabs[index].group;
        self.tabs[index].retiring = true;
        if self.active_id(group) == Some(id) {
            self.active[group.index()] = self.tabs[index + 1..]
                .iter()
                .chain(self.tabs[..index].iter().rev())
                .find(|tab| tab.group == group && !tab.retiring)
                .map(|tab| tab.id);
        }
        true
    }

    pub fn retire_all(&mut self) {
        for tab in &mut self.tabs {
            tab.retiring = true;
        }
        self.active = [None; 2];
    }

    /// Присоединяем и естественно завершившиеся workers, сохраняя их вывод.
    /// Удаляются только явно закрытые сессии после завершения worker.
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

    pub fn retiring_group(&self, group: SessionGroup) -> bool {
        self.tabs_in(group).any(|tab| tab.retiring)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SessionGroup::{Server, Shell};

    #[test]
    fn rerun_reuses_server_slot_and_does_not_change_shell_selection() {
        let mut tabs = Sessions::default();
        let old = tabs.open(Server, || "completed server").unwrap();
        let first = tabs.open(Shell, || "untouched shell").unwrap();
        let another_server = tabs.open(Server, || "other server").unwrap();
        let other_shell = tabs.open(Shell, || "selected shell").unwrap();
        let new = tabs.replace(old, || "fresh server").unwrap();
        assert_ne!(old, new);
        assert_eq!(tabs.tabs().len(), MAX_SESSIONS);
        assert_eq!(tabs.active_id(Server), Some(new));
        assert_eq!(tabs.active_id(Shell), Some(other_shell));
        assert!(tabs.get(old).is_none());
        assert_eq!(tabs.get(first).unwrap().value, "untouched shell");
        assert_eq!(tabs.get(another_server).unwrap().group, Server);
        assert_eq!(tabs.get(new).unwrap().group, Server);
        assert!(!tabs.retire(old));
        assert!(!tabs.select(old));
    }

    #[test]
    fn global_cap_selection_and_only_explicit_retirement() {
        let mut tabs = Sessions::default();
        assert!(tabs.is_empty());
        let a = tabs.open(Shell, || 101).unwrap();
        let b = tabs.open(Server, || 102).unwrap();
        let c = tabs.open(Shell, || 103).unwrap();
        let d = tabs.open(Server, || 104).unwrap();
        assert_eq!(tabs.active_id(Shell), Some(c));
        assert_eq!(tabs.active_id(Server), Some(d));
        assert!(
            tabs.open(Server, || panic!("must not construct a fifth PTY"))
                .is_none()
        );
        assert!(tabs.select(a));
        assert!(tabs.select(b));
        assert_eq!(tabs.active(Shell).unwrap().value, 101);
        assert_eq!(tabs.active(Server).unwrap().value, 102);
        assert!(tabs.retire(b));
        // Следующая серверная вкладка, не стоящая между ними shell.
        assert_eq!(tabs.active_id(Server), Some(d));
        assert_eq!(tabs.active_id(Shell), Some(a));
        assert!(!tabs.select(b));
        assert!(!tabs.poll(|_| false));
        assert!(!tabs.can_open());
        assert!(tabs.poll(|value| *value == 102));
        assert!(tabs.get(b).is_none());
        assert_eq!(tabs.get(a).unwrap().value, 101);
        assert_eq!(tabs.get(c).unwrap().value, 103);
        assert_eq!(tabs.get(d).unwrap().value, 104);
        // Естественный выход оставляет обе выбранные вкладки и вывод.
        assert!(!tabs.poll(|_| true));
        assert_eq!(tabs.active_id(Shell), Some(a));
        assert_eq!(tabs.active_id(Server), Some(d));
        let e = tabs.open(Server, || 105).unwrap();
        assert_ne!(e, b);
        assert!(!tabs.select(b));
        tabs.retire_all();
        assert_eq!(tabs.active_id(Shell), None);
        assert_eq!(tabs.active_id(Server), None);
        assert!(tabs.retiring());
        assert!(tabs.poll(|value| *value != 103));
        assert_eq!(tabs.tabs().len(), 1);
        assert!(tabs.retiring_group(Shell));
        assert!(!tabs.retiring_group(Server));
        assert!(tabs.is_empty_group(Server));
        assert!(tabs.poll(|_| true));
        assert!(tabs.is_empty());
    }

    #[test]
    fn closing_last_tab_of_one_group_does_not_select_or_reap_the_other() {
        let mut tabs = Sessions::default();
        let shell = tabs.open(Shell, || 10).unwrap();
        let server = tabs.open(Server, || 20).unwrap();
        assert!(tabs.retire(shell));
        assert_eq!(tabs.active_id(Shell), None);
        assert_eq!(tabs.active_id(Server), Some(server));
        assert!(!tabs.is_empty_group(Shell));
        assert!(tabs.retiring_group(Shell));
        assert!(!tabs.retiring_group(Server));
        assert!(tabs.poll(|value| *value == 10));
        assert!(tabs.is_empty_group(Shell));
        assert!(!tabs.is_empty_group(Server));
        assert_eq!(
            tabs.tabs_in(Server).map(|tab| tab.id).collect::<Vec<_>>(),
            vec![server]
        );
        assert_eq!(tabs.active_id(Server), Some(server));
        let new_shell = tabs.open(Shell, || 30).unwrap();
        assert_ne!(new_shell, shell);
        assert_ne!(new_shell, server);
        assert_eq!(tabs.active_id(Shell), Some(new_shell));
        assert_eq!(tabs.active_id(Server), Some(server));
    }
}
