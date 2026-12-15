mod support;

use futures_lite::future::block_on;
use rove_base::{ByteOffset, Cancellation, Error, Line, Span, TextEdit, Version};
use rove_syntax::{
    highlight::{language_for_path, TreeSitterSyntax},
    SyntaxService, SyntaxSnapshot, SyntaxUpdate,
};
use std::{path::Path, sync::Arc, time::Duration};
use support::Text;

fn parse(service: &dyn SyntaxService, language: &str, input: &str, version: u64) -> SyntaxUpdate {
    block_on(service.analyze(
        Arc::new(Text::new(input, version)),
        language.into(),
        Cancellation::default(),
    ))
    .unwrap()
}

fn snapshot(value: &dyn SyntaxSnapshot, lines: u64) -> String {
    let mut output = String::new();
    for row in 0..lines {
        for token in value.tokens(Line(row)).unwrap().iter() {
            use std::fmt::Write;
            writeln!(
                output,
                "{row} {}..{} {}",
                token.range.start().0,
                token.range.end().0,
                token.scopes.join(" "),
            )
            .unwrap();
        }
    }
    output
}

#[test]
fn csharp_token_snapshot() {
    let result = parse(
        &TreeSitterSyntax::default(),
        "csharp",
        "public class Café {\r\n  int x = 42;\r\n}",
        1,
    );
    assert_eq!(
        snapshot(result.snapshot.as_ref(), 3),
        concat!(
            "0 0..6 storage.modifier.public.cs\n",
            "0 7..12 storage.type.class.cs\n",
            "0 13..18 entity.name.type.class.cs\n",
            "0 19..20 punctuation.curlybrace.open.cs\n",
            "1 24..27 keyword.type.int.cs\n",
            "1 28..29 entity.name.variable.field.cs\n",
            "1 30..31 keyword.operator.assignment.cs\n",
            "1 32..34 constant.numeric.decimal.cs\n",
            "1 34..35 punctuation.terminator.statement.cs\n",
            "2 37..38 punctuation.curlybrace.close.cs\n",
        )
    );
}

#[test]
fn json_token_snapshot() {
    let result = parse(&TreeSitterSyntax::default(), "json", "{\n\"é\": true\n}", 1);
    assert_eq!(snapshot(result.snapshot.as_ref(), 3), concat!(
        "0 0..1 punctuation.definition.dictionary.begin.json\n",
        "1 2..3 string.quoted.double.json string.json support.type.property-name.json punctuation.definition.string.begin.json punctuation.support.type.property-name.begin.json\n",
        "1 3..5 string.quoted.double.json string.json support.type.property-name.json\n",
        "1 5..6 string.quoted.double.json string.json support.type.property-name.json punctuation.definition.string.end.json punctuation.support.type.property-name.end.json\n",
        "1 6..7 punctuation.separator.dictionary.key-value.json\n",
        "1 8..12 constant.language.json\n",
        "2 13..14 punctuation.definition.dictionary.end.json\n",
    ));
}

#[test]
fn yaml_token_snapshot() {
    let result = parse(&TreeSitterSyntax::default(), "yaml", "é: true\n# note\n", 1);
    assert_eq!(snapshot(result.snapshot.as_ref(), 3), concat!(
        "0 0..2 string.unquoted.plain.out.yaml meta.map.key.yaml string.unquoted.plain.yaml entity.name.tag.yaml\n",
        "0 2..3 punctuation.separator.map.value.yaml\n",
        "0 4..8 constant.language.boolean.yaml\n",
        "1 9..15 comment.line.number-sign.yaml\n",
    ));
}

#[test]
fn xml_token_snapshot() {
    let result = parse(&TreeSitterSyntax::default(), "xml", "<a x='é'/>\n", 1);
    assert_eq!(snapshot(result.snapshot.as_ref(), 2), concat!(
        "0 0..1 meta.tag.no-content.xml punctuation.definition.tag.xml\n",
        "0 1..2 meta.tag.no-content.xml entity.name.tag.xml entity.name.tag.localname.xml\n",
        "0 2..3 meta.tag.no-content.xml\n",
        "0 3..4 meta.tag.no-content.xml entity.other.attribute-name.xml entity.other.attribute-name.localname.xml\n",
        "0 4..5 meta.tag.no-content.xml\n",
        "0 5..9 meta.tag.no-content.xml string.quoted.single.xml\n",
        "0 9..11 meta.tag.no-content.xml punctuation.definition.tag.xml\n",
    ));
}

