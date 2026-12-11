struct Params {
    vcm::Iteration iteration;
    float4 light_emission; // 辐亮度、发射锥半角 sin²、曝光倍率、背景辐亮度。
    float4 camera_origin, camera_forward, camera_right, camera_up;
    float4 light_corner, light_u, light_v;
    float4 transport;   // 色散倍率、VCM 几何表首行位模式。
    float4 optics;      // d 线 IOR、Abbe 数、棱镜入射面上的一点 XZ。
    float4 neutral_xyz; // 同一观察者下的等能谱积分。
    float4 cornell_emission;
};
[[vk::binding(5, 0)]] ConstantBuffer<Params> params;
