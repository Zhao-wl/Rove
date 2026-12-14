//! 字符级阅读提示，不参与分词，不改写源文本。
//! 易混淆字符仅覆盖常见的希腊/西里尔与 ASCII 字母形似子集。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Invisible,
    Bidi,
    Ambiguous,
    Terminator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    pub invisible: bool,
    pub ambiguous: bool,
    pub terminators: bool,
}

impl Options {
    pub fn enabled(self) -> bool {
        self.invisible || self.ambiguous || self.terminators
    }

    /// 输入为完整字素簇。普通组合重音、变体选择符和 emoji 内部的 ZWJ 不单独报警。
    pub fn first(self, cluster: &str) -> Option<(char, Kind)> {
        if !self.enabled()
            || cluster.is_empty()
            || (cluster.len() == 1
                && matches!(cluster.as_bytes()[0], b'\t' | b'\n' | b'\r' | b' '..=b'~'))
        {
            return None;
        }
        cluster.chars().find_map(|c| {
            let kind = match c {
                '\u{85}' | '\u{2028}' | '\u{2029}' if self.terminators => Kind::Terminator,
                '\u{61c}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
                    if self.invisible =>
                {
                    Kind::Bidi
                }
                '\u{0}'..='\u{8}'
                | '\u{b}'
                | '\u{c}'
                | '\u{e}'..='\u{1f}'
                | '\u{7f}'..='\u{84}'
                | '\u{86}'..='\u{a0}'
                | '\u{ad}'
                | '\u{34f}'
                | '\u{180e}'
                | '\u{2000}'..='\u{200c}'
                | '\u{202f}'
                | '\u{205f}'..='\u{2064}'
                | '\u{feff}'
                    if self.invisible =>
                {
                    Kind::Invisible
                }
                '\u{200d}'
                    if self.invisible
                        && !cluster.chars().any(
                            |ch| matches!(ch,'\u{2600}'..='\u{27bf}'|'\u{1f000}'..='\u{1faff}'),
                        ) =>
                {
                    Kind::Invisible
                }
                _ if self.ambiguous && "ΑΒΕΖΗΙΚΜΝΟΡΤΥΧιορАВЕКМНОРСТХаеорсухіјѕ".contains(c) => {
                    Kind::Ambiguous
                }
                _ => return None,
            };
            Some((c, kind))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_text_and_options() {
        let all = Options {
            invisible: true,
            ambiguous: true,
            terminators: true,
        };
        for s in ["中", "E", "\t", "\r", "\n", "e\u{301}", "👩‍💻", "。"] {
            assert_eq!(all.first(s), None);
        }
        for (s, k) in [
            ("\u{200b}", Kind::Invisible),
            ("a\u{200d}", Kind::Invisible),
            ("\u{202e}", Kind::Bidi),
            ("\u{2067}", Kind::Bidi),
            ("а", Kind::Ambiguous),
            ("Ο", Kind::Ambiguous),
            ("\u{85}", Kind::Terminator),
            ("\u{2028}", Kind::Terminator),
            ("\u{2029}", Kind::Terminator),
        ] {
            assert_eq!(all.first(s).unwrap().1, k);
            let one_off = match k {
                Kind::Terminator => Options {
                    terminators: false,
                    ..all
                },
                Kind::Ambiguous => Options {
                    ambiguous: false,
                    ..all
                },
                _ => Options {
                    invisible: false,
                    ..all
                },
            };
            assert_eq!(one_off.first(s), None);
        }
    }
}