#[test]
fn markdown_token_snapshot() {
    let result = parse(
        &TreeSitterSyntax::default(),
        "markdown",
        "# 标题\n\n**bold**\n",
        1,
    );
    assert_eq!(
        snapshot(result.snapshot.as_ref(), 4),
        concat!(
            // 标题整行都在 markup.heading 里（与 VS Code 的 TextMate 语法一致，#11）。
            "0 0..1 markup.heading.markdown heading.1.markdown punctuation.definition.heading.markdown\n",
            "0 1..2 markup.heading.markdown heading.1.markdown\n",
            "0 2..8 markup.heading.markdown heading.1.markdown entity.name.section.markdown\n",
            "2 10..12 markup.bold.markdown punctuation.definition.bold.markdown\n",
            "2 12..16 markup.bold.markdown\n",
            "2 16..18 markup.bold.markdown punctuation.definition.bold.markdown\n",
        )
    );
}

#[test]
fn markdown_injects_supported_languages_and_keeps_unknown_plain() {
    for (fence, body, scope) in [
        ("csharp", "public class A {}", "storage.modifier.public.cs"),
        ("json", "{\"x\": 7}", "constant.numeric.json"),
        ("yaml", "x: true", "constant.language.boolean.yaml"),
        ("xml", "<x/>", "entity.name.tag.localname.xml"),
        ("markdown", "# title", "entity.name.section.markdown"),
    ] {
        let mark = char::from(96).to_string().repeat(3);
        let source = format!("> {mark}{fence}\n> {body}\n> {mark}\n");
        let result = parse(&TreeSitterSyntax::default(), "markdown", &source, 0);
        let start = source.find(body).unwrap() as u64;
        let line = result.snapshot.tokens(Line(1)).unwrap();
        assert!(
            line.iter()
                .any(|t| t.range.start().0 >= start && t.scopes.iter().any(|s| &**s == scope)),
            "{fence}: {}",
            snapshot(result.snapshot.as_ref(), 4)
        );
    }

    let mark = char::from(96).to_string().repeat(3);
    let result = parse(
        &TreeSitterSyntax::default(),
        "markdown",
        &format!("{mark}unknown\npublic class A {{}}\n{mark}\n"),
        0,
    );
    // 语言未知时不注入任何语法：只剩围栏代码块本身的 scope（VS Code 在没有对应语法时也是这样）。
    let line = result.snapshot.tokens(Line(1)).unwrap();
    assert!(line
        .iter()
        .all(|t| *t.scopes == [Arc::from("markup.fenced_code.block.markdown")]));
}

#[test]
fn unity_files_open_and_analyze_on_a_background_worker() {
    let dir = tempfile::tempdir().unwrap();
    let files: Vec<_> = [
        (
            "a.asmdef",
            "{\"name\":\"Assembly\"}",
            "json",
            "support.type.property-name.json",
        ),
        (
            "a.asmref",
            "{\"reference\":\"Assembly\"}",
            "json",
            "support.type.property-name.json",
        ),
        (
            "a.meta",
            "fileFormatVersion: 2",
            "yaml",
            "entity.name.tag.yaml",
        ),
        ("a.prefab", "GameObject: {}", "yaml", "entity.name.tag.yaml"),
        ("a.unity", "SceneRoots: []", "yaml", "entity.name.tag.yaml"),
        (
            "a.asset",
            "MonoBehaviour: {}",
            "yaml",
            "entity.name.tag.yaml",
        ),
    ]
    .into_iter()
    .map(|(name, source, language, scope)| {
        let path = dir.path().join(name);
        std::fs::write(&path, source).unwrap();
        (path, language, scope)
    })
    .collect();
    let parsed = std::thread::spawn(move || {
        let syntax = TreeSitterSyntax::default();
        files
            .into_iter()
            .map(|(path, language, scope)| {
                let id = language_for_path(&path, None);
                assert_eq!(&*id, language);
                let source = std::fs::read_to_string(path).unwrap();
                (parse(&syntax, &id, &source, 7).snapshot, scope)
            })
            .collect::<Vec<_>>()
    })
    .join()
    .unwrap();
    for (result, scope) in parsed {
        assert_eq!(result.version(), Version(7));
        assert!(result
            .tokens(Line(0))
            .unwrap()
            .iter()
            .any(|t| t.scopes.iter().any(|s| &**s == scope)));
        assert!(matches!(result.tokens(Line(1)), Err(Error::OutOfBounds)));
    }
}

