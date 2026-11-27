use super::{Quad, WHITE, quad};

struct Block {
    footprint: [[f32; 2]; 4],
    height: f32,
}

const SHORT: Block = Block {
    footprint: [[130.0, 65.0], [82.0, 225.0], [240.0, 272.0], [290.0, 114.0]],
    height: 165.0,
};
const TALL: Block = Block {
    footprint: [
        [423.0, 247.0],
        [265.0, 296.0],
        [314.0, 456.0],
        [472.0, 406.0],
    ],
    height: 330.0,
};

impl Block {
    fn faces(&self, side_order: [usize; 4]) -> impl Iterator<Item = Quad> {
        let bottom = self.footprint.map(|[x, z]| [x, 0.0, z]);
        let top = self.footprint.map(|[x, z]| [x, self.height, z]);
        std::iter::once(quad(WHITE, top)).chain(side_order.map(|i| {
            let j = (i + 3) % 4;
            quad(WHITE, [bottom[i], top[i], top[j], bottom[j]])
        }))
    }
}

/// 按原始 Cornell 数据的顶面和侧面顺序生成两个方块。
pub(super) fn faces() -> impl Iterator<Item = Quad> {
    SHORT.faces([3, 0, 1, 2]).chain(TALL.faces([0, 3, 2, 1]))
}
