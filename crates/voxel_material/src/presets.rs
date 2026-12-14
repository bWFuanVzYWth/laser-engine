//! 将宿主的两张图集、光学边界和可选预设组合为着色器可寻址的目录。
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// 实体边界的内部介质，玻璃透射率由贴图中点决定。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Medium {
    Water,
    Glass,
    /// 中点标定体吸收，表面按当前纹素的颜色和覆盖率混合颜料与抛光玻璃。
    StainedGlass,
    /// 独立的边缘贴图。无缝模式下改用同一玻璃正面的中心像素，坐标相对于整张方块图集。
    GlassEdge {
        face_center: [u32; 2],
        stained: bool,
    },
}

// 外部目录的每个已引用条目只验证一次。动画的两端帧均须位于完整平面中。
fn checked_record(planes: &[u8], offset: u32) -> Result<&[u8]> {
    let invalid = "invalid material plane";
    let bytes = planes.get(4 * offset as usize..).ok_or(invalid)?;
    let (words, _) = bytes.as_chunks::<4>();
    let head = words.get(..9).ok_or(invalid)?;
    let [w, h, period, gain, aux, normal] = std::array::from_fn(|i| u32::from_le_bytes(head[i]));
    if !(1..=16384).contains(&w)
        || !(1..=16384).contains(&h)
        || gain > 255
        || aux > 1
        || normal > aux
    {
        return Err(invalid.into());
    }
    let end = 9 + 3 * period as usize;
    let mut last = 0;
    for tick in words.get(9..end).ok_or(invalid)?.chunks_exact(3) {
        last = last
            .max(u32::from_le_bytes(tick[0]))
            .max(u32::from_le_bytes(tick[1]));
        if !(0.0..1.0).contains(&f32::from_le_bytes(tick[2])) {
            return Err(invalid.into());
        }
    }
    let stride = (w * h * (1 + aux)) as usize;
    if (words.len() - end) / stride <= last as usize {
        return Err(invalid.into());
    }
    Ok(bytes)
}

/// 图集中的像素矩形，坐标依次为 x、y、宽、高。预设偏移以 u32 为单位。
#[derive(Clone, Copy)]
pub struct Sprite {
    pub rect: [u32; 4],
    pub medium: Option<Medium>,
    pub preset: Option<u32>,
}

/// 一张纹理图集及其材质边界。空目录仍须提供非零图集尺寸。
pub struct Sheet {
    pub size: [u32; 2],
    pub sprites: Vec<Sprite>,
}

impl Sheet {
    /// 未使用的图集占一个空目录格。
    pub const EMPTY: Self = Self {
        size: [1, 1],
        sprites: Vec::new(),
    };
}

