from pathlib import Path
import sys

path = Path(sys.argv[1])
original = path.read_text()
entry = """StackSliceArray ts_stack_pop_count(Stack *self, StackVersion version, uint32_t count) {
  return stack__iter(self, version, pop_count_callback, &count, (int)count);
}"""
assert original.count(entry) == 1
replacement = """StackSliceArray ts_stack_pop_count(Stack *self, StackVersion version, uint32_t count) {
  // Small linear reductions need one slice and no iterator queue. Confirm
  // the whole path before taking any subtree references or changing the stack.
  Subtree children[4];
  if (count > 0 && count <= sizeof(children) / sizeof(*children)) {
    StackNode *node = array_get(&self->heads, version)->node;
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
}"""
path.write_text(original.replace(entry, replacement), newline="\n")

