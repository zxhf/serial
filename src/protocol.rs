use encoding_rs::GBK;

/// Parse common HEX input formats such as `AA 55 01`, `AA,55`, `0xAA 0x55`.
pub fn parse_hex(input: &str) -> Result<Vec<u8>, String> {
    let mut compact = String::with_capacity(input.len());

    for token in input.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        let token = token
            .strip_prefix("0x")
            .or_else(|| token.strip_prefix("0X"))
            .unwrap_or(token);
        if token.is_empty() {
            return Err("HEX 数据中存在空的 0x 前缀".to_owned());
        }
        if !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("HEX 数据包含非法字符：{token}"));
        }
        compact.push_str(token);
    }

    if !compact.len().is_multiple_of(2) {
        return Err("HEX 位数必须为偶数，例如 AA 55 01".to_owned());
    }

    (0..compact.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&compact[i..i + 2], 16).map_err(|_| "HEX 数据转换失败".to_owned())
        })
        .collect()
}

pub fn format_hex(bytes: &[u8]) -> String {
    let mut result = String::with_capacity(bytes.len().saturating_mul(3));
    for (index, byte) in bytes.iter().enumerate() {
        if index > 0 {
            result.push(' ');
        }
        use std::fmt::Write;
        let _ = write!(result, "{byte:02X}");
    }
    result
}

pub fn encode_text(text: &str, encoding: TextEncoding) -> Vec<u8> {
    match encoding {
        TextEncoding::Utf8 => text.as_bytes().to_vec(),
        TextEncoding::Gbk => {
            let (bytes, _, _) = GBK.encode(text);
            bytes.into_owned()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum TextEncoding {
    #[default]
    Utf8,
    Gbk,
}

impl TextEncoding {
    pub fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Gbk => "GBK",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum LineEnding {
    #[default]
    None,
    Lf,
    Cr,
    CrLf,
}

impl LineEnding {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "不发送",
            Self::Lf => "LF (\\n)",
            Self::Cr => "CR (\\r)",
            Self::CrLf => "CRLF (\\r\\n)",
        }
    }

    pub fn bytes(self) -> &'static [u8] {
        match self {
            Self::None => b"",
            Self::Lf => b"\n",
            Self::Cr => b"\r",
            Self::CrLf => b"\r\n",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_variants() {
        assert_eq!(parse_hex("AA 55 01").unwrap(), vec![0xAA, 0x55, 0x01]);
        assert_eq!(
            parse_hex("aa,55;0x01 0X02").unwrap(),
            vec![0xAA, 0x55, 1, 2]
        );
        assert_eq!(parse_hex("AABB").unwrap(), vec![0xAA, 0xBB]);
        assert!(parse_hex("A").is_err());
        assert!(parse_hex("GG 01").is_err());
    }

    #[test]
    fn encodes_gbk_chinese() {
        assert_eq!(
            encode_text("中文", TextEncoding::Gbk),
            vec![0xD6, 0xD0, 0xCE, 0xC4]
        );
    }

    #[test]
    fn formats_hex() {
        assert_eq!(format_hex(&[0x00, 0xAB, 0xFF]), "00 AB FF");
    }
}
