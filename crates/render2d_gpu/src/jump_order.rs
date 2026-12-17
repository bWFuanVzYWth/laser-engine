//! 扫描线的秩序列。AVL 内部节点只路由，叶子按秩紧密存放连续边号。
//! 最大移动量由叶容量限制。分裂与合并阈值错开，单次编辑只改变一层高度。
const BLOCK: usize = 256;
type Link = Option<Box<Node>>;
struct Node {
    ids: Vec<usize>,
    child: [Link; 2],
    size: usize,
    height: i32,
    last: usize,
}
fn leaf(ids: Vec<usize>) -> Box<Node> {
    Box::new(Node {
        size: ids.len(),
        last: *ids.last().unwrap(),
        ids,
        child: [None, None],
        height: 1,
    })
}
fn height(t: &Link) -> i32 {
    t.as_ref().map_or(0, |n| n.height)
}
impl Node {
    fn update(&mut self) {
        if let [Some(l), Some(r)] = &self.child {
            self.size = l.size + r.size;
            self.height = 1 + l.height.max(r.height);
            self.last = r.last;
        } else {
            self.size = self.ids.len();
            self.height = 1;
            self.last = *self.ids.last().unwrap();
        }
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
    let Some(n) = t else {
        *t = Some(leaf(vec![id]));
        return;
    };
    if let Some(left) = &n.child[0] {
        let pivot = left.size;
        if i <= pivot {
            insert(&mut n.child[0], i, id)
        } else {
            insert(&mut n.child[1], i - pivot, id)
        }
        balance(t);
    } else {
        if n.ids.len() == BLOCK {
            let mut right = n.ids.split_off(BLOCK / 2);
            let mut left = std::mem::take(&mut n.ids);
            if i <= left.len() {
                left.insert(i, id)
            } else {
                right.insert(i - left.len(), id)
            }
            n.child = [Some(leaf(left)), Some(leaf(right))];
        } else {
            n.ids.insert(i, id);
        }
        n.update();
    }
}
fn remove(t: &mut Link, i: usize) -> usize {
    let n = t.as_mut().unwrap();
    let Some(left) = &n.child[0] else {
        let id = n.ids.remove(i);
        if n.ids.is_empty() {
            *t = None;
        } else {
            n.update();
        }
        return id;
    };
    let pivot = left.size;
    let k = usize::from(i >= pivot);
    let old = remove(&mut n.child[k], i - k * pivot);
    if n.child[k].is_none() {
        *t = n.child[1 - k].take();
    } else if let [Some(l), Some(r)] = &mut n.child
        && l.height == 1
        && r.height == 1
        && l.size + r.size <= BLOCK / 2
    {
        l.ids.append(&mut r.ids);
        l.update();
        *t = n.child[0].take();
    } else {
        balance(t);
    }
    old
}
#[derive(Default)]
pub(super) struct Order(Link);
impl Order {
    pub(super) fn rank(&self, mut before: impl FnMut(usize) -> bool) -> usize {
        let mut t = &self.0;
        let mut count = 0;
        while let Some(n) = t {
            let Some(left) = &n.child[0] else {
                return count + n.ids.partition_point(|&id| before(id));
            };
            let right = before(left.last);
            if right {
                count += left.size;
            }
            t = &n.child[usize::from(right)];
        }
        count
    }
    pub(super) fn get(&self, mut i: usize) -> Option<usize> {
        let mut t = &self.0;
        while let Some(n) = t {
            let Some(left) = &n.child[0] else {
                return n.ids.get(i).copied();
            };
            let k = usize::from(i >= left.size);
            i -= k * left.size;
            t = &n.child[k];
        }
        None
    }
    // 相邻交换可能跨叶，沿途同步更新最右边号。
    pub(super) fn replace(&mut self, mut i: usize, id: usize) {
        let mut t = &mut self.0;
        while let Some(n) = t {
            if i + 1 == n.size {
                n.last = id;
            }
            let Some(left) = &n.child[0] else {
                n.ids[i] = id;
                return;
            };
            let k = usize::from(i >= left.size);
            i -= k * left.size;
            t = &mut n.child[k];
        }
        unreachable!()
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
    fn block_boundaries_follow_replacements_and_merges() {
        fn check(n: &Node) {
            if let [Some(l), Some(r)] = &n.child {
                assert!(n.ids.is_empty());
                assert_eq!(n.size, l.size + r.size);
                assert_eq!(n.last, r.last);
                assert_eq!(n.height, 1 + l.height.max(r.height));
                assert!((l.height - r.height).abs() <= 1);
                check(l);
                check(r);
            } else {
                assert!(n.child.iter().all(Option::is_none));
                assert!((1..=BLOCK).contains(&n.size));
                assert_eq!(n.size, n.ids.len());
                assert_eq!(n.last, *n.ids.last().unwrap());
                assert_eq!(n.height, 1);
            }
        }
        let mut t = Order::default();
        let mut a = Vec::new();
        for i in 0..4096 {
            let id = (i * 2347 % 4096) * 2;
            let pos = a.partition_point(|&j| j < id);
            a.insert(pos, id);
            t.insert(pos, id);
        }
        for (i, id) in a.iter_mut().enumerate() {
            *id += 1;
            t.replace(i, *id);
            assert_eq!(t.rank(|j| j < *id), i);
        }
        while !a.is_empty() {
            check(t.0.as_deref().unwrap());
            let i = 2347 % a.len();
            assert_eq!(t.remove(i), a.remove(i));
            assert_eq!(t.get(i), a.get(i).copied());
        }
        assert!(t.0.is_none());
    }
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
