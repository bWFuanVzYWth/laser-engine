use drt::DisplayTransform;
use laser_vulkan::{DisplayProgram, RayDispatch, RayOutput, RayProgram, TriangleScene};
use winit::dpi::PhysicalSize;

pub fn renderer(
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
        None,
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

pub fn frame(pattern: u32, gray: f32) -> [u32; 4] {
    [pattern, gray.to_bits(), 0, 0]
}
