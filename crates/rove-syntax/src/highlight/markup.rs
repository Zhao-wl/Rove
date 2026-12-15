//! 只补解析器缺失的标记范围。源字节坐标不变，未识别的区域沿用外层样式。
use fancy_regex::Regex;
use std::{
    ops::Range,
    sync::{Arc, LazyLock},
};

type Scopes = Arc<[Arc<str>]>;
fn scope(name: &str) -> Scopes {
    Arc::from([Arc::from(name)])
}
static ATTR: LazyLock<Scopes> = LazyLock::new(|| scope("entity.other.attribute-name.xml"));
static DOUBLE: LazyLock<Scopes> = LazyLock::new(|| scope("string.quoted.double.xml"));
static SINGLE: LazyLock<Scopes> = LazyLock::new(|| scope("string.quoted.single.xml"));
static TAG: LazyLock<Scopes> = LazyLock::new(|| scope("entity.name.tag.html"));
static OPEN: LazyLock<Scopes> = LazyLock::new(|| scope("punctuation.definition.tag.begin.html"));
static CLOSE: LazyLock<Scopes> = LazyLock::new(|| scope("punctuation.definition.tag.end.html"));
static XML: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^\s*([\p{L}_:][\p{L}\p{M}\p{N}_.:-]*)\s*=\s*("[^"<]*"|'[^'<]*')\s*$"#).unwrap()
});
static HTML: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?s)<!--.*?-->|(</?)([A-Za-z][A-Za-z0-9:-]*)(?:\s(?:[^<>"']|"[^"]*"|'[^']*')*?)?(/?>)"#,
    )
    .unwrap()
});

pub(super) fn recover(name: &str, text: &str, mut emit: impl FnMut(Range<usize>, &'static Scopes)) {
    if name == "_xml_attribute" {
        if let Ok(Some(c)) = XML.captures(text) {
            let key = c.get(1).unwrap();
            if !key.as_str().is_ascii() {
                let value = c.get(2).unwrap();
                emit(key.range(), &ATTR);
                emit(
                    value.range(),
                    if value.as_str().starts_with('"') {
                        &DOUBLE
                    } else {
                        &SINGLE
                    },
                );
            }
        }
        return;
    }
    for result in HTML.captures_iter(text) {
        let Ok(c) = result else {
            break;
        };
        let Some(tag) = c.get(2) else {
            continue;
        };
        emit(c.get(1).unwrap().range(), &OPEN);
        emit(tag.range(), &TAG);
        emit(c.get(3).unwrap().range(), &CLOSE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn complete_attributes_and_tags_only() {
        fn parts<'a>(name: &str, s: &'a str) -> Vec<&'a str> {
            let mut found = Vec::new();
            recover(name, s, |r, _| found.push(&s[r]));
            found
        }
        assert_eq!(parts("_xml_attribute", "属性 = '文本'"), ["属性", "'文本'"]);
        assert!(parts("_xml_attribute", "属性 = '未结束").is_empty());
        assert_eq!(
            parts("_html_tags", r#"<!-- <bad> --><pre title=">">x</pre>"#),
            ["<", "pre", ">", "</", "pre", ">"]
        );
    }
}
