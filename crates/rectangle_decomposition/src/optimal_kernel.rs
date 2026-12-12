//! 闭弦冲突图的固定容量求解器。先固定叶子，剩余匹配允许撤销。
//! 一轮自由根共享搜索标记。只有整轮没有增广才能由这些标记恢复独立集。
//! 搜索超预算时保留匹配并切换到最短增广路，保证最坏时间界。

use super::fixed::FixedVec;
use crate::{AREA, SIDE as WIDTH};

/// 同一组弦的方向由所属切片确定，有效弦满足 `1 <= start < end < 64`。
/// 相交格点至少有三个同色邻格，异色弦不相交，求解器无需携带标签。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Chord {
    pub(super) line: u8,
    pub(super) start: u8,
    pub(super) end: u8,
}

impl Chord {
    // 闭弦的端点也构成冲突。构造时已保证两个坐标都小于 64。
    fn points(&self) -> u64 {
        (u64::MAX << self.start) & (u64::MAX >> (63 - self.end))
    }
}

// 每条内部格线的闭弦至少占两个互异格点。
const LIMIT: usize = (WIDTH - 1) * ((WIDTH - 1) / 2);
const NONE: u16 = u16::MAX;
const _: () = assert!(2 * AREA < NONE as usize);
pub(super) type ChordBuffer<T> = FixedVec<T, LIMIT>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Open,
    Take,
    Drop,
}

#[derive(Clone, Copy)]
struct Node {
    start: u16,
    end: u16,
    mate: u16,
    // 正数为剩余度数；匹配后置零，后续邻居删除时允许降至 -63。
    degree: i8,
    choice: Choice,
}

impl Node {
    const fn new(start: u16, end: u16) -> Self {
        Self {
            start,
            end,
            mate: NONE,
            degree: 0,
            choice: Choice::Open,
        }
    }

    fn range(self) -> core::ops::Range<usize> {
        usize::from(self.start)..usize::from(self.end)
    }
}

/// 由分解工作区独占。横弦编号从 0 开始，竖弦从 LIMIT 开始。
/// 每次建图重写有效节点和邻接区间。初始化后 stack 从叶子栈移交给搜索，
/// 选线结束只交付按原弦编号递增的两个有效前缀。
pub(super) struct MatchingScratch {
    nodes: [Node; 2 * LIMIT],
    edges: [u16; 2 * AREA],
    stack: [u16; 2 * LIMIT],
    queue: [u16; LIMIT],
    marks: [u16; LIMIT],
    parent: [u16; LIMIT],
    horizontal: ChordBuffer<u16>,
    vertical: ChordBuffer<u16>,
}

impl MatchingScratch {
    /// 创建可独占复用的空工作区。
    pub(super) const fn new() -> Self {
        Self {
            nodes: [Node::new(0, 0); 2 * LIMIT],
            edges: [0; 2 * AREA],
            stack: [0; 2 * LIMIT],
            queue: [0; LIMIT],
            marks: [0; LIMIT],
            parent: [0; LIMIT],
            horizontal: FixedVec::new(0),
            vertical: FixedVec::new(0),
        }
    }

    /// 上一次选中的横弦在输入切片中的编号。
    pub(super) fn selected_horizontal(&self) -> &[u16] {
        self.horizontal.as_slice()
    }

    /// 上一次选中的竖弦在输入切片中的编号。
    pub(super) fn selected_vertical(&self) -> &[u16] {
        self.vertical.as_slice()
    }

    /// 输入按格线、起点递增，同向闭弦互不相交。异色弦不会共享格点。
    /// 两侧都为空时也清除上次结果。
    pub(super) fn select_maximum_independent_set(&mut self, h: &[Chord], v: &[Chord]) {
        self.horizontal.clear();
        self.vertical.clear();
        if h.is_empty() && v.is_empty() {
            return;
        }
        let mut open = [0u64; WIDTH];
        let mut close = [0u64; WIDTH];
        for c in h {
            open[usize::from(c.start)] |= 1 << c.line;
            close[usize::from(c.end)] |= 1 << c.line;
        }
        if self.covered_ends(v, &open, &close) {
            for i in 0..h.len() {
                self.horizontal.push(i as u16);
            }
            return;
        }
        let edges = self.build(h, v, &open, &close);
        self.solve(h.len(), v.len(), 8 * (h.len() + v.len() + edges));
    }

