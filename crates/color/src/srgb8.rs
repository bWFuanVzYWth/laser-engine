//! 精确覆盖 UNORM8 输入的 sRGB 解码表，在资源建立时生成一次。

/// 返回 IEC 61966-2-1 传递函数在 256 个 UNORM8 值上的取值。
/// 输入颜色和乘色均为 8 位时，GPU 可用直接索引替代逐分量幂运算。
pub fn decode_table() -> [f32; 256] {
    std::array::from_fn(|i| {
        let v = i as f64 / 255.;
        (if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }) as f32
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn table_has_the_srgb_breakpoint_and_linear_endpoints() {
        let t = super::decode_table();
        assert_eq!(t[0], 0.);
        assert_eq!(t[255], 1.);
        assert!(t.windows(2).all(|v| v[0] < v[1]));
        assert!((t[10] - 10. / (255. * 12.92)).abs() < 1e-9);
        assert!((t[128] - 0.2158605).abs() < 1e-7);
    }
}
