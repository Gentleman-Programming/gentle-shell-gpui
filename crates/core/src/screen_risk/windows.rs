//! Windows pointer refinement policy, independent of the UI Automation client.

use super::{Element, Role, risky_click};

const MAX_DEPTH: usize = 8;
const MAX_CHILDREN: usize = 64;

/// Refine a container hit, keeping the original hit and its ancestors. Child
/// enumeration and bounds use `Some(None)` for end-of-list and offscreen,
/// respectively; `None` is a failed read. `read_hit` must reject foreign nodes
/// and indicate whether the node is a recognized UIA control.
pub fn refine_container<N>(
    mut root: N,
    original: Vec<Element>,
    point: [i32; 2],
    mut next_child: impl FnMut(&N, Option<&N>) -> Option<Option<N>>,
    mut visible_bounds: impl FnMut(&N) -> Option<Option<[i32; 4]>>,
    mut read_hit: impl FnMut(&N) -> Option<(Element, bool)>,
) -> Option<Vec<Element>> {
    if original.first()?.role != Role::Container || !contains(visible_bounds(&root)?, point)? {
        return None;
    }
    let mut path = Vec::new();
    let mut resolved = false;
    let mut remaining = MAX_CHILDREN;
    loop {
        let mut hit = None;
        let mut next = next_child(&root, None)?;
        while let Some(child) = next {
            remaining = remaining.checked_sub(1)?;
            let covers = contains(visible_bounds(&child)?, point)?;
            if covers && hit.is_some() {
                return None;
            }
            // Even after finding a hit, look for overlapping siblings. End of
            // list is required to prove uniqueness at this level.
            next = next_child(&root, Some(&child))?;
            if covers {
                hit = Some(child);
            }
        }
        let Some(child) = hit else { break };
        if path.len() == MAX_DEPTH {
            return None;
        }
        let (element, known) = read_hit(&child)?;
        resolved = known && !element.label.is_empty();
        // Keep the hit first: a text child can name an otherwise unnamed
        // button. Stop before a deeper read can erase a detected risk.
        path.insert(0, element);
        if risky_click(&path).is_some() {
            resolved = true;
            break;
        }
        root = child;
    }
    if !resolved {
        return None;
    }
    path.extend(original);

    Some(path)
}

