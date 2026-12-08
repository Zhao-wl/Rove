#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <wchar.h>
#include <tree_sitter/api.h>

extern const TSLanguage *tree_sitter_c_sharp(void);

int wmain(int argc, wchar_t **argv) {
    unsigned parsed = 0;
    if (argc < 11) return 1;
    for (int i = 1; i < argc; ++i) {
        FILE *file = NULL;
        if (_wfopen_s(&file, argv[i], L"rb")) return 2;
        if (fseek(file, 0, SEEK_END)) return 3;
        long length = ftell(file);
        if (length <= 0 || length > 1000000 || fseek(file, 0, SEEK_SET)) return 4;
        char *bytes = malloc((size_t)length);
        if (!bytes || fread(bytes, 1, (size_t)length, file) != (size_t)length) return 5;
        fclose(file);
        for (unsigned round = 0; round < 8; ++round) {
            TSParser *parser = ts_parser_new();
            if (!parser || !ts_parser_set_language(parser, tree_sitter_c_sharp())) return 6;
            TSTree *tree = ts_parser_parse_string(parser, NULL, bytes, (uint32_t)length);
            if (!tree || ts_node_end_byte(ts_tree_root_node(tree)) == 0) return 7;
            ts_tree_delete(tree);
            ts_parser_delete(parser);
            ++parsed;
        }
        free(bytes);
    }
    printf("Training parses: %u\n", parsed);
    return 0;
}
