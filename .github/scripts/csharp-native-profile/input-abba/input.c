#define main baseline_single_thread_entry
#include "../parse.c"
#undef main
static bool contiguous_input;
static const char *read_input(void *payload, uint32_t offset, TSPoint point, uint32_t *remaining) {
    (void)payload;
    (void)point;
    if (offset >= BUFSIZE) {
        *remaining = 0;
        return NULL;
    }
    uint32_t bytes = BUFSIZE - offset;
    if (!contiguous_input) {
        const uint32_t available = 65536 - offset % 65536;
        if (bytes > available)
            bytes = available;
    }
    *remaining = bytes;
    return source + offset;
}
#include <string.h>

enum { WORKERS = 4, SAMPLES = 9 };
typedef struct {
    HANDLE start;
    int first_part;
    TSTree **trees;
    uint64_t cycles;
    int64_t ended;
} Worker;

static DWORD WINAPI parse_parts(LPVOID argument) {
    Worker *worker = argument;
    if (WaitForSingleObject(worker->start, INFINITE) != WAIT_OBJECT_0)
        return 2;
    ULONG64 before, after;
    if (!QueryThreadCycleTime(GetCurrentThread(), &before))
        return 3;
    for (int part = worker->first_part; part < PARTS; part += WORKERS) {
        TSParser *parser = ts_parser_new();
        if (!parser)
            return 4;
        if (!ts_parser_set_language(parser, tree_sitter_c_sharp()) ||
            !ts_parser_set_included_ranges(parser, ranges[part], 3)) {
            ts_parser_delete(parser);
            return 5;
        }
        const TSInput input = { .read = read_input, .encoding = TSInputEncodingUTF8 };
        worker->trees[part] = ts_parser_parse(parser, NULL, input);
        ts_parser_delete(parser);
        if (!worker->trees[part])
            return 6;
    }
    if (!QueryThreadCycleTime(GetCurrentThread(), &after))
        return 7;
    LARGE_INTEGER ended;
    QueryPerformanceCounter(&ended);
    worker->cycles = after - before;
    worker->ended = ended.QuadPart;
    return 0;
}

static int load_fixture(void) {
    FILE *fixture = NULL, *layout = NULL;
    if (fopen_s(&fixture, "sample.cs", "rb") || fopen_s(&layout, "ranges.txt", "r"))
        return 1;
    if (fread(source, 1, sizeof source, fixture) != BUFSIZE || !feof(fixture))
        return 2;
    for (int row = 0; row < ROWS; ++row) {
        unsigned start, end, sr, sc, er, ec;
        if (fscanf_s(layout, "%u %u %u %u %u %u", &start, &end, &sr, &sc, &er, &ec) != 6)
            return 3;
        ranges[row / 3][row % 3] = (TSRange){
            .start_point = { sr, sc }, .end_point = { er, ec },
            .start_byte = start, .end_byte = end,
        };
    }
    fclose(fixture);
    fclose(layout);
    return 0;
}

int main(int argc, char **argv) {
    if (argc != 2 || (strcmp(argv[1], "chunks") && strcmp(argv[1], "contiguous")))
        return 10;
    contiguous_input = strcmp(argv[1], "contiguous") == 0;

    if (load_fixture())
        return 11;
    LARGE_INTEGER frequency;
    QueryPerformanceFrequency(&frequency);

    for (int rep = -1; rep < SAMPLES; ++rep) {
        HANDLE start = CreateEventW(NULL, TRUE, FALSE, NULL);
        if (!start)
            return 12;
        TSTree *trees[PARTS] = {0};
        HANDLE threads[WORKERS];
        Worker workers[WORKERS] = {0};
        for (int index = 0; index < WORKERS; ++index) {
            workers[index].start = start;
            workers[index].first_part = index;
            workers[index].trees = trees;
            threads[index] = CreateThread(NULL, 0, parse_parts, &workers[index], 0, NULL);
            if (!threads[index])
                return 13;
        }
        LARGE_INTEGER begin;
        QueryPerformanceCounter(&begin);
        if (!SetEvent(start) || WaitForMultipleObjects(WORKERS, threads, TRUE, INFINITE) != WAIT_OBJECT_0)
            return 14;
        uint64_t cycles = 0;
        int64_t ended = 0;
        for (int index = 0; index < WORKERS; ++index) {
            DWORD code;
            if (!GetExitCodeThread(threads[index], &code) || code)
                return 15;
            cycles += workers[index].cycles;
            if (workers[index].ended > ended)
                ended = workers[index].ended;
            CloseHandle(threads[index]);
        }
        CloseHandle(start);
        uint64_t hash = UINT64_C(14695981039346656037);
        uint32_t nodes = 0;
        for (int part = 0; part < PARTS; ++part) {
            if (ts_node_has_error(ts_tree_root_node(trees[part])))
                return 16;
            hash = fingerprint(hash, ts_tree_root_node(trees[part]), &nodes);
            ts_tree_delete(trees[part]);
        }
        if (rep >= 0)
            printf("%d,%" PRIu64 ",%.3f,%" PRIu32 ",%016" PRIx64 "\n",
                rep, cycles, 1000.0 * (ended - begin.QuadPart) / frequency.QuadPart, nodes, hash);
    }
    return 0;
}
