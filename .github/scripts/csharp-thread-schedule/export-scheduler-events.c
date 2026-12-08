#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <evntrace.h>
#include <evntcons.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>

enum { MAX_TARGET_THREADS = 4096 };

static const GUID thread_provider = {0x3d6fa8d1, 0xfe05, 0x11d0,
    {0x9d, 0xda, 0x00, 0xc0, 0x4f, 0xd7, 0xba, 0x7c}};

typedef struct {
    uint32_t pid;
    uint32_t tids[MAX_TARGET_THREADS];
    size_t count;
    unsigned mismatched_layouts;
    unsigned switches;
    unsigned ready_events;
    unsigned lifecycle_events;
    FILE *out;
} Trace;

static int compare_u32(const void *left, const void *right) {
    const uint32_t a = *(const uint32_t *)left, b = *(const uint32_t *)right;
    return (a > b) - (a < b);
}

static int selected(const Trace *trace, uint32_t tid) {
    return bsearch(&tid, trace->tids, trace->count, sizeof(uint32_t), compare_u32) != NULL;
}

static uint32_t u32_at(const unsigned char *payload) {
    uint32_t value;
    memcpy(&value, payload, sizeof value);
    return value;
}

static void emit(Trace *trace, int64_t qpc, uint32_t tid, char kind,
                 unsigned core, unsigned state, unsigned reason) {
    fprintf(trace->out, "%" PRId64 ",%" PRIu32 ",%c,%u,%u,%u\n",
            qpc, tid, kind, core, state, reason);
}

static VOID WINAPI handle_event(PEVENT_RECORD record) {
    Trace *trace = record->UserContext;
    if (memcmp(&record->EventHeader.ProviderId, &thread_provider, sizeof thread_provider) != 0)
        return;
    const unsigned char *data = record->UserData;
    const size_t size = record->UserDataLength;
    const int64_t qpc = record->EventHeader.TimeStamp.QuadPart;
    const unsigned core = record->BufferContext.ProcessorNumber;

    /* Classic kernel thread event schemas: Thread start/end, CSwitch and ReadyThread. */
    switch (record->EventHeader.EventDescriptor.Opcode) {
    case 1:
    case 2:
        if (size < 8) { trace->mismatched_layouts++; return; }
        if (u32_at(data) == trace->pid) {
            const uint32_t tid = u32_at(data + 4);
            if (selected(trace, tid)) {
                char kind = record->EventHeader.EventDescriptor.Opcode == 1 ? 'S' : 'E';
                emit(trace, qpc, tid, kind, core, 0, 0);
                trace->lifecycle_events++;
            }
        }
        break;
    case 36: {
        if (size < 16) { trace->mismatched_layouts++; return; }
        const uint32_t next = u32_at(data), prior = u32_at(data + 4);
        if (next == prior) break;
        if (selected(trace, prior)) {
            emit(trace, qpc, prior, 'O', core, data[14], data[12]);
            trace->switches++;
        }
        if (selected(trace, next)) {
            emit(trace, qpc, next, 'I', core, 0, 0);
            trace->switches++;
        }
        break;
    }
    case 50:
        if (size < 4) { trace->mismatched_layouts++; return; }
        if (selected(trace, u32_at(data))) {
            emit(trace, qpc, u32_at(data), 'R', core, 0, 0);
            trace->ready_events++;
        }
        break;
    }
}

static int load_ids(Trace *trace, const wchar_t *file) {
    FILE *input = NULL;
    if (_wfopen_s(&input, file, L"r") != 0) return 0;
    uint32_t next;
    int status;
    while ((status = fscanf_s(input, "%" SCNu32, &next)) == 1) {
        if (!next || trace->count == MAX_TARGET_THREADS) {
            fclose(input);
            return 0;
        }
        trace->tids[trace->count++] = next;
    }
    fclose(input);
    if (status != EOF || !trace->count) return 0;
    qsort(trace->tids, trace->count, sizeof(uint32_t), compare_u32);
    for (size_t i = 1; i < trace->count; i++)
        if (trace->tids[i] == trace->tids[i - 1]) return 0;
    return 1;
}

int wmain(int argc, wchar_t **argv) {
    if (argc != 5) return 1;
    wchar_t *end;
    unsigned long pid = wcstoul(argv[2], &end, 10);
    Trace trace = {0};
    if (!pid || *end || !load_ids(&trace, argv[3]) ||
        _wfopen_s(&trace.out, argv[4], L"w") != 0) return 2;
    trace.pid = pid;

    EVENT_TRACE_LOGFILEW log = {0};
    log.LogFileName = argv[1];
    log.ProcessTraceMode = PROCESS_TRACE_MODE_EVENT_RECORD | PROCESS_TRACE_MODE_RAW_TIMESTAMP;
    log.EventRecordCallback = handle_event;
    log.Context = &trace;
    TRACEHANDLE handle = OpenTraceW(&log);
    if (handle == INVALID_PROCESSTRACE_HANDLE) {
        fprintf(stderr, "OpenTraceW error %lu\n", GetLastError());
        fclose(trace.out);
        return 3;
    }

    const LARGE_INTEGER frequency = log.LogfileHeader.PerfFreq;
    const ULONG clock = log.LogfileHeader.ReservedFlags;
    const ULONG lost = log.LogfileHeader.EventsLost;
    const ULONG buffers_lost = log.LogfileHeader.BuffersLost;
    fputs("qpc,tid,kind,core,state,reason\n", trace.out);
    ULONG result = ProcessTrace(&handle, 1, NULL, NULL);
    CloseTrace(handle);
    int write_failed = ferror(trace.out);
    fclose(trace.out);

    printf("{\"frequency\":%" PRId64 ",\"clockType\":%lu,\"eventsLost\":%lu,\"buffersLost\":%lu,"
           "\"kernelTransitions\":%u,\"readyEvents\":%u,\"lifecycleEvents\":%u,\"schemaErrors\":%u,"
           "\"targetPid\":%" PRIu32 ",\"targetThreads\":%zu}\n", frequency.QuadPart, clock,
           lost, buffers_lost, trace.switches, trace.ready_events, trace.lifecycle_events,
           trace.mismatched_layouts, trace.pid, trace.count);
    return result != ERROR_SUCCESS || write_failed || clock != 1 || frequency.QuadPart <= 0 ||
           lost || buffers_lost || log.EventsLost || trace.mismatched_layouts ||
           !trace.switches || !trace.lifecycle_events || !trace.ready_events ? 4 : 0;
}
