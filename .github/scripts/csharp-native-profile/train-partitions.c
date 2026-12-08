/* The planner and trainer run separately so validation cannot affect PGO counters. */
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>
#include <tree_sitter/api.h>

extern const TSLanguage *tree_sitter_c_sharp(void);
enum { PARTS = 4, PASSES = 8 };

static TSPoint point_at(const char *bytes, uint32_t limit) {
    TSPoint point = {0, 0};
    for (uint32_t i = 0; i < limit; i++) {
        if (bytes[i] == '\n') {
            point.row++;
            point.column = 0;
        } else {
            point.column++;
        }
    }
    return point;
}

static size_t fill_ranges(const char *bytes, uint32_t len, const uint32_t *bounds, int part, TSRange *ranges) {
    const uint32_t spans[][2] = {{0, bounds[0]}, {bounds[part], bounds[part + 1]}, {bounds[PARTS], len}};
    size_t count = 0;
    for (int i = 0; i < 3; i++) {
        const uint32_t start = spans[i][0];
        const uint32_t end = spans[i][1];
        if (start < end)
            ranges[count++] = (TSRange){
                .start_point = point_at(bytes, start),
                .end_point = point_at(bytes, end),
                .start_byte = start,
                .end_byte = end,
            };
    }
    return count;
}

static TSTree *parse(const char *bytes, uint32_t len, const TSRange *ranges, size_t count) {
    TSParser *parser = ts_parser_new();
    if (!parser)
        return NULL;
    TSTree *tree = NULL;
    if (ts_parser_set_language(parser, tree_sitter_c_sharp()) &&
        (!count || ts_parser_set_included_ranges(parser, ranges, (uint32_t)count))) {
        tree = ts_parser_parse_string(parser, NULL, bytes, len);
    }
    ts_parser_delete(parser);
    return tree;
}

static TSNode largest_declaration_list(TSNode root) {
    TSTreeCursor cursor = ts_tree_cursor_new(root);
    TSNode best = {0};
    uint32_t best_span = 0;
    for (;;) {
        const TSNode node = ts_tree_cursor_current_node(&cursor);
        const uint32_t span = ts_node_end_byte(node) - ts_node_start_byte(node);
        if (span > best_span && ts_node_named_child_count(node) >= PARTS * 2 &&
            strcmp(ts_node_type(node), "declaration_list") == 0) {
            best = node;
            best_span = span;
        }
        if (ts_tree_cursor_goto_first_child(&cursor))
            continue;
        while (!ts_tree_cursor_goto_next_sibling(&cursor)) {
            if (!ts_tree_cursor_goto_parent(&cursor)) {
                ts_tree_cursor_delete(&cursor);
                return best;
            }
        }
    }
}

static void make_plan(const char *bytes, uint32_t len, uint32_t *bounds) {
    TSTree *whole = parse(bytes, len, NULL, 0);
    if (!whole)
        return;
    TSNode list = largest_declaration_list(ts_tree_root_node(whole));
    if (!ts_node_is_null(list) && !ts_node_has_error(ts_tree_root_node(whole))) {
        const uint32_t count = ts_node_named_child_count(list);
        for (int i = 0; i < PARTS; i++)
            bounds[i] = ts_node_start_byte(ts_node_named_child(list, count * i / PARTS));
        bounds[PARTS] = ts_node_end_byte(ts_node_named_child(list, count - 1));
        for (int part = 0; part < PARTS; part++) {
            TSRange ranges[3];
            const size_t range_count = fill_ranges(bytes, len, bounds, part, ranges);
            TSTree *tree = parse(bytes, len, ranges, range_count);
            const bool verified = tree && !ts_node_has_error(ts_tree_root_node(tree));
            if (tree)
                ts_tree_delete(tree);
            if (!verified) {
                memset(bounds, 0, sizeof(*bounds) * (PARTS + 1));
                break;
            }
        }
    }
    ts_tree_delete(whole);
}

static char *load_file(const wchar_t *file_name, uint32_t *len) {
    FILE *file = NULL;
    if (_wfopen_s(&file, file_name, L"rb"))
        return NULL;
    char *bytes = NULL;
    if (!fseek(file, 0, SEEK_END)) {
        const long size = ftell(file);
        if (size > 0 && size <= 1000000 && !fseek(file, 0, SEEK_SET)) {
            bytes = malloc((size_t)size);
            if (bytes && fread(bytes, 1, (size_t)size, file) == (size_t)size)
                *len = (uint32_t)size;
        }
    }
    fclose(file);
    if (!*len) {
        free(bytes);
        return NULL;
    }
    return bytes;
}

static bool read_plan(FILE *manifest, uint32_t len, uint32_t *bounds) {
    uint32_t expected_len;
    if (fscanf_s(manifest, "%" SCNu32, &expected_len) != 1 || expected_len != len)
        return false;
    for (int i = 0; i <= PARTS; i++) {
        if (fscanf_s(manifest, "%" SCNu32, &bounds[i]) != 1 || bounds[i] > len)
            return false;
    }
    for (int i = 0; i < PARTS; i++) {
        if (bounds[PARTS] ? bounds[i] >= bounds[i + 1] : bounds[i] != 0)
            return false;
    }
    return true;
}

int wmain(int argc, wchar_t **argv) {
    if (argc < 13 || (wcscmp(argv[1], L"--plan") && wcscmp(argv[1], L"--train")))
        return 1;
    const bool planning = wcscmp(argv[1], L"--plan") == 0;
    FILE *manifest = NULL;
    if (_wfopen_s(&manifest, argv[2], planning ? L"w" : L"r"))
        return 2;
    unsigned whole_calls = 0, range_calls = 0, partitioned = 0;
    for (int i = 3; i < argc; i++) {
        uint32_t len = 0;
        char *bytes = load_file(argv[i], &len);
        if (!bytes)
            return 3;
        uint32_t bounds[PARTS + 1] = {0};
        if (planning) {
            make_plan(bytes, len, bounds);
            fprintf(manifest, "%" PRIu32, len);
            for (int part = 0; part <= PARTS; part++)
                fprintf(manifest, " %" PRIu32, bounds[part]);
            fputc('\n', manifest);
        } else {
            if (!read_plan(manifest, len, bounds))
                return 4;
            const int whole_passes = bounds[PARTS] ? PASSES / 2 : PASSES;
            for (int pass = 0; pass < PASSES; pass++) {
                const bool whole = pass < whole_passes;
                for (int part = 0; part < (whole ? 1 : PARTS); part++) {
                    TSRange ranges[3];
                    const size_t count = whole ? 0 : fill_ranges(bytes, len, bounds, part, ranges);
                    TSTree *tree = parse(bytes, len, ranges, count);
                    if (!tree || (!whole && ts_node_has_error(ts_tree_root_node(tree))))
                        return 5;
                    ts_tree_delete(tree);
                    if (whole) whole_calls++;
                    else range_calls++;
                }
            }
        }
        if (bounds[PARTS])
            partitioned++;
        free(bytes);
    }
    if (!planning) {
        unsigned extra;
        if (fscanf_s(manifest, "%u", &extra) != EOF)
            return 7;
    }
    if (fclose(manifest) != 0 || partitioned < 4)
        return 6;
    printf("Documents: %d; partitioned: %u\n", argc - 3, partitioned);
    if (!planning)
        printf("Training parses: %u whole + %u partitioned\n", whole_calls, range_calls);
    return 0;
}

