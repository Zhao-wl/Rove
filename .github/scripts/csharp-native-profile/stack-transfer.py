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
    (stack_entry, """// All popped nodes have one incoming reference, from the head or from the
// preceding popped node. Move each link's subtree reference to the child
// array and transfer the final predecessor reference to the head.
static void ts_stack__transfer_reduction_children(
  Stack *self, StackHead *head, StackNode *predecessor, StackNode **popped, uint32_t count
) {
  head->node = predecessor;
  uint32_t i = 0;
  uint32_t available = MAX_NODE_POOL_SIZE - self->node_pool.size;
  for (; i < count && i < available; i++) {
    // The node pool reserves MAX_NODE_POOL_SIZE on construction.
    self->node_pool.contents[self->node_pool.size++] = popped[i];
  }
  for (; i < count; i++) ts_free(popped[i]);
}

static StackSliceArray ts_stack__pop_count(
  Stack *self, StackVersion version, uint32_t count, bool *used_in_place
) {"""),
    ("""    StackNode *node = array_get(&self->heads, version)->node;
    for (uint32_t i = count; i > 0; i--) {
      if (node->link_count != 1) goto general;
      StackLink link = node->links[0];
      if (!link.subtree.ptr || ts_subtree_extra(link.subtree)) goto general;
      children[i - 1] = link.subtree;
      node = link.node;
    }

    SubtreeArray subtrees = array_new();
    array_reserve(&subtrees, (uint32_t)ts_subtree_alloc_size(count) / sizeof(Subtree));
    for (uint32_t i = 0; i < count; i++) {
      ts_subtree_retain(children[i]);
      subtrees.contents[i] = children[i];
    }
    subtrees.size = count;
    array_clear(&self->slices);
    array_clear(&self->iterators);
    ts_stack__add_slice(self, version, node, &subtrees);
    return self->slices;
  }

general:
  return stack__iter(self, version, pop_count_callback, &count, (int)count);
}""", """    StackHead *head = array_get(&self->heads, version);
    StackNode *node = head->node;
    bool exclusive = used_in_place && self->heads.size == 1 &&
      head->status == StackStatusActive && !head->lookahead_when_paused.ptr &&
      !head->summary && node->state != ERROR_STATE && node->error_cost == 0;
    StackNode *popped[4];
    for (uint32_t i = count; i > 0; i--) {
      if (node->link_count != 1) goto general;
      StackLink link = node->links[0];
      if (!link.subtree.ptr || ts_subtree_extra(link.subtree)) goto general;
      children[i - 1] = link.subtree;
      popped[count - i] = node;
      exclusive = exclusive && node->ref_count == 1 && !link.is_pending;
      node = link.node;
    }

    bool transfer = exclusive && node->state != ERROR_STATE && node->error_cost == 0;
    SubtreeArray subtrees = array_new();
    array_reserve(&subtrees, (uint32_t)ts_subtree_alloc_size(count) / sizeof(Subtree));
    for (uint32_t i = 0; i < count; i++) {
      if (!transfer) ts_subtree_retain(children[i]);
      subtrees.contents[i] = children[i];
    }
    subtrees.size = count;
    array_clear(&self->slices);
    array_clear(&self->iterators);

    if (transfer) {
      ts_stack__transfer_reduction_children(self, head, node, popped, count);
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
