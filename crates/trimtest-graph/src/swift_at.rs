//! A node together with where a walk met it. `Node::parent` and `Node::prev_sibling` search from the root of the tree on
//! every call, so asking them once per name makes a walk quadratic in deep or wide code (long sums, data tables).

use tree_sitter::Node;

#[derive(Clone, Copy)]
pub(crate) struct At<'t, 'u> {
    pub node: Node<'t>,
    /// The parent and its children, among which this node is number `index`. `None` where the walk started.
    up: Option<(&'u At<'t, 'u>, &'u [Node<'t>])>,
    index: usize,
}

pub(crate) fn children(n: Node) -> Vec<Node> {
    let mut c = n.walk();
    n.children(&mut c).collect()
}

impl<'t, 'u> At<'t, 'u> {
    pub fn start(node: Node<'t>) -> Self {
        At { node, up: None, index: 0 }
    }

    /// Child number `index` of this node, whose children are `kids`.
    pub fn child<'v>(&'v self, kids: &'v [Node<'t>], index: usize) -> At<'t, 'v> {
        At { node: kids[index], up: Some((self, kids)), index }
    }

    pub fn kind(&self) -> &'t str {
        self.node.kind()
    }

    pub fn parent(&self) -> Option<At<'t, 'u>> {
        match self.up {
            Some((up, _)) => Some(*up),
            None => self.node.parent().map(At::start),
        }
    }

    pub fn prev_sibling(&self) -> Option<Node<'t>> {
        match self.up {
            Some((_, kids)) => kids[..self.index].last().copied(),
            None => self.node.prev_sibling(),
        }
    }

    pub fn next_sibling(&self) -> Option<Node<'t>> {
        match self.up {
            Some((_, kids)) => kids.get(self.index + 1).copied(),
            None => self.node.next_sibling(),
        }
    }

    pub fn prev_named_sibling(&self) -> Option<Node<'t>> {
        match self.up {
            Some((_, kids)) => kids[..self.index].iter().rfind(|k| k.is_named()).copied(),
            None => self.node.prev_named_sibling(),
        }
    }

    pub fn next_named_sibling(&self) -> Option<Node<'t>> {
        match self.up {
            Some((_, kids)) => kids[self.index + 1..].iter().find(|k| k.is_named()).copied(),
            None => self.node.next_named_sibling(),
        }
    }
}
