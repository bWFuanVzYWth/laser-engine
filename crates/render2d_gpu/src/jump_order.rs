//! 扫描线的秩序列。每个活动边占一个 AVL 节点，子树记录大小，按秩交换无需修改树形。
type Link = Option<Box<Node>>;
struct Node {
    id: usize,
    child: [Link; 2],
    size: usize,
    height: i32,
}
fn size(t: &Link) -> usize {
    t.as_ref().map_or(0, |n| n.size)
}
fn height(t: &Link) -> i32 {
    t.as_ref().map_or(0, |n| n.height)
}
impl Node {
    fn update(&mut self) {
        self.size = 1 + size(&self.child[0]) + size(&self.child[1]);
        self.height = 1 + height(&self.child[0]).max(height(&self.child[1]));
    }
}
fn rotate(tree: &mut Link, k: usize) {
    let mut a = tree.take().unwrap();
    let mut b = a.child[k].take().unwrap();
    a.child[k] = b.child[1 - k].take();
    a.update();
    b.child[1 - k] = Some(a);
    b.update();
    *tree = Some(b);
}
fn balance(t: &mut Link) {
    let n = t.as_mut().unwrap();
    n.update();
    let diff = height(&n.child[1]) - height(&n.child[0]);
    if diff.abs() > 1 {
        let k = usize::from(diff > 0);
        let c = n.child[k].as_ref().unwrap();
        if height(&c.child[1 - k]) > height(&c.child[k]) {
            rotate(&mut n.child[k], 1 - k)
        }
        rotate(t, k);
    }
}
fn insert(t: &mut Link, i: usize, id: usize) {
    if let Some(n) = t {
        let left = size(&n.child[0]);
        if i <= left {
            insert(&mut n.child[0], i, id)
        } else {
            insert(&mut n.child[1], i - left - 1, id)
        }
        balance(t)
    } else {
        *t = Some(Box::new(Node {
            id,
            child: [None, None],
            size: 1,
            height: 1,
        }));
    }
}
fn remove(t: &mut Link, i: usize) -> usize {
    let n = t.as_mut().unwrap();
    let left = size(&n.child[0]);
    let old = if i < left {
        remove(&mut n.child[0], i)
    } else if i > left {
        remove(&mut n.child[1], i - left - 1)
    } else {
        let old = n.id;
        if n.child[1].is_none() {
            *t = n.child[0].take();
            return old;
        }
        n.id = remove(&mut n.child[1], 0);
        old
    };
    balance(t);
    old
}
#[derive(Default)]
pub(super) struct Order(Link);
impl Order {
    pub(super) fn rank(&self, mut before: impl FnMut(usize) -> bool) -> usize {
        let mut t = &self.0;
        let mut count = 0;
        while let Some(n) = t {
            let k = before(n.id);
            if k {
                count += 1 + size(&n.child[0])
            }
            t = &n.child[usize::from(k)];
        }
        count
    }
    pub(super) fn get(&self, mut i: usize) -> Option<usize> {
        let mut t = &self.0;
        while let Some(n) = t {
            let left = size(&n.child[0]);
            if i == left {
                return Some(n.id);
            }
            if i < left {
                t = &n.child[0]
            } else {
                i -= left + 1;
                t = &n.child[1]
            }
        }
        None
    }
    // 相邻边交换只更改载荷，保持秩和树高，不触发分配或旋转。
    pub(super) fn replace(&mut self, mut i: usize, id: usize) {
        let mut t = &mut self.0;
        loop {
            let n = t.as_mut().unwrap();
            let left = size(&n.child[0]);
            if i == left {
                n.id = id;
                return;
            }
            let side = usize::from(i > left);
            if side != 0 {
                i -= left + 1;
            }
            t = &mut n.child[side];
        }
    }
    pub(super) fn insert(&mut self, i: usize, id: usize) {
        insert(&mut self.0, i, id)
    }
    pub(super) fn remove(&mut self, i: usize) -> usize {
        remove(&mut self.0, i)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ranks_survive_rotations() {
        let mut t = Order::default();
        for i in 0..4096 {
            let id = i * 2347 % 4096;
            t.insert(t.rank(|j| j < id), id);
        }
        assert!(height(&t.0) < 19);
        for i in (0..4096).rev() {
            assert_eq!(t.get(i), Some(i));
            assert_eq!(t.remove(i), i);
        }
    }
}
