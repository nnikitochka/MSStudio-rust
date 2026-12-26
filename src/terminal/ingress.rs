//! Общий ограниченный вход ANSI/VT для нативных PTY.
use super::*;
use alacritty_terminal::vte::ansi::Processor;

const OSC_LIMIT: usize = 16 * 1024;
#[derive(Default)]
pub(super) struct OscGuard {
    escape: bool,
    osc: Option<usize>,
}
impl OscGuard {
    pub(super) fn check(&mut self, bytes: &[u8]) -> Result<(), Failure> {
        for &byte in bytes {
            if let Some(n) = &mut self.osc {
                if matches!(byte, 0x07 | 0x18 | 0x1a | 0x1b) {
                    self.osc = None;
                    self.escape = byte == 0x1b;
                } else {
                    *n += 1;
                    if *n > OSC_LIMIT {
                        return Err(Failure::OutputLimit);
                    }
                }
            } else if self.escape && byte == b']' {
                self.osc = Some(0);
                self.escape = false;
            } else if self.escape && matches!(byte,0x00..=0x17|0x19|0x1c..=0x1f|0x7f..=0xff) {
                // VTE remains in Escape across ignored/executed control bytes.
            } else {
                self.escape = byte == 0x1b;
            }
        }
        Ok(())
    }
}
pub(super) fn parse(
    shared: &Shared,
    parser: &mut Processor,
    guard: &mut OscGuard,
    reserve: &mut HistoryReserve,
    bytes: &[u8],
) -> Result<(), Failure> {
    guard.check(bytes)?;
    let mut term = shared.term.lock().unwrap();
    parser.advance(&mut *term, bytes);
    reserve.trim_full(&mut term);
    // Cheap guard for pathological repeated combining marks at the active cell;
    // upstream per-cell storage otherwise grows without a bound. Not a complete
    // byte bound against arbitrary distributed escape sequences/combining data.
    let mut point = term.grid().cursor.point;
    if !term.grid().cursor.input_needs_wrap {
        point.column.0 = point.column.0.saturating_sub(1);
    }
    if term.grid()[point].flags.contains(Flags::WIDE_CHAR_SPACER) {
        point.column.0 = point.column.0.saturating_sub(1);
    }
    if term.grid()[point]
        .zerowidth()
        .is_some_and(|z| z.len() > 128)
    {
        return Err(Failure::OutputLimit);
    }
    let mut requests = shared.mail.colors.lock().unwrap();
    for (index, format) in requests.drain(..) {
        shared.mail.reply(format(screen::indexed(
            &shared.mail.palette,
            term.colors(),
            index,
        )));
    }
    drop(requests);
    drop(term);
    shared.mail.changed();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn osc_guard_counts_split_sequences_and_refuses_large_payload() {
        let mut g = OscGuard::default();
        g.check(b"\x1b").unwrap();
        g.check(b"]8;;").unwrap();
        assert_eq!(g.check(&vec![b'a'; OSC_LIMIT]), Err(Failure::OutputLimit));
        let mut g = OscGuard::default();
        g.check(b"\x1b\x00").unwrap();
        g.check(b"]8;;").unwrap();
        assert_eq!(g.check(&vec![b'a'; OSC_LIMIT]), Err(Failure::OutputLimit));
        let mut g = OscGuard::default();
        g.check(b"\x1b]0;test\x07hello\x1b]0;again\x1b\\").unwrap();
        assert!(g.osc.is_none());
    }
}
