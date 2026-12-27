//! Версионированное содержимое пресетов проверяет цветовая панель;
//! хранилище сессии проверяет имена и общий бюджет локальных данных.

use serde::{Deserialize, Serialize};

const MAX_COUNT: usize = 16;
const MAX_PAYLOAD_BYTES: usize = 48 * 1024;
const MAX_TOTAL_BYTES: usize = 128 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ColorPresets(Vec<ColorPreset>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColorPreset {
    pub name: String,
    pub payload: String,
}

impl ColorPresets {
    pub fn entries(&self) -> &[ColorPreset] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn insert(&mut self, entry: ColorPreset) -> bool {
        if self.0.len() == MAX_COUNT
            || !valid_entry(&entry)
            || self.0.iter().any(|e| e.name == entry.name)
            || self.stored_cost() + cost(&entry) > MAX_TOTAL_BYTES
        {
            return false;
        }
        self.0.push(entry);
        true
    }

    pub fn rename(&mut self, index: usize, name: String) -> bool {
        if !valid_name(&name)
            || self
                .0
                .iter()
                .enumerate()
                .any(|(i, e)| i != index && e.name == name)
        {
            return false;
        }
        let Some(entry) = self.0.get(index) else {
            return false;
        };
        if self.stored_cost() + name.len().saturating_sub(entry.name.len()) * 2 > MAX_TOTAL_BYTES {
            return false;
        }
        self.0[index].name = name;
        true
    }

    pub fn remove(&mut self, index: usize) -> bool {
        if index >= self.0.len() {
            return false;
        }
        self.0.remove(index);
        true
    }

    pub fn stored_cost(&self) -> usize {
        self.0.iter().map(cost).sum()
    }

    pub(super) fn valid(&self) -> bool {
        self.0.len() <= MAX_COUNT
            && self.stored_cost() <= MAX_TOTAL_BYTES
            && self.0.iter().enumerate().all(|(index, entry)| {
                valid_entry(entry)
                    && self.0[..index]
                        .iter()
                        .all(|previous| previous.name != entry.name)
            })
    }
}

fn cost(entry: &ColorPreset) -> usize {
    64 + 2 * (entry.payload.len() + entry.name.len())
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && name.len() <= 96
        && !name.chars().any(char::is_control)
}

fn valid_entry(entry: &ColorPreset) -> bool {
    valid_name(&entry.name) && !entry.payload.is_empty() && entry.payload.len() <= MAX_PAYLOAD_BYTES
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_duplicates_and_budget_overflows_without_dropping_saved_entries() {
        let mut presets = ColorPresets::default();
        for name in ["один", "два", "три"] {
            let yes = presets.insert(ColorPreset {
                name: name.into(),
                payload: "x".repeat(22_000),
            });
            assert_eq!(yes, name != "три");
        }
        assert!(!presets.rename(1, "один".into()));
        assert!(presets.rename(1, "другой".into()));
        assert!(presets.valid());
        assert_eq!(presets.entries()[0].name, "один");
        assert_eq!(presets.entries()[1].name, "другой");
    }
}
