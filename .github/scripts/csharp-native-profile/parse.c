#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <tree_sitter/api.h>

extern const TSLanguage *tree_sitter_c_sharp(void);

enum { BUFSIZE = 1000000, PARTS = 8, ROWS = PARTS * 3 };
static char source[BUFSIZE + 1];
static TSRange ranges[PARTS][3];

static uint64_t ticks(FILETIME stamp) {
    return ((uint64_t)stamp.dwHighDateTime << 32) | stamp.dwLowDateTime;
}

static uint64_t cpu_ticks(void) {
    FILETIME start, ended, kernel, user;
    if (!GetThreadTimes(GetCurrentThread(), &start, &ended, &kernel, &user))
        exit(8);
    return ticks(kernel) + ticks(user);
}

static uint64_t mix(uint64_t hash, uint32_t word) {
    return (hash ^ word) * UINT64_C(1099511628211);
}

static uint64_t fingerprint(uint64_t hash, TSNode root, uint32_t *total_nodes) {
    TSTreeCursor cursor = ts_tree_cursor_new(root);
    for (;;) {
        TSNode node = ts_tree_cursor_current_node(&cursor);
        hash = mix(hash, ts_node_symbol(node));
        hash = mix(hash, ts_node_start_byte(node));
        hash = mix(hash, ts_node_end_byte(node));
        hash = mix(hash, ts_node_child_count(node));
        ++*total_nodes;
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

int main(void) {
    FILE *fixture = NULL;
    FILE *layout = NULL;
    unsigned start, end, sr, sc, er, ec;

    if (fopen_s(&fixture, "sample.cs", "rb") || fopen_s(&layout, "ranges.txt", "r"))
        return 2;
    if (fread(source, 1, sizeof source, fixture) != BUFSIZE || !feof(fixture))
        return 3;

    for (int row = 0; row < ROWS; ++row) {
        if (fscanf_s(layout, "%u %u %u %u %u %u", &start, &end, &sr, &sc, &er, &ec) != 6)
            return 4;
        ranges[row / 3][row % 3] = (TSRange){
            .start_point = { sr, sc }, .end_point = { er, ec },
            .start_byte = start, .end_byte = end,
        };
    }
    fclose(fixture);
    fclose(layout);

    LARGE_INTEGER frequency;
    QueryPerformanceFrequency(&frequency);
    for (int rep = -1; rep < 12; ++rep) {
        uint64_t cpu = 0;
        int64_t wall = 0;
        uint64_t hash = UINT64_C(14695981039346656037);
        uint32_t nodes = 0;
        for (int part = 0; part < PARTS; ++part) {
            TSParser *parser = ts_parser_new();
            if (!parser ||
                !ts_parser_set_language(parser, tree_sitter_c_sharp()) ||
                !ts_parser_set_included_ranges(parser, ranges[part], 3))
                return 5;
            uint64_t cpu_start = cpu_ticks();
            LARGE_INTEGER wall_start, wall_end;
            QueryPerformanceCounter(&wall_start);
            TSTree *tree = ts_parser_parse_string(parser, NULL, source, BUFSIZE);
            QueryPerformanceCounter(&wall_end);
            cpu += cpu_ticks() - cpu_start;
            wall += wall_end.QuadPart - wall_start.QuadPart;
            if (!tree || ts_node_has_error(ts_tree_root_node(tree)))
                return 6;
            hash = fingerprint(hash, ts_tree_root_node(tree), &nodes);
            ts_tree_delete(tree);
            ts_parser_delete(parser);
        }
        if (rep >= 0)
            printf("%d,%.3f,%.3f,%" PRIu32 ",%016" PRIx64 "\n",
                rep, cpu / 10000.0, 1000.0 * wall / frequency.QuadPart, nodes, hash);
    }
    return 0;
}
