// 固定容量的逐分量运算；显式展开，不生成矩阵小循环或 Vector16。
module spectrum_packet;
#include "spectrum_config.slangh"
#if SPECTRAL_CHANNELS <= 4
/// 三/四通道直接使用原生短向量。
public typealias SpectralPacket = vector<float, SPECTRAL_CHANNELS>;
#else
/// 五至九通道仅保存有效 lane，普通值类型，无指针或资源所有权。
public struct SpectralPacket {
    public float values[SPECTRAL_CHANNELS];
    public __init(float value = 0.) {
#define F(i) values[i] = value;
        PACKET_EACH(F)
#undef F
    }
};
/// 只在一次逐分量比较内存活。
public struct SpectralMask {
    public bool values[SPECTRAL_CHANNELS];
};
/// 固定包逐分量求值；所有 lane 在编译时展开。
public SpectralPacket operator+(SpectralPacket a, SpectralPacket b) {
    SpectralPacket result = {};
#define F(i) result.values[i] = a.values[i] + b.values[i];
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包逐分量求值；所有 lane 在编译时展开。
public SpectralPacket operator+(SpectralPacket a, float b) {
    SpectralPacket result = {};
#define F(i) result.values[i] = a.values[i] + b;
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包逐分量求值；所有 lane 在编译时展开。
public SpectralPacket operator+(float a, SpectralPacket b) {
    SpectralPacket result = {};
#define F(i) result.values[i] = a + b.values[i];
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包逐分量求值；所有 lane 在编译时展开。
public SpectralPacket operator-(SpectralPacket a, SpectralPacket b) {
    SpectralPacket result = {};
#define F(i) result.values[i] = a.values[i] - b.values[i];
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包逐分量求值；所有 lane 在编译时展开。
public SpectralPacket operator-(SpectralPacket a, float b) {
    SpectralPacket result = {};
#define F(i) result.values[i] = a.values[i] - b;
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包逐分量求值；所有 lane 在编译时展开。
public SpectralPacket operator-(float a, SpectralPacket b) {
    SpectralPacket result = {};
#define F(i) result.values[i] = a - b.values[i];
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包逐分量求值；所有 lane 在编译时展开。
public SpectralPacket operator*(SpectralPacket a, SpectralPacket b) {
    SpectralPacket result = {};
#define F(i) result.values[i] = a.values[i] * b.values[i];
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包逐分量求值；所有 lane 在编译时展开。
public SpectralPacket operator*(SpectralPacket a, float b) {
    SpectralPacket result = {};
#define F(i) result.values[i] = a.values[i] * b;
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包逐分量求值；所有 lane 在编译时展开。
public SpectralPacket operator*(float a, SpectralPacket b) {
    SpectralPacket result = {};
#define F(i) result.values[i] = a * b.values[i];
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包逐分量求值；所有 lane 在编译时展开。
public SpectralPacket operator/(SpectralPacket a, SpectralPacket b) {
    SpectralPacket result = {};
#define F(i) result.values[i] = a.values[i] / b.values[i];
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包逐分量求值；所有 lane 在编译时展开。
public SpectralPacket operator/(SpectralPacket a, float b) {
    SpectralPacket result = {};
#define F(i) result.values[i] = a.values[i] / b;
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包逐分量求值；所有 lane 在编译时展开。
public SpectralPacket operator/(float a, SpectralPacket b) {
    SpectralPacket result = {};
#define F(i) result.values[i] = a / b.values[i];
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包逐分量求值；所有 lane 在编译时展开。
public __prefix SpectralPacket operator-(SpectralPacket a) {
    SpectralPacket result = {};
#define F(i) result.values[i] = -a.values[i];
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包逐分量求值；所有 lane 在编译时展开。
public SpectralMask operator>(SpectralPacket a, float b) {
    SpectralMask result = {};
#define F(i) result.values[i] = a.values[i] > b;
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包逐分量求值；所有 lane 在编译时展开。
public SpectralMask operator<(SpectralPacket a, float b) {
    SpectralMask result = {};
#define F(i) result.values[i] = a.values[i] < b;
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包逐分量求值；所有 lane 在编译时展开。
public func exp(SpectralPacket a) -> SpectralPacket {
    SpectralPacket result = {};
#define F(i) result.values[i] = exp(a.values[i]);
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包逐分量求值；所有 lane 在编译时展开。
public func saturate(SpectralPacket a) -> SpectralPacket {
    SpectralPacket result = {};
#define F(i) result.values[i] = saturate(a.values[i]);
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包逐分量求值；所有 lane 在编译时展开。
public func isfinite(SpectralPacket a) -> SpectralMask {
    SpectralMask result = {};
#define F(i) result.values[i] = isfinite(a.values[i]);
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包逐分量求值；所有 lane 在编译时展开。
public func max(SpectralPacket a, SpectralPacket b) -> SpectralPacket {
    SpectralPacket result = {};
#define F(i) result.values[i] = max(a.values[i], b.values[i]);
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包逐分量求值；所有 lane 在编译时展开。
public func lerp(SpectralPacket a, SpectralPacket b, float t) -> SpectralPacket {
    SpectralPacket result = {};
#define F(i) result.values[i] = lerp(a.values[i], b.values[i], t);
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包逐分量求值；所有 lane 在编译时展开。
public func select(SpectralMask c, SpectralPacket a, SpectralPacket b) -> SpectralPacket {
    SpectralPacket result = {};
#define F(i) result.values[i] = select(c.values[i], a.values[i], b.values[i]);
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包的布尔归约。
public func any(SpectralMask a) -> bool {
    bool result = false;
#define F(i) result = result || a.values[i];
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包的布尔归约。
public func all(SpectralMask a) -> bool {
    bool result = true;
#define F(i) result = result && a.values[i];
    PACKET_EACH(F)
#undef F
    return result;
}
/// 固定包点积。
public func dot(SpectralPacket a, SpectralPacket b) -> float {
    float result = 0.;
#define F(i) result += a.values[i] * b.values[i];
    PACKET_EACH(F)
#undef F
    return result;
}
#endif
/// 读取一个有效 lane；消费方以编译期常量索引调用。
public func packet_lane(SpectralPacket value, uint i) -> float {
#if SPECTRAL_CHANNELS <= 4
    return value[i];
#else
    return value.values[i];
#endif
}
/// 构造阶段写入一个有效 lane，不保存引用。
public func packet_set(inout SpectralPacket value, uint i, float x) {
#if SPECTRAL_CHANNELS <= 4
    value[i] = x;
#else
    value.values[i] = x;
#endif
}
/// 与原轮盘规则相同，返回有效通道的最大吞吐，不含哨兵 lane。
public func packet_peak(SpectralPacket value) -> float {
    float result = 0.;
#define F(i) result = max(result, packet_lane(value, i));
    PACKET_EACH(F)
#undef F
    return result;
}
