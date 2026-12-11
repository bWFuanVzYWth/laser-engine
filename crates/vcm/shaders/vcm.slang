module vcm;

__include cache;
__include mis;

namespace vcm {
// 与宿主 MAX_BOUNCES 一致，用于限制单条 GPU 路径的工作量。
public static const uint MAX_BOUNCES = 256u;

/// 位于绑定 5 首部，由发射、建索引及相机 pass 共享。
public struct Iteration {
    public uint4 frame; // 样本低字、最大深度、样本高字、种子。
    public uint4 cache; // 光路数、排序槽数、顶点槽数、对齐填充。
    public float4 morton_origin, morton_scale;
    public float4 radius_origin, radius_gradient;
};
} // namespace vcm
