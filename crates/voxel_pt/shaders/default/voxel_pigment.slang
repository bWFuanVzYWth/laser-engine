module voxel_pigment;

/// 线性 BT.709 的单面条件透射率，输入输出均在 [0, 1]。默认保留原始混色。
public func pigment_transmission(float3 t) -> float3 {
    return t;
}
