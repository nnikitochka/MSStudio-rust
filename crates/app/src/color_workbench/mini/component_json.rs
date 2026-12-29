//! Ограниченный экспорт разбора MiniMessage в JSON-компоненты Minecraft.
use super::{Analysis, JsonTarget, MAX_OUTPUT_BYTES};
use crate::color_workbench::export::hex_color;
use msstudio_editor::text_colors::Color;
use serde_json::{Value, json};
use std::sync::Arc;

impl Analysis {
    pub fn json(&self, target: JsonTarget) -> Option<String> {
        if !self.issues.is_empty() {
            return None;
        }
        if self.runs.is_empty() {
            return self.text.is_empty().then(|| r#"{"text":""}"#.to_owned());
        }
        let mut output = BoundedJson {
            bytes: br#"{"text":"","extra":["#.to_vec(),
        };
        let mut first = true;
        let mut previous_dynamic: Option<&Arc<Value>> = None;
        for run in &self.runs {
            let mut element = if let Some(dynamic) = &run.component {
                if previous_dynamic.is_some_and(|p| Arc::ptr_eq(p, dynamic)) {
                    continue;
                }
                previous_dynamic = Some(dynamic);
                dynamic.as_ref().clone()
            } else {
                previous_dynamic = None;
                json!({"text": &self.text[run.range.clone()]})
            };
            let style = run.style;
            if let Some(Color::Rgb(rgb)) = style.foreground {
                element["color"] = Value::String(hex_color(rgb, true));
            }
            for (name, enabled) in [
                ("bold", style.bold),
                ("italic", style.italic),
                ("underlined", style.underline),
                ("strikethrough", style.strikethrough),
                ("obfuscated", style.obfuscated),
            ] {
                if enabled {
                    element[name] = Value::Bool(true);
                }
            }
            if let Some(click) = &run.events.click {
                let mut event = json!({"action": click.action});
                let value = if click.action == "change_page" && target == JsonTarget::Current {
                    click
                        .value
                        .parse::<u32>()
                        .ok()
                        .map_or_else(|| Value::String(click.value.clone()), |page| json!(page))
                } else {
                    Value::String(click.value.clone())
                };
                if target == JsonTarget::Current {
                    event[click.key] = value;
                    element["click_event"] = event;
                } else {
                    event["value"] = value;
                    element["clickEvent"] = event;
                }
            }
            if let Some(hover) = &run.events.hover {
                if target == JsonTarget::Current {
                    let mut event = json!({"action": hover.action});
                    if hover.action == "show_text" {
                        event["value"] = hover.payload.clone();
                    } else if let Value::Object(payload) = &hover.payload {
                        for (key, value) in payload {
                            event[key] = value.clone();
                        }
                    }
                    element["hover_event"] = event;
                } else {
                    element["hoverEvent"] =
                        json!({"action": hover.action, "contents": hover.payload});
                }
            }
            if let Some(value) = &run.events.insertion {
                element["insertion"] = Value::String(value.to_string());
            }
            if !first {
                std::io::Write::write_all(&mut output, b",").ok()?;
            }
            first = false;
            serde_json::to_writer(&mut output, &element).ok()?;
        }
        std::io::Write::write_all(&mut output, b"]}").ok()?;
        String::from_utf8(output.bytes).ok()
    }
}

struct BoundedJson {
    bytes: Vec<u8>,
}

impl std::io::Write for BoundedJson {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if data.len() > MAX_OUTPUT_BYTES.saturating_sub(self.bytes.len()) {
            return Err(std::io::Error::other("предел JSON-компонента"));
        }
        self.bytes.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
