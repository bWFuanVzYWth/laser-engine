//! 为现有 OpenPBR 内核准备三个波长的反射率／吸收系数。
//! 几何、PDF 和非色散 IOR 沿用现有内核；float3 从 RGB 改为波长 lane 后，
//! lobe proposal 仍使用三 lane 的均值及完整 marginal PDF。调用方保存波长 PDF、
//! throughput 和最终 XYZ 积分权重；本模块不把光谱结果当 RGB 做颜色转换。
use color::rgb_spectrum::{self, Wavelengths};

/// 为同一路径波长准备的表面材质；颜色已经是三个波长的反射率。
#[derive(Clone, Copy, Debug)]
pub struct Material {
    sampled: crate::Material,
    wavelengths: Wavelengths,
}
impl Material {
    /// 输入基色与独立薄层 SSS 颜色均须采用线性 Rec.2020/D65。
    /// roughness、metalness、SSS weight、thickness 和非色散 IOR 原样保留。
    pub fn from_rec2020(mut material: crate::Material, wavelengths: Wavelengths) -> Self {
        let rgb = std::array::from_fn(|i| material.base_roughness[i]);
        let sampled = rgb_spectrum::reflectance(rgb)
            .expect("validated OpenPBR reflectance")
            .sample_packet(wavelengths);
        material.base_roughness[..3].copy_from_slice(&sampled);
        if material.flags & 4 != 0 {
            material.subsurface_color = rgb_spectrum::reflectance(material.subsurface_color)
                .expect("validated OpenPBR subsurface reflectance")
                .sample_packet(wavelengths);
        }
        Self {
            sampled: material,
            wavelengths,
        }
    }
    /// 输入是已求得的三个波长反射率，用于实测光谱或调用方自己的重建。
    /// 已校验材质的三个颜色通道在此按波长解释；不再次重建。
    pub const fn from_sampled(material: crate::Material, wavelengths: Wavelengths) -> Self {
        Self {
            sampled: material,
            wavelengths,
        }
    }
    /// 现有 48B Slang 材质 ABI，三个颜色通道对应 wavelengths，不能当 RGB 显示。
    pub const fn to_words(self) -> [u32; 12] {
        self.sampled.to_words()
    }
    /// 借用已准备的内核输入；其颜色语义是波长 lane。
    pub const fn sampled(self) -> crate::Material {
        self.sampled
    }
    /// 与表面和两侧介质共同使用的波长包。
    pub const fn wavelengths(self) -> Wavelengths {
        self.wavelengths
    }
}

/// 三个波长的均匀介质；IOR 非色散，extinction 为同一场景长度单位的倒数。
#[derive(Clone, Copy, Debug)]
pub struct Medium {
    sampled: crate::Medium,
    wavelengths: Wavelengths,
}
impl Medium {
    /// 重建非负 Rec.2020 extinction 系数；不乘 D65，不将吸收当作发光。
    /// 极端强度无法在重建中保持 f32 有限时返回错误。
    pub fn from_rec2020(
        medium: crate::Medium,
        wavelengths: Wavelengths,
    ) -> Result<Self, rgb_spectrum::Error> {
        let [ior, r, g, b] = medium.to_array();
        let sigma = rgb_spectrum::coefficient([r, g, b])?.sample_packet(wavelengths);
        Ok(Self {
            sampled: crate::Medium::new(ior, sigma)
                .expect("finite nonnegative reconstructed extinction"),
            wavelengths,
        })
    }
    /// 使用已经采样的非色散 IOR 与三波长 extinction；不再次重建。
    pub const fn from_sampled(medium: crate::Medium, wavelengths: Wavelengths) -> Self {
        Self {
            sampled: medium,
            wavelengths,
        }
    }
    /// 返回 float4(IOR,sigma_lambda0,sigma_lambda1,sigma_lambda2)。
    pub const fn to_array(self) -> [f32; 4] {
        self.sampled.to_array()
    }
    /// 已准备的内核介质，通道语义是波长 lane。
    pub const fn sampled(self) -> crate::Medium {
        self.sampled
    }
    /// 介质的波长包；跨边界继续使用同一包。
    pub const fn wavelengths(self) -> Wavelengths {
        self.wavelengths
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reconstructs_independent_base_and_sss_preserving_noncolor_parameters() {
        let wavelengths = Wavelengths::new([420., 550., 720.]).unwrap();
        let base = [0.2, 0.45, 0.1];
        let sss = [0.7, 0.1, 0.2];
        let original = crate::Material::opaque(base, 0.4, 1.6, 0.2, 0.3)
            .unwrap()
            .with_subsurface_color(sss)
            .unwrap();
        let spectral = Material::from_rec2020(original, wavelengths);
        let words = spectral.to_words();
        let original_words = original.to_words();
        assert_eq!(&words[3..9], &original_words[3..9]);
        assert_eq!(spectral.wavelengths(), wavelengths);
        for (c, v) in rgb_spectrum::reflectance(base)
            .unwrap()
            .sample_packet(wavelengths)
            .into_iter()
            .enumerate()
        {
            assert_eq!(f32::from_bits(words[c]), v);
        }
        for (c, v) in rgb_spectrum::reflectance(sss)
            .unwrap()
            .sample_packet(wavelengths)
            .into_iter()
            .enumerate()
        {
            assert_eq!(f32::from_bits(words[9 + c]), v);
        }
    }
    #[test]
    fn extinction_is_a_coefficient_not_d65_radiance() {
        let wavelengths = Wavelengths::new([420., 550., 720.]).unwrap();
        let source = crate::Medium::new(1.5, [0.2, 0.4, 0.6]).unwrap();
        let m = Medium::from_rec2020(source, wavelengths).unwrap();
        assert_eq!(m.to_array()[0], 1.5);
        assert_eq!(
            m.to_array()[1..],
            rgb_spectrum::coefficient([0.2, 0.4, 0.6])
                .unwrap()
                .sample_packet(wavelengths)
        );
        assert_eq!(
            Medium::from_rec2020(crate::Medium::VACUUM, wavelengths)
                .unwrap()
                .to_array(),
            [1., 0., 0., 0.]
        );
        let glass = Material::from_rec2020(
            crate::Material::dielectric(0.2, Some(0.05)).unwrap(),
            wavelengths,
        );
        assert_eq!(glass.to_words()[..3], [1f32.to_bits(); 3]);
    }
}
