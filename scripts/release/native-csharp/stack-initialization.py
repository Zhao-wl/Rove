from pathlib import Path
import sys

path = Path(sys.argv[1])
source = path.read_text()
old = """  *node = (StackNode) {
    .ref_count = 1,
    .link_count = 0,
    .state = state
  };
"""
new = """  // Links beyond link_count are only read after stack_node_add_link fills them.
  node->ref_count = 1;
  node->state = state;
"""
assert source.count(old) == 1
source = source.replace(old, new)
old = """  } else {
    node->position = length_zero();
    node->error_cost = 0;
  }
"""
new = """  } else {
    node->link_count = 0;
    // The error-cost query can inspect slot zero even on an empty stack node.
    node->links[0] = (StackLink) {0};
    node->position = length_zero();
    node->error_cost = 0;
    node->node_count = 0;
    node->dynamic_precedence = 0;
  }
"""
assert source.count(old) == 1
path.write_text(source.replace(old, new), newline="\n")
