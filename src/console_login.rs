use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    WaitLogin,
    WaitPassword,
    Done,
}

#[derive(Debug)]
pub struct ConsoleLogin {
    username: String,
    password: String,
    stage: Stage,
    buffer: Vec<u8>,
    started: Instant,
    timeout: Duration,
}

#[derive(Debug, PartialEq, Eq)]
pub enum LoginAction {
    None,
    Write(Vec<u8>),
    WriteSecret(Vec<u8>),
    Finished,
}

impl ConsoleLogin {
    pub fn new(u: impl Into<String>, p: impl Into<String>) -> Self {
        Self::with_timeout(u, p, Duration::from_secs(20))
    }
    pub fn with_timeout(u: impl Into<String>, p: impl Into<String>, timeout: Duration) -> Self {
        Self {
            username: u.into(),
            password: p.into(),
            stage: Stage::WaitLogin,
            buffer: Vec::new(),
            started: Instant::now(),
            timeout,
        }
    }
    pub fn observe(&mut self, bytes: &[u8]) -> LoginAction {
        if self.stage == Stage::Done {
            return LoginAction::None;
        }
        if self.started.elapsed() > self.timeout {
            self.stage = Stage::Done;
            return LoginAction::Finished;
        }
        self.buffer.extend_from_slice(bytes);
        if self.buffer.len() > 4096 {
            let n = self.buffer.len() - 4096;
            self.buffer.drain(..n);
        }
        let text = String::from_utf8_lossy(&self.buffer).to_ascii_lowercase();
        match self.stage {
            Stage::WaitLogin if has(&text, &["login:", "username:", "登录:"]) => {
                self.stage = Stage::WaitPassword;
                self.buffer.clear();
                LoginAction::Write(format!("{}\n", self.username).into_bytes())
            }
            Stage::WaitPassword if has(&text, &["password:", "passwd:", "密码:", "口令:"]) => {
                self.stage = Stage::Done;
                self.buffer.clear();
                LoginAction::WriteSecret(format!("{}\n", self.password).into_bytes())
            }
            Stage::WaitPassword if has(&text, &["login incorrect", "login failed"]) => {
                self.stage = Stage::Done;
                LoginAction::Finished
            }
            _ => LoginAction::None,
        }
    }
}
fn has(text: &str, keys: &[&str]) -> bool {
    keys.iter().any(|k| text.contains(k))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_prompts() {
        let mut l = ConsoleLogin::new("root", "secret");
        assert_eq!(l.observe(b"host "), LoginAction::None);
        assert_eq!(
            l.observe(b"login: "),
            LoginAction::Write(b"root\n".to_vec())
        );
        assert_eq!(l.observe(b"Pass"), LoginAction::None);
        assert_eq!(
            l.observe(b"word: "),
            LoginAction::WriteSecret(b"secret\n".to_vec())
        );
    }
    #[test]
    fn ignore_shell() {
        assert_eq!(
            ConsoleLogin::new("r", "p").observe(b"r@h:~# "),
            LoginAction::None
        );
    }
}
