module voxel_dag;

/// 64 叉 DAG 的只读设备视图。编号仅在该资源版本和对应层中有效；数组必须覆盖可达节点。
public struct DagView {
    public var values : StructuredBuffer<uint>;
    public var masks : StructuredBuffer<uint2>;
    public var offsets : uint4[3];
    public var root : uint2; // 指针标记、payload
};

/// 均匀叶；lod 是边长的二进制指数，0 表示单体素。
public struct DagSample {
    public var value : uint;
    public var lod : uint;
    public var valid : bool;
};

/// 每条射线独占的祖先缓存；初始化为零，仅在同一 DagView 上复用。
public struct DagPath {
    public var ancestors : uint[10];
    public var voxel : uint3;
    public var sample : DagSample;
};

func slot_at(voxel : uint3, level : uint) -> uint {
    let p : uint3 = voxel >> (level * 2);
    return (p.x & 1) | ((p.y & 1) << 1) | ((p.z & 1) << 2) | ((p.x & 2) << 2) | ((p.y & 2) << 3) |
           ((p.z & 2) << 4);
}

/// 读取各轴位于 [0, 1<<20) 的均匀叶；不分配、不赋予叶材料含义。
/// view 的可达指针与层偏移须有效且索引计算不得超过 uint；path 不能跨资源版本复用。
public func uniform_at(view : DagView, voxel : uint3, inout path : DagPath) -> DagSample {
    var child : uint2 = view.root;
    var level : uint = 9;
    if (path.sample.valid) {
        let different = voxel ^ path.voxel;
        let changed = different.x | different.y | different.z;
        if (changed < (1u << path.sample.lod))
            return path.sample;
        level = uint(firstbithigh(changed)) >> 1u;
        child = uint2(1, path.ancestors[level]);
    }
    path.voxel = voxel;
    [loop] for (;;) {
        if (child.x == 0) {
            path.sample = {child.y, (level + 1) * 2, true};
            return path.sample;
        }
        path.ancestors[level] = child.y;
        let index : uint = view.offsets[level >> 2u][level & 3u] + child.y;
        let slot = slot_at(voxel, level);
        let bits : uint = view.masks[index][slot >> 5u];
        child = uint2((bits >> (slot & 31)) & 1, view.values[index * 64 + slot]);
        if (level == 0)
            break;
        --level;
    }
    path.sample = {child.y, 0, child.x == 0};
    return path.sample;
}