    // 端点冲突子图由路径和偶环组成。若每条非孤立竖弦的两个端点都与横弦
    // 端点重合，则每条这样的路径两端都是横弦，沿路交替匹配可饱和全部非孤立
    // 竖弦。选全部横弦和孤立竖弦即达上界，内部交叉不影响这个证书。
    fn covered_ends(&mut self, v: &[Chord], open: &[u64; WIDTH], close: &[u64; WIDTH]) -> bool {
        let mut x = 1;
        let mut active = 0u64;
        for (j, c) in v.iter().enumerate() {
            let column = usize::from(c.line);
            while x <= column {
                active = (active & !close[x - 1]) | open[x];
                x += 1;
            }
            let tips = (1u64 << c.start) | (1u64 << c.end);
            if (open[column] | close[column]) & tips == tips {
                continue;
            }
            if active & c.points() != 0 {
                self.vertical.clear();
                return false;
            }
            self.vertical.push(j as u16);
        }
        true
    }

    // 同行闭弦的格点段互斥，每列至多贡献一个邻居。每条横弦直接借用自己的
    // 格点段存邻接，竖弦按扫线顺序追加到第二个平面，无需构造转置。
    fn build(
        &mut self,
        h: &[Chord],
        v: &[Chord],
        open: &[u64; WIDTH],
        close: &[u64; WIDTH],
    ) -> usize {
        let mut owner = [0u16; WIDTH];
        let mut previous = 0;
        for (i, c) in h.iter().enumerate() {
            let y = usize::from(c.line);
            if y != previous {
                owner[y] = i as u16;
                previous = y;
            }
            let start = (WIDTH * y + usize::from(c.start)) as u16;
            self.nodes[i] = Node::new(start, start);
        }

        let mut x = 1;
        let mut active = 0u64;
        let mut next = AREA as u16;
        for (j, c) in v.iter().enumerate() {
            // 本列两端都参与冲突；移出上一列的终点后再移入本列的起点。
            while x <= usize::from(c.line) {
                let mut expired = close[x - 1];
                active = (active & !expired) | open[x];
                while expired != 0 {
                    owner[expired.trailing_zeros() as usize] += 1;
                    expired &= expired - 1;
                }
                x += 1;
            }
            let start = next;
            let mut hits = active & c.points();
            while hits != 0 {
                let i = owner[hits.trailing_zeros() as usize];
                hits &= hits - 1;
                let horizontal = &mut self.nodes[usize::from(i)];
                self.edges[usize::from(horizontal.end)] = (LIMIT + j) as u16;
                horizontal.end += 1;
                self.edges[usize::from(next)] = i;
                next += 1;
            }
            self.nodes[LIMIT + j] = Node::new(start, next);
        }
        usize::from(next) - AREA
    }

    fn solve(&mut self, h: usize, v: usize, budget: usize) {
        let vertical = self.seed(h, v);
        let complete = if vertical {
            self.search::<true>(h, v, budget)
        } else {
            self.search::<false>(h, v, budget)
        };
        if !complete {
            self.layered(v);
        }
        self.collect(h, v);
    }

    // 叶子可替换独立集中的唯一邻居。任意配对后产生的叶子只用于初始化匹配。
    // 每个度数至多一次从 2 降至 1。返回值为真时以竖弦为根，否则以横弦为根。
    fn seed(&mut self, h: usize, v: usize) -> bool {
        let mut tail = 0;
        for (side, size) in [h, v].into_iter().enumerate() {
            for i in side * LIMIT..side * LIMIT + size {
                let node = &mut self.nodes[i];
                node.degree = (node.end - node.start) as i8;
                self.stack[tail] = i as u16;
                tail += usize::from(node.degree == 1);
            }
        }
        // 先穷尽可永久固定的度一对，再从剩余非孤立顶点较少的一侧开始贪心。
        self.pair(tail, 0..0, true);
        let alive = |nodes: &[Node]| nodes.iter().filter(|n| n.degree > 0).count();
        let vertical = alive(&self.nodes[LIMIT..LIMIT + v]) <= alive(&self.nodes[..h]);
        let candidates = if vertical { LIMIT..LIMIT + v } else { 0..h };
        self.pair(0, candidates, false);
        vertical
    }

