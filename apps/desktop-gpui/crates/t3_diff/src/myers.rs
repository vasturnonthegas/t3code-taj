//! Myers' O(ND) line diff with an edit-length bound, as `jsdiff` runs it for tool-call edits.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Equal { old: usize, new: usize },
    Delete { old: usize },
    Insert { new: usize },
}

/// Edit script turning `a` into `b`, or `None` when it needs more than `max_edits` edits.
pub fn diff<T: PartialEq>(a: &[T], b: &[T], max_edits: usize) -> Option<Vec<Op>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let max = (n + m).min(max_edits as isize);
    let offset = max + 1;
    let mut v = vec![0isize; 2 * offset as usize + 1];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let mut found = None;
    'outer: for d in 0..=max {
        trace.push(v.clone());
        let mut k = -d;
        while k <= d {
            let index = (k + offset) as usize;
            let mut x = if k == -d || (k != d && v[index - 1] < v[index + 1]) {
                v[index + 1]
            } else {
                v[index - 1] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[index] = x;
            if x >= n && y >= m {
                found = Some(d);
                break 'outer;
            }
            k += 2;
        }
    }
    let d_final = found?;
    let mut ops = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (0..=d_final).rev() {
        let v = &trace[d as usize];
        let at = |k: isize| v[(k + offset) as usize];
        let k = x - y;
        let prev_k = if k == -d || (k != d && at(k - 1) < at(k + 1)) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = at(prev_k);
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            ops.push(Op::Equal {
                old: x as usize,
                new: y as usize,
            });
        }
        if d > 0 {
            if x == prev_x {
                ops.push(Op::Insert {
                    new: prev_y as usize,
                });
            } else {
                ops.push(Op::Delete {
                    old: prev_x as usize,
                });
            }
        }
        x = prev_x;
        y = prev_y;
    }
    ops.reverse();
    Some(ops)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(a: &[&str], b: &[&str], ops: &[Op]) -> Vec<String> {
        let mut out = Vec::new();
        for op in ops {
            match *op {
                Op::Equal { old, new } => {
                    assert_eq!(a[old], b[new]);
                    out.push(b[new].to_owned());
                }
                Op::Insert { new } => out.push(b[new].to_owned()),
                Op::Delete { .. } => {}
            }
        }
        out
    }

    #[test]
    fn scripts_rebuild_the_new_side() {
        let cases: [(&[&str], &[&str]); 6] = [
            (&[], &[]),
            (&["a"], &[]),
            (&[], &["a", "b"]),
            (&["a", "b", "c"], &["a", "x", "c"]),
            (
                &["a", "b", "c", "a", "b", "b", "a"],
                &["c", "b", "a", "b", "a", "c"],
            ),
            (&["x", "y"], &["x", "y"]),
        ];
        for (a, b) in cases {
            let ops = diff(a, b, 100).unwrap();
            assert_eq!(apply(a, b, &ops), b);
            let deletes = ops
                .iter()
                .filter(|op| matches!(op, Op::Delete { .. }))
                .count();
            let equals = ops
                .iter()
                .filter(|op| matches!(op, Op::Equal { .. }))
                .count();
            assert_eq!(deletes + equals, a.len());
        }
        let ops = diff(
            &["a", "b", "c", "a", "b", "b", "a"],
            &["c", "b", "a", "b", "a", "c"],
            100,
        );
        let edits = ops
            .unwrap()
            .iter()
            .filter(|op| !matches!(op, Op::Equal { .. }))
            .count();
        assert_eq!(edits, 5);
    }

    #[test]
    fn gives_up_past_the_edit_bound() {
        let a: Vec<String> = (0..50).map(|i| format!("a{i}")).collect();
        let b: Vec<String> = (0..50).map(|i| format!("b{i}")).collect();
        assert!(diff(&a, &b, 20).is_none());
        assert!(diff(&a, &b, 100).is_some());
    }
}