impl Atlas {
    /// 按像素矩形建立只读目录。方块可设置介质，物品只使用材质平面。
    /// 目录接管输入矩形，借用宿主静态平面。失败不产生可上传的半成品。
    pub fn new(blocks: Sheet, items: Sheet, planes: &'static [u8]) -> Result<Self> {
        if !planes.len().is_multiple_of(4) {
            return Err("invalid material catalog".into());
        }
        let mut words = vec![0; 8];
        let mut features_by_preset = std::collections::BTreeMap::new();
        let mut block_rects = Vec::new();
        let block_size = blocks.size;
        let item_size = items.size;
        let mut matched = [0; 2];
        for (
            slot,
            Sheet {
                size: [width, height],
                sprites,
            },
        ) in [(1, blocks), (4, items)]
        {
            if !(1..=16384).contains(&width) || !(1..=16384).contains(&height) {
                return Err("invalid atlas size".into());
            }
            let mut rectangles = Vec::new();
            let mut boundaries = Vec::new();
            let mut alignment = width | height;
            for Sprite {
                rect: [x, y, w, h],
                medium,
                preset,
            } in sprites
            {
                if w == 0 || h == 0 || w > width || h > height || x > width - w || y > height - h {
                    return Err("invalid sprite extent".into());
                }
                if slot == 1 {
                    block_rects.push([x, y, w, h]);
                }
                if let Some(kind) = medium {
                    if slot != 1 {
                        return Err("unexpected item medium".into());
                    }
                    let center = (x + w / 2) | ((y + h / 2) << 16);
                    // 中点横纵坐标各占 14 位。高两位均为零的非零项指向一对直接记录，
                    // 依次为原纹理和无缝模式。普通方块不需要额外寻址。
                    let glass = |stained: bool| (1 << 30) | (u32::from(stained) << 14);
                    let entry = match kind {
                        Medium::Water => center | (1 << 31),
                        Medium::Glass => center | glass(false),
                        Medium::StainedGlass => center | glass(true),
                        Medium::GlassEdge {
                            face_center: [u, v],
                            stained,
                        } => {
                            if u >= width || v >= height || words.len() >= 1 << 30 {
                                return Err("invalid glass edge reference".into());
                            }
                            let pair = words.len() as u32;
                            words.extend([center | glass(stained), u | (v << 16) | glass(stained)]);
                            pair
                        }
                    };
                    boundaries.push((x, y, w, h, entry));
                    alignment |= x | y | w | h;
                }
                if let Some(offset) = preset {
                    rectangles.push((x, y, w, h, offset));
                    alignment |= x | y | w | h;
                }
            }
            matched[(slot - 1) / 3] = rectangles.len();
            let shift = alignment.trailing_zeros().min(8);
            let stride = width >> shift;
            let grid = words.len();
            words[slot..slot + 3].copy_from_slice(&[u32::try_from(grid)?, stride, shift]);
            words.resize(grid + (stride * (height >> shift)) as usize, 0);
            if slot == 1 && !boundaries.is_empty() {
                let optics = words.len();
                words[7] = u32::try_from(optics)?;
                words.resize(optics + (stride * (height >> shift)) as usize, 0);
                for (x, y, w, h, entry) in boundaries {
                    for row in (y >> shift)..((y + h) >> shift) {
                        let start = optics + (row * stride + (x >> shift)) as usize;
                        words[start..start + (w >> shift) as usize].fill(entry);
                    }
                }
            }
            for (x, y, w, h, preset) in rectangles {
                let index = u32::try_from(words.len())?;
                // 图集与预设逐纹素对应时，零标志允许 GPU 略过两次整数除法。
                let mask = match features_by_preset.entry(preset) {
                    std::collections::btree_map::Entry::Vacant(slot) => {
                        *slot.insert(crate::features::preset(checked_record(planes, preset)?))
                    }
                    std::collections::btree_map::Entry::Occupied(slot) => *slot.get(),
                };
                let at = 4 * preset as usize;
                let size = [w, h].map(u32::to_le_bytes);
                let needs_scale =
                    planes[at..at + 4] != size[0] || planes[at + 4..at + 8] != size[1];
                words.extend([
                    preset,
                    x | (y << 16),
                    if needs_scale { w | (h << 16) } else { 0 },
                    mask | if needs_scale {
                        crate::features::SCALED
                    } else {
                        0
                    },
                ]);
                for row in (y >> shift)..((y + h) >> shift) {
                    let begin = grid + (row * stride + (x >> shift)) as usize;
                    words[begin..begin + (w >> shift) as usize].fill(index);
                }
            }
        }

        u32::try_from(words.len() + planes.len() / 4)?;
        words[0] = u32::try_from(words.len())?;
        Ok(Self {
            planes,
            directory: words,
            block_size,
            block_rects,
            item_size,
            matched,
            light_tables: Vec::new(),
        })
    }
}

