#include "language.h"
#include "subtree.h"

// C# fold candidates only need byte offsets. A child starts at its parent's
// offset, followed by preceding siblings' sizes and its own padding.
typedef struct {
  const Subtree *next;
  const Subtree *end;
  const TSSymbol *aliases;
  uint32_t start;
  uint32_t structural_index;
} RoveFoldFrame;

typedef void (*RoveFoldEmit)(void *, uint32_t, uint32_t);
typedef bool (*RoveFoldCancelled)(void *);

static RoveFoldFrame rove_fold_frame(const TSLanguage *language, Subtree tree, uint32_t start) {
  const Subtree *children = ts_subtree_children(tree);
  return (RoveFoldFrame) {
    .next = children,
    .end = children + ts_subtree_child_count(tree),
    .aliases = ts_language_alias_sequence(language, tree.ptr->production_id),
    .start = start,
  };
}

static void rove_emit_fold(
  TSSymbol kind, uint32_t start, uint32_t end, const bool *kinds, size_t kind_count,
  void *user, RoveFoldEmit emit
) {
  if (kind < kind_count && kinds[kind]) emit(user, start, end);
}

// Return 0 on completion, 1 when the cursor should handle a deeper tree, and
// 2 when cancelled. The caller owns and may discard the partial output.
int rove_multiline_folds(
  TSNode root, const bool *kinds, size_t kind_count, void *user,
  RoveFoldEmit emit, RoveFoldCancelled cancelled
) {
  const TSLanguage *language = ts_node_language(root);
  const Subtree tree = *(const Subtree *)root.id;
  Length root_size = ts_subtree_size(tree);
  if (!root_size.extent.row) return 0;
  uint32_t root_start = ts_node_start_byte(root);
  rove_emit_fold(ts_node_symbol(root), root_start, root_start + root_size.bytes,
                 kinds, kind_count, user, emit);
  if (!ts_subtree_child_count(tree)) return 0;

  RoveFoldFrame frames[128];
  frames[0] = rove_fold_frame(language, tree, root_start);
  size_t depth = 1;
  uint32_t steps = 0;
  while (depth > 0) {
    RoveFoldFrame *frame = &frames[depth - 1];
    if (frame->next == frame->end) {
      depth--;
      continue;
    }
    if (((++steps) & 511) == 0 && cancelled(user)) return 2;

    Subtree child = *frame->next++;
    Length size = ts_subtree_size(child);
    uint32_t start = frame->start;
    uint32_t end = start + size.bytes;
    if (frame->next < frame->end) {
      frame->start = end + ts_subtree_padding(*frame->next).bytes;
    }
    TSSymbol alias = 0;
    if (frame->aliases && !ts_subtree_extra(child)) {
      alias = frame->aliases[frame->structural_index++];
    }

    // Tree-sitter sees only LF. The Rust caller proves the editor uses those
    // same line boundaries before allowing this shortcut.
    if (!size.extent.row) continue;
    if (alias || ts_subtree_visible(child)) {
      TSSymbol symbol = alias ? alias : ts_subtree_symbol(child);
      TSSymbol kind = ts_language_public_symbol(language, symbol);
      rove_emit_fold(kind, start, end, kinds, kind_count, user, emit);
    } else if (!ts_subtree_visible_child_count(child)) {
      continue;
    }
    if (ts_subtree_child_count(child)) {
      if (depth == sizeof(frames) / sizeof(frames[0])) return 1;
      frames[depth++] = rove_fold_frame(language, child, start);
    }
  }
  return 0;
}
