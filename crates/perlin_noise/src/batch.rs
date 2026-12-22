use crate::{KeyedPerlin, MAX_COORD, NoiseError};

impl<const C: usize, const D: usize> KeyedPerlin<C, D> {
    /// 按输入顺序采样，使用调用方提供的输出；空批合法。
    ///
    /// 整个输入校验成功后才修改输出。尾部补齐为坐标零，仍走八路内核，只复制有效 lane。
    /// 准备与采样都在调用线程执行，不分配。
    ///
    /// # Errors
    /// 四个切片长度不同，或任意坐标不是 finite、超出 `[-MAX_COORD, MAX_COORD]` 时失败。
    pub fn sample_3d_batch(
        &self,
        x: &[f32],
        y: &[f32],
        z: &[f32],
        output: &mut [f32],
    ) -> Result<(), NoiseError> {
        if x.len() != y.len() || x.len() != z.len() || x.len() != output.len() {
            return Err(NoiseError::LengthMismatch);
        }
        for (axis, coords) in [x, y, z].into_iter().enumerate() {
            if let Some(index) = coords
                .iter()
                .position(|coord| !coord.is_finite() || !(-MAX_COORD..=MAX_COORD).contains(coord))
            {
                return Err(NoiseError::InvalidCoordinate { axis, index });
            }
        }
        let mut offset = 0;
        while output.len() - offset >= 8 {
            let values = self.noise_3d_x8(
                std::array::from_fn(|lane| x[offset + lane]),
                std::array::from_fn(|lane| y[offset + lane]),
                std::array::from_fn(|lane| z[offset + lane]),
            );
            output[offset..offset + 8].copy_from_slice(&values);
            offset += 8;
        }
        let remaining = output.len() - offset;
        if remaining != 0 {
            let mut xs = [0.0; 8];
            let mut ys = [0.0; 8];
            let mut zs = [0.0; 8];
            xs[..remaining].copy_from_slice(&x[offset..]);
            ys[..remaining].copy_from_slice(&y[offset..]);
            zs[..remaining].copy_from_slice(&z[offset..]);
            let values = self.noise_3d_x8(xs, ys, zs);
            output[offset..].copy_from_slice(&values[..remaining]);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{MAX_COORD, NoiseError, PerlinNoise};

    #[test]
    fn empty_batch_succeeds() {
        PerlinNoise::new((7, 11))
            .sample_3d_batch(&[], &[], &[], &mut [])
            .unwrap();
    }

    #[test]
    fn length_error_preserves_output() {
        let mut output = [-17.0; 2];
        assert_eq!(
            PerlinNoise::new((7, 11)).sample_3d_batch(&[0.0; 2], &[0.0], &[0.0; 2], &mut output),
            Err(NoiseError::LengthMismatch)
        );
        assert_eq!(output, [-17.0; 2]);
    }

    #[test]
    fn invalid_tail_coordinate_preserves_entire_output() {
        let noise = PerlinNoise::new((7, 11));
        for invalid in [
            f32::NAN,
            f32::INFINITY,
            MAX_COORD.next_up(),
            (-MAX_COORD).next_down(),
        ] {
            let mut y = [0.0; 9];
            y[8] = invalid;
            let mut output = [-17.0; 9];
            assert_eq!(
                noise.sample_3d_batch(&[0.25; 9], &y, &[-0.5; 9], &mut output),
                Err(NoiseError::InvalidCoordinate { axis: 1, index: 8 })
            );
            assert_eq!(output, [-17.0; 9]);
        }
    }

    #[test]
    fn tail_samples_preserve_x8_bits() {
        let noise = PerlinNoise::new((7, 11));
        let x: [f32; 9] = std::array::from_fn(|i| i as f32 * 0.125 - 0.5);
        let y: [f32; 9] = std::array::from_fn(|i| i as f32 * 0.375 + 0.25);
        let z: [f32; 9] = std::array::from_fn(|i| i as f32 * -0.25 - 1.0);
        for length in [1, 7, 8, 9] {
            let mut output = [0.0; 9];
            noise
                .sample_3d_batch(
                    &x[..length],
                    &y[..length],
                    &z[..length],
                    &mut output[..length],
                )
                .unwrap();
            for lane in 0..length {
                let expected = noise.noise_3d_x8([x[lane]; 8], [y[lane]; 8], [z[lane]; 8])[0];
                assert_eq!(output[lane].to_bits(), expected.to_bits(), "lane {lane}");
            }
        }
    }

    #[test]
    fn closed_domain_endpoints_are_accepted() {
        let x = [-MAX_COORD, MAX_COORD];
        let mut output = [f32::NAN; 2];
        PerlinNoise::new((7, 11))
            .sample_3d_batch(&x, &[0.0; 2], &[0.0; 2], &mut output)
            .unwrap();
        assert_eq!(output.map(|v| v.to_bits() & 0x7fff_ffff), [0; 2]);
    }
}
