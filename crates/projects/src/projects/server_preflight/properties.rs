//! Подмножество результата Java Properties.load: только параметры запуска.

#[derive(Default)]
pub(super) struct Properties {
    pub(super) server_ip: Option<String>,
    pub(super) server_port: Option<String>,
    pub(super) level_name: Option<String>,
}

impl Properties {
    pub(super) fn parse(bytes: &[u8]) -> Option<Self> {
        // Paper сначала использует строгий UTF-8, затем ISO-8859-1.
        std::str::from_utf8(bytes).map_or_else(|_| Self::parse_latin1(bytes), Self::parse_text)
    }

    pub(super) fn parse_latin1(bytes: &[u8]) -> Option<Self> {
        let latin = bytes.iter().copied().map(char::from).collect::<String>();
        Self::parse_text(&latin)
    }

    fn parse_text(text: &str) -> Option<Self> {
        let mut properties = Self::default();
        let mut logical = String::new();
        let mut continued = false;
        let mut after_cr = false;
        for physical in text.split_inclusive(['\n', '\r']) {
            if after_cr && physical == "\n" {
                after_cr = false;
                continue;
            }
            after_cr = physical.ends_with('\r');
            let line = physical
                .trim_end_matches(['\r', '\n'])
                .trim_start_matches(space);
            if !continued && (line.is_empty() || line.starts_with(['#', '!'])) {
                continue;
            }
            logical.push_str(line);
            continued = logical
                .bytes()
                .rev()
                .take_while(|byte| *byte == b'\\')
                .count()
                % 2
                == 1;
            if continued {
                logical.pop();
            } else {
                properties.add(&logical)?;
                logical.clear();
            }
        }
        if !logical.is_empty() {
            properties.add(&logical)?;
        }
        Some(properties)
    }

    fn add(&mut self, line: &str) -> Option<()> {
        let mut escaped = false;
        let delimiter = line
            .char_indices()
            .find_map(|(i, ch)| {
                let separator = !escaped && (ch == '=' || ch == ':' || space(ch));
                escaped = ch == '\\' && !escaped;
                separator.then_some(i)
            })
            .unwrap_or(line.len());
        let key = decode(&line[..delimiter])?;
        let value = line[delimiter..].trim_start_matches(space);
        let value = value
            .strip_prefix(['=', ':'])
            .unwrap_or(value)
            .trim_start_matches(space);
        let decoded = decode(value)?;
        // В Java последнее определение одного ключа выигрывает.
        match key.as_str() {
            "server-ip" => self.server_ip = Some(decoded),
            "server-port" => self.server_port = Some(decoded),
            "level-name" => self.level_name = Some(decoded),
            _ => {}
        }
        Some(())
    }
}

fn space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\u{000c}')
}

fn decode(text: &str) -> Option<String> {
    if !text.contains('\\') {
        return Some(text.to_owned());
    }
    let mut chars = text.chars();
    let mut decoded = Vec::with_capacity(text.len());
    while let Some(ch) = chars.next() {
        let literal = if ch == '\\' {
            match chars.next()? {
                'u' => {
                    let mut code = 0;
                    for _ in 0..4 {
                        code = code * 16 + chars.next()?.to_digit(16)? as u16;
                    }
                    decoded.push(code);
                    continue;
                }
                't' => '\t',
                'n' => '\n',
                'r' => '\r',
                'f' => '\u{000c}',
                other => other,
            }
        } else {
            ch
        };
        decoded.extend_from_slice(literal.encode_utf16(&mut [0; 2]));
    }
    // Невалидная UTF-16 не должна превратиться в неверный путь или адрес.
    String::from_utf16(&decoded).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_escapes_continuation_comments_and_last_definition() {
        let input = b" !ignored=\\zz\r\nserver\\-port : 22222\rserver-ip = 127.0.0.\\\r\n 1\nserver\\u002dport\t+24444\nlevel-name=Spawn\\: \\uD83C\\uDF0D";
        let p = Properties::parse(input).unwrap();
        assert_eq!(p.server_port.as_deref(), Some("+24444"));
        assert_eq!(p.server_ip.as_deref(), Some("127.0.0.1"));
        assert_eq!(p.level_name.as_deref(), Some("Spawn: 🌍"));
    }

    #[test]
    fn latin1_fallback_and_malformed_unicode_are_not_guesses() {
        let input = b"level-name=caf\xe9\nserver-port=25565";
        assert_eq!(
            Properties::parse(input).unwrap().level_name.as_deref(),
            Some("café")
        );
        assert!(Properties::parse(b"level-name=\\uNOPE").is_none());
    }
}
