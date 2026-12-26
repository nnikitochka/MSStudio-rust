use serde::{Deserialize, Serialize};
pub const MANIFEST: &str = include_str!("../../../../tools/ui-lab/cases.json");
#[derive(Deserialize)]
struct Entry {
    id: String,
    variants: Vec<String>,
    #[allow(dead_code)]
    description: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CaseRun {
    pub case: String,
    pub variant: String,
    pub dpi: u16,
    pub viewport: String,
    #[serde(default)]
    pub size_override: Option<[u32; 2]>,
}
impl CaseRun {
    pub fn validate(&self) -> bool {
        self.size_override.is_none_or(|[w, h]| {
            (280..=2560).contains(&w) && (240..=1800).contains(&h) && w * h <= 4_000_000
        }) && matches!(self.dpi, 90 | 100 | 110 | 125 | 150)
            && matches!(self.viewport.as_str(), "normal" | "compact")
            && serde_json::from_str::<Vec<Entry>>(MANIFEST)
                .unwrap()
                .iter()
                .any(|e| e.id == self.case && e.variants.contains(&self.variant))
    }
    pub fn size(&self) -> [u32; 2] {
        if let Some(size) = self.size_override {
            return size;
        }
        if self.viewport == "compact" {
            [640, 420]
        } else {
            [896, 560]
        }
    }
    pub fn directory(&self) -> String {
        let base = format!(
            "{}-{}-{}-{}",
            self.case, self.variant, self.dpi, self.viewport
        );
        self.size_override
            .map_or(base.clone(), |[w, h]| format!("{base}-{w}x{h}"))
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub schema: u32,
    pub render: bool,
    #[serde(default)]
    pub against: Option<String>,
    #[serde(default)]
    pub element: Option<String>,
    #[serde(default)]
    pub region: Option<[f32; 4]>,
    pub cases: Vec<CaseRun>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manifest_and_request_boundaries() {
        assert!(
            CaseRun {
                case: "settings".into(),
                variant: "normal".into(),
                dpi: 110,
                viewport: "compact".into(),
                size_override: None,
            }
            .validate()
        );
        assert!(
            !CaseRun {
                case: "../unsafe".into(),
                variant: "normal".into(),
                dpi: 110,
                viewport: "compact".into(),
                size_override: None,
            }
            .validate()
        );
        let manifest: Vec<Entry> = serde_json::from_str(MANIFEST).unwrap();
        assert_eq!(manifest.len(), 17);
    }
}