fn replacement(version: u64, start: usize, old_len: usize, inserted: &str) -> TextEdit {
    TextEdit {
        version: Version(version),
        range: Span::new(
            ByteOffset(start as u64),
            ByteOffset((start + old_len) as u64),
        )
        .unwrap(),
        inserted: inserted.into(),
    }
}

#[test]
fn incremental_character_edit_reports_only_the_method_body_line() {
    // Keep the token and changed-line assertions independent of runner scheduling.
    let service = TreeSitterSyntax::default()
        .with_refresh_budget(Duration::from_secs(5))
        .document();
    let old = "class A {\n  int M() {\n    return 1;\n  }\n}\n";
    let initial = parse(&service, "csharp", old, 1);
    let new = old.replace('1', "2");
    let service = service.with_edit(replacement(1, old.find('1').unwrap(), 1, "2"));
    let update = parse(&service, "csharp", &new, 2);
    assert_eq!(update.previous, Some(Version(1)));
    assert_eq!(update.snapshot.version(), Version(2));
    assert_eq!(
        update.changed_lines.as_deref(),
        Some(&[Span::new(Line(2), Line(3)).unwrap()][..])
    );
    assert_eq!(initial.snapshot.version(), Version(1));
    let full = parse(&TreeSitterSyntax::default(), "csharp", &new, 2);
    assert_eq!(
        snapshot(update.snapshot.as_ref(), 6),
        snapshot(full.snapshot.as_ref(), 6)
    );
}

#[test]
fn incremental_matches_full_after_newline_insertion_and_multiline_comment() {
    let service = TreeSitterSyntax::default()
        .with_refresh_budget(Duration::from_secs(5))
        .document();
    let old = "class C {\n int a;\n int b;\n int c;\n // */\n}\n";
    parse(&service, "csharp", old, 1);
    let start = old.find("int a").unwrap();
    let new = format!("{}/*\n{}", &old[..start], &old[start..]);
    let patched = service.with_edit(replacement(1, start, 0, "/*\n"));
    let update = parse(&patched, "csharp", &new, 2);
    assert_eq!(update.snapshot.version(), Version(2));
    let full = parse(&TreeSitterSyntax::default(), "csharp", &new, 2);
    assert_eq!(
        snapshot(update.snapshot.as_ref(), 8),
        snapshot(full.snapshot.as_ref(), 8)
    );
    assert!(update
        .changed_lines
        .unwrap()
        .iter()
        .any(|r| r.start() <= Line(3) && r.end() > Line(3)));
}

#[test]
fn deadline_returns_previous_version_and_cancellation_remains_distinct() {
    let service = TreeSitterSyntax::default()
        .with_refresh_budget(Duration::ZERO)
        .document();
    let initial = parse(&service, "json", "true", 1);
    let changed = service.with_edit(replacement(1, 0, 4, "false"));
    let stale = parse(&changed, "json", "false", 2);
    assert_eq!(stale.snapshot.version(), Version(1));
    assert_eq!(stale.previous, Some(Version(1)));
    assert!(stale.changed_lines.unwrap().is_empty());
    assert!(Arc::ptr_eq(&initial.snapshot, &stale.snapshot));

    let cancel = Cancellation::default();
    cancel.cancel();
    assert!(matches!(
        block_on(changed.analyze(Arc::new(Text::new("false", 2)), "json".into(), cancel)),
        Err(Error::Cancelled)
    ));

    // The next edit is against the version that timed out, so it cannot extend the baseline.
    // That rebuild ignores the budget and moves the baseline forward.
    let recovered = parse(
        &service.with_edit(replacement(2, 0, 5, "null")),
        "json",
        "null",
        3,
    );
    assert_eq!(recovered.snapshot.version(), Version(3));
    assert!(!recovered.snapshot.tokens(Line(0)).unwrap().is_empty());
}

