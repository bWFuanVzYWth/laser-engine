module offline_pt;
import sampling;

namespace offline_pt {
struct Product {
    uint lo, hi;
};

/// 每次反弹使用四个分别编号的采样域，stream 取 0 到 3，具体用途由调用方分配。
public struct PathSampler {
    private sampling::Sobol sequence;

    /// 默认按像素逐样本渐进。index 为低字在前的 64 位样本号，正组长可重放旧分组。
    public __init(uint2 pixel, uint2 index, uint seed, uint group_size = 0u) {
        sequence = sampling::Sobol::for_pixel(pixel, index, seed, group_size);
    }

    /// 一轮发射沿完整路径编号分层，迭代号只选择扰乱。与相机的时间维分开。
    public static func light_path(uint path, uint2 iteration, uint seed) -> PathSampler {
        return PathSampler(sampling::Sobol::light_path(path, iteration, seed));
    }

    private __init(sampling::Sobol sequence) {
        this.sequence = sequence;
    }

    /// xy 是像素内偏移，z 是本条相机路径的波长样本。VCM 只取 xy。
    public func camera_sample() -> float3 {
        return sequence.sample_3d();
    }

    /// 四波长 PT 使用独立的包内位置，不能直接把单波长 z 加 1/4 循环展开。
    public func wavelength_packet() -> float {
        return sequence.wavelength_packet();
    }

    /// VCM 发射、相机、连接、合并和归并用同一个迭代号和种子。与相机 xy 共用索引，
    /// z 使用全帧共享的数字移位。单波长每 2^k 轮的对齐块各覆盖一遍 2^k 层（k ≤ 24）。
    public static func shared_wavelength(uint2 iteration, uint seed) -> float {
        let global = sampling::Sobol::progressive(0u, iteration, seed ^ 0x25b84ef1u);
        return global.sample_3d().z;
    }

    /// 取得指定反弹和采样域的原始位，stream 与 sample_1d 相同。
    public func sample_bits(uint stream, uint bounce) -> uint {
        return sequence.sample_bits((bounce << 2) | stream);
    }

    /// count 必须为正。取 32 位乘积的高半，等价于 floor(bits * count / 2^32)。
    /// count 为 2 的幂时直接对应样本高位，否则任意两槽的原像数至多相差一。
    public func sample_index(uint stream, uint bounce, uint count) -> uint {
        let bits = sample_bits(stream, bounce);
        let product = spirv_asm {
        result:
            $$Product = OpUMulExtended $bits $count;
        };
        return product.hi;
    }

    /// 取得指定反弹和采样域的一维样本。
    public func sample_1d(uint stream, uint bounce) -> float {
        return sequence.sample_1d((bounce << 2) | stream);
    }

    /// 取得指定反弹和采样域的二维样本，可用作像素内抖动偏移。
    public func sample_2d(uint stream, uint bounce) -> float2 {
        return sequence.sample_2d((bounce << 2) | stream);
    }
}

/// 从左上角为原点的像素与 [0,1) 内的偏移生成针孔主射线方向。
/// right、up 包含传感器半高与焦距的比值，宽高比在水平方向应用。
public func pinhole_direction(uint2 pixel, uint2 size, float2 jitter, float3 forward, float3 right,
                              float3 up) -> float3 {
    let centered = mad(float2(pixel) + jitter, 2.0, -float2(size));
    let sensor = centered * rcp(float(size.y));
    return normalize(forward + sensor.x * right - sensor.y * up);
}

/// 用新样本或一批样本的均值更新线性图像；首批直接覆盖旧内容。
/// 递推式在精确算术下等价于算术平均，长序列的 float32 累积仍有舍入误差。
public func accumulate(RWTexture2D<float4> film, uint2 pixel, uint2 previous_count,
                       float3 sample_mean, uint sample_count = 1u) {
    var mean = sample_mean;
    if ((previous_count.x | previous_count.y) != 0u) {
        let n = float(previous_count.x) + float(previous_count.y) * 4294967296.0;
        let previous = film[pixel].xyz;
        let count = float(sample_count);
        mean = mad(sample_mean - previous, count * rcp(n + count), previous);
    }
    film[pixel] = float4(mean, 1.0);
}
} // namespace offline_pt
