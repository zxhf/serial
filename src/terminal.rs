#[derive(Debug, Default)]
pub struct AnsiFilter {
    state: State,
    skip_lf: bool,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum State {
    #[default]
    Text,
    Escape,
    Csi,
    Osc,
    OscEsc,
    Charset,
}

impl AnsiFilter {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len());
        for &b in bytes {
            match self.state {
                State::Text => match b {
                    0x1b => self.state = State::Escape,
                    b'\n' if self.skip_lf => self.skip_lf = false,
                    b'\r' => {
                        out.push(b'\n');
                        self.skip_lf = true;
                    }
                    0x00..=0x08 | 0x0b | 0x0c | 0x0e..=0x1a | 0x1c..=0x1f => {}
                    _ => {
                        self.skip_lf = false;
                        out.push(b);
                    }
                },
                State::Escape => match b {
                    b'[' => self.state = State::Csi,
                    b']' => self.state = State::Osc,
                    b'(' | b')' | b'*' | b'+' => self.state = State::Charset,
                    _ => self.state = State::Text,
                },
                State::Csi => {
                    if (0x40..=0x7e).contains(&b) {
                        self.state = State::Text;
                    }
                }
                State::Osc => {
                    if b == 7 {
                        self.state = State::Text;
                    } else if b == 0x1b {
                        self.state = State::OscEsc;
                    }
                }
                State::OscEsc => self.state = if b == b'\\' { State::Text } else { State::Osc },
                State::Charset => self.state = State::Text,
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filters() {
        let mut f = AnsiFilter::default();
        assert_eq!(f.feed(b"# \x1b["), b"# ");
        assert_eq!(f.feed(b"32mok\x1b[0m\r\n"), b"ok\n");
        assert_eq!(f.feed(b"\x1b]0;t\x07next"), b"next");
    }
}