    // stack[..tail] 持有待处理的度一顶点。候选点配对产生的新叶子也优先处理。
    fn pair(&mut self, mut tail: usize, mut candidates: core::ops::Range<usize>, fixed: bool) {
        loop {
            let i = if tail > 0 {
                tail -= 1;
                usize::from(self.stack[tail])
            } else {
                let Some(i) = candidates.next() else { break };
                i
            };
            let node = self.nodes[i];
            if node.degree <= 0 {
                continue;
            }
            // 度一取唯一邻居，否则优先低度邻居。
            let mut best = i8::MAX;
            let mut j = 0;
            for &neighbour in &self.edges[node.range()] {
                let id = usize::from(neighbour);
                let degree = self.nodes[id].degree;
                if degree > 0 && degree < best {
                    best = degree;
                    j = id;
                    if node.degree == 1 || degree <= 2 {
                        break;
                    }
                }
            }
            debug_assert_ne!(best, i8::MAX);
            self.nodes[i].mate = j as u16;
            self.nodes[j].mate = i as u16;
            self.nodes[i].degree = 0;
            self.nodes[j].degree = 0;
            if fixed {
                self.nodes[i].choice = Choice::Take;
                self.nodes[j].choice = Choice::Drop;
            }
            for k in [i, j] {
                if k == i && node.degree == 1 {
                    continue;
                }
                for &a in &self.edges[self.nodes[k].range()] {
                    let next = &mut self.nodes[usize::from(a)];
                    next.degree -= 1;
                    self.stack[tail] = a;
                    tail += usize::from(next.degree == 1);
                }
            }
        }
    }

    // parent 由根对侧的局部编号索引。分层搜索总以竖弦为根，回溯时同时移除整条路径。
    fn augment(&mut self, mut x: u16, target: usize, layered: bool) {
        while x != NONE {
            let j = self.parent[usize::from(x) - target];
            if layered {
                self.marks[usize::from(j) - LIMIT] = NONE;
            }
            let old = self.nodes[usize::from(j)].mate;
            self.nodes[usize::from(x)].mate = j;
            self.nodes[usize::from(j)].mate = x;
            x = old;
        }
    }

