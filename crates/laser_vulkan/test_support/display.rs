use drt::DisplayTransform;
use laser_vulkan::{DisplayProgram, RayDispatch, RayOutput, RayProgram, TriangleScene};
use winit::dpi::PhysicalSize;

/// 创建离屏测试渲染器。
pub fn renderer(
    size: [u32; 2],
    transform: DisplayTransform,
    metered: bool,
    validate: bool,
) -> laser_vulkan::Result<RayDispatch> {
    renderer_with_window(None, size, transform, metered, validate)
}

/// 共用同一测试管线，提供窗口时每次提交后呈现。
pub fn renderer_with_window(
    window: Option<winit::window::Window>,
    size: [u32; 2],
    transform: DisplayTransform,
    metered: bool,
    validate: bool,
) -> laser_vulkan::Result<RayDispatch> {
    let output = if metered {
        RayOutput::AutoExposure(transform)
    } else {
        RayOutput::Hdr(Some(DisplayProgram {
            spirv: transform.spirv(),
            entry: c"display_main",
            workgroup: [std::num::NonZeroU32::new(8).unwrap(); 2],
            debug_info: drt::DISPLAY_DEBUG_INFO,
        }))
    };
    RayDispatch::new_instanced(
        window,
        PhysicalSize::new(size[0], size[1]),
        validate,
        TriangleScene {
            triangles: &[],
            storage: &[0; 16],
        },
        &[],
        RayProgram {
            callables: &[],
            raygen: include_bytes!(concat!(env!("OUT_DIR"), "/fixture_raygen_main.spv")),
            miss: include_bytes!(concat!(env!("OUT_DIR"), "/fixture_miss_main.spv")),
            closest_hit: include_bytes!(concat!(env!("OUT_DIR"), "/fixture_closest_hit_main.spv")),
            debug_info: drt::DISPLAY_DEBUG_INFO,
            specialization: &[],
        },
        None,
        16,
        output,
    )
}

/// 生成测试底图的 uniform。
pub fn frame(pattern: u32, gray: f32) -> [u32; 4] {
    [pattern, gray.to_bits(), 0, 0]
}