#[test]
fn long_csharp_lines_skip_highlighting_and_keep_following_lines() {
    let long = format!("// {}\npublic class A {{}}\n", "x".repeat(2500));
    let result = parse(&TreeSitterSyntax::default(), "csharp", &long, 1);
    assert!(result.snapshot.tokens(Line(0)).unwrap().is_empty());
    assert!(!result.snapshot.tokens(Line(1)).unwrap().is_empty());
    assert_eq!(
        &*language_for_path(Path::new("Example.JSONC"), None),
        "jsonc"
    );
}

#[test]
fn newline_insertion_preserves_unchanged_tokens_with_rebased_bytes() {
    let service = TreeSitterSyntax::default()
        .with_refresh_budget(Duration::from_secs(5))
        .document();
    let old = "class C {\n string a = \"中文\";\n int b = 7;\n}\n";
    let initial = parse(&service, "csharp", old, 1);
    let at = old.find("string").unwrap();
    let insertion = "// added 😀\r\n ";
    let new = format!("{}{insertion}{}", &old[..at], &old[at..]);
    let updated = parse(
        &service.with_edit(replacement(1, at, 0, insertion)),
        "csharp",
        &new,
        2,
    );
    assert_eq!(updated.previous, Some(Version(1)));
    assert_eq!(updated.snapshot.version(), Version(2));
    assert_eq!(
        updated.changed_lines.as_deref(),
        Some(&[Span::new(Line(1), Line(3)).unwrap()][..])
    );
    let old_token = initial.snapshot.tokens(Line(2)).unwrap()[0].clone();
    let new_token = updated.snapshot.tokens(Line(3)).unwrap()[0].clone();
    assert_eq!(
        old_token.range.start().0 + insertion.len() as u64,
        new_token.range.start().0
    );
    assert!(Arc::ptr_eq(&old_token.scopes, &new_token.scopes));
    let full = parse(&TreeSitterSyntax::default(), "csharp", &new, 2);
    assert_eq!(
        snapshot(updated.snapshot.as_ref(), 6),
        snapshot(full.snapshot.as_ref(), 6)
    );
}

#[test]
fn hlsl_token_snapshot() {
    let input = "float4 shade(float4 p : POSITION);";
    let result = parse(&TreeSitterSyntax::default(), "hlsl", input, 1);
    assert_eq!(
        snapshot(result.snapshot.as_ref(), input.lines().count() as u64),
        concat!(
            "0 0..6 storage.type.basic.hlsl\n",
            "0 7..12 support.function.hlsl\n",
            "0 13..19 storage.type.basic.hlsl\n",
            "0 24..32 support.variable.semantic.hlsl\n",
        ),
    );
}

#[test]
fn shaderlab_token_snapshot() {
    let input = "Shader \"A\" {\n Properties { _Gloss (\"Gloss\", Float) = 1 }\n}\n";
    let result = parse(&TreeSitterSyntax::default(), "shaderlab", input, 1);
    assert_eq!(
        snapshot(result.snapshot.as_ref(), input.lines().count() as u64),
        concat!(
            "0 0..6 storage.type.structure.shaderlab\n",
            "0 7..10 string.quoted.double.shaderlab\n",
            "1 14..24 storage.type.structure.shaderlab\n",
            "1 27..33 support.variable.declaration.shaderlab\n",
            "1 35..42 string.quoted.double.shaderlab\n",
            "1 44..49 support.type.basic.shaderlab\n",
            "1 53..54 constant.numeric.shaderlab\n",
        ),
    );
}

#[test]
fn lua_token_snapshot() {
    let input = "local n = 3\nreturn n\n";
    let result = parse(&TreeSitterSyntax::default(), "lua", input, 1);
    assert_eq!(
        snapshot(result.snapshot.as_ref(), input.lines().count() as u64),
        concat!(
            "0 0..5 keyword.local.lua\n",
            "0 6..7 variable.other.lua\n",
            "0 8..9 keyword.operator.lua\n",
            "0 10..11 constant.numeric.float.lua\n",
            "1 12..18 keyword.control.lua\n",
            "1 19..20 variable.other.lua\n",
        ),
    );
}

