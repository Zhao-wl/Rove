#include "language.h"
#include <stdio.h>

extern const TSLanguage *tree_sitter_c_sharp(void);

int main(void) {
    const TSLanguage *language = tree_sitter_c_sharp();
    if (language->small_parse_table != rove_csharp_packed_identity) return 2;
    unsigned checked = 0;
    for (TSStateId state = language->large_state_count; state < language->state_count; state++) {
        for (TSSymbol symbol = 0; symbol < language->symbol_count; symbol++) {
            uint16_t original = ts_language_lookup_unpacked(language, state, symbol);
            uint16_t packed = ts_language_lookup(language, state, symbol);
            if (original != packed) {
                fprintf(stderr, "state=%u symbol=%u original=%u packed=%u\n", state, symbol, original, packed);
                return 3;
            }
            checked++;
        }
    }
    printf("verified=%u\n", checked);
    return checked == 2097210 ? 0 : 4;
}
