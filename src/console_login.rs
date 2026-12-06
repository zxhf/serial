/// One-shot state machine for the common getty/login/password exchange.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoginStage {
    WaitLogin,
    WaitPassword,
    Done,
}

#[derive(Debug)]
pub struct ConsoleLogin {
    username: String,
    password: String,
    stage: LoginStage,
    buffer: Vec<u8>,
    started: std::time::Instant,
    timeout: std::time::Duration,
}

#[derive(Debug, PartialEq, Eq)]
pub enum LoginAction {
    None,
    Write(Vec<u8>),
    WriteSecret(Vec<u8>),
    Finished,
}

impl ConsoleLogin {
    pub fn new(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self::with_timeout(username, password, std::time::Duration::from_secs(20))
    }

    pub fn with_timeout(
        username: impl Into<String>,
        password: impl Into<String>,
        timeout: std::time::Duration,
    ) -> Self {
        Self {
            username: username.into(),
            password: password.into(),
            stage: LoginStage::WaitLogin,
            buffer: Vec::with_capacity(512),
            started: std::time::Instant::now(),
            timeout,
        }
    }

    pub fn observe(&mut self, bytes: &[u8]) -> LoginAction {
        if self.stage == LoginStage::Done {
            return LoginAction::None;
        }
        if self.started.elapsed() > self.timeout {
            self.stage = LoginStage::Done;
            return LoginAction::Finished;
        }

        self.buffer.extend_from_slice(bytes);
        if self.buffer.len() > 4096 {
            let drain = self.buffer.len() - 4096;
            self.buffer.drain(..drain);
        }
        let text = String::from_utf8_lossy(&self.buffer).to_ascii_lowercase();

        match self.stage {
            LoginStage::WaitLogin if has_prompt(&text, &["login:", "username:", "登录:"]) => {
                self.stage = LoginStage::WaitPassword;
                self.buffer.clear();
                LoginAction::Write(format!("{}\n", self.username).into_bytes())
            }
            LoginStage::WaitPassword
                if has_prompt(&text, &["password:", "passwd:", "密码:", "口令:"]) =>
            {
                self.stage = LoginStage::Done;
                self.buffer.clear();
                LoginAction::WriteSecret(format!("{}\n", self.password).into_bytes())
            }
            LoginStage::WaitPassword if has_prompt(&text, &["login incorrect", "login failed"]) => {
                self.stage = LoginStage::Done;
                LoginAction::Finished
            }
            _ => LoginAction::None,
        }
    }

    pub fn finish(&mut self) {
        self.stage = LoginStage::Done;
    }
}

fn has_prompt(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| text.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_split_login_and_password_prompts() {
        let mut login = ConsoleLogin::new("root", "secret");
        assert_eq!(
            login.observe(b"Ubuntu 24.04\nlocalhost lo"),
            LoginAction::None
        );
        assert_eq!(
            login.observe(b"gin: "),
            LoginAction::Write(b"root\n".to_vec())
        );
        assert_eq!(login.observe(b"Pass"), LoginAction::None);
        assert_eq!(
            login.observe(b"word: "),
            LoginAction::WriteSecret(b"secret\n".to_vec())
        );
        assert_eq!(login.observe(b"root@host:~# "), LoginAction::None);
    }

    #[test]
    fn does_not_answer_regular_shell_prompt() {
        let mut login = ConsoleLogin::new("root", "secret");
        assert_eq!(login.observe(b"root@linux:~# "), LoginAction::None);
    }
}
