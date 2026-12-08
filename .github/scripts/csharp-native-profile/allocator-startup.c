#include <mimalloc.h>
#include <tree_sitter/api.h>

#pragma comment(lib, "advapi32.lib")
#pragma comment(lib, "bcrypt.lib")
#pragma comment(lib, "psapi.lib")
#pragma comment(lib, "shell32.lib")
#pragma comment(lib, "user32.lib")

void rove_diag_use_mimalloc(void) {
    ts_set_allocator(mi_malloc, mi_calloc, mi_realloc, mi_free);
}