/// 两张图集的空间索引。预设平面仅借用宿主的静态数据。
pub struct Atlas {
    planes: &'static [u8],
    matched: [usize; 2],
    pub(super) item_size: [u32; 2],
    pub(super) block_rects: Vec<[u32; 4]>,
    pub(super) light_tables: Vec<u32>,
    directory: Vec<u32>,
    block_size: [u32; 2],
}
impl Atlas {
    /// 两张图集各自关联成功的 sprite 数量。
    pub fn matched(&self) -> [usize; 2] {
        self.matched
    }
    /// 方块图集的实际像素尺寸。
    pub fn block_size(&self) -> [u32; 2] {
        self.block_size
    }
    /// 按着色器的字偏移布局导出目录和静态平面。
    pub fn gpu_words(&self) -> Vec<u32> {
        self.directory
            .iter()
            .copied()
            .chain(
                self.planes
                    .chunks_exact(4)
                    .map(|v| u32::from_le_bytes(v.try_into().unwrap())),
            )
            .collect()
    }
    /// 两端均包含的方块图集像素矩形。未注册区域也计入 Lambert 回退能力。
    pub fn block_features(&self, lo: [i32; 2], hi: [i32; 2]) -> u32 {
        let [base, stride, shift] = self.directory[1..4].try_into().unwrap();
        if (0..2).any(|axis| lo[axis] > hi[axis]) {
            return crate::features::ALL;
        }
        let cell = |p: [i32; 2]| {
            std::array::from_fn::<_, 2, _>(|a| {
                p[a].clamp(0, self.block_size[a] as i32 - 1) as u32 >> shift
            })
        };
        let [x, y] = cell(lo);
        let [end_x, end_y] = cell(hi);
        let mut mask = 0;
        for row in y..=end_y {
            for column in x..=end_x {
                let offset = row * stride + column;
                let entry = self.directory[(base + offset) as usize];
                let optics = self.directory[7];
                mask |= if optics != 0 && self.directory[(optics + offset) as usize] != 0 {
                    crate::features::DIELECTRIC
                } else {
                    crate::features::NON_DIELECTRIC
                };
                mask |= if entry == 0 {
                    crate::features::FALLBACK
                } else {
                    self.directory[entry as usize + 3]
                };
            }
        }
        mask
    }
    /// 同一静态 MERS 平面覆盖整个固定矩形时，返回图集坐标的地址偏置与行跨度。
    /// 零跨度表示须按实际纹素查目录，包括跨越相邻 sprite 的矩形。
    pub fn direct_plane(&self, a: u32, c: u32) -> [u32; 2] {
        use crate::features::{ANIMATED, AUX, MASK_EMISSION, SCALED};
        let [x, y] = [(a & 65535).min(c & 65535), (a >> 16).min(c >> 16)];
        let [right, bottom] = [(a & 65535).max(c & 65535), (a >> 16).max(c >> 16)];
        if x >= right || y >= bottom || right > self.block_size[0] || bottom > self.block_size[1] {
            return [0; 2];
        }
        let [grid, stride, shift] = self.directory[1..4].try_into().unwrap();
        let at = |u: u32, v: u32| (grid + (u >> shift) + stride * (v >> shift)) as usize;
        let entry = self.directory[at(x, y)];
        if entry == 0 {
            return [0; 2];
        }
        let entry_flags = self.directory[entry as usize + 3];
        if entry_flags & (ANIMATED | AUX | MASK_EMISSION | SCALED) != 0 {
            return [0; 2];
        }
        for row in (y >> shift)..=((bottom - 1) >> shift) {
            let first = (grid + row * stride + (x >> shift)) as usize;
            let end = (grid + row * stride + ((right - 1) >> shift)) as usize;
            if self.directory[first..=end]
                .iter()
                .any(|&item| item != entry)
            {
                return [0; 2];
            }
        }
        let preset = self.directory[entry as usize];
        let origin = self.directory[entry as usize + 1];
        let pos = 4 * preset as usize;
        let width = u32::from_le_bytes(self.planes[pos..pos + 4].try_into().unwrap());
        // GPU 用 u32 加回图集绝对坐标，两端都按模 2^32 计算。
        let bias = (self.directory[0] + preset + 9)
            .wrapping_sub((origin >> 16) * width + (origin & 65535));
        [bias, width]
    }
    /// 浮点 UV 插值可能在整纹素边界两侧舍入。普通模型保守纳入边界邻格。
    pub fn quad_features(&self, uv: [[f32; 2]; 4]) -> u32 {
        let bounds = [0, 1].map(|axis| {
            let pixels = uv.map(|p| p[axis] * self.block_size[axis] as f32);
            let lo = pixels.into_iter().fold(f32::INFINITY, f32::min);
            let hi = pixels.into_iter().fold(f32::NEG_INFINITY, f32::max);
            let pad = 8. * f32::EPSILON * pixels.into_iter().map(f32::abs).fold(1., f32::max);
            [(lo - pad).floor() as i32, (hi + pad).floor() as i32]
        });
        self.block_features(bounds.map(|b| b[0]), bounds.map(|b| b[1]))
    }
    pub(super) fn emission_plane(&self, source: usize, x: u32, y: u32) -> Option<&[u8]> {
        let slot = match source {
            0 => 1,
            2 => 4,
            _ => return None,
        };
        let [grid, stride, shift] = self.directory[slot..slot + 3].try_into().unwrap();
        let entry = *self
            .directory
            .get((grid + (y >> shift) * stride + (x >> shift)) as usize)?;
        if entry == 0 {
            return None;
        }
        let pos = self.directory[entry as usize + 1];
        if pos != (x | y << 16) {
            return None;
        }
        let plane = &self.planes[4 * self.directory[entry as usize] as usize..];
        (plane[12] != 0).then_some(plane)
    }