#[test]
fn proto_token_snapshot() {
    let input = "message Example {\n  string name = 1;\n}\n";
    let result = parse(&TreeSitterSyntax::default(), "proto", input, 1);
    assert_eq!(
        snapshot(result.snapshot.as_ref(), input.lines().count() as u64),
        concat!(
            "0 0..7 keyword\n",
            "0 8..15 entity.name.type\n",
            "1 20..26 storage.type\n",
            "1 34..35 constant.numeric\n",
        ),
    );
}

#[test]
fn unity_language_extensions_and_association_overrides() {
    for (path, language) in [
        ("a.hlsl", "hlsl"),
        ("a.cginc", "hlsl"),
        ("a.COMPUTE", "hlsl"),
        ("a.shader", "shaderlab"),
        ("a.lua", "lua"),
        ("a.proto", "proto"),
    ] {
        assert_eq!(&*language_for_path(Path::new(path), None), language);
    }
}

#[test]
fn shaderlab_injects_all_four_hlsl_blocks_and_reparses_after_an_edit() {
    let input = concat!(
        "Shader \"Test\" {\n",
        "  SubShader {\n",
        "    CGINCLUDE\nfloat4 cg_helper() { return 1; }\nENDCG\n",
        "    HLSLINCLUDE\nfloat4 hlsl_helper() { return 2; }\nENDHLSL\n",
        "    Pass {\n",
        "      CGPROGRAM\nfloat4 cg_main() { return 3; }\nENDCG\n",
        "      HLSLPROGRAM\nfloat4 hlsl_main() { return 4; }\nENDHLSL\n",
        "    }\n  }\n}\n",
    );
    let syntax = TreeSitterSyntax::default()
        .with_refresh_budget(Duration::from_secs(5))
        .document();
    let result = parse(&syntax, "shaderlab", input, 1);
    for (line, text) in input
        .lines()
        .enumerate()
        .filter(|(_, text)| text.starts_with("float4"))
    {
        let tokens = result.snapshot.tokens(Line(line as u64)).unwrap();
        assert!(
            tokens.iter().any(|token| {
                token
                    .scopes
                    .iter()
                    .any(|scope| scope.as_ref() == "storage.type.basic.hlsl")
            }),
            "{text}"
        );
        assert!(
            tokens.iter().any(|token| {
                token
                    .scopes
                    .iter()
                    .any(|scope| scope.as_ref() == "keyword.control.hlsl")
            }),
            "{text}"
        );
    }
    let at = input.find("return 2").unwrap() + "return ".len();
    let modified = input.replacen("return 2", "return 2 +\n  5", 1);
    let changed = parse(
        &syntax.with_edit(replacement(1, at, 1, "2 +\n  5")),
        "shaderlab",
        &modified,
        2,
    );
    assert_eq!(changed.previous, Some(Version(1)));
    assert_eq!(changed.snapshot.version(), Version(2));
    assert!(changed
        .changed_lines
        .as_ref()
        .is_some_and(|ranges| !ranges.is_empty()));
    let clean = parse(&TreeSitterSyntax::default(), "shaderlab", &modified, 2);
    let rows = modified.lines().count() as u64;
    assert_eq!(
        snapshot(changed.snapshot.as_ref(), rows),
        snapshot(clean.snapshot.as_ref(), rows)
    );
}

