#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <tree_sitter/api.h>

extern const TSLanguage *tree_sitter_c_sharp(void);

static uint64_t mix(uint64_t hash, uint32_t word) {
    return (hash ^ word) * UINT64_C(1099511628211);
}

static uint64_t tree_hash(const TSTree *tree) {
    TSTreeCursor cursor = ts_tree_cursor_new(ts_tree_root_node(tree));
    uint64_t hash = UINT64_C(14695981039346656037);
    for (;;) {
        TSNode node = ts_tree_cursor_current_node(&cursor);
        hash = mix(hash, ts_node_symbol(node));
        hash = mix(hash, ts_node_grammar_symbol(node));
        hash = mix(hash, ts_node_start_byte(node));
        hash = mix(hash, ts_node_end_byte(node));
        hash = mix(hash, ts_node_child_count(node));
        hash = mix(hash, ts_node_parse_state(node));
        hash = mix(hash, ts_node_is_missing(node) | ts_node_is_extra(node) << 1 | ts_node_has_error(node) << 2);
        hash = mix(hash, ts_tree_cursor_current_field_id(&cursor));

        if (ts_tree_cursor_goto_first_child(&cursor))
            continue;
        while (!ts_tree_cursor_goto_next_sibling(&cursor)) {
            if (!ts_tree_cursor_goto_parent(&cursor)) {
                ts_tree_cursor_delete(&cursor);
                return hash;
            }
        }
    }
}

static TSPoint point_at(const char *source, uint32_t offset) {
    TSPoint point = {0, 0};
    for (uint32_t i = 0; i < offset; i++) {
        if (source[i] == '\n') {
            point.row++;
            point.column = 0;
        } else {
            point.column++;
        }
    }
    return point;
}

int main(void) {
    const char *cases[] = {
        "class C { int M(int a) => a + 1; string Name {get; set;} }",
        "namespace N { class A<T> { A<B<C>> F(A<B<C>> x) => x; } }",
        "class A { /* ahead */ int M() { // trivia\n return 1; } }",
        "#if UNITY_EDITOR\nclass C { void M() {} }\n#else\nclass D {}\n#endif\n",
        "class C { string S = \"\"\"triple quotes\"\"\"; string T = $\"{1 + 2}\"; }",
        "class C { void M( { return new KeyValuePair<int,string>(1, ; }",
        "using System; class C { bool M(int a, int b) => a < b && b > 0; }",
        "record Person(string Name); class C { int M(object x) => x switch { int i => i, _ => -1 }; }",
    };
    TSParser *parser = ts_parser_new();
    if (!parser || !ts_parser_set_language(parser, tree_sitter_c_sharp()))
        return 1;
    for (unsigned c = 0; c < sizeof(cases) / sizeof(*cases); c++) {
        const char *source = cases[c];
        uint32_t length = (uint32_t)strlen(source);
        TSTree *original = ts_parser_parse_string(parser, NULL, source, length);
        if (!original)
            return 2;
        printf("%u,original,%016" PRIx64 "\n", c, tree_hash(original));
        for (uint32_t pos = 0; pos < length; pos++) {
            char changed[256];
            if (length + 2 > sizeof(changed))
                return 3;
            uint32_t removed = pos % 2;
            const char token = "(){};\n"[pos % 6];
            memcpy(changed, source, pos);
            if (!removed)
                changed[pos] = token;
            memcpy(changed + pos + (1 - removed), source + pos + removed, length - pos - removed + 1);
            TSInputEdit edit = {
                .start_byte = pos,
                .old_end_byte = pos + removed,
                .new_end_byte = pos + (1 - removed),
                .start_point = point_at(source, pos),
                .old_end_point = point_at(source, pos + removed),
                .new_end_point = point_at(changed, pos + (1 - removed)),
            };

            TSTree *old = ts_tree_copy(original);
            ts_tree_edit(old, &edit);
            uint32_t edited_length = length - removed + (1 - removed);
            TSTree *incremental = ts_parser_parse_string(parser, old, changed, edited_length);
            TSTree *fresh = ts_parser_parse_string(parser, NULL, changed, edited_length);
            if (!fresh || !incremental)
                return 4;
            printf("%u,edit,%u,%016" PRIx64 ",%016" PRIx64 "\n",
                c, pos, tree_hash(fresh), tree_hash(incremental));
            ts_tree_delete(fresh);
            ts_tree_delete(incremental);
            ts_tree_delete(old);
        }
        ts_tree_delete(original);
    }
    ts_parser_delete(parser);
    return 0;
}