fn contains(bounds: Option<[i32; 4]>, [x, y]: [i32; 2]) -> Option<bool> {
    let Some([left, top, right, bottom]) = bounds else {
        return Some(false);
    };
    // A visible node without usable bounds cannot be ruled out.
    if left >= right || top >= bottom {
        return None;
    }
    Some((left..right).contains(&x) && (top..bottom).contains(&y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::parse_args;
    use crate::screen_risk::{Risk, Role, op_risk};

    const HERE: [i32; 4] = [-10, 0, 10, 20];
    const POINT: [i32; 2] = [-1, 10];

    #[derive(Clone, Copy)]
    struct Node<'a> {
        role: Role,
        label: &'a str,
        children: &'a [usize],
        bounds: Option<[i32; 4]>,
        concrete: bool,
        owned: bool,
    }

    impl Node<'_> {
        fn element(&self) -> Element {
            Element {
                role: self.role,
                label: self.label.into(),
            }
        }
    }

    fn node<'a>(role: Role, label: &'a str, children: &'a [usize]) -> Node<'a> {
        Node {
            role,
            label,
            children,
            bounds: Some(HERE),
            concrete: matches!(role, Role::Button | Role::TextField),
            owned: true,
        }
    }

    fn risk(chain: Option<&[Element]>) -> Option<Risk> {
        let click = parse_args(&["click".into(), "1".into(), "10".into(), "10".into()]).unwrap();
        op_risk(&click, chain, None)
    }

    fn resolve(
        nodes: &[Node<'_>],
        ancestors: &[Element],
        failed_sibling: Option<usize>,
    ) -> Option<Vec<Element>> {
        let mut chain = vec![nodes[0].element()];
        chain.extend_from_slice(ancestors);
        refine_container(
            0,
            chain,
            POINT,
            |parent, previous| {
                let children = nodes[*parent].children;
                let index = match previous {
                    None => 0,
                    Some(previous) => {
                        if failed_sibling == Some(*previous) {
                            return None;
                        }
                        children.iter().position(|id| id == previous)? + 1
                    }
                };
                Some(children.get(index).copied())
            },
            |node| Some(nodes[*node].bounds),
            |node| {
                let node = &nodes[*node];
                node.owned.then(|| (node.element(), node.concrete))
            },
        )
    }

    #[test]
    fn taskbar_pane_recovers_only_the_control_at_the_point() {
        // Unnamed taskbar pane. The adjacent button ends exactly at the point;
        // another overlapping raw child is offscreen.
        let taskbar = [
            node(Role::Container, "", &[1, 2, 3]),
            Node {
                bounds: Some([-30, 0, -1, 20]),
                ..node(Role::Button, "Delete", &[])
            },
            node(Role::Button, "Google Chrome", &[]),
            Node {
                bounds: None,
                ..node(Role::Button, "Send", &[])
            },
        ];
        let chain = resolve(&taskbar, &[], None).unwrap();
        assert_eq!(chain, [taskbar[2].element(), taskbar[0].element()]);
        assert_eq!(risk(Some(&chain)), None);
    }

    #[test]
    fn web_group_recovers_a_nested_edit_at_the_point() {
        // Unnamed web group, with nested raw groups and an edit at the point.
        let google = [
            node(Role::Container, "", &[1]),
            node(Role::Container, "", &[2]),
            node(Role::Container, "", &[3]),
            node(Role::TextField, "Search", &[]),
        ];
        let document = node(Role::TextField, "Google", &[]).element();
        let chain = resolve(&google, std::slice::from_ref(&document), None).unwrap();
        assert_eq!(
            chain,
            [
                google[3].element(),
                google[2].element(),
                google[1].element(),
                google[0].element(),
                document,
            ]
        );
        assert_eq!(risk(Some(&chain)), None);
    }

    #[test]
    fn refined_clicks_preserve_risk_on_the_control_and_its_context() {
        let mut nodes = [
            node(Role::Container, "", &[1]),
            node(Role::Button, "Pay now", &[]),
        ];
        let chain = resolve(&nodes, &[], None).unwrap();
        assert_eq!(
            risk(Some(&chain)),
            Some(Risk::Press {
                role: Role::Button,
                label: "Pay now".into(),
            })
        );

        // A text child below the button must not erase the detected action.
        let with_text = [
            nodes[0],
            node(Role::Button, "Pay now", &[2]),
            node(Role::Other, "", &[]),
        ];
        assert_eq!(
            risk(resolve(&with_text, &[], None).as_deref()),
            risk(Some(&chain))
        );

        // A nearer harmless control must not mask known risk in its context.
        nodes[1].label = "Continue";
        nodes[0].label = "Delete account";
        assert_eq!(
            risk(resolve(&nodes, &[], None).as_deref()),
            Some(Risk::Press {
                role: Role::Container,
                label: "Delete account".into()
            })
        );
        nodes[0].label = "";
        let ancestor = node(Role::Button, "Send", &[]).element();
        assert_eq!(
            risk(resolve(&nodes, &[ancestor], None).as_deref()),
            Some(Risk::Press {
                role: Role::Button,
                label: "Send".into()
            })
        );
    }

    #[test]
    fn raw_text_inside_an_unnamed_send_button_keeps_the_risk() {
        let nodes = [
            node(Role::Container, "", &[1]),
            node(Role::Button, "", &[2]),
            node(Role::Other, "Send", &[]),
        ];
        let chain = resolve(&nodes, &[], None).unwrap_or_else(|| vec![nodes[0].element()]);
        assert_eq!(
            risk(Some(&chain)),
            Some(Risk::Press {
                role: Role::Button,
                label: "Send".into(),
            })
        );
    }

    #[test]
    fn unresolved_or_incomplete_hits_are_unreadable_not_risky() {
        let root = node(Role::Container, "", &[1]);
        let button = node(Role::Button, "Open", &[]);
        for hit in [
            node(Role::Container, "Custom", &[]),
            node(Role::Other, "Text", &[]),
            Node {
                concrete: false,
                ..node(Role::TextField, "Document", &[])
            },
            Node {
                bounds: None,
                ..button
            },
            Node {
                owned: false,
                ..button
            },
            node(Role::Button, "", &[]),
        ] {
            let chain = resolve(&[root, hit], &[], None);
            assert!(chain.is_none());
            assert_eq!(risk(chain.as_deref()), Some(Risk::Unreadable));
        }
        assert_eq!(
            risk(resolve(&[root, button], &[], Some(1)).as_deref()),
            Some(Risk::Unreadable)
        );
        let unknown_inner = [
            root,
            node(Role::Button, "Open", &[2]),
            node(Role::Other, "", &[]),
        ];
        let branching = node(Role::Container, "", &[1, 2]);
        let overlap = [branching, button, node(Role::Other, "", &[])];
        let unmeasurable = [
            branching,
            button,
            Node {
                bounds: Some([0; 4]),
                ..node(Role::Other, "", &[])
            },
        ];
        let cycle = [node(Role::Container, "", &[0])];
        for tree in [&unknown_inner[..], &overlap, &unmeasurable, &cycle] {
            assert_eq!(
                risk(resolve(tree, &[], None).as_deref()),
                Some(Risk::Unreadable)
            );
        }
    }

    #[test]
    fn exhausting_the_sibling_budget_does_not_accept_an_early_match() {
        let siblings: Vec<_> = (1..=65).collect();
        let mut tree = vec![
            Node {
                bounds: None,
                ..node(Role::Other, "", &[])
            };
            66
        ];
        tree[0] = node(Role::Container, "", &siblings);
        tree[1] = node(Role::Button, "Open", &[]);
        assert_eq!(resolve(&tree, &[], None), None);
    }
}