#[test]
fn settings_override_file_associations_and_highlighting_limits() {
    use rove_base::{Events, NoEvents, Result, Task, Value};
    use rove_config::{Scope, Settings};

    struct Overrides;
    impl Settings for Overrides {
        fn read(&self, key: &str, scope: &Scope) -> Result<Value> {
            match key {
                "files.associations" => Ok(Value::Object(Arc::new(
                    [
                        ("*.asset".into(), Value::String("json".into())),
                        ("*.shader".into(), Value::String("hlsl".into())),
                        ("**/config/*.asset".into(), Value::String("xml".into())),
                    ]
                    .into_iter()
                    .collect(),
                ))),
                "editor.maxTokenizationLineLength"
                    if matches!(
                        scope.language.as_deref(),
                        Some("csharp" | "hlsl" | "shaderlab" | "lua" | "proto")
                    ) =>
                {
                    Ok(Value::Number(10.0))
                }
                "rove.largeFile.threshold" => Ok(Value::Number(64.0)),
                _ => Err(Error::NotFound),
            }
        }

        fn write(&self, _: Arc<str>, _: Scope, _: Value, _: Cancellation) -> Task<()> {
            Box::pin(async { Err(Error::Unsupported) })
        }

        fn changes(&self) -> &dyn Events<rove_config::SettingsChange> {
            &NoEvents
        }
    }

    let settings = Arc::new(Overrides);
    assert_eq!(
        &*language_for_path(Path::new("src/a.asset"), Some(settings.as_ref())),
        "json"
    );
    assert_eq!(
        &*language_for_path(Path::new("src/config/a.asset"), Some(settings.as_ref())),
        "xml"
    );
    assert_eq!(
        &*language_for_path(Path::new("src/a.shader"), Some(settings.as_ref())),
        "hlsl"
    );
    let syntax = TreeSitterSyntax::default().with_settings(settings);
    let result = parse(&syntax, "csharp", "public class A {}\n// note", 1);
    assert!(result.snapshot.tokens(Line(0)).unwrap().is_empty());
    assert!(!result.snapshot.tokens(Line(1)).unwrap().is_empty());
    let result = parse(&syntax, "json", &format!("true\n{}", " ".repeat(59)), 2);
    assert!(result.snapshot.tokens(Line(0)).unwrap().is_empty());

    for (language, comment, source) in [
        ("hlsl", "//", "float f;\n"),
        ("shaderlab", "//", "Shader \"A\"\n{\n}\n"),
        ("lua", "--", "return 1\n"),
        ("proto", "//", "message A\n{\n}\n"),
    ] {
        let with_long_line = format!("{comment} {}\n{source}", "x".repeat(16));
        let ordinary = parse(&syntax, language, &with_long_line, 3);
        assert!(
            ordinary.snapshot.tokens(Line(0)).unwrap().is_empty(),
            "{language}"
        );
        assert!(
            !ordinary.snapshot.tokens(Line(1)).unwrap().is_empty(),
            "{language}"
        );
        let above_size_limit = format!("{source}{comment}{}\n", "x".repeat(96));
        let huge = parse(&syntax, language, &above_size_limit, 4);
        assert!(
            huge.snapshot.tokens(Line(0)).unwrap().is_empty(),
            "{language}"
        );
    }
    // 语言未知时不注入任何语法：只剩围栏代码块本身的 scope（VS Code 在没有对应语法时也是这样）。
    let line = result.snapshot.tokens(Line(1)).unwrap();
    assert!(line
        .iter()
        .all(|t| *t.scopes == [Arc::from("markup.fenced_code.block.markdown")]));
}

#[test]
fn invalid_edit_on_matching_version_falls_back_to_full_parse() {
    let service = TreeSitterSyntax::default()
        .with_refresh_budget(Duration::ZERO)
        .document();
    parse(&service, "json", "[true, 1]", 1);
    let edit = service.with_edit(replacement(1, 1, 4, "false"));
    // The real snapshot changed a second token as well. The supplied edit cannot be reused.
    let updated = parse(&edit, "json", "[false, 2]", 2);
    assert_eq!(updated.snapshot.version(), Version(2));
    assert_eq!(updated.previous, Some(Version(1)));
    assert!(updated.changed_lines.is_none());
}

#[test]
fn markdown_inline_regions_keep_paragraph_boundaries() {
    let input = "*open\n\nclose*\n\n**bold**\n";
    let result = parse(&TreeSitterSyntax::default(), "markdown", input, 1);
    assert!(result.snapshot.tokens(Line(0)).unwrap().is_empty());
    assert!(result.snapshot.tokens(Line(2)).unwrap().is_empty());
    assert!(result.snapshot.tokens(Line(4)).unwrap().iter().any(|t| {
        t.scopes
            .iter()
            .any(|s| s.as_ref() == "markup.bold.markdown")
    }));
}