    // 栈中只放根侧顶点。marks 与 parent 由对侧的局部编号索引。
    // 每一轮允许多条不相交增广；失败根下一轮再试。只有整轮无增广才形成可达闭包。
    fn search<const VERTICAL: bool>(&mut self, h: usize, v: usize, budget: usize) -> bool {
        let (root, target, roots, targets) = if VERTICAL {
            (LIMIT, 0, v, h)
        } else {
            (0, LIMIT, h, v)
        };
        let mut count = 0;
        for i in 0..targets {
            self.marks[i] = if self.nodes[target + i].choice == Choice::Open {
                0
            } else {
                NONE
            };
        }
        for i in root..root + roots {
            let node = self.nodes[i];
            self.queue[count] = i as u16;
            count += usize::from((node.mate == NONE) & (node.start != node.end));
        }
        let mut stamp = 0;
        let mut visits = 0;
        loop {
            stamp += 1;
            let mut keep = 0;
            'roots: for index in 0..count {
                let start = self.queue[index];
                let mut i = start;
                let mut depth = 0;
                loop {
                    let node = self.nodes[usize::from(i)];
                    visits += node.range().len();
                    if visits > budget {
                        return false;
                    }
                    for &x in &self.edges[node.range()] {
                        let slot = usize::from(x) - target;
                        if self.marks[slot] >= stamp {
                            continue;
                        }
                        self.marks[slot] = stamp;
                        self.parent[slot] = i;
                        let mate = self.nodes[usize::from(x)].mate;
                        if mate == NONE {
                            self.augment(x, target, false);
                            continue 'roots;
                        }
                        self.stack[depth] = mate;
                        depth += 1;
                    }
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                    i = self.stack[depth];
                }
                self.queue[keep] = start;
                keep += 1;
            }
            if keep == count {
                break;
            }
            count = keep;
        }
        // 根侧取可达点，对侧取其补集；每条匹配边恰取一个端点。
        for i in 0..targets {
            if self.nodes[target + i].choice == Choice::Open {
                self.nodes[target + i].choice = if self.marks[i] == stamp {
                    Choice::Drop
                } else {
                    Choice::Take
                };
            }
        }
        true
    }

    fn collect(&mut self, h: usize, v: usize) {
        for (side, size, out) in [(0, h, &mut self.horizontal), (LIMIT, v, &mut self.vertical)] {
            for i in 0..size {
                let node = self.nodes[side + i];
                let take = match node.choice {
                    Choice::Take => true,
                    Choice::Drop => false,
                    Choice::Open => {
                        node.mate == NONE
                            || self.nodes[usize::from(node.mate)].choice == Choice::Drop
                    }
                };
                if take {
                    out.push(i as u16);
                }
            }
        }
    }

    // 失败时上一阶段只留下完整的对称匹配。按竖弦建层，复用 marks 为距离，
    // stack 为邻接游标，parent 仅供当前 DFS 的回溯使用。
    fn layered(&mut self, v: usize) {
        loop {
            let mut tail = 0;
            for j in 0..v {
                if self.nodes[LIMIT + j].mate == NONE {
                    self.marks[j] = 0;
                    self.queue[tail] = j as u16;
                    tail += 1;
                } else {
                    self.marks[j] = NONE;
                }
            }
            let roots = tail;
            let mut shortest = NONE;
            let mut first = 0;
            while first < tail {
                let j = usize::from(self.queue[first]);
                first += 1;
                let d = self.marks[j];
                if d > shortest {
                    break;
                }
                let node = self.nodes[LIMIT + j];
                self.stack[j] = node.start;
                for &x in &self.edges[node.range()] {
                    let a = self.nodes[usize::from(x)];
                    if a.choice != Choice::Open {
                        continue;
                    }
                    if a.mate == NONE {
                        shortest = d;
                    } else if d < shortest {
                        let next = usize::from(a.mate) - LIMIT;
                        if self.marks[next] == NONE {
                            self.marks[next] = d + 1;
                            self.queue[tail] = next as u16;
                            tail += 1;
                        }
                    }
                }
            }
            if shortest == NONE {
                for j in 0..v {
                    let n = &mut self.nodes[LIMIT + j];
                    if n.choice == Choice::Open {
                        n.choice = if self.marks[j] == NONE {
                            Choice::Drop
                        } else {
                            Choice::Take
                        };
                    }
                }
                return;
            }
            'roots: for r in 0..roots {
                let mut j = usize::from(self.queue[r]);
                'dfs: loop {
                    while self.stack[j] < self.nodes[LIMIT + j].end {
                        let x = usize::from(self.edges[usize::from(self.stack[j])]);
                        self.stack[j] += 1;
                        let a = self.nodes[x];
                        if a.choice != Choice::Open {
                            continue;
                        }
                        if a.mate == NONE {
                            if self.marks[j] != shortest {
                                continue;
                            }
                            self.parent[x] = (LIMIT + j) as u16;
                            self.augment(x as u16, 0, true);
                            continue 'roots;
                        }
                        let next = usize::from(a.mate) - LIMIT;
                        if self.marks[j] < shortest && self.marks[next] == self.marks[j] + 1 {
                            self.parent[x] = (LIMIT + j) as u16;
                            j = next;
                            continue 'dfs;
                        }
                    }
                    self.marks[j] = NONE;
                    let via = self.nodes[LIMIT + j].mate;
                    if via == NONE {
                        continue 'roots;
                    }
                    j = usize::from(self.parent[usize::from(via)]) - LIMIT;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 每个半字节表示一条横弦的邻集，直接构造两侧邻接，独立于扫线。
    fn load(s: &mut MatchingScratch, graph: u16) {
        s.horizontal.clear();
        s.vertical.clear();
        for side in 0..2 {
            let mut next = side * AREA;
            for i in 0..4 {
                let start = next;
                for j in 0..4 {
                    let bit = if side == 0 { i * 4 + j } else { j * 4 + i };
                    if graph & (1 << bit) != 0 {
                        s.edges[next] = ((1 - side) * LIMIT + j) as u16;
                        next += 1;
                    }
                }
                s.nodes[side * LIMIT + i] = Node::new(start as u16, next as u16);
            }
        }
    }

    fn neighbours(graph: u16, h: u16) -> u16 {
        (0..4)
            .filter(|i| h & (1 << i) != 0)
            .fold(0, |mask, i| mask | ((graph >> (i * 4)) & 15))
    }

    fn mask(ids: &[u16]) -> u16 {
        assert!(ids.windows(2).all(|w| w[0] < w[1]));
        assert!(ids.iter().all(|&i| i < 4));
        ids.iter().fold(0, |m, &i| m | (1 << i))
    }

    #[test]
    fn all_four_by_four_graphs_match_subset_oracle_with_both_searches() {
        let mut s = MatchingScratch::new();
        for graph in 0..=u16::MAX {
            let optimum = (0u16..16)
                .map(|h| h.count_ones() + 4 - neighbours(graph, h).count_ones())
                .max()
                .unwrap();
            for budget in [0, usize::MAX] {
                load(&mut s, graph);
                s.solve(4, 4, budget);
                let h = mask(s.selected_horizontal());
                let v = mask(s.selected_vertical());
                assert_eq!(neighbours(graph, h) & v, 0, "graph={graph:#x}");
                assert_eq!(h.count_ones() + v.count_ones(), optimum, "graph={graph:#x}");
            }
        }
    }

    #[test]
    fn layered_search_keeps_completed_augmentations_on_budget_exit() {
        let mut s = MatchingScratch::new();
        for vertical in [true, false] {
            // 两条不相交的三边增广路，预算只允许完整处理第一条。
            load(&mut s, 0x4c13);
            for i in [0, 2] {
                s.nodes[i].mate = (LIMIT + i) as u16;
                s.nodes[LIMIT + i].mate = i as u16;
            }
            let complete = if vertical {
                s.search::<true>(4, 4, 3)
            } else {
                s.search::<false>(4, 4, 3)
            };
            assert!(!complete);
            assert_eq!(s.nodes[1].mate, LIMIT as u16);
            assert_eq!(s.nodes[3].mate, NONE);
            s.layered(4);
            s.collect(4, 4);
            assert_eq!(s.horizontal.len() + s.vertical.len(), 4);
            for i in 0..4 {
                let mate = usize::from(s.nodes[i].mate);
                assert_eq!(s.nodes[mate].mate, i as u16);
            }
        }
    }

    #[test]
    fn endpoint_cycles_allow_interior_crossings_and_fallback_discards_partial_output() {
        let mut s = MatchingScratch::new();
        let h = [2, 3, 4].map(|y| Chord {
            line: y,
            start: 2,
            end: 4,
        });
        let mut v = [1, 2, 4].map(|x| Chord {
            line: x,
            start: 2,
            end: 4,
        });
        s.select_maximum_independent_set(&h, &v);
        assert_eq!(s.selected_horizontal(), &[0, 1, 2]);
        assert_eq!(s.selected_vertical(), &[0]);
        // 一条横弦不能饱和两条穿过其内部的竖弦。回退前已发现的孤立竖弦只输出一次。
        let h = [Chord {
            line: 3,
            start: 2,
            end: 6,
        }];
        v[1] = Chord {
            line: 3,
            start: 1,
            end: 5,
        };
        s.select_maximum_independent_set(&h, &v);
        assert!(s.selected_horizontal().is_empty());
        assert_eq!(s.selected_vertical(), &[0, 1, 2]);
    }
}