    /// 资源代初始化时查询物品四边形覆盖的 sprite 发光上界；source 为方块 0 或物品 2。
    /// 包括整个动画周期，只用于保守灯光提案，实际着色仍读取当前纹素与动画帧。
    pub fn quad_emission(&self, source: u32, uv: [[f32; 2]; 4]) -> f32 {
        let (slot, size) = match source {
            0 => (1, self.block_size),
            2 => (4, self.item_size),
            _ => return 0.,
        };
        let [base, stride, shift] = self.directory[slot..slot + 3].try_into().unwrap();
        let bounds = [0, 1].map(|axis| {
            let v = uv.map(|v| v[axis] * size[axis] as f32);
            let lo = v.into_iter().fold(f32::INFINITY, f32::min).floor().max(0.) as u32;
            let hi = v
                .into_iter()
                .fold(f32::NEG_INFINITY, f32::max)
                .ceil()
                .max(1.) as u32
                - 1;
            [
                lo.min(size[axis] - 1) >> shift,
                hi.min(size[axis] - 1) >> shift,
            ]
        });
        let mut gain = 0_f32;
        for y in bounds[1][0]..=bounds[1][1] {
            for x in bounds[0][0]..=bounds[0][1] {
                let index = self.directory[(base + y * stride + x) as usize] as usize;
                if index != 0 {
                    let byte = (self.directory[index] as usize + 3) * 4;
                    gain = gain.max(f32::from(self.planes[byte]) / 255.);
                }
            }
        }
        gain
    }

    /// 当前 sprite 的全动画周期发光上界，用于建立灯光树的提案。
    pub fn block_emission(&self, pixel: [u32; 2]) -> f32 {
        let [base, stride, shift] = self.directory[1..4].try_into().unwrap();
        let [x, y] =
            std::array::from_fn(|axis| pixel[axis].min(self.block_size[axis] - 1) >> shift);
        let index = self.directory[(base + y * stride + x) as usize] as usize;
        if index == 0 {
            return 0.;
        }
        let byte = (self.directory[index] as usize + 3) * 4;
        f32::from(self.planes[byte]) / 255.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_and_partial_planes_are_rejected() {
        assert!(checked_record(&[], 0).is_err());
        assert!(checked_record(&[0; 40], 0).is_err());
        assert!(checked_record(&[0; 40], u32::MAX).is_err());
        let mut record = [0; 40];
        record[0] = 1;
        record[4] = 1;
        assert!(checked_record(&record, 0).is_ok());
        assert!(checked_record(&record[..39], 0).is_err());
        record[8] = 1;
        assert!(checked_record(&record, 0).is_err());
    }
}
