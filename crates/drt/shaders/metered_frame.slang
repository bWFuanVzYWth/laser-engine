module metered_frame;
import prime_drt;
import drt_exposure;

// 与 Vulkan 宿主的 80 字节 push constants 同布局。每个 64² 图块独占 256 个桶。
public struct MeteredFrame {
    public drt::PrimeDrtParameters prime;
    public uint2 extent;
    public uint linear709;
    public uint reset;
    public float delta_seconds;
    public float auto_exposure_strength;
    public uint instant;
    public uint histogram_rows;
    public uint4 *histogram;
    public drt::ExposureState *state;
};
