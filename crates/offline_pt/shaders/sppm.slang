implementing offline_pt;

namespace offline_pt {
namespace sppm {

/// 像素拥有的跨迭代状态。光子通量与直接辐亮度使用同一线性色彩空间。
public struct Pixel {
    public float radius_squared;
    public float count;
    public float3 flux;
    public float3 direct_mean;

    /// 初始半径取世界空间长度，重置后不依赖此前的像素数据。
    public __init(float initial_radius) {
        radius_squared = initial_radius * initial_radius;
        count = 0.;
        flux = float3(0.);
        direct_mean = float3(0.);
    }

    /// 归入本次光子批次与直接辐亮度，sample_count 包含此次迭代。
    /// 光子响应须已包含接收端吞吐量和 BSDF，光通量尚未除以查询面积或发射次数。
    [mutating] public func update(uint found, float3 response, float3 direct, float sample_count) {
        direct_mean += (direct - direct_mean) / sample_count;
        if (found != 0u) {
            // Hachisuka/Jensen 2009 与 PBRT 的二维密度估计，alpha 取 2/3。
            let next = count + (2. / 3.) * float(found);
            let area_ratio = next / (count + float(found));
            radius_squared *= area_ratio;
            flux = (flux + response) * area_ratio;
            count = next;
        }
    }

    /// total_emitted 包括已纳入当前状态的所有发射光子，包含未存储的光子。
    public func estimate(float total_emitted) -> float3 {
        return direct_mean + flux / (3.141592653589793 * radius_squared * total_emitted);
    }
};

/// 网格坐标是带符号整数。调用方确保 world / width 落在 int32 可表示域内。
public func cell(float3 world, float inverse_width) -> int3 {
    return int3(floor(world * inverse_width));
}

/// 空间索引用 31 位哈希排序，0xffffffff 留给空记录。查询时须核对完整格坐标。
public func cell_key(int3 grid) -> uint {
    let bits = asuint(grid);
    var h = (bits.x * 0x9e3779b1u) ^ (bits.y * 0x85ebca77u) ^ (bits.z * 0xc2b2ae3du);
    h = (h ^ (h >> 16u)) * 0x7feb352du;
    return (h ^ (h >> 15u)) & 0x7fffffffu;
}

} // namespace sppm
} // namespace offline_pt
