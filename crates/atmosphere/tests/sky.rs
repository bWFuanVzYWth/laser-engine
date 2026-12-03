use atmosphere::{
    Update, View,
    gpu::{Atmosphere, Context},
};
use laser_compute::Image;

#[test]
#[ignore = "requires an idle Vulkan compute GPU"]
fn observer_changes_match_independent_sky_reference() -> Result<(), Box<dyn std::error::Error>> {
    let (ctx, _) = pollster::block_on(Context::headless(
        laser_compute::wgpu::Features::FLOAT32_FILTERABLE,
    ))?;
    let mut sky = Atmosphere::new(&ctx)?;
    let mut init = ctx.encoder();
    sky.initialize(&mut init)?;
    ctx.submit_and_wait(init)?;
    sky.release_initialization();
    let source = sky.scattering_fields()[0];
    assert_eq!(
        [
            source.width(),
            source.height(),
            source.depth_or_array_layers()
        ],
        [20, 48, 1600]
    );
    // simple_engine 的 Sky Tracer WGSL/DX12 独立参考，涵盖低空白昼、日落、高层和太空。
    // 三个 texel 采自不同的 elevation 行，原始值为 log Rec.2020。
    let cases = [
        (
            0.2_f32,
            0.61086524_f32,
            [
                [3.5665927, 3.5393162, 3.3989496],
                [2.7587650, 2.9067674, 3.1859224],
                [0.9057534, 1.1399790, 1.7395349],
            ],
        ),
        (
            0.2_f32,
            -0.10471976_f32,
            [
                [-5.2897167, -5.5455494, -5.4221597],
                [-3.6280301, -3.9142833, -4.2848339],
                [-7.5633688, -7.2101417, -6.2524948],
            ],
        ),
        (
            40_f32,
            0.08726646_f32,
            [
                [1.2666752, 1.4968408, 2.1186297],
                [-2.7719314, -2.4631515, -1.6435047],
                [-5.6553407, -5.3433952, -4.5095191],
            ],
        ),
        (
            400_f32,
            0_f32,
            [
                [-1.4321305, -1.1180205, -0.2698595],
                [-8.6357231, -8.3271399, -7.4923449],
                [-69.0775452, -69.0775452, -69.0775452],
            ],
        ),
    ];
    for (height, elevation, expected) in cases {
        let view = View {
            altitude_km: height,
            sun_direction: [0.0, elevation.sin(), elevation.cos()],
            ..Default::default()
        };
        assert_eq!(
            sky.prepare(view)?,
            Update {
                sky: true,
                aerial: true
            }
        );
        let mut frame = ctx.encoder();
        sky.record_into(&mut frame);
        ctx.submit_and_wait(frame)?;
        let image = Image::from_texture(sky.bindings().sky.clone())?.download(&ctx)?;
        for ((x, y), reference) in [(51, 63), (102, 127), (153, 191)].into_iter().zip(expected) {
            let offset = 16 * (256 * y + x);
            for (channel, target) in reference.into_iter().enumerate() {
                let start = offset + channel * 4;
                let actual = f32::from_le_bytes(image[start..start + 4].try_into()?);
                assert!(
                    (actual - target).abs() <= 0.025,
                    "height {height} ({x},{y}) RGB[{channel}] {actual} vs {target}"
                );
            }
        }
        assert_eq!(sky.prepare(view)?, Update::default());
    }
    Ok(())
}
