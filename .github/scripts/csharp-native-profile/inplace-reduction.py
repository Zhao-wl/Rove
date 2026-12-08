from pathlib import Path
import sys

directory = Path(sys.argv[1])

def rewrite(name, edits):
    path = directory / name
    text = path.read_text(encoding="utf-8")
    for old, new in edits:
        assert text.count(old) == 1, (name, old, text.count(old))
        text = text.replace(old, new)
    path.write_text(text, encoding="utf-8", newline="\n")

stack_entry = "StackSliceArray ts_stack_pop_count(Stack *self, StackVersion version, uint32_t count) {"
rewrite("stack.c", [
    (stack_entry, """// Preserve the existing head metadata just as a successful reduction followed
// by renumbering would. Retain the predecessor before releasing its old owner.
static void ts_stack__replace_reduction_head(Stack *self, StackHead *head, StackNode *node) {
  StackNode *previous = head->node;
  stack_node_retain(node);
  head->node = node;
  stack_node_release(previous, &self->node_pool, self->subtree_pool);
}

static StackSliceArray ts_stack__pop_count(
  Stack *self, StackVersion version, uint32_t count, bool *used_in_place
) {"""),
    ("""    ts_stack__add_slice(self, version, node, &subtrees);
    return self->slices;
  }

general:
  return stack__iter(self, version, pop_count_callback, &count, (int)count);
}""", """    StackHead *head = array_get(&self->heads, version);
    if (used_in_place && self->heads.size == 1 && head->status == StackStatusActive &&
        !head->lookahead_when_paused.ptr && !head->summary &&
        head->node->state != ERROR_STATE && node->state != ERROR_STATE &&
        head->node->error_cost == 0 && node->error_cost == 0) {
      ts_stack__replace_reduction_head(self, head, node);
      StackSlice slice = {subtrees, version};
      array_push(&self->slices, slice);
      *used_in_place = true;
    } else {
      ts_stack__add_slice(self, version, node, &subtrees);
    }
    return self->slices;
  }

general:
  return stack__iter(self, version, pop_count_callback, &count, (int)count);
}

StackSliceArray ts_stack_pop_count(Stack *self, StackVersion version, uint32_t count) {
  return ts_stack__pop_count(self, version, count, NULL);
}

StackSliceArray ts_stack_pop_reduction(
  Stack *self, StackVersion version, uint32_t count, bool *used_in_place
) {
  return ts_stack__pop_count(self, version, count, used_in_place);
}"""),
])
rewrite("stack.h", [
    ("StackSliceArray ts_stack_pop_count(Stack *self, StackVersion version, uint32_t count);",
     """StackSliceArray ts_stack_pop_count(Stack *self, StackVersion version, uint32_t count);

StackSliceArray ts_stack_pop_reduction(
  Stack *self, StackVersion version, uint32_t count, bool *used_in_place
);"""),
])
rewrite("parser.c", [
    ("""  bool is_fragile,
  bool end_of_non_terminal_extra
) {
  uint32_t initial_version_count""", """  bool is_fragile,
  bool end_of_non_terminal_extra,
  bool allow_in_place
) {
  uint32_t initial_version_count"""),
    ("""  StackSliceArray pop = ts_stack_pop_count(self->stack, version, count);
  uint32_t removed_version_count = 0;""", """  bool used_in_place = false;
  StackSliceArray pop = allow_in_place
    ? ts_stack_pop_reduction(self->stack, version, count, &used_in_place)
    : ts_stack_pop_count(self->stack, version, count);
  uint32_t removed_version_count = 0;"""),
    ("""  // Return the first new stack version that was created.
  return ts_stack_version_count(self->stack) > initial_version_count""", """  // This is already the active version if the linear pop reused its head.
  if (used_in_place) return version;
  // Return the first new stack version that was created.
  return ts_stack_version_count(self->stack) > initial_version_count"""),
    ("""        action.dynamic_precedence, action.production_id,
        true, false
      );""", """        action.dynamic_precedence, action.production_id,
        true, false, false
      );"""),
    ("""          StackVersion reduction_version = ts_parser__reduce(
            self, version, action.reduce.symbol, action.reduce.child_count,
            action.reduce.dynamic_precedence, action.reduce.production_id,
            is_fragile, end_of_non_terminal_extra
          );""", """          // Only a fresh, unambiguous parse can replace the active stack
          // version before returning to the action loop.
          bool allow_in_place = !is_fragile && !end_of_non_terminal_extra &&
            !self->has_error && !self->old_tree.ptr &&
            !self->lexer.logger.log && !self->dot_graph_file;
          StackVersion reduction_version = ts_parser__reduce(
            self, version, action.reduce.symbol, action.reduce.child_count,
            action.reduce.dynamic_precedence, action.reduce.production_id,
            is_fragile, end_of_non_terminal_extra, allow_in_place
          );"""),
])
