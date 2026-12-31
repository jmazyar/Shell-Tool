//! How the letters of a text file are written.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encoding {
    #[default]
    Utf8,
    /// With a mark at the start, as some programs on Windows write it.
    Utf8Mark,
    Utf16Le,
    Utf16Be,
    /// Older files of Western Europe. Much of it is the same as ISO 8859-1.
    Windows1252,
}

/// The letters from 0x80 to 0x9f. Those without a meaning stand for
/// themselves, so that every file can be written again as it was.
const SPECIAL: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}',
    '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
];

impl Encoding {
    pub fn title(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Mark => "UTF-8 with a mark",
            Self::Utf16Le | Self::Utf16Be => "UTF-16",
            Self::Windows1252 => "Windows-1252",
        }
    }

    /// The text of a file. None if it is not a text.
    pub fn read(bytes: &[u8]) -> Option<(String, Self)> {
        let wide = |bytes: &[u8], number: fn([u8; 2]) -> u16| {
            let (pairs, rest) = bytes.as_chunks::<2>();
            let numbers: Vec<u16> = pairs.iter().map(|pair| number(*pair)).collect();
            let text = String::from_utf16(&numbers).ok();
            text.filter(|_| rest.is_empty())
        };
        let (text, encoding) = match bytes {
            [0xef, 0xbb, 0xbf, rest @ ..] => {
                (String::from_utf8(rest.to_vec()).ok()?, Self::Utf8Mark)
            }
            [0xff, 0xfe, rest @ ..] => (wide(rest, u16::from_le_bytes)?, Self::Utf16Le),
            [0xfe, 0xff, rest @ ..] => (wide(rest, u16::from_be_bytes)?, Self::Utf16Be),
            _ => match std::str::from_utf8(bytes) {
                Ok(text) => (text.to_owned(), Self::Utf8),
                Err(_) if is_old_text(bytes) => {
                    let letters = bytes.iter().map(|byte| match byte {
                        0x80..=0x9f => SPECIAL[usize::from(byte - 0x80)],
                        _ => char::from(*byte),
                    });
                    (letters.collect(), Self::Windows1252)
                }
                Err(_) => return None,
            },
        };
        (!text.contains('\0')).then_some((text, encoding))
    }

    /// The file for a text. Fails with the first letter that it can't have.
    pub fn write(self, text: &str) -> Result<Vec<u8>, char> {
        let wide = |mark: u16, bytes: fn(u16) -> [u8; 2]| -> Vec<u8> {
            let numbers = std::iter::once(mark).chain(text.encode_utf16());
            numbers.flat_map(bytes).collect()
        };
        Ok(match self {
            Self::Utf8 => text.as_bytes().to_vec(),
            Self::Utf8Mark => [&b"\xef\xbb\xbf"[..], text.as_bytes()].concat(),
            Self::Utf16Le => wide(0xfeff, u16::to_le_bytes),
            Self::Utf16Be => wide(0xfeff, u16::to_be_bytes),
            Self::Windows1252 => {
                let byte = |letter: char| match u32::from(letter) {
                    number @ (0..=0x7f | 0xa0..=0xff) => Ok(number as u8),
                    _ => SPECIAL
                        .iter()
                        .position(|special| *special == letter)
                        .map(|at| at as u8 + 0x80)
                        .ok_or(letter),
                };
                text.chars().map(byte).collect::<Result<_, _>>()?
            }
        })
    }
}

/// Programs, pictures, and archives have bytes that no text has.
fn is_old_text(bytes: &[u8]) -> bool {
    !bytes
        .iter()
        .any(|byte| matches!(byte, 0..=0x08 | 0x0e..=0x1a | 0x1c..=0x1f | 0x7f))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_what_it_reads() {
        let files: [(&[u8], &str, Encoding); 6] = [
            ("grün €".as_bytes(), "grün €", Encoding::Utf8),
            (b"\xef\xbb\xbfa", "a", Encoding::Utf8Mark),
            (b"\xff\xfea\0\xfc\0", "aü", Encoding::Utf16Le),
            (b"\xfe\xff\0a\0\xfc", "aü", Encoding::Utf16Be),
            (b"gr\xfcn \x80\x81", "grün €\u{81}", Encoding::Windows1252),
            (b"", "", Encoding::Utf8),
        ];
        for (bytes, text, encoding) in files {
            assert_eq!(Encoding::read(bytes), Some((text.to_owned(), encoding)));
            assert_eq!(encoding.write(text).as_deref(), Ok(bytes));
        }
        let all: Vec<u8> = (0x20..=0xff).filter(|byte| *byte != 0x7f).collect();
        let (text, encoding) = Encoding::read(&all).unwrap();
        assert_eq!(encoding.write(&text), Ok(all));
    }

    #[test]
    fn refuses_what_is_no_text() {
        assert_eq!(Encoding::read(b"\x7fELF\x02\x01\x01\0"), None);
        assert_eq!(Encoding::read(b"\x89PNG\r\n\x1a\n\xff"), None);
        assert_eq!(Encoding::read(b"\xff\xfea"), None);
        assert_eq!(Encoding::Windows1252.write("a→b"), Err('→'));
    }
}