#[test]
fn large_csharp_document_preserves_line_diffs_after_partitioned_open() {
    // A private pool: the partitioned path does not depend on other analyses in the process.
    let service = TreeSitterSyntax::default().with_parallelism(4).document();
    let padding = "Long member description. ".repeat(6);
    let mut initial = String::from("class Example {\n");
    for index in 0..3_100 {
        use std::fmt::Write;
        writeln!(
            initial,
            "    int Method{index}() {{ /* {padding} */ return 1; }}"
        )
        .unwrap();
    }
    initial.push_str("}\n");
    assert!(initial.len() >= 512 * 1024);

    let method = initial.find("Method1600()").unwrap();
    let start = method + initial[method..].find("return 1;").unwrap() + "return ".len();
    let expected = [Span::new(Line(1601), Line(1602)).unwrap()];
    let old = parse(&service, "csharp", &initial, 1);
    let mut updated = initial;
    updated.replace_range(start..start + 1, "2");
    let edit = service.with_edit(replacement(1, start, 1, "2"));
    let result = parse(&edit, "csharp", &updated, 2);
    assert_eq!(result.changed_lines.as_deref(), Some(expected.as_slice()));

    updated.replace_range(start..start + 1, "(2 + 3)");
    let edit = service.with_edit(replacement(2, start, 1, "(2 + 3)"));
    // Force input acquisition past the default 50 ms budget before rebuilding.
    let result = block_on(edit.analyze(
        Arc::new(Text::new(updated, 3).with_read_delay(Duration::from_millis(65))),
        "csharp".into(),
        Cancellation::default(),
    ))
    .unwrap();
    assert_eq!(result.snapshot.version(), Version(3));
    assert_eq!(result.changed_lines.as_deref(), Some(expected.as_slice()));
    assert!(result
        .snapshot
        .tokens(Line(1601))
        .unwrap()
        .iter()
        .any(|token| {
            token
                .scopes
                .iter()
                .any(|scope| scope.as_ref() == "keyword.operator.arithmetic.cs")
        }));
    assert_eq!(old.snapshot.version(), Version(1));
}

#[test]
fn csharp_cr_only_lines_use_text_source_coordinates() {
    use rove_buffer::{open_path, settings, LoadOptions, TextSource};
    use rove_config::{DefaultSettings, SettingRegistry};

    let source = "public class Café {\r    private int field = 7;\r}\r";
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cr-only.cs");
    std::fs::write(&path, source).unwrap();

    let mut registry = SettingRegistry::default();
    settings::register(&mut registry).unwrap();
    let settings = DefaultSettings(registry);
    let document = open_path(&path, &LoadOptions::new("csharp", &settings)).unwrap();
    let line = document.text.line_range(Line(1)).unwrap();
    let result = block_on(TreeSitterSyntax::default().analyze(
        document.text,
        document.metadata.language,
        Cancellation::default(),
    ))
    .unwrap();
    let tokens = result.snapshot.tokens(Line(1)).unwrap();
    assert!(tokens
        .iter()
        .all(|token| { token.range.start() >= line.start() && token.range.end() <= line.end() }));
    assert!(tokens.iter().any(|token| {
        &source[token.range.start().0 as usize..token.range.end().0 as usize] == "private"
            && token
                .scopes
                .iter()
                .any(|scope| scope.as_ref() == "storage.modifier.private.cs")
    }));
    assert!(tokens.iter().any(|token| {
        token
            .scopes
            .iter()
            .any(|scope| scope.as_ref() == "constant.numeric.decimal.cs")
    }));
    assert!(result
        .snapshot
        .tokens(Line(2))
        .unwrap()
        .iter()
        .any(|token| {
            token
                .scopes
                .iter()
                .any(|scope| scope.as_ref() == "punctuation.curlybrace.close.cs")
        }));
}

