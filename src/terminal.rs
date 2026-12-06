/// Small streaming ANSI escape filter for a plain-text terminal view.
/// It intentionally does not emulate cursor movement or full-screen programs.
#[derive(Debug, Default)]
pub struct AnsiFilter {
    state: State,
    skip_lf_after_cr: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum State {
    #[default]
    Text,
    Escape,
    Csi,
    Osc,
    OscEscape,
    Charset,
}

impl AnsiFilter {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut output = Vec::with_capacity(bytes.len());
        for &byte in bytes {
            match self.state {
                State::Text => match byte {
                    0x1b => self.state = State::Escape,
                    b'\n' if self.skip_lf_after_cr => {
                        self.skip_lf_after_cr = false;
                    }
                    b'\r' => {
                        output.push(b'\n');
                        self.skip_lf_after_cr = true;
                    }
                    0x00..=0x08 | 0x0b | 0x0c | 0x0e..=0x1a | 0x1c..=0x1f => {}
                    _ => {
                        self.skip_lf_after_cr = false;
                        output.push(byte);
                    }
                },
                State::Escape => match byte {
                    b'[' => self.state = State::Csi,
                    b']' => self.state = State::Osc,
                    b'(' | b')' | b'*' | b'+' => self.state = State::Charset,
                    b'\r' => output.push(b'\n'),
                    _ => self.state = State::Text,
                },
                State::Csi => {
                    if (0x40..=0x7e).contains(&byte) {
                        self.state = State::Text;
                    }
                }
                State::Osc => {
                    if byte == 0x07 {
                        self.state = State::Text;
                    } else if byte == 0x1b {
                        self.state = State::OscEscape;
                    }
                }
                State::OscEscape => {
                    self.state = if byte == b'\\' {
                        State::Text
                    } else {
                        State::Osc
                    };
                }
                State::Charset => self.state = State::Text,
            }
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_color_and_title_sequences_across_packets() {
        let mut filter = AnsiFilter::default();
        assert_eq!(filter.feed(b"root@host:~# \x1b["), b"root@host:~# ");
        assert_eq!(filter.feed(b"01;32mok\x1b[0m\r\n"), b"ok\n");
        assert_eq!(filter.feed(b"\x1b]0;title\x07next"), b"next");
    }
}
