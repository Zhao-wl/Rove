/* Compare two dequeue orders while keeping the eight original included ranges. */
#define main parse_example_main
#include "parse.c"
#undef main
#include <string.h>

enum { WORKERS = 4, MODES = 2, SAMPLES = 16 };

typedef struct {
    int part;
    DWORD thread;
    int64_t claimed;
    int64_t parse_start;
    int64_t parse_end;
    ULONG64 cycles;
    TSTree *tree;
} Record;

typedef struct {
    HANDLE start;
    volatile LONG next;
    int order[PARTS];
    Record records[PARTS];
} Trial;

static int64_t now(void) {
    LARGE_INTEGER counter;
    QueryPerformanceCounter(&counter);
    return counter.QuadPart;
}

static DWORD WINAPI run_worker(LPVOID context) {
    Trial *trial = context;
    if (WaitForSingleObject(trial->start, INFINITE) != WAIT_OBJECT_0)
        return 1;
    for (;;) {
        LONG slot = InterlockedIncrement(&trial->next) - 1;
        if (slot >= PARTS)
            return 0;
        Record *record = &trial->records[slot];
        record->claimed = now();
        record->part = trial->order[slot];
        record->thread = GetCurrentThreadId();
        TSParser *parser = ts_parser_new();
        if (!parser || !ts_parser_set_language(parser, tree_sitter_c_sharp()) ||
            !ts_parser_set_included_ranges(parser, ranges[record->part], 3))
            return 2;
        ULONG64 before, after;
        if (!QueryThreadCycleTime(GetCurrentThread(), &before))
            return 3;
        record->parse_start = now();
        record->tree = ts_parser_parse_string(parser, NULL, source, BUFSIZE);
        record->parse_end = now();
        if (!QueryThreadCycleTime(GetCurrentThread(), &after))
            return 4;
        record->cycles = after - before;
        ts_parser_delete(parser);
        if (!record->tree)
            return 5;
    }
}

static uint32_t part_bytes(int part) {
    return ranges[part][1].end_byte - ranges[part][1].start_byte;
}

static void order_parts(Trial *trial, int largest_first) {
    for (int part = 0; part < PARTS; ++part) {
        int slot = part;
        while (largest_first && slot > 0 && part_bytes(part) > part_bytes(trial->order[slot - 1])) {
            trial->order[slot] = trial->order[slot - 1];
            --slot;
        }
        trial->order[slot] = part;
    }
}

static int load_input(void) {
    FILE *fixture = NULL, *positions = NULL;
    if (fopen_s(&fixture, "sample.cs", "rb") || fopen_s(&positions, "ranges.txt", "r"))
        return 1;
    if (fread(source, 1, sizeof source, fixture) != BUFSIZE || !feof(fixture))
        return 2;
    for (int row = 0; row < ROWS; ++row) {
        unsigned a, b, sr, sc, er, ec;
        if (fscanf_s(positions, "%u %u %u %u %u %u", &a, &b, &sr, &sc, &er, &ec) != 6)
            return 3;
        ranges[row / 3][row % 3] = (TSRange){
            .start_point = {sr, sc}, .end_point = {er, ec}, .start_byte = a, .end_byte = b,
        };
    }
    fclose(fixture);
    fclose(positions);
    return 0;
}

static int run_trial(int repetition, int mode, int64_t frequency) {
    Trial trial = {0};
    trial.start = CreateEventW(NULL, TRUE, FALSE, NULL);
    if (!trial.start)
        return 1;
    order_parts(&trial, mode);
    HANDLE threads[WORKERS];
    for (int index = 0; index < WORKERS; ++index) {
        threads[index] = CreateThread(NULL, 0, run_worker, &trial, 0, NULL);
        if (!threads[index])
            return 2;
    }
    const int64_t start = now();
    if (!SetEvent(trial.start) || WaitForMultipleObjects(WORKERS, threads, TRUE, INFINITE) != WAIT_OBJECT_0)
        return 3;
    const int64_t end = now();
    for (int index = 0; index < WORKERS; ++index) {
        DWORD code;
        if (!GetExitCodeThread(threads[index], &code) || code)
            return 4;
        CloseHandle(threads[index]);
    }
    CloseHandle(trial.start);

    TSTree *trees[PARTS] = {0};
    for (int slot = 0; slot < PARTS; ++slot) {
        Record *record = &trial.records[slot];
        if (!record->tree || trees[record->part] || !record->cycles)
            return 5;
        trees[record->part] = record->tree;
    }
    uint64_t fingerprint_value = UINT64_C(14695981039346656037);
    uint32_t nodes = 0;
    for (int part = 0; part < PARTS; ++part) {
        TSNode root = ts_tree_root_node(trees[part]);
        if (ts_node_has_error(root))
            return 6;
        fingerprint_value = fingerprint(fingerprint_value, root, &nodes);
        ts_tree_delete(trees[part]);
    }
    if (repetition < 0)
        return 0;
    for (int slot = 0; slot < PARTS; ++slot) {
        const Record *record = &trial.records[slot];
        printf("%d,%d,%d,%d,%lu,%" PRIu32 ",%" PRId64 ",%" PRId64
               ",%" PRId64 ",%" PRId64 ",%" PRId64 ",%" PRIu64 ",%" PRIu32 ",%016" PRIx64 "\n",
            repetition, mode, slot, record->part, record->thread, part_bytes(record->part),
            frequency, end - start, record->claimed - start, record->parse_start - start,
            record->parse_end - start, (uint64_t)record->cycles, nodes, fingerprint_value);
    }
    return 0;
}

int main(void) {
    if (load_input())
        return 1;
    LARGE_INTEGER frequency;
    if (!QueryPerformanceFrequency(&frequency))
        return 2;
    for (int mode = 0; mode < MODES; ++mode) {
        if (run_trial(-1, mode, frequency.QuadPart))
            return 3;
    }
    puts("trial,arm,slot,part,thread,bytes,frequency,whole_ticks,claim_ticks,begin_ticks,end_ticks,parse_cycles,nodes,fingerprint");
    const int order[] = {0, 1, 1, 0, 1, 0, 0, 1};
    for (int sample = 0; sample < SAMPLES; ++sample) {
        if (run_trial(sample, order[sample % 8], frequency.QuadPart))
            return 4;
    }
    return 0;
}