/// 混合换行（LF + 独立 CR）：tree-sitter 只把 `\n` 当换行，`class C {}` 在它眼里还在
/// 第 1 行，而文本源（#7）把独立 CR 也算一行、它在第 2 行。高亮必须按文本源的行号
/// 归档 token，否则第 2 行会没有 token、第 1 行会多出别人的（issue #92）。
#[test]
fn csharp_mixed_line_terminators_use_text_source_coordinates() {
    use rove_buffer::{open_path, settings, LoadOptions, TextSource};
    use rove_config::{DefaultSettings, SettingRegistry};

    let source = "class A {}\nclass B {}\rclass C {}\n";
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("mixed-eol.cs");
    std::fs::write(&path, source).unwrap();

    let mut registry = SettingRegistry::default();
    settings::register(&mut registry).unwrap();
    let settings = DefaultSettings(registry);
    let document = open_path(&path, &LoadOptions::new("csharp", &settings)).unwrap();
    assert_eq!(document.text.lines().known, 4, "末尾换行后还有一个空行");
    let text = document.text.clone();
    let result = block_on(TreeSitterSyntax::default().analyze(
        document.text,
        document.metadata.language,
        Cancellation::default(),
    ))
    .unwrap();

    for (row, name) in [(0u64, "A"), (1, "B"), (2, "C")] {
        let line = text.line_range(Line(row)).unwrap();
        let tokens = result.snapshot.tokens(Line(row)).unwrap();
        assert!(
            tokens
                .iter()
                .all(|token| token.range.start() >= line.start()
                    && token.range.end() <= line.end()),
            "第 {row} 行的 token 越出了文本源给的行范围"
        );
        let slice = |token: &rove_syntax::Token| {
            source[token.range.start().0 as usize..token.range.end().0 as usize].to_string()
        };
        assert!(
            tokens.iter().any(|token| slice(token) == "class"
                && token
                    .scopes
                    .iter()
                    .any(|scope| scope.as_ref() == "storage.type.class.cs")),
            "第 {row} 行缺少 class 关键字的着色"
        );
        assert!(
            tokens.iter().any(|token| slice(token) == name
                && token
                    .scopes
                    .iter()
                    .any(|scope| scope.as_ref() == "entity.name.type.class.cs")),
            "第 {row} 行缺少类型名 {name} 的着色"
        );
    }
    assert!(
        result.snapshot.tokens(Line(3)).unwrap().is_empty(),
        "末尾空行没有 token"
    );
}

#[test]
fn empty_line_table_does_not_panic_during_analysis_or_refresh() {
    let document = TreeSitterSyntax::default().document();
    let initial = block_on(document.analyze(
        Arc::new(Text::new("", 1).without_rows()),
        "json".into(),
        Cancellation::default(),
    ))
    .unwrap();
    assert!(matches!(
        initial.snapshot.tokens(Line(0)),
        Err(Error::OutOfBounds)
    ));

    let updated = block_on(document.with_edit(replacement(1, 0, 0, " ")).analyze(
        Arc::new(Text::new(" ", 2).without_rows()),
        "json".into(),
        Cancellation::default(),
    ))
    .unwrap();
    assert_eq!(updated.snapshot.version(), Version(2));
    assert!(matches!(
        updated.snapshot.tokens(Line(0)),
        Err(Error::OutOfBounds)
    ));
}

#[test]
fn recovered_markup_and_malformed_sequence_keep_precise_source_ranges() {
    let service = TreeSitterSyntax::default();
    for (language, text, part, scope) in [
        (
            "xml",
            r#"<Node Поле="abc"/>"#,
            "Поле",
            "entity.other.attribute-name.xml",
        ),
        (
            "xml",
            r#"<Node Поле="abc"/>"#,
            r#""abc""#,
            "string.quoted.double.xml",
        ),
        (
            "markdown",
            "<pre><code>text</code></pre>",
            "code",
            "entity.name.tag.html",
        ),
        ("markdown", "math $x$", "x", "meta.embedded.math.markdown"),
        (
            "yaml",
            "- key: 1\n- key: 2\n invalid: 3",
            "-",
            "meta.block.sequence.yaml",
        ),
    ] {
        let update = parse(&service, language, text, 1);
        let tokens = update.snapshot.tokens(Line(0)).unwrap();
        let start = text.find(part).unwrap() as u64;
        let end = start + part.len() as u64;
        for pos in start..end {
            assert!(
                tokens.iter().any(|t| t.range.start().0 <= pos
                    && t.range.end().0 > pos
                    && t.scopes.iter().any(|s| s.as_ref() == scope)),
                "{text} {part} {tokens:?}"
            );
        }
        if part == "x" {
            assert!(tokens
                .iter()
                .all(|t| !t.scopes.iter().any(|s| s.as_ref() == scope)
                    || (t.range.start().0 == start && t.range.end().0 == end)));
        }
    }
}
